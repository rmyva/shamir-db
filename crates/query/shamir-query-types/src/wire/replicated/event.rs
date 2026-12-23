use serde::{Deserialize, Serialize};
use shamir_types::access::Actor;

/// Numeric Pull DTO conversion preserves every replicated event field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicatedEvent {
    pub repo: String,
    pub commit_version: u64,
    pub tx_id: u64,
    pub actor: Actor,
    pub timestamp_ns: u64,
    pub changes: Vec<ReplicatedRecordChange>,
    pub field_bindings: Vec<(u64, String)>,
    /// Dictionary incarnation of the source repository the record values were
    /// written under, for naming them; absent from older sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dictionary: Option<[u8; 16]>,
}

impl ReplicatedEvent {
    /// The incarnation of each table `changes` writes, by table name; `None`
    /// when one name carries two.
    pub fn table_incarnations(&self) -> Option<Vec<(String, [u8; 16])>> {
        let mut tables: Vec<(String, [u8; 16])> = self
            .changes
            .iter()
            .filter_map(|change| Some((change.table.clone(), change.incarnation?)))
            .collect();
        tables.sort_unstable();
        tables.dedup();
        tables
            .windows(2)
            .all(|pair| pair[0].0 != pair[1].0)
            .then_some(tables)
    }
}

/// Record-level operation carried by a replication Pull event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicatedRecordChange {
    pub table: String,
    #[serde(with = "serde_bytes")]
    pub key: Vec<u8>,
    pub op: ReplicatedChangeOp,
    #[serde(with = "optional_bin")]
    pub value: Option<Vec<u8>>,
    /// Which table of this name was written: one dropped and created again is
    /// another. Absent from older sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incarnation: Option<[u8; 16]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplicatedChangeOp {
    Put,
    Delete,
}

mod optional_bin {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        value: &Option<Vec<u8>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(bytes) => serializer.serialize_some(serde_bytes::Bytes::new(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        Option::<serde_bytes::ByteBuf>::deserialize(deserializer)
            .map(|value| value.map(serde_bytes::ByteBuf::into_vec))
    }
}
