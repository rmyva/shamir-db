//! The codecs a value is sent through: the types of the vectors, and those
//! whose own codec no vector starts at.

use std::collections::BTreeMap;

use shamir_collections::{TMap, TSet};

use crate::admin::types::repl_ops::SeedRepositoryStatus;
use crate::admin::types::schema_migration::SchemaMigrationBody;
use crate::admin::FieldRuleDto;
use crate::batch::TransactionStatus;
use crate::read::query_result::{QueryResultValue, QueryResultValueKind};
use crate::read::{FieldTarget, NavStep};
use crate::wire::codec::wire_encode;
use crate::wire::tests::wire_dictionary::vectors::subscription_vectors::{
    roundtrip, Roundtrip, RoundtripFn,
};
use crate::wire::tests::wire_dictionary::vectors::vector_tests::accept_table;
use crate::wire::WireFaultCode;
use crate::write::WriteResult;

const OWN: &[(&str, RoundtripFn)] = &[
    ("ByteBuf", roundtrip::<serde_bytes::ByteBuf>),
    // The decode half of the rule; the type itself is private to its file.
    ("FieldRuleWire", roundtrip::<FieldRuleDto>),
    ("FieldTarget", roundtrip::<FieldTarget>),
    ("NavStep", roundtrip::<NavStep>),
    ("SchemaMigrationBody", roundtrip::<SchemaMigrationBody>),
    ("SeedRepositoryStatus", roundtrip::<SeedRepositoryStatus>),
    ("TMap", roundtrip::<TMap<String, u64>>),
    ("TSet", roundtrip::<TSet<String>>),
    ("TransactionStatus", roundtrip::<TransactionStatus>),
    ("WireFaultCode", roundtrip::<WireFaultCode>),
    ("WriteResult", roundtrip::<WriteResult>),
    (
        "serde_bytes::ByteArray<16>",
        roundtrip::<serde_bytes::ByteArray<16>>,
    ),
];

/// Its host reads this form and writes the other one, of [`FieldRuleDto`].
pub(in super::super) const DECODE_ONLY: &str = "FieldRuleWire";

/// The result value is read as the kind the request asked for.
pub(in super::super) const RESULT_VALUE: &str = "QueryResultValue";

pub(in super::super) struct Hosts(BTreeMap<&'static str, RoundtripFn>);

impl Hosts {
    pub(in super::super) fn new() -> Self {
        Self(
            accept_table()
                .into_iter()
                .chain(OWN.iter().copied())
                .collect(),
        )
    }

    pub(in super::super) fn has(&self, name: &str) -> bool {
        name == RESULT_VALUE || self.0.contains_key(name)
    }

    /// Decode `bytes` as the type and encode the value again. `place` is the
    /// place the bytes were made for.
    pub(in super::super) fn send(
        &self,
        name: &str,
        place: &str,
        bytes: &[u8],
    ) -> Result<Roundtrip, String> {
        if name == RESULT_VALUE {
            return result_value(place, bytes);
        }
        let host = self.0.get(name);
        host.ok_or_else(|| format!("{name} has no codec of its own"))?(bytes)
    }
}

fn result_value(place: &str, bytes: &[u8]) -> Result<Roundtrip, String> {
    let kind = match place {
        "QueryResultValue::Call" => QueryResultValueKind::Call,
        "QueryResultValue::SubBatch" => QueryResultValueKind::SubBatch,
        "QueryResultValue::Loop" => QueryResultValueKind::Loop,
        "QueryResultValue::Grant" => QueryResultValueKind::Grant,
        other => return Err(format!("no request asks for {other}")),
    };
    let value = QueryResultValue::decode(bytes, kind)?;
    let debug = format!("{value:?}");
    let bytes = wire_encode(&value).map_err(|error| error.to_string())?;
    Ok(Roundtrip { bytes, debug })
}
