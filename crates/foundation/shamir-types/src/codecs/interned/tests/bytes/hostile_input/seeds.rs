//! Valid seeds — every one produced by the crate's own encoder
//! (`inner_to_msgpack`), no hand-typed byte literals anywhere.

use crate::codecs::interned::inner_to_msgpack;
use crate::core::interner::{Interner, InternerKey};
use crate::types::common::{new_map, new_set};
use crate::types::value::InnerValue;
use num_bigint::BigInt;
use rust_decimal::Decimal;

/// One encoder-produced seed plus its value.
pub struct Seed {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    pub value: InnerValue,
}

/// The interner used to build the seeds (its keys resolve through
/// `msgpack_to_inner`'s de-interning encoder).
pub struct Corpus {
    pub interner: Interner,
    pub seeds: Vec<Seed>,
}

fn key(interner: &Interner, name: &str) -> InternerKey {
    interner.touch_ind(name).unwrap().into_key()
}

fn map(entries: Vec<(InternerKey, InnerValue)>) -> InnerValue {
    let mut m = new_map();
    for (k, v) in entries {
        m.insert(k, v);
    }
    InnerValue::Map(m)
}

/// Builds the seed corpus with a fresh interner.
pub fn corpus() -> Corpus {
    let interner = Interner::new();
    let k = |n: &str| key(&interner, n);
    let enc = |name: &'static str, v: InnerValue| Seed {
        name,
        bytes: inner_to_msgpack(&interner, &v).unwrap(),
        value: v,
    };
    let seeds = vec![
        enc(
            "scalar_row",
            map(vec![
                (k("id"), InnerValue::Int(42)),
                (k("name"), InnerValue::Str("alice".into())),
                (k("active"), InnerValue::Bool(true)),
                (k("score"), InnerValue::F64(1.5)),
                (k("blob"), InnerValue::Bin(vec![1, 2, 3])),
                (k("note"), InnerValue::Null),
            ]),
        ),
        enc(
            "nested",
            map(vec![
                (
                    k("meta"),
                    map(vec![
                        (k("a"), InnerValue::Int(1)),
                        (k("b"), map(vec![(k("c"), InnerValue::Str("deep".into()))])),
                    ]),
                ),
                (
                    k("tags"),
                    InnerValue::List(vec![
                        InnerValue::Str("x".into()),
                        InnerValue::Str("y".into()),
                    ]),
                ),
                (
                    k("nums"),
                    InnerValue::List(vec![
                        InnerValue::Int(1),
                        InnerValue::Int(2),
                        InnerValue::Int(3),
                    ]),
                ),
            ]),
        ),
        enc(
            "wide_map",
            map((0..8)
                .map(|i| (k(&format!("f{i}")), InnerValue::Int(i as i64)))
                .collect()),
        ),
        enc(
            "bins",
            map(vec![
                (k("b1"), InnerValue::Bin(vec![0xaa])),
                (k("b15"), InnerValue::Bin(vec![7; 15])),
                (k("b32"), InnerValue::Bin(vec![9; 32])),
            ]),
        ),
        enc(
            "mixed_scalars",
            map(vec![
                (k("neg"), InnerValue::Int(-5)),
                (k("dec"), InnerValue::Dec(Decimal::from(7))),
                (k("big"), InnerValue::Big(BigInt::from(u64::MAX))),
                (
                    k("set"),
                    InnerValue::Set(new_set_from(vec![
                        InnerValue::Str("s".into()),
                        InnerValue::Int(9),
                    ])),
                ),
            ]),
        ),
    ];
    Corpus { interner, seeds }
}

fn new_set_from(items: Vec<InnerValue>) -> crate::types::common::TSet<InnerValue> {
    let mut s = new_set();
    for v in items {
        s.insert(v);
    }
    s
}

// ---------------------------------------------------------------------------
// Storage-form corpus (interner-id keys as msgpack `bin`)
// ---------------------------------------------------------------------------

/// One storage-form seed: interner-id record bytes plus the key ids present.
pub struct StorageSeed {
    pub name: &'static str,
    pub bytes: Vec<u8>,
    /// The interned ids encoded as keys, in entry order.
    pub ids: Vec<u64>,
    /// Whether every id is expected to resolve in the corpus interner and be
    /// unique (i.e. `validate_keys_resolve_interner` must accept the record).
    pub valid: bool,
}

/// The interner plus storage-form seeds built over it.
pub struct StorageCorpus {
    pub interner: Interner,
    pub seeds: Vec<StorageSeed>,
}

/// Map header via `rmp::encode` (crate's own encoder stack).
fn map_header(out: &mut Vec<u8>, len: usize) {
    use rmp::encode::write_map_len;
    write_map_len(out, len as u32).unwrap();
}

/// One storage entry: `bin`-marker key holding the id bytes exactly as
/// `InternerKey::as_bytes_buf` serialises them, then the value encoded by the
/// public encoder (a scalar encodes as a plain msgpack value).
fn storage_entry(out: &mut Vec<u8>, interner: &Interner, key: &InternerKey, value: &InnerValue) {
    use rmp::encode::write_bin;
    let (buf, len) = key.as_bytes_buf();
    write_bin(out, &buf[..len]).unwrap();
    out.extend_from_slice(&inner_to_msgpack(interner, value).unwrap());
}

/// Entry key bytes for an arbitrary (possibly uninterned) id.
fn raw_id_entry(out: &mut Vec<u8>, interner: &Interner, id: u64, value: &InnerValue) {
    storage_entry(out, interner, &interner.make_key(id), value);
}

fn string_key_seed(name: &'static str, interner: &Interner, key_name: &str) -> StorageSeed {
    // Same record shape but with a STRING key: not storage form. Built via
    // `rmp::encode::write_str` + the public value encoder.
    use rmp::encode::write_str;
    let mut out = Vec::new();
    map_header(&mut out, 1);
    write_str(&mut out, key_name).unwrap();
    out.extend_from_slice(&inner_to_msgpack(interner, &InnerValue::Int(1)).unwrap());
    StorageSeed {
        name,
        bytes: out,
        ids: Vec::new(),
        valid: false,
    }
}

/// Builds the storage-form seed corpus with a fresh interner.
///
/// Ids 1.. are interned names; the uninterned / boundary ids (0, u32::MAX,
/// u64::MAX, a dead id) deliberately do NOT resolve in the interner.
pub fn storage_corpus() -> StorageCorpus {
    let interner = Interner::new();
    let k = |n: &str| key(&interner, n);
    let seed =
        |name: &'static str, entries: &[(InternerKey, InnerValue)], valid: bool| -> StorageSeed {
            let mut out = Vec::new();
            map_header(&mut out, entries.len());
            for (k, v) in entries {
                storage_entry(&mut out, &interner, k, v);
            }
            StorageSeed {
                name,
                ids: entries.iter().map(|(k, _)| k.id()).collect(),
                bytes: out,
                valid,
            }
        };
    let seeds = vec![
        seed(
            "storage_valid_row",
            &[
                (k("id"), InnerValue::Int(42)),
                (k("name"), InnerValue::Str("alice".into())),
            ],
            true,
        ),
        // Duplicate map key: the same id twice in one map.
        seed(
            "storage_duplicate_key",
            &[
                (k("dup"), InnerValue::Int(1)),
                (k("dup"), InnerValue::Int(2)),
            ],
            false,
        ),
        // Uninterned key id (4-byte width) that no interner entry backs.
        {
            let mut out = Vec::new();
            map_header(&mut out, 1);
            raw_id_entry(&mut out, &interner, 0xdead_beef, &InnerValue::Int(1));
            StorageSeed {
                name: "storage_uninterned_key_id",
                bytes: out,
                ids: vec![0xdead_beef],
                valid: false,
            }
        },
        // Key id zero (1-byte width).
        {
            let mut out = Vec::new();
            map_header(&mut out, 1);
            raw_id_entry(&mut out, &interner, 0, &InnerValue::Int(1));
            StorageSeed {
                name: "storage_key_id_zero",
                bytes: out,
                ids: vec![0],
                valid: false,
            }
        },
        // Key id u32::MAX (4-byte width boundary).
        {
            let mut out = Vec::new();
            map_header(&mut out, 1);
            raw_id_entry(&mut out, &interner, u32::MAX as u64, &InnerValue::Int(1));
            StorageSeed {
                name: "storage_key_id_u32max",
                bytes: out,
                ids: vec![u32::MAX as u64],
                valid: false,
            }
        },
        // Key id u64::MAX (8-byte width boundary).
        {
            let mut out = Vec::new();
            map_header(&mut out, 1);
            raw_id_entry(&mut out, &interner, u64::MAX, &InnerValue::Int(1));
            StorageSeed {
                name: "storage_key_id_u64max",
                bytes: out,
                ids: vec![u64::MAX],
                valid: false,
            }
        },
        // Not storage form: string key where a bin key is required.
        string_key_seed("storage_string_key_not_bin", &interner, "id"),
    ];
    StorageCorpus { interner, seeds }
}
