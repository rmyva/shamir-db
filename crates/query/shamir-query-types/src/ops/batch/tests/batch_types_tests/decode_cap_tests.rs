//! RV-COLLECTIONS-DA7D2CD3 — decode-time caps on client-keyed alias
//! collections in `BatchRequest` (`queries`, `interner_epochs`,
//! `return_only`, nested `SubBatchOp.batch`). 1000 entries decode; the 1001st
//! entry is rejected as a serde error (wire code `invalid_request`).

use serde::ser::SerializeMap;
use serde::Serialize;

use shamir_collections::TMap;

use crate::batch::{
    BatchLimits, BatchOp, BatchRequest, IndexVisibility, IsolationLevel, QueryEntry,
    RequestDurability, ResultEncoding, SubBatchOp, VisibilityWait,
};
use crate::read::OpSlot;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::preflight::numeric_caps::NumericPreflightError;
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

/// Full `BatchRequest` literal with the given `queries` map.
fn batch_with(queries: TMap<OpSlot, QueryEntry>) -> BatchRequest {
    BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None::<IsolationLevel>,
        durability: None::<RequestDurability>,
        index_visibility: None::<IndexVisibility>,
        visibility_wait: None::<VisibilityWait>,
        queries,
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: shamir_collections::new_map(),
        result_encoding: ResultEncoding::default(),
    }
}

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

struct NumericBatch<'a, Q> {
    id: u64,
    queries: &'a Q,
}

impl<Q: Serialize> Serialize for NumericBatch<'_, Q> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, self.queries)?;
        map.end()
    }
}
fn numeric_batch_bytes(id: u64, queries: &TMap<OpSlot, QueryEntry>) -> Vec<u8> {
    wire_encode(&RequestEnvelope(&NumericBatch { id, queries }))
        .expect("numeric batch request fixture must encode")
}
fn decode(bytes: &[u8]) -> Result<BatchRequest, String> {
    match wire_decode::<crate::wire::DbRequest>(bytes).map_err(|e| e.to_string())? {
        crate::wire::DbRequest::Execute { batch, .. } => Ok(batch),
        _ => Err("expected Execute request".to_string()),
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
    crate::wire::preflight::decode_db_request(&good)
        .expect("nested at-cap aliases must pass numeric request preflight");
    let bytes = wire(BatchLimits::CEILING.max_queries + 1);
    let error = crate::wire::preflight::decode_db_request(&bytes)
        .expect_err("nested 1001 aliases must fail numeric request preflight");
    assert!(
        matches!(
            error,
            crate::wire::preflight::RequestDecodeError::NumericCaps(
                NumericPreflightError::AliasCapExceeded(_)
            )
        ),
        "unexpected nested over-cap refusal: {error:?}"
    );
    let truncated = &bytes[..bytes.len() - 1];
    let error = crate::wire::preflight::decode_db_request(truncated)
        .expect_err("truncated nested request must fail numeric request preflight");
    assert!(
        matches!(
            error,
            crate::wire::preflight::RequestDecodeError::NumericDepth(
                crate::wire::preflight::raw_cursor::RawCursorError::Truncated
            )
        ),
        "raw request walk must report truncated before alias caps: {error:?}"
    );
}

#[test]
fn rv_collections_da7d2cd3_stream_preflight_valid_batch_controls() {
    let mut batch = batch_with(queries_map(1));
    batch.interner_epochs = (0..BatchLimits::CEILING.max_queries)
        .map(|i| (format!("r{i}"), i as u64))
        .collect();
    batch.return_only = Some(
        (0..BatchLimits::CEILING.max_queries)
            .map(|i| OpSlot(i as u64))
            .collect(),
    );
    let bytes = wire_encode(&crate::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x".to_owned(),
        batch,
    })
    .unwrap();
    assert!(crate::wire::preflight::decode_db_request(&bytes).is_ok());
    let mut null_batch = batch_with(queries_map(1));
    null_batch.return_only = None;
    let bytes = wire_encode(&crate::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x".to_owned(),
        batch: null_batch,
    })
    .unwrap();
    assert!(crate::wire::preflight::decode_db_request(&bytes).is_ok());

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
    assert!(crate::wire::preflight::decode_db_request(&nil).is_ok());
}

#[test]
fn rv_collections_da7d2cd3_stream_preflight_does_not_cap_arbitrary_record_maps() {
    // Opaque record BIN payloads are not interpreted as alias collections.
    fn storage_record_with_fields() -> Vec<u8> {
        let mut record = vec![0xde, 0x03, 0xe9]; // map16, 1001 fields
        for field in 1u16..=1001 {
            record.push(0xc4); // BIN key
            if field <= u8::MAX as u16 {
                record.extend_from_slice(&[0x01, field as u8]);
            } else {
                record.extend_from_slice(&[0x02, field as u8, (field >> 8) as u8]);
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
    let batch = batch_with(queries);
    let bytes = wire_encode(&crate::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x".to_owned(),
        batch,
    })
    .unwrap();
    assert!(crate::wire::preflight::decode_db_request(&bytes).is_ok());
}

#[test]
fn rv_collections_da7d2cd3_queries_at_cap_decode() {
    let bytes = numeric_batch_bytes(0, &queries_map(BatchLimits::CEILING.max_queries));
    let req = decode(&bytes).expect("1000 entries must decode");
    assert_eq!(req.queries.len(), BatchLimits::CEILING.max_queries);
}

#[test]
fn rv_collections_da7d2cd3_queries_over_cap_rejected() {
    let bytes = wire_encode(&RequestEnvelope(&batch_with(queries_map(
        BatchLimits::CEILING.max_queries + 1,
    ))))
    .expect("numeric request fixture must encode");
    let err = decode(&bytes).expect_err("1001 entries must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
    let preflight = crate::wire::preflight::decode_db_request(&bytes)
        .expect_err("numeric 1001-query request must be preflight-refused");
    assert!(
        matches!(
            preflight,
            crate::wire::preflight::RequestDecodeError::NumericCaps(
                NumericPreflightError::AliasCapExceeded(_)
            )
        ),
        "unexpected numeric preflight refusal: {preflight:?}"
    );
}

#[test]
fn rv_collections_da7d2cd3_interner_epochs_over_cap_rejected() {
    let mut batch = batch_with(queries_map(1));
    batch.interner_epochs = (0..BatchLimits::CEILING.max_queries + 1)
        .map(|i| (format!("r{i}"), i as u64))
        .collect();
    let bytes = wire_encode(&crate::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x".to_owned(),
        batch,
    })
    .unwrap();
    let err = decode(&bytes).expect_err("1001 epochs must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
    let preflight = crate::wire::preflight::decode_db_request(&bytes)
        .expect_err("numeric 1001-epoch request must be preflight-refused");
    assert!(
        matches!(
            preflight,
            crate::wire::preflight::RequestDecodeError::NumericCaps(
                NumericPreflightError::AliasCapExceeded(_)
            )
        ),
        "unexpected numeric preflight refusal: {preflight:?}"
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
    let bytes = wire_encode(&crate::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x".to_owned(),
        batch,
    })
    .unwrap();
    let err = decode(&bytes).expect_err("1001 return_only entries must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
    let preflight = crate::wire::preflight::decode_db_request(&bytes)
        .expect_err("numeric 1001-return_only request must be preflight-refused");
    assert!(
        matches!(
            preflight,
            crate::wire::preflight::RequestDecodeError::NumericCaps(
                NumericPreflightError::AliasCapExceeded(_)
            )
        ),
        "unexpected numeric preflight refusal: {preflight:?}"
    );
}

#[test]
fn rv_collections_da7d2cd3_return_only_null_decodes_to_none() {
    let mut batch = batch_with(queries_map(1));
    batch.return_only = None;
    let bytes = wire_encode(&crate::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x".to_owned(),
        batch,
    })
    .unwrap();
    let req = decode(&bytes).expect("null return_only must decode");
    assert_eq!(req.return_only, None);
}

/// A wire map with `n` entries ALL sharing the same slot key. A `TMap`
/// cannot hold duplicate keys, so this emits them at the serializer level
/// (`collect_map` writes one entry per pair, duplicates included).
struct DupQueries(usize);

impl Serialize for DupQueries {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map((0..self.0).map(|_| (OpSlot(1), entry())))
    }
}

/// Numeric wire map `{0: id, 7: <duplicate queries>}` in the exact
/// `BatchRequest` member layout.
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
    // 1001 raw duplicate entries must be rejected before key collapse.
    let bytes = wire_encode(&DupKeyRequest(&DupKeyBatchWire {
        id: 0,
        queries: DupQueries(BatchLimits::CEILING.max_queries + 1),
    }))
    .unwrap();
    let preflight = crate::wire::preflight::decode_db_request(&bytes)
        .expect_err("numeric duplicate-key request must be cap-refused before typed decode");
    assert!(
        matches!(
            preflight,
            crate::wire::preflight::RequestDecodeError::NumericCaps(
                NumericPreflightError::AliasCapExceeded(_)
            )
        ),
        "unexpected duplicate-key preflight refusal: {preflight:?}"
    );
    let err = decode(&bytes).expect_err("1001 duplicate-key entries must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
}

#[test]
fn rv_collections_da7d2cd3_nested_batch_capped_before_typed_decode() {
    struct InvalidEntries(usize);
    impl Serialize for InvalidEntries {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(self.0))?;
            for i in 0..self.0 {
                // Each item is map-shaped so the structural Op walk reaches
                // entry 1001; typed QueryEntry decoding rejects this shape.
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
    let preflight = crate::wire::preflight::decode_db_request(&bytes)
        .expect_err("nested over-cap aliases must fail numeric request preflight");
    assert!(
        matches!(
            preflight,
            crate::wire::preflight::RequestDecodeError::NumericCaps(
                NumericPreflightError::AliasCapExceeded(_)
            )
        ),
        "unexpected nested numeric preflight refusal: {preflight:?}"
    );
    let err = crate::wire::codec::wire_decode::<crate::wire::DbRequest>(&bytes)
        .err()
        .map(|error| error.to_string())
        .expect("nested over-cap request must fail before typed entry decoding");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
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
    let bytes = wire_encode(&crate::wire::DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x".to_owned(),
        batch: batch_with(outer),
    })
    .expect("numeric request fixture must encode");
    let err = decode(&bytes).expect_err("nested over-cap sub-batch must be rejected");
    assert!(err.contains("decode cap"), "unexpected error: {err}");
}
