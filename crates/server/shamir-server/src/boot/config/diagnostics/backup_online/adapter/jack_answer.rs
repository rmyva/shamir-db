//! Optional Jack answer signing key in server metadata.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{encode, fresh_seed, MetaError, ServerMetaStore, KEY_JACK_ANSWER};

#[derive(Serialize, Deserialize)]
struct PersistedJackAnswer {
    #[serde(with = "bytes32")]
    seed: Zeroizing<[u8; 32]>,
}

mod bytes32 {
    use serde::{de::Error, Deserializer, Serializer};
    use zeroize::Zeroizing;

    pub fn serialize<S: Serializer>(
        value: &Zeroizing<[u8; 32]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serde_bytes::serialize(&value[..], serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Zeroizing<[u8; 32]>, D::Error> {
        let bytes: Zeroizing<Vec<u8>> =
            super::super::serde_zeroizing_bytes::deserialize(deserializer)?;
        if bytes.len() != 32 {
            return Err(D::Error::custom(
                "jack answer seed must be exactly 32 bytes",
            ));
        }
        let mut seed = Zeroizing::new([0u8; 32]);
        seed.copy_from_slice(&bytes);
        Ok(seed)
    }
}

fn encode_secret(value: &PersistedJackAnswer) -> Result<Zeroizing<Vec<u8>>, MetaError> {
    encode(KEY_JACK_ANSWER, value).map(Zeroizing::new)
}

pub(crate) fn answer_key(
    store: &ServerMetaStore,
) -> Result<shamir_connect::common::crypto::Ed25519Keypair, MetaError> {
    let seed = answer_seed(store)?;
    Ok(shamir_connect::common::crypto::Ed25519Keypair::from_seed(
        &seed,
    ))
}

/// The seed of the answer key, made durable first when there is none.
pub(crate) fn answer_seed(store: &ServerMetaStore) -> Result<Zeroizing<[u8; 32]>, MetaError> {
    let _guard = store.write_lock.lock();
    if let Some(persisted) = store.get::<PersistedJackAnswer>(KEY_JACK_ANSWER)? {
        // A prior write can be visible after its fsync failed. Retry durability
        // before exposing the key to any caller.
        store.persist()?;
        return Ok(persisted.seed);
    }
    let persisted = PersistedJackAnswer {
        seed: fresh_seed()?,
    };
    let bytes = encode_secret(&persisted)?;
    store
        .meta
        .insert(KEY_JACK_ANSWER.as_bytes(), bytes.as_slice())?;
    store.persist()?;
    Ok(persisted.seed)
}

#[cfg(test)]
pub(crate) fn has_seed(store: &ServerMetaStore) -> Result<bool, MetaError> {
    Ok(store.meta.get(KEY_JACK_ANSWER.as_bytes())?.is_some())
}

pub(crate) fn rotate_for_replace(
    store: &ServerMetaStore,
    batch: &mut fjall::OwnedWriteBatch,
) -> Result<Option<[u8; 32]>, MetaError> {
    if store.get::<PersistedJackAnswer>(KEY_JACK_ANSWER)?.is_none() {
        return Ok(None);
    }
    let next = PersistedJackAnswer {
        seed: fresh_seed()?,
    };
    let public_key =
        shamir_connect::common::crypto::Ed25519Keypair::from_seed(&next.seed).public_bytes();
    let bytes = encode_secret(&next)?;
    batch.insert(&store.meta, KEY_JACK_ANSWER.as_bytes(), bytes.as_slice());
    Ok(Some(public_key))
}

pub(crate) fn validate_for_replace(store: &ServerMetaStore) -> Result<(), MetaError> {
    let _ = store.get::<PersistedJackAnswer>(KEY_JACK_ANSWER)?;
    Ok(())
}
