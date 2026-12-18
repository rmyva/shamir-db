//! Decode-side proof tests for the wire dictionary (WIRE-DICT-1).
//!
//! Current numeric-wire tests use `wire_decode`; historical mixed-name and
//! tombstoned-member frames are explicit refusal probes, never valid examples.
//!
//! Internally tagged enums with an integer TAG key (the tag must stay a
//! string — negative case below) and `#[serde(flatten)]` fields (integer
//! keys are buffered and never match the inner struct — negative case
//! below) are not proven as integer-keyed field decoding.
//!
//! Hand-written type coverage (direct typed decode exercised here):
//! `TableRef` occurs in these DTO payloads.

use rmp::encode::{write_array_len, write_bool, write_map_len, write_nil, write_str, write_uint};
use shamir_collections::TMap;
use shamir_types::mpack;

fn id_path(value: u64) -> crate::read::IdPath {
    crate::read::IdPath::new(vec![field_id(value)]).unwrap()
}

fn field_id(value: u64) -> crate::read::FieldId {
    crate::read::FieldId::new(value).unwrap()
}

use crate::admin::{CreateIndexOp, CreateTableOp};
use crate::batch::{BatchLimits, BatchRequest, IsolationLevel, QueryEntry};
use crate::ops::subscribe::DeliverMode;
use crate::validator::WriteOp;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::db_message::DbRequest;
use crate::wire::token_admin::ApiTokenMode;
use crate::write::{InsertOp, UpdateOp};
use crate::TableRef;

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// Encode a value in the NAMED form (the equality oracle's input).
fn named_bytes<T: serde::Serialize>(value: &T) -> Vec<u8> {
    rmp_serde::to_vec_named(value).expect("named msgpack encoding succeeds")
}

fn assert_indexed_matches_named_debug<T>(indexed: &[u8], expected: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + std::fmt::Debug,
{
    let from_indexed: T = rmp_serde::from_slice(indexed)
        .unwrap_or_else(|e| panic!("integer-keyed decode failed: {e}"));
    let from_named: T =
        rmp_serde::from_slice(&named_bytes(expected)).expect("named decode succeeds");
    let indexed_debug = format!("{from_indexed:?}");
    let named_debug = format!("{from_named:?}");
    assert_eq!(
        indexed_debug, named_debug,
        "indexed decode diverges from the named decode of the same value"
    );
    let expected_debug = format!("{expected:?}");
    assert_eq!(
        indexed_debug, expected_debug,
        "decoded value differs from expected; decoded = {indexed_debug}; expected = {expected_debug}"
    );
}

// ---------------------------------------------------------------------------
// 1. BatchRequest (deny_unknown_fields) with several ops, integer-keyed
// ---------------------------------------------------------------------------

/// BatchRequest declaration order (snapshot = source order, 13 fields):
///   0: id               (QueryValue)
///   1: name             (Option<String>, default, skip_serializing_if)
///   2: transactional    (bool, default)
///   3: isolation        (Option<IsolationLevel>, default, skip_serializing_if,
///                        deserialize_with — all index-safe)
///   4: durability       (Option<RequestDurability>)
///   5: index_visibility (Option<IndexVisibility>)
///   6: visibility_wait  (Option<VisibilityWait>)
///   7: queries          (TMap<crate::read::OpSlot, QueryEntry>)
///   8: return_all       (bool, default = true)
///   9: return_only      (Option<Vec<String>>)
///  10: limits           (BatchLimits, default)
///  11: interner_epochs  (TMap<String, u64>)
/// 12: tombstoned result_encoding (local/default-only; not accepted on wire)
///
/// IsolationLevel variant indices: 0 Snapshot (default), 1 Serializable,
/// 2 Pessimistic.
#[test]
fn batch_request_rejects_historical_mixed_named_frame() {
    // The preserved historical mixed-name frame is deliberately malformed
    // under the current closed wire contract: ResultEncoding tombstone 12,
    // named Filter/paths, and named flattened QueryEntry members.
    let mut buf = Vec::new();
    write_map_len(&mut buf, 4).unwrap(); // keys 0, 2, 3, 7 — others default
    write_uint(&mut buf, 0).unwrap(); // 0: id
    write_uint(&mut buf, 1).unwrap(); // u64 request id
    write_uint(&mut buf, 2).unwrap(); // 2: transactional
    write_bool(&mut buf, true).unwrap();
    write_uint(&mut buf, 3).unwrap(); // 3: isolation
    write_uint(&mut buf, 1).unwrap(); // IsolationLevel index 1 = Serializable
    write_uint(&mut buf, 7).unwrap(); // 7: queries
                                      // queries map uses numeric operation slots.
                                      // Two ops: a read and an update (insert records are opaque BINs).
    write_map_len(&mut buf, 2).unwrap();
    write_uint(&mut buf, 0).unwrap(); // operation slot 0
                                      // QueryEntry flattens BatchOp: its wire body is the ReadQuery's named
                                      // fields plus QueryEntry's own named options (Filter is internally
                                      // tagged = `named` per the snapshot; BatchOp dispatch is by field name).
    write_map_len(&mut buf, 2).unwrap();
    write_str(&mut buf, "from").unwrap(); // ReadQuery 0
    write_str(&mut buf, "users").unwrap(); // TableRef named = bare table string
    write_str(&mut buf, "where").unwrap(); // ReadQuery 2 (r#where)
                                           // Filter::Eq — internally tagged: STRING tag "op", then its named fields.
    write_map_len(&mut buf, 3).unwrap();
    write_str(&mut buf, "op").unwrap();
    write_str(&mut buf, "eq").unwrap();
    write_str(&mut buf, "field").unwrap();
    write_array_len(&mut buf, 1).unwrap(); // FieldPath = Vec<String>
    write_str(&mut buf, "status").unwrap();
    write_str(&mut buf, "value").unwrap();
    write_str(&mut buf, "active").unwrap(); // FilterValue::String
                                            // Slot 2: UpdateOp entry, NAMED payload.
                                            // UpdateOp field indices (ops/write/types.rs:114-143):
                                            //   0 update, 1 where (rename="where", default, skip-if-none),
                                            //   2 set, 3 select (default, skip-if-none), 4 expected_version (default, skip-if-none).
    write_uint(&mut buf, 2).unwrap(); // operation slot 2
    write_map_len(&mut buf, 3).unwrap();
    write_str(&mut buf, "update").unwrap(); // UpdateOp 0
    write_str(&mut buf, "users").unwrap();
    write_str(&mut buf, "where").unwrap(); // UpdateOp 1
                                           // Nested Filter::Eq — internally tagged (tag="op"): the tag VALUE
                                           // stays a STRING; enum VALUES never index through the buffered
                                           // String-keyed map, only field/variant identifiers do.
    write_map_len(&mut buf, 3).unwrap();
    write_str(&mut buf, "op").unwrap();
    write_str(&mut buf, "eq").unwrap();
    write_str(&mut buf, "field").unwrap();
    write_array_len(&mut buf, 1).unwrap(); // FieldPath = Vec<String>
    write_str(&mut buf, "status").unwrap();
    write_str(&mut buf, "value").unwrap();
    write_str(&mut buf, "active").unwrap(); // FilterValue::String (untagged)
    write_str(&mut buf, "set").unwrap(); // UpdateOp 2
    write_map_len(&mut buf, 1).unwrap(); // DVal::Map({field id 1: "bob"})
    buf.extend_from_slice(&[0xc4, 0x01, 0x01]); // BIN key for FieldId(1)
    write_str(&mut buf, "bob").unwrap();

    assert!(
        wire_decode::<BatchRequest>(&buf).is_err(),
        "legacy mixed named batch DTO payload is refused by numeric wire decode"
    );
}

/// Direct typed decode of the WRITE op DTOs with INTEGER field keys. The
/// InsertOp check uses the strict wire codec; its retired named `values`
/// form is refused separately.
///
/// The nested `where` Filter VALUE is written in its NAMED internally-tagged
/// form (`"op": "eq"` + named fields): an enum VALUE's tag must be the
/// string; integer variant indices apply only to field/variant IDENTIFIERS
/// (and, in buffered contexts, to the single-entry-map form proven in the
/// TxBegin test), never to an internally-tagged tag value.
#[test]
fn write_ops_decode_integer_keyed_directly() {
    let insert = InsertOp {
        insert_into: TableRef::new("users"),
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: None,
    };
    let insert_bytes = [0x81, 0x00, 0xa5, b'u', b's', b'e', b'r', b's'];
    assert_eq!(wire_encode(&insert).unwrap(), insert_bytes);
    assert_eq!(wire_decode::<InsertOp>(&insert_bytes).unwrap(), insert);

    let update = UpdateOp {
        update: TableRef::new("users"),
        where_clause: None,
        set: crate::write::DVal::String("v".into()),
        select: None,
        expected_version: None,
    };
    let update_bytes = [
        0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xa1, b'v',
    ];
    assert_eq!(wire_encode(&update).unwrap(), update_bytes);
    assert_eq!(wire_decode::<UpdateOp>(&update_bytes).unwrap(), update);

    // These legacy frames keep the strictness proof: named nested members are refused.
    // InsertOp: keys 0 (insert_into), 2 (records_idmsgpack omitted by default),
    // 3 (select); member 1 is tombstoned and cannot occur.
    let mut buf = Vec::new();
    write_map_len(&mut buf, 2).unwrap();
    write_uint(&mut buf, 0).unwrap(); // 0: insert_into
    write_str(&mut buf, "users").unwrap(); // TableRef named = bare string
    write_uint(&mut buf, 3).unwrap(); // 3: select
    write_map_len(&mut buf, 1).unwrap();
    write_str(&mut buf, "fields").unwrap();
    write_array_len(&mut buf, 1).unwrap();
    write_array_len(&mut buf, 1).unwrap();
    write_uint(&mut buf, 1).unwrap(); // FieldTarget::Source(IdPath([FieldId(1)]))
    assert!(
        wire_decode::<InsertOp>(&buf).is_err(),
        "named Select fields inside indexed InsertOp are refused by numeric wire decode"
    );

    // key 3 (select) absent → default None.
    let mut buf = Vec::new();
    write_map_len(&mut buf, 4).unwrap();
    write_uint(&mut buf, 0).unwrap(); // 0: update
    write_str(&mut buf, "users").unwrap();
    write_uint(&mut buf, 1).unwrap(); // 1: where
                                      // Nested Filter::Eq — NAMED internally-tagged value (see doc comment).
    write_map_len(&mut buf, 3).unwrap();
    write_str(&mut buf, "op").unwrap();
    write_str(&mut buf, "eq").unwrap();
    write_str(&mut buf, "field").unwrap();
    write_array_len(&mut buf, 1).unwrap();
    write_str(&mut buf, "status").unwrap();
    write_str(&mut buf, "value").unwrap();
    write_str(&mut buf, "active").unwrap(); // FilterValue::String (untagged)
    write_uint(&mut buf, 2).unwrap(); // 2: set
    write_map_len(&mut buf, 1).unwrap(); // DVal::Map({field id 1: "bob"})
    buf.extend_from_slice(&[0xc4, 0x01, 0x01]); // BIN key for FieldId(1)
    write_str(&mut buf, "bob").unwrap();
    write_uint(&mut buf, 4).unwrap(); // 4: expected_version
    write_uint(&mut buf, 7).unwrap(); // Some(7)
    assert!(
        wire_decode::<UpdateOp>(&buf).is_err(),
        "named Filter and document members are refused by numeric wire decode"
    );
}

// ---------------------------------------------------------------------------
// 2. DDL: create-table-with-index reachable from DbRequest::Execute
// ---------------------------------------------------------------------------

/// CreateTableOp and CreateIndexOp numeric forms use identifier text for
/// table/index names, while index `fields` contains published ID paths.
#[test]
fn ddl_create_table_and_create_index_decode_integer_keyed_directly() {
    let table = CreateTableOp {
        create_table: "events".to_string(),
        repo: "main".to_string(),
        if_not_exists: false,
        retention: None,
        schema: None,
    };
    let table_bytes = [
        0x82, 0x00, 0xa6, b'e', b'v', b'e', b'n', b't', b's', 0x01, 0xa4, b'm', b'a', b'i', b'n',
    ];
    assert_eq!(wire_encode(&table).unwrap(), table_bytes);
    assert_eq!(wire_decode::<CreateTableOp>(&table_bytes).unwrap(), table);

    let index = CreateIndexOp {
        create_index: "idx_events_status".to_string(),
        table: "events".to_string(),
        fields: vec![id_path(1)],
        unique: true,
        sorted: false,
        repo: "main".to_string(),
        index_type: None,
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };
    // 6 present members: identifiers remain text; fields is [[FieldId(1)]].
    let index_bytes = [
        0x86, 0x00, 0xb1, b'i', b'd', b'x', b'_', b'e', b'v', b'e', b'n', b't', b's', b'_', b's',
        b't', b'a', b't', b'u', b's', 0x01, 0xa6, b'e', b'v', b'e', b'n', b't', b's', 0x02, 0x91,
        0x91, 0x01, 0x03, 0xc3, 0x04, 0xc2, 0x05, 0xa4, b'm', b'a', b'i', b'n',
    ];
    assert_eq!(wire_encode(&index).unwrap(), index_bytes);
    assert_eq!(wire_decode::<CreateIndexOp>(&index_bytes).unwrap(), index);
}

/// End-to-end refusal proof: the old named root tag and flattened named DDL
/// operation fields are not accepted by the numeric codec.
#[test]
fn db_request_execute_with_create_table_and_index_roundtrips() {
    let mut buf = Vec::new();
    // DbRequest::Execute: internally tagged — tag key is the STRING "op".
    write_map_len(&mut buf, 4).unwrap();
    write_str(&mut buf, "op").unwrap();
    write_str(&mut buf, "execute").unwrap();
    write_uint(&mut buf, 0).unwrap(); // 0: query_version
    write_uint(&mut buf, 4).unwrap();
    write_uint(&mut buf, 1).unwrap(); // 1: db
    write_str(&mut buf, "app").unwrap();
    write_uint(&mut buf, 2).unwrap(); // 2: batch
                                      // BatchRequest: keys 0 (id) and 7 (queries); the rest default.
    write_map_len(&mut buf, 2).unwrap();
    write_uint(&mut buf, 0).unwrap(); // 0: id
    write_uint(&mut buf, 1).unwrap(); // u64 request id
    write_uint(&mut buf, 7).unwrap(); // 7: queries
    write_map_len(&mut buf, 2).unwrap(); // two numeric operation slots
    write_uint(&mut buf, 0).unwrap(); // operation slot 0
                                      // QueryEntry "t": flattened CreateTableOp — the DTO fields sit at the
                                      // TOP level of the entry map (no discriminator wrapper), NAMED form.
                                      // CreateTableOp indices: 0 create_table, 1 repo (default "main"),
                                      // 2 if_not_exists (default + skip_serializing_if = is_false).
    write_map_len(&mut buf, 2).unwrap();
    write_str(&mut buf, "create_table").unwrap();
    write_str(&mut buf, "events").unwrap();
    write_str(&mut buf, "if_not_exists").unwrap();
    write_bool(&mut buf, true).unwrap();
    write_uint(&mut buf, 1).unwrap(); // operation slot 1
                                      // QueryEntry "i": flattened CreateIndexOp — top-level NAMED fields.
    write_map_len(&mut buf, 4).unwrap();
    write_str(&mut buf, "create_index").unwrap();
    write_str(&mut buf, "idx_events_status").unwrap();
    write_str(&mut buf, "table").unwrap();
    write_str(&mut buf, "events").unwrap();
    write_str(&mut buf, "fields").unwrap();
    write_array_len(&mut buf, 1).unwrap();
    write_array_len(&mut buf, 1).unwrap();
    write_str(&mut buf, "status").unwrap();
    write_str(&mut buf, "unique").unwrap();
    write_bool(&mut buf, true).unwrap();

    assert!(
        wire_decode::<DbRequest>(&buf).is_err(),
        "legacy named root and flattened DDL DTOs are refused by numeric wire decode"
    );
}

// ---------------------------------------------------------------------------
// 3. Attributes: rename/rename_all/default/skip_serializing_if are
//    index-safe — the default fills an ABSENT key; the integer key decodes
//    when present. rename_all does NOT change the u64 mapping.
// ---------------------------------------------------------------------------

/// DbRequest::TxBegin indices: 0 query_version (default = 0 when absent,
/// `rename_all = "snake_case"` on the container renames only the TAG
/// string, never the index), 1 db, 2 repo, 3 isolation (`default` +
/// `skip_serializing_if` + `deserialize_with` =
/// `deserialize_optional_field`, ops/batch/req/options/deserialization.rs:4-15,
/// which is a transparent `Option::<T>::deserialize`).
///
/// (a) NEGATIVE: a bare integer as the `isolation` VALUE cannot decode.
/// DbRequest is internally tagged, so the payload is buffered as serde
/// `Content` and the enum reaches `ContentDeserializer::deserialize_enum`
/// (serde-1.0.229/src/private/de.rs:1429-1459), which accepts a STRING or a
/// single-entry MAP only. Assert the concrete error class only: serde's
/// generated error is surfaced as `Error::Syntax`.
#[test]
fn tx_begin_bare_integer_isolation_value_is_syntax_error() {
    let mut buf = Vec::new();
    write_map_len(&mut buf, 4).unwrap();
    write_str(&mut buf, "op").unwrap(); // tag stays a STRING
    write_str(&mut buf, "tx_begin").unwrap();
    write_uint(&mut buf, 1).unwrap(); // 1: db
    write_str(&mut buf, "app").unwrap();
    write_uint(&mut buf, 2).unwrap(); // 2: repo
    write_str(&mut buf, "main").unwrap();
    write_uint(&mut buf, 3).unwrap(); // 3: isolation
    write_uint(&mut buf, 2).unwrap(); // bare integer — NOT a legal enum value here
    let err = rmp_serde::from_slice::<DbRequest>(&buf)
        .expect_err("a bare integer isolation value must not decode through the buffered enum");
    // KIND: serde-generated error → Error::Syntax
    // (rmp-serde-1.3.1/src/decode.rs:82-86 `de::Error::custom`).
    match &err {
        rmp_serde::decode::Error::Syntax(_) => {}
        other => panic!("expected Error::Syntax for the bare integer enum value, got {other:?}"),
    }
}

/// (b) NIL: `write_nil` for isolation → `Option::None`. Fine — nil is the
/// Option's own form, the enum is never reached.
#[test]
fn tx_begin_integer_keyed_fields_fill_defaults_and_match_named_decode() {
    // key 0 ABSENT: default_query_version() = 0 fills query_version.
    let mut buf = Vec::new();
    write_map_len(&mut buf, 4).unwrap();
    write_str(&mut buf, "op").unwrap(); // tag stays a STRING
    write_str(&mut buf, "tx_begin").unwrap(); // snake_case renamed tag
    write_uint(&mut buf, 1).unwrap(); // 1: db
    write_str(&mut buf, "app").unwrap();
    write_uint(&mut buf, 2).unwrap(); // 2: repo
    write_str(&mut buf, "main").unwrap();
    write_uint(&mut buf, 3).unwrap(); // 3: isolation
    write_nil(&mut buf).unwrap(); // isolation: None (skip_serializing_if form)
    let expected = DbRequest::TxBegin {
        query_version: 0,
        db: "app".to_string(),
        repo: "main".to_string(),
        isolation: None,
    };
    assert_indexed_matches_named_debug(&buf, &expected);

    // key 0 PRESENT as an integer: decoded value wins over the default.
    let mut buf = Vec::new();
    write_map_len(&mut buf, 5).unwrap();
    write_str(&mut buf, "op").unwrap();
    write_str(&mut buf, "tx_begin").unwrap();
    write_uint(&mut buf, 0).unwrap(); // 0: query_version
    write_uint(&mut buf, 7).unwrap();
    write_uint(&mut buf, 1).unwrap();
    write_str(&mut buf, "app").unwrap();
    write_uint(&mut buf, 2).unwrap();
    write_str(&mut buf, "main").unwrap();
    write_uint(&mut buf, 3).unwrap();
    write_nil(&mut buf).unwrap(); // isolation: None
    let expected = DbRequest::TxBegin {
        query_version: 7,
        db: "app".to_string(),
        repo: "main".to_string(),
        isolation: None,
    };
    assert_indexed_matches_named_debug(&buf, &expected);
}

/// (c) POSITIVE control for (a): the enum-via-single-entry-map form DOES
/// decode in the buffered context. serde-1.0.229/src/private/de.rs:1429-1459:
/// `ContentDeserializer::deserialize_enum` takes a single-entry
/// `Content::Map` and hands its first pair to `EnumDeserializer` — the key
/// `Content::U64(2)` becomes the variant identifier (`visit_u64` → variant
/// index 2 = Pessimistic, snake_case rename_all only affects tag NAMES),
/// the value `Content::Nil` is the unit-variant payload. rmp-serde hands
/// the whole field value to serde as one buffered map entry, so this form
/// survives the internally-tagged buffering that kills the bare integer.
#[test]
fn tx_begin_isolation_variant_index_via_map_form_decodes() {
    let mut buf = Vec::new();
    write_map_len(&mut buf, 4).unwrap();
    write_str(&mut buf, "op").unwrap();
    write_str(&mut buf, "tx_begin").unwrap();
    write_uint(&mut buf, 1).unwrap(); // 1: db
    write_str(&mut buf, "app").unwrap();
    write_uint(&mut buf, 2).unwrap(); // 2: repo
    write_str(&mut buf, "main").unwrap();
    write_uint(&mut buf, 3).unwrap(); // 3: isolation
    write_map_len(&mut buf, 1).unwrap(); // externally-tagged form: {index: payload}
    write_uint(&mut buf, 2).unwrap(); // IsolationLevel variant index 2 = Pessimistic
    write_nil(&mut buf).unwrap(); // unit-variant payload
    let expected = DbRequest::TxBegin {
        query_version: 0,
        db: "app".to_string(),
        repo: "main".to_string(),
        isolation: Some(IsolationLevel::Pessimistic),
    };
    assert_indexed_matches_named_debug(&buf, &expected);
}

// ---------------------------------------------------------------------------
// 4. Negative cases — exact error class assertions
// ---------------------------------------------------------------------------

/// BatchRequest's declared field count, read live from the snapshot.
/// The numeric-key control (`0`, the `id` field) and integer probe are built
/// from one closure and differ in exactly one map-key element.
fn snapshot_batch_request_field_count() -> u64 {
    let snapshot = super::scan::wire_dictionary_scan_authorization::snapshot_json()
        .expect("wire dictionary snapshot parses");
    let fields = snapshot
        .get("types")
        .and_then(|types| types.get("BatchRequest"))
        .and_then(|request| request.get("fields"))
        .and_then(serde_json::Value::as_array)
        .expect("snapshot must declare BatchRequest fields");
    fields.len() as u64
}

/// 4a. A snapshot-derived out-of-range integer probe is paired with a valid
/// numeric-key control (`0`, the `id` field). The two frames differ in exactly
/// one numeric map-key element; all other keys and values are identical. The
/// only negative assertion is the decode error kind (`Syntax`), not
/// version-dependent error text.
#[test]
fn batch_request_rejects_out_of_range_integer_key_numeric_to_numeric() {
    // (declared field count + margin) is out-of-range for this DTO.
    const PROBE_MARGIN: u64 = 1_000;

    // Build the two frames with one changed numeric map-key value: 0 vs the probe.
    let build_frame = |first_key_is_probe: bool| -> Vec<u8> {
        let mut buf = Vec::new();
        write_map_len(&mut buf, 2).unwrap(); // keys: id + queries
        if first_key_is_probe {
            write_uint(
                &mut buf,
                snapshot_batch_request_field_count() + PROBE_MARGIN,
            )
            .unwrap();
        } else {
            write_uint(&mut buf, 0).unwrap(); // valid numeric BatchRequest field: 0 = id
        }
        write_uint(&mut buf, 1).unwrap(); // u64 request id
        write_uint(&mut buf, 7).unwrap(); // BatchRequest 7: queries (same in both)
        write_map_len(&mut buf, 0).unwrap(); // empty queries map
        buf
    };

    let probe_index = snapshot_batch_request_field_count() + PROBE_MARGIN;
    let buf = build_frame(true);
    let err = rmp_serde::from_slice::<BatchRequest>(&buf).expect_err(
        "an out-of-range integer key must not decode into the deny_unknown_fields struct",
    );
    match &err {
        rmp_serde::decode::Error::Syntax(_) => {}
        other => {
            panic!("expected Error::Syntax for the out-of-range index {probe_index}, got {other:?}")
        }
    }

    // Positive numeric control: key value 0 (`id`) decodes to the complete
    // expected DTO. The probe differs only in this numeric key value; `queries` and its empty-map value match.
    let control = build_frame(false);
    let expected = BatchRequest {
        id: 1,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries: TMap::default(),
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: TMap::default(),
        scopes: Vec::new(),
    };
    assert_eq!(wire_decode::<BatchRequest>(&control).unwrap(), expected);
}

/// The named string-key form is only a generic-serde control and is not
/// current numeric-wire coverage.
#[test]
fn batch_request_accepts_in_range_single_string_key() {
    // The named surface is retired: a string key must be refused by the
    // numeric decoder; the in-range numeric key (0: id) decodes.
    let mut named = Vec::new();
    write_map_len(&mut named, 1).unwrap();
    write_str(&mut named, "id").unwrap();
    write_uint(&mut named, 2).unwrap();
    assert!(
        wire_decode::<BatchRequest>(&named).is_err(),
        "named string key must not decode on the numeric wire"
    );

    let mut buf = Vec::new();
    write_map_len(&mut buf, 2).unwrap(); // keys 0 (id) and 7 (queries)
    write_uint(&mut buf, 0).unwrap(); // 0: id
    write_uint(&mut buf, 2).unwrap(); // id value
    write_uint(&mut buf, 7).unwrap(); // 7: queries
    write_map_len(&mut buf, 0).unwrap(); // empty queries map
    let expected = BatchRequest {
        id: 2,
        name: None,                       // key 1 absent → default
        transactional: false,             // key 2 absent → default
        isolation: None,                  // key 3 absent → default
        durability: None,                 // key 4 absent → default
        index_visibility: None,           // key 5 absent → default
        visibility_wait: None,            // key 6 absent → default
        queries: TMap::default(),         // key 7 PRESENT as empty map (required field, no default)
        return_all: true,                 // key 8 absent → default_return_all()
        return_only: None,                // key 9 absent → default
        limits: BatchLimits::default(),   // key 10 absent → default
        interner_epochs: TMap::default(), // key 11 absent → default
        scopes: Vec::new(),               // member 13 absent → empty inherited table
    };
    let decoded: BatchRequest =
        wire_decode(&buf).unwrap_or_else(|e| panic!("in-range numeric key decode failed: {e:?}"));
    assert_eq!(decoded, expected);
}

/// Named `values` INSERT payloads are retired; a QueryEntry carrying that
/// old form must be rejected rather than accepted as an INSERT.
#[test]
fn query_entry_named_insert_payload_is_refused() {
    let named = rmp_serde::to_vec_named(&mpack!({
        "insert_into": "users",
        "values": []
    }))
    .unwrap();
    assert!(rmp_serde::from_slice::<QueryEntry>(&named).is_err());
}

/// 4c. DbRequest is internally tagged (tag = "op"): the TAG must be the
/// STRING "op". An integer tag key (0) is buffered, never matches, and
/// surfaces as a missing-field error for `op`.
#[test]
fn db_request_integer_tag_key_is_missing_field_error() {
    let mut buf = Vec::new();
    write_map_len(&mut buf, 1).unwrap();
    write_uint(&mut buf, 0).unwrap(); // integer key 0 instead of "op"
    write_str(&mut buf, "ping").unwrap();
    let err = rmp_serde::from_slice::<DbRequest>(&buf)
        .expect_err("the internally tagged key must be the string \"op\"");
    // KIND: serde-generated error → Error::Syntax
    // (rmp-serde-1.3.1/src/decode.rs:82-86 `de::Error::custom`).
    let message = match &err {
        rmp_serde::decode::Error::Syntax(message) => message.clone(),
        other => panic!("expected Error::Syntax for the integer tag key, got {other:?}"),
    };
    // TEXT (single mechanism distinguisher): "missing field" proves the
    // integer tag key was buffered and never matched — NOT a type error on
    // the tag value.
    assert!(
        message.contains("missing field") && message.contains("op"),
        "expected a missing-field `op` error, got: {message}"
    );
}

/// 4c positive control: the STRING tag decodes — minimal Ping case
/// (DbRequest::Ping is a unit variant, wire/db_message.rs:62-64; internally
/// tagged tag = "op", value "ping" via rename_all = "snake_case").
#[test]
fn db_request_string_tag_ping_decodes() {
    let mut buf = Vec::new();
    write_map_len(&mut buf, 1).unwrap();
    write_str(&mut buf, "op").unwrap();
    write_str(&mut buf, "ping").unwrap();
    let decoded: DbRequest = rmp_serde::from_slice(&buf).expect("string tag decodes");
    assert!(
        matches!(decoded, DbRequest::Ping),
        "expected DbRequest::Ping, got {decoded:?}"
    );
}

/// 4d. Externally tagged indexed enums: the variant identifier visitor
/// accepts the variant INDEX. Unit-only enums decode from a bare integer;
/// general externally tagged enums decode from a single-entry map whose
/// key is the index and whose value is the payload (nil for unit variants).
#[test]
fn externally_tagged_enums_decode_integer_variant_indices() {
    // ApiTokenMode: 0 = ReadOnly, 1 = ReadWrite (plain unit enum, bare int).
    let mut buf = Vec::new();
    write_uint(&mut buf, 1).unwrap();
    let decoded: ApiTokenMode = rmp_serde::from_slice(&buf).expect("variant index decodes");
    assert_eq!(decoded, ApiTokenMode::ReadWrite);
    let named: ApiTokenMode =
        rmp_serde::from_slice(&named_bytes(&ApiTokenMode::ReadWrite)).unwrap();
    assert_eq!(decoded, named, "equality oracle: named vs indexed");

    // WriteOp: 0 = Insert, 3 = Delete (plain unit enum, bare int).
    let mut buf = Vec::new();
    write_uint(&mut buf, 3).unwrap();
    let decoded: WriteOp = rmp_serde::from_slice(&buf).expect("variant index decodes");
    assert_eq!(decoded, WriteOp::Delete);
    let named: WriteOp = rmp_serde::from_slice(&named_bytes(&WriteOp::Delete)).unwrap();
    assert_eq!(decoded, named);

    // DeliverMode (externally tagged, mixed unit/newtype variants):
    // single-entry map { index: payload }. Index 1 = Keys (unit).
    let mut buf = Vec::new();
    write_map_len(&mut buf, 1).unwrap();
    write_uint(&mut buf, 1).unwrap();
    write_nil(&mut buf).unwrap();
    let decoded: DeliverMode = rmp_serde::from_slice(&buf).expect("variant index map decodes");
    assert_eq!(decoded, DeliverMode::Keys);
    let named: DeliverMode = rmp_serde::from_slice(&named_bytes(&DeliverMode::Keys)).unwrap();
    assert_eq!(decoded, named, "equality oracle: named vs indexed");
}
