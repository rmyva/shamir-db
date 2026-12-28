//! RV-COLLECTIONS-DA7D2CD3 — decode-time caps on client-keyed alias
//! collections in `BatchRequest` (`queries`, `interner_epochs`,
//! `return_only`, nested `SubBatchOp.batch`). 1000 entries decode; the 1001st
//! entry is refused by `wire::preflight::decode_db_request` with
//! `RequestDecodeError::NumericCaps(AliasCapExceeded(collection))`.
//!
//! The typed `wire_decode` strict decoder is NOT a network boundary for
//! `queries` caps (its visitor does not enforce them) and duplicate keys can
//! collapse, so every cap assertion here runs against the numeric preflight;
//! typed-decode assertions only cover documented at-cap/null/collapse
//! behavior.

use serde::ser::SerializeMap;
use serde::Serialize;

use shamir_collections::TMap;

use crate::batch::{
    BatchLimits, BatchOp, BatchRequest, IndexVisibility, IsolationLevel, QueryEntry,
    RequestDurability, SubBatchOp, VisibilityWait,
};
use crate::read::OpSlot;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::preflight::decode_db_request;
use crate::wire::preflight::numeric_caps::{AliasCollection, NumericPreflightError};
use crate::wire::preflight::request_decode::RequestDecodeError;
use crate::wire::CURRENT_QUERY_LANG_VERSION;
use crate::write::InsertOp;
use crate::TableRef;

/// Entry payload for the cap fixtures. The preflight walk only descends into
/// `batch`/`for_each` ops, so a typed cancel op keeps the fixture free of
/// read-side payload types while counting identically.
fn entry() -> QueryEntry {
    QueryEntry {
        op: BatchOp::CancelTx(0),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn queries_map(n: usize) -> TMap<OpSlot, QueryEntry> {
    (0..n).map(|i| (OpSlot(i as u64), entry())).collect()
}

/// Full `BatchRequest` literal with the given `queries` map. `name` is local
/// metadata with `skip_serializing` and is never part of the wire bytes.
fn batch_with(queries: TMap<OpSlot, QueryEntry>) -> BatchRequest {
    BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None::<IsolationLevel>)
        .with_durability(None::<RequestDurability>)
        .with_index_visibility(None::<IndexVisibility>)
        .with_visibility_wait(None::<VisibilityWait>)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(shamir_collections::new_map())
        .with_scopes(Vec::new())
}

/// Serialize a full numeric request: the real `DbRequest::Execute` envelope
/// the client sends, under the indexed-keys numeric wire codec.
fn execute_wire(batch: BatchRequest) -> Vec<u8> {
    wire_encode(&crate::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x".to_owned(),
        batch,
    })
    .expect("numeric DbRequest::Execute fixture must encode")
}

/// Decode through the numeric request preflight and require the EXACT
/// cap refusal for `collection`.
fn assert_preflight_cap(bytes: &[u8], collection: AliasCollection, case: &str) {
    // `decode_db_request` returns `Result<_, RequestDecodeError>`; require the
    // `Err` and pin the exact alias-cap variant for `collection`.
    let error =
        decode_db_request(bytes).expect_err(&format!("{case}: expected numeric preflight refusal"));
    assert!(
        matches!(
            error,
            RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(actual))
                if actual == collection
        ),
        "{case}: expected NumericCaps(AliasCapExceeded({collection:?})), got: {error:?}"
    );
}

/// Typed strict decode of a full request, keeping only the `Execute` batch.
/// Typed decoding is a local convenience only — the cap guarantee is the
/// preflight's.
fn decode_batch(bytes: &[u8]) -> Result<BatchRequest, String> {
    match wire_decode::<crate::wire::DbRequest>(bytes).map_err(|e| e.to_string())? {
        crate::wire::DbRequest::Execute { batch, .. } => Ok(batch),
        _ => Err("expected Execute request".to_string()),
    }
}

/// Numeric `DbRequest` envelope for hand-written `BatchRequest` member maps:
/// `{2: {0: query_version, 1: db, 2: batch}}`. Never emits `BatchRequest.name`
/// (wire id 1): the manual maps below carry only real schema fields.
#[derive(Serialize)]
struct ExecuteFields<'a, B> {
    query_version: u32,
    db: &'static str,
    batch: &'a B,
}

struct RequestEnvelope<'a, B>(&'a B);

impl<B: Serialize> Serialize for RequestEnvelope<'_, B> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields = ExecuteFields {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "x",
            batch: self.0,
        };
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&2u64, &fields)?;
        map.end()
    }
}

#[test]
fn rv_collections_da7d2cd3_stream_preflight_counts_nested_duplicate_aliases() {
    struct DuplicateRequest(usize);

    impl Serialize for DuplicateRequest {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            struct InnerBatch(usize);
            impl Serialize for InnerBatch {
                fn serialize<S: serde::Serializer>(
                    &self,
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    let mut map = serializer.serialize_map(Some(2))?;
                    map.serialize_entry(&0u64, &0u64)?;
                    map.serialize_entry(&7u64, &DupQueries(self.0))?;
                    map.end()
                }
            }
            struct SubBatch(usize);
            impl Serialize for SubBatch {
                fn serialize<S: serde::Serializer>(
                    &self,
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    let mut map = serializer.serialize_map(Some(2))?;
                    map.serialize_entry(&0u64, &InnerBatch(self.0))?;
                    map.serialize_entry(&1u64, &shamir_collections::new_map::<String, u64>())?;
                    map.end()
                }
            }
            struct Query(usize);
            impl Serialize for Query {
                fn serialize<S: serde::Serializer>(
                    &self,
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    let mut map = serializer.serialize_map(Some(5))?;
                    map.serialize_entry(&0u64, &BatchVariant(self.0))?;
                    map.serialize_entry(&1u64, &true)?;
                    map.serialize_entry(&2u64, &Vec::<OpSlot>::new())?;
                    map.serialize_entry(&3u64, &Option::<QueryEntry>::None)?;
                    map.serialize_entry(&4u64, &false)?;
                    map.end()
                }
            }
            struct BatchVariant(usize);
            impl Serialize for BatchVariant {
                fn serialize<S: serde::Serializer>(
                    &self,
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    let mut map = serializer.serialize_map(Some(1))?;
                    map.serialize_entry(&66u64, &SubBatch(self.0))?;
                    map.end()
                }
            }
            struct Queries(usize);
            impl Serialize for Queries {
                fn serialize<S: serde::Serializer>(
                    &self,
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    let mut map = serializer.serialize_map(Some(1))?;
                    map.serialize_entry(&OpSlot(1), &Query(self.0))?;
                    map.end()
                }
            }
            struct OuterBatch(usize);
            impl Serialize for OuterBatch {
                fn serialize<S: serde::Serializer>(
                    &self,
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    let mut map = serializer.serialize_map(Some(2))?;
                    map.serialize_entry(&0u64, &0u64)?;
                    map.serialize_entry(&7u64, &Queries(self.0))?;
                    map.end()
                }
            }
            let mut fields = serializer.serialize_map(Some(1))?;
            #[derive(Serialize)]
            struct ExecuteFields<B> {
                query_version: u32,
                db: &'static str,
                batch: B,
            }
            fields.serialize_entry(
                &2u64,
                &ExecuteFields {
                    query_version: CURRENT_QUERY_LANG_VERSION,
                    db: "x",
                    batch: OuterBatch(self.0),
                },
            )?;
            fields.end()
        }
    }
    fn wire(count: usize) -> Vec<u8> {
        wire_encode(&DuplicateRequest(count)).expect("numeric duplicate request must encode")
    }
    let good = wire(BatchLimits::CEILING.max_queries);
    // The raw preflight counts occurrences (duplicates included), so the
    // at-cap duplicate frame passes the walk — but OpSlot uniqueness is
    // normative (field-id-wire.md §A), so the strict typed decode behind the
    // preflight refuses the duplicates by name instead of collapsing them.
    let duplicate =
        decode_db_request(&good).expect_err("at-cap duplicate operation slots must not decode");
    assert!(
        duplicate.to_string().contains("duplicate operation slot"),
        "the typed refusal must name the duplicate operation slot: {duplicate:?}"
    );
    let bytes = wire(BatchLimits::CEILING.max_queries + 1);
    assert_preflight_cap(
        &bytes,
        AliasCollection::Queries,
        "nested 1001 aliases must fail numeric request preflight",
    );
    let truncated = &bytes[..bytes.len() - 1];
    let error = decode_db_request(truncated)
        .expect_err("truncated nested request must fail numeric request preflight");
    assert!(
        matches!(
            error,
            RequestDecodeError::NumericDepth(
                crate::wire::preflight::raw_cursor::RawCursorError::Truncated
            )
        ),
        "raw request walk must report truncated before alias caps: {error:?}"
    );
}

#[test]
fn rv_collections_da7d2cd3_stream_preflight_valid_batch_controls() {
    // `interner_epochs` (member 11) is a retired tombstone (design FK1 §B)
    // and is never emitted by the numeric encoder, so the at-cap positive
    // controls cover only the live collections: queries + return_only.
    let mut batch = batch_with(queries_map(1));
    batch.return_only = Some(
        (0..BatchLimits::CEILING.max_queries)
            .map(|i| OpSlot(i as u64))
            .collect(),
    );
    let bytes = execute_wire(batch);
    decode_db_request(&bytes).expect("at-cap queries/return_only must pass numeric preflight");

    let mut null_batch = batch_with(queries_map(1));
    null_batch.return_only = None;
    let bytes = execute_wire(null_batch);
    decode_db_request(&bytes).expect("omitted return_only must pass numeric preflight");

    let queries = queries_map(1);
    struct ExplicitNilBatch<'a> {
        queries: &'a TMap<OpSlot, QueryEntry>,
    }
    impl Serialize for ExplicitNilBatch<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(3))?;
            map.serialize_entry(&0u64, &0u64)?;
            map.serialize_entry(&7u64, self.queries)?;
            map.serialize_entry(&9u64, &Option::<Vec<OpSlot>>::None)?;
            map.end()
        }
    }
    let nil = wire_encode(&RequestEnvelope(&ExplicitNilBatch { queries: &queries }))
        .expect("numeric request with explicit nil member 9 must encode");
    decode_db_request(&nil).expect("explicit nil return_only must pass numeric preflight");
}

#[test]
fn rv_collections_da7d2cd3_stream_preflight_does_not_cap_arbitrary_record_maps() {
    // Opaque record BIN payloads are not interpreted as alias collections.
    // Storage keys follow the canonical raw-cursor rule: BIN little-endian
    // field ids at their shortest width (1 byte for 1..=255, 2 bytes for
    // 256..=65535), each id unique within its map.
    fn storage_record_with_fields() -> Vec<u8> {
        let mut record = vec![0xde, 0x03, 0xe9]; // map16, 1001 fields
        for field in 1u16..=1001 {
            if field <= u8::MAX as u16 {
                record.extend_from_slice(&[0xc4, 0x01, field as u8]);
            } else {
                record.extend_from_slice(&[0xc4, 0x02, field as u8, (field >> 8) as u8]);
            }
            rmp::encode::write_uint(&mut record, field as u64).unwrap();
        }
        record
    }

    let record = storage_record_with_fields();
    let insert = InsertOp {
        insert_into: TableRef::new("t"),
        records_idmsgpack: vec![serde_bytes::ByteBuf::from(record.clone())],
        select: None,
        on_conflict: None,
    };
    let insert_bytes = wire_encode(&insert).expect("numeric InsertOp must encode");
    let decoded: InsertOp = wire_decode(&insert_bytes).expect("1001-field row must decode");
    assert_eq!(decoded.records_idmsgpack.len(), 1);
    assert_eq!(decoded.records_idmsgpack[0].as_ref(), record.as_slice());

    let mut queries = shamir_collections::new_map();
    queries.insert(
        OpSlot(1),
        QueryEntry {
            op: BatchOp::Insert(insert),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let bytes = execute_wire(batch_with(queries));
    decode_db_request(&bytes)
        .expect("a 1001-field storage record map is opaque data, not an alias collection");
}

#[test]
fn rv_collections_da7d2cd3_queries_at_cap_decode() {
    let bytes = execute_wire(batch_with(queries_map(BatchLimits::CEILING.max_queries)));
    decode_db_request(&bytes).expect("1000 entries must pass numeric request preflight");
    let req = decode_batch(&bytes).expect("1000 entries must decode");
    assert_eq!(req.queries.len(), BatchLimits::CEILING.max_queries);
}

#[test]
fn rv_collections_da7d2cd3_queries_over_cap_rejected() {
    let bytes = execute_wire(batch_with(queries_map(
        BatchLimits::CEILING.max_queries + 1,
    )));
    assert_preflight_cap(&bytes, AliasCollection::Queries, "1001 queries");
}

/// `interner_epochs` (member 11) is a retired tombstone (design FK1 §B):
/// the numeric encoder never emits it, so it can never produce an
/// alias-cap refusal. A raw wire occurrence is refused OUTRIGHT by the
/// raw numeric preflight (`numeric_caps.rs` `FieldAction::Retired` ->
/// `NumericPreflightError::Malformed`) before any typed decode and with
/// no diagnostic echo — this is now a refusal test.
#[test]
fn rv_collections_da7d2cd3_interner_epochs_over_cap_rejected() {
    struct RetiredEpochsBatchWire;
    /// The nested member-11 payload as a first-class `Serialize` value
    /// (a `SerializeMap` handle is not itself `Serialize`).
    struct Epochs<'a>(&'a [(&'static str, u64)]);
    impl Serialize for Epochs<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_map(self.0.iter().copied())
        }
    }
    impl Serialize for RetiredEpochsBatchWire {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(2))?;
            map.serialize_entry(&0u64, &0u64)?;
            map.serialize_entry(&11u64, &Epochs(&[("r0", 0u64)]))?;
            map.end()
        }
    }
    let bytes = wire_encode(&RequestEnvelope(&RetiredEpochsBatchWire))
        .expect("numeric request fixture with the tombstone member must encode");
    let error = decode_db_request(&bytes)
        .expect_err("the retired interner_epochs tombstone member must be refused");
    assert!(
        matches!(
            error,
            RequestDecodeError::NumericCaps(NumericPreflightError::Malformed)
        ),
        "the member-11 tombstone must be refused by the raw preflight as Malformed, \
         got: {error:?}"
    );
}

#[test]
fn rv_collections_da7d2cd3_return_only_over_cap_rejected() {
    let mut batch = batch_with(queries_map(1));
    batch.return_only = Some(
        (0..BatchLimits::CEILING.max_queries + 1)
            .map(|i| OpSlot(i as u64))
            .collect(),
    );
    let bytes = execute_wire(batch);
    assert_preflight_cap(&bytes, AliasCollection::ReturnOnly, "1001 return_only");
}

#[test]
fn rv_collections_da7d2cd3_return_only_null_decodes_to_none() {
    // Typed `BatchRequest.return_only = None` is `skip_serializing_if`-elided,
    // so omission is NOT a null. Encode field 9 as an explicit MessagePack nil
    // through a hand-written numeric member map.
    let queries = queries_map(1);
    struct ExplicitNilBatch<'a> {
        queries: &'a TMap<OpSlot, QueryEntry>,
    }
    impl Serialize for ExplicitNilBatch<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(3))?;
            map.serialize_entry(&0u64, &0u64)?;
            map.serialize_entry(&7u64, self.queries)?;
            map.serialize_entry(&9u64, &Option::<Vec<OpSlot>>::None)?;
            map.end()
        }
    }
    let bytes = wire_encode(&RequestEnvelope(&ExplicitNilBatch { queries: &queries }))
        .expect("numeric request with explicit nil member 9 must encode");
    decode_db_request(&bytes).expect("explicit nil return_only must pass numeric preflight");
    let req = decode_batch(&bytes).expect("null return_only must decode");
    assert_eq!(req.return_only, None);
}

/// A wire map with `n` entries ALL sharing the same slot key. A `TMap`
/// cannot hold duplicate keys, so this emits them at the serializer level
/// (`collect_map` writes one entry per pair, duplicates included) and the
/// raw preflight counts every occurrence.
struct DupQueries(usize);

impl Serialize for DupQueries {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map((0..self.0).map(|_| (OpSlot(1), entry())))
    }
}

/// Numeric wire map `{0: id, 7: <duplicate queries>}` in the exact
/// `BatchRequest` member layout (`name` id 1 is never emitted).
struct DupKeyBatchWire {
    id: u64,
    queries: DupQueries,
}

impl Serialize for DupKeyBatchWire {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, &self.queries)?;
        map.end()
    }
}

struct DupKeyRequest<'a>(&'a DupKeyBatchWire);

impl Serialize for DupKeyRequest<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields = ExecuteFields {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "x",
            batch: self.0,
        };
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&2u64, &fields)?;
        map.end()
    }
}
#[test]
fn rv_collections_da7d2cd3_duplicate_keys_over_cap_rejected() {
    // 1001 raw duplicate entries must be cap-refused by the preflight before
    // any key collapse: the raw walk counts occurrences, duplicates included.
    let bytes = wire_encode(&DupKeyRequest(&DupKeyBatchWire {
        id: 0,
        queries: DupQueries(BatchLimits::CEILING.max_queries + 1),
    }))
    .unwrap();
    assert_preflight_cap(&bytes, AliasCollection::Queries, "1001 duplicate keys");

    // Typed agreement: OpSlot uniqueness is normative (field-id-wire.md §A:
    // refuse duplicate decoded keys), so the typed strict decoder refuses the
    // duplicates too — `BatchRequest.queries` insert_strict names the
    // duplicate operation slot (batch_request.rs) — instead of collapsing
    // them. The retired last-value-wins collapse is asserted nowhere.
    let error =
        decode_batch(&bytes).expect_err("typed decode must refuse duplicate operation slots");
    assert!(
        error.to_string().contains("duplicate operation slot"),
        "the typed refusal must name the duplicate operation slot: {error:?}"
    );
}

#[test]
fn rv_collections_da7d2cd3_nested_batch_capped_before_typed_decode() {
    // Inner entries are op-less maps: the raw preflight counts the queries
    // map's keys before reading any value, so entry 1001 is cap-refused even
    // though each value could never typed-decode as a `QueryEntry`.
    struct InvalidEntries(usize);
    impl Serialize for InvalidEntries {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(self.0))?;
            for i in 0..self.0 {
                map.serialize_entry(&(i as u64), &shamir_collections::new_map::<u64, u64>())?;
            }
            map.end()
        }
    }
    struct InnerBatch(usize);
    impl Serialize for InnerBatch {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(2))?;
            map.serialize_entry(&0u64, &0u64)?;
            map.serialize_entry(&7u64, &InvalidEntries(self.0))?;
            map.end()
        }
    }
    struct SubBatch(usize);
    impl Serialize for SubBatch {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(2))?;
            map.serialize_entry(&0u64, &InnerBatch(self.0))?;
            map.serialize_entry(&1u64, &shamir_collections::new_map::<String, u64>())?;
            map.end()
        }
    }
    struct BatchVariant(usize);
    impl Serialize for BatchVariant {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(&66u64, &SubBatch(self.0))?;
            map.end()
        }
    }
    // A real `QueryEntry` numeric layout: op (Batch variant 66 with a
    // `SubBatchOp` {0: batch, 1: bind}), return_result, after, when,
    // abort_on_skip.
    struct NestedEntry(usize);
    impl Serialize for NestedEntry {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(5))?;
            map.serialize_entry(&0u64, &BatchVariant(self.0))?;
            map.serialize_entry(&1u64, &true)?;
            map.serialize_entry(&2u64, &Vec::<OpSlot>::new())?;
            map.serialize_entry(&3u64, &Option::<QueryEntry>::None)?;
            map.serialize_entry(&4u64, &false)?;
            map.end()
        }
    }
    struct OuterQueries(usize);
    impl Serialize for OuterQueries {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(&OpSlot(1), &NestedEntry(self.0))?;
            map.end()
        }
    }
    struct OuterBatch(usize);
    impl Serialize for OuterBatch {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(2))?;
            map.serialize_entry(&0u64, &0u64)?;
            map.serialize_entry(&7u64, &OuterQueries(self.0))?;
            map.end()
        }
    }
    let batch = OuterBatch(BatchLimits::CEILING.max_queries + 1);
    let bytes =
        wire_encode(&RequestEnvelope(&batch)).expect("numeric nested request fixture must encode");
    assert_preflight_cap(
        &bytes,
        AliasCollection::Queries,
        "nested over-cap aliases must fail numeric request preflight",
    );
    // The typed decoder would refuse the op-less inner entries AFTER the
    // preflight; the cap guarantee itself belongs to the preflight walk, so
    // only the refusal is asserted here, not its message.
    assert!(
        wire_decode::<crate::wire::DbRequest>(&bytes).is_err(),
        "op-less inner entries must not typed-decode"
    );
}

#[test]
fn rv_collections_da7d2cd3_nested_sub_batch_over_cap_rejected() {
    let inner = batch_with(queries_map(BatchLimits::CEILING.max_queries + 1));
    let sub = QueryEntry {
        op: BatchOp::Batch(SubBatchOp {
            batch: inner,
            bind: shamir_collections::new_map(),
        }),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    };
    let mut outer: TMap<OpSlot, QueryEntry> = shamir_collections::new_map();
    outer.insert(OpSlot(1), sub);
    let bytes = execute_wire(batch_with(outer));
    // The typed decoder enforces no nested `queries` cap (its visitor accepts
    // the over-cap sub-batch), so the refusal must come from the preflight.
    assert_preflight_cap(
        &bytes,
        AliasCollection::Queries,
        "nested over-cap sub-batch must fail numeric request preflight",
    );
}
