//! Seed collection for the hostile lane: the shared vector JSON
//! (`numeric_vectors.json`, read at test time through the same include
//! mechanism as the existing vector test) plus frames built by the crate's
//! own public encoders. No hand-typed hex anywhere.
//!
//! ROUTING: every shared vector and every encoder seed carries its declared
//! family/type and codec, and is decoded ONLY through the matching
//! entrypoint: `DbRequest` frames through the production
//! `decode_db_request`, numeric `DbResponse` frames through the numeric
//! `wire_decode`, while named response frames are explicit numeric-decoder
//! refusal probes.
//! There is no cross-routing and no codec retry.
use shamir_collections::new_map;
use shamir_types::mpack;

use crate::admin::DropDbOp;
use crate::batch::{BatchLimits, BatchOp, BatchResponse, QueryEntry};
use crate::ops::write::DVal;
use crate::read::OpSlot;
use crate::wire::codec::wire_encode;
use crate::wire::{DbRequest, DbResponse};

pub(crate) const VECTORS_JSON: &str =
    include_str!("../../wire_dictionary/vectors/numeric_vectors.json");

/// Which codec a seed's bytes were produced by (and must be decoded by).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codec {
    Numeric,
    Named,
}

/// Which root type a seed targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RootTy {
    Request,
    Response,
}

/// One parsed root-family entry of the shared vector fixture.
pub(crate) struct RootVector {
    pub name: String,
    pub kind: String,
    pub ty: String,
    pub bytes: Vec<u8>,
    /// What a re-encode gives: `canonicalHex` when the decoder drops a part of
    /// `bytes` (an unknown member of a success reply), else `bytes`.
    pub canonical: Vec<u8>,
    pub nil_form: bool,
    pub variant: Option<String>,
}

/// A seed frame for the mutation generators, with its declared codec/root.
pub(crate) struct Seed {
    pub name: String,
    pub bytes: Vec<u8>,
    pub codec: Codec,
    pub root: RootTy,
}

/// An encoder-built seed that also carries the serde_json snapshot of the
/// ORIGINAL typed value: the full-value round-trip oracle (the roots carry
/// no `PartialEq`, so value identity is proven via the JSON snapshot plus
/// the canonical-byte check).
pub(crate) struct TypedSeed {
    pub seed: Seed,
    pub json: serde_json::Value,
}

fn hex_to_bytes(name: &str, hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&hex[i..i + 2], 16)
                .unwrap_or_else(|e| panic!("vector `{name}`: bad hex: {e}"))
        })
        .collect()
}

/// Every `family == "root"` entry of the shared fixture.
pub(crate) fn root_vectors() -> Vec<RootVector> {
    let parsed: Vec<serde_json::Value> =
        serde_json::from_str(VECTORS_JSON).expect("numeric_vectors.json must be a JSON array");
    parsed
        .into_iter()
        .filter(|v| v["family"] == "root")
        .map(|v| {
            let name = v["name"].as_str().expect("vector name").to_owned();
            let hex = v["hex"].as_str().expect("vector hex");
            let canonical = v["canonicalHex"].as_str().unwrap_or(hex);
            RootVector {
                bytes: hex_to_bytes(&name, hex),
                canonical: hex_to_bytes(&name, canonical),
                name,
                kind: v["kind"].as_str().expect("vector kind").to_owned(),
                ty: v["type"].as_str().expect("vector type").to_owned(),
                nil_form: v["nilForm"].as_bool().unwrap_or(false),
                variant: v["variant"].as_str().map(str::to_owned),
            }
        })
        .collect()
}

fn vector_root_ty(vector: &RootVector) -> RootTy {
    match vector.ty.as_str() {
        "DbRequest" => RootTy::Request,
        "DbResponse" => RootTy::Response,
        other => panic!("unexpected root vector type `{other}`"),
    }
}

/// Root-family accept vectors (canonical, non-nil form) as mutation seeds,
/// routed by their DECLARED `type`: every fixture vector is numeric, so
/// each seed carries [`Codec::Numeric`] and the root type from `type`.
pub(crate) fn accept_seeds() -> Vec<Seed> {
    root_vectors()
        .into_iter()
        .filter(|v| v.kind == "accept" && !v.nil_form)
        .map(|v| Seed {
            root: vector_root_ty(&v),
            codec: Codec::Numeric,
            name: v.name,
            bytes: v.bytes,
        })
        .collect()
}

/// Root-family reject vectors (typed; routed by `type` in the tests).
pub(crate) fn reject_vectors() -> Vec<RootVector> {
    root_vectors()
        .into_iter()
        .filter(|v| v.kind == "reject")
        .collect()
}

/// Build a [`TypedSeed`] from a typed sample through one codec.
fn typed_seed<T: serde::Serialize>(name: &str, value: &T, codec: Codec, root: RootTy) -> TypedSeed {
    let bytes = match codec {
        Codec::Numeric => wire_encode(value).expect("numeric encode"),
        Codec::Named => rmp_serde::to_vec_named(value).expect("named encode"),
    };
    TypedSeed {
        seed: Seed {
            name: name.to_owned(),
            bytes,
            codec,
            root,
        },
        json: serde_json::to_value(value).expect("json snapshot"),
    }
}

/// The `DbRequest::WaitForVisibility` sample with a nested
/// `VisibilityWait::Bounded` payload (nested request value, no `BatchOp`:
/// the JSON snapshot oracle stays available).
fn wait_for_visibility() -> DbRequest {
    DbRequest::WaitForVisibility {
        query_version: 1,
        db: "db0".to_owned(),
        repo: "main".to_owned(),
        version: 42,
        visibility_wait: crate::batch::VisibilityWait::Bounded { timeout_ms: 250 },
    }
}

/// The `DbResponse::Batch` sample with a nested `BatchResponse` carrying a
/// nested list of operation slots and a nested struct
/// (`TransactionInfo`); `results` stays empty so no `QueryRecord` (whose
/// byte payloads serde_json cannot capture) enters the JSON oracle.
fn nested_batch_response() -> DbResponse {
    DbResponse::Batch {
        response: BatchResponse::default()
            .with_id(0)
            .with_results(new_map())
            .with_execution_plan(vec![vec![OpSlot(0), OpSlot(1)], vec![OpSlot(2)]])
            .with_edge_provenance(new_map())
            .with_execution_time_us(1_234)
            .with_transaction(Some(crate::batch::TransactionInfo::committed(
                7, 100, 101, true,
            )))
            .with_interner_delta(new_map()),
    }
}

/// Frames built by the crate's NUMERIC public encoder (`wire_encode`),
/// including non-unit NESTED samples (request nested value; response nested
/// list/structs).
pub(crate) fn encoder_seeds_numeric() -> Vec<TypedSeed> {
    vec![
        typed_seed(
            "encoder/numeric/DbRequest::Ping",
            &DbRequest::Ping,
            Codec::Numeric,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/numeric/DbRequest::Status",
            &DbRequest::Status,
            Codec::Numeric,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/numeric/DbRequest::WaitForVisibility/nested",
            &wait_for_visibility(),
            Codec::Numeric,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/numeric/DbResponse::Pong",
            &DbResponse::Pong,
            Codec::Numeric,
            RootTy::Response,
        ),
        typed_seed(
            "encoder/numeric/DbResponse::Batch/nested",
            &nested_batch_response(),
            Codec::Numeric,
            RootTy::Response,
        ),
    ]
}

/// The retired `{"kind": "batch", ...}` named body of [`nested_batch_response`].
#[derive(serde::Serialize)]
struct NamedBatchReply {
    kind: &'static str,
    response: BatchResponse,
}

fn named_batch_reply() -> NamedBatchReply {
    let DbResponse::Batch { response } = nested_batch_response() else {
        unreachable!()
    };
    NamedBatchReply {
        kind: "batch",
        response,
    }
}

/// The retired named bodies of the same samples, including the non-unit NESTED
/// ones: refusal stimuli, spelled by name.
pub(crate) fn encoder_seeds_named() -> Vec<TypedSeed> {
    vec![
        typed_seed(
            "encoder/named/DbRequest::Ping",
            &mpack!({"op": "ping"}),
            Codec::Named,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/named/DbRequest::Status",
            &mpack!({"op": "status"}),
            Codec::Named,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/named/DbRequest::WaitForVisibility/nested",
            &mpack!({
                "op": "wait_for_visibility",
                "query_version": 1,
                "db": "db0",
                "repo": "main",
                "version": 42,
                "visibility_wait": {
                    "mode": "bounded",
                    "timeout_ms": 250
                }
            }),
            Codec::Named,
            RootTy::Request,
        ),
        typed_seed(
            "encoder/named/DbResponse::Pong",
            &mpack!({"kind": "pong"}),
            Codec::Named,
            RootTy::Response,
        ),
        typed_seed(
            "encoder/named/DbResponse::Batch/nested",
            &named_batch_reply(),
            Codec::Named,
            RootTy::Response,
        ),
    ]
}

/// Build spec-valid numeric Execute frames with real QueryEntry values and no
/// tombstoned BatchRequest member 12. The entries and limits use the numeric
/// DTO encoder; only the enclosing maps are assembled here.
pub(crate) fn valid_execute_frame(n_queries: usize) -> Vec<u8> {
    let op = BatchOp::DropDb(DropDbOp {
        drop_db: "scratch".to_owned(),
        hmac: None,
        cascade: false,
        if_exists: false,
    });
    let limits = wire_encode(&BatchLimits::default()).expect("numeric BatchLimits encode");
    let mut queries = Vec::new();
    rmp::encode::write_map_len(
        &mut queries,
        u32::try_from(n_queries).expect("queries map length fits u32"),
    )
    .expect("queries map header");
    for i in 0..n_queries {
        rmp::encode::write_uint(&mut queries, u64::try_from(i).expect("query slot fits u64"))
            .expect("query slot");
        let entry = QueryEntry {
            op: op.clone(),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        };
        queries.extend(wire_encode(&entry).expect("numeric QueryEntry encode"));
    }

    let mut batch = Vec::new();
    rmp::encode::write_map_len(&mut batch, 5).expect("BatchRequest map header");
    rmp::encode::write_uint(&mut batch, 0).expect("batch id key");
    rmp::encode::write_uint(&mut batch, 0).expect("batch id");
    rmp::encode::write_uint(&mut batch, 2).expect("transactional key");
    rmp::encode::write_bool(&mut batch, false).expect("transactional value");
    rmp::encode::write_uint(&mut batch, 7).expect("queries key");
    batch.extend(queries);
    rmp::encode::write_uint(&mut batch, 8).expect("return_all key");
    rmp::encode::write_bool(&mut batch, true).expect("return_all value");
    rmp::encode::write_uint(&mut batch, 10).expect("limits key");
    batch.extend(limits);

    let mut execute_payload = Vec::new();
    rmp::encode::write_map_len(&mut execute_payload, 3).expect("Execute payload header");
    rmp::encode::write_uint(&mut execute_payload, 0).expect("query version key");
    rmp::encode::write_uint(
        &mut execute_payload,
        crate::wire::db_message::CURRENT_QUERY_LANG_VERSION as u64,
    )
    .expect("query version");
    rmp::encode::write_uint(&mut execute_payload, 1).expect("database key");
    rmp::encode::write_str(&mut execute_payload, "db0").expect("database value");
    rmp::encode::write_uint(&mut execute_payload, 2).expect("batch key");
    execute_payload.extend(batch);

    let mut root = Vec::new();
    rmp::encode::write_map_len(&mut root, 1).expect("DbRequest root header");
    rmp::encode::write_uint(&mut root, 2).expect("Execute variant id");
    root.extend(execute_payload);
    root
}

/// Deep response frames: `depth` nested `fixarray` levels replace the null
/// `QueryResult.value` leaf in `BatchResponse.results[OpSlot(0)]`; the
/// required response members remain intact. The numeric probe exercises real
/// recursive hostile input; named legacy frames remain refusal probes through
/// the numeric decoder.
pub(crate) fn deep_response_frames(codec: Codec, depth: usize) -> Vec<Vec<u8>> {
    if codec == Codec::Named {
        // The refusal probe is independently serializable; it does not carry
        // the numeric-only recursive QueryResult value fixture.
        return vec![
            rmp_serde::to_vec_named(&named_batch_reply()).expect("named refusal stimulus encode")
        ];
    }

    let mut root_response = nested_batch_response();
    let DbResponse::Batch { response } = &mut root_response else {
        unreachable!()
    };
    response.results.insert(
        OpSlot(0),
        crate::read::QueryResult::default().set_value(Some(
            crate::read::query_result::QueryResultValue::Call(DVal::Null),
        )),
    );
    let frame = wire_encode(&root_response).expect("numeric encode");
    let key: &[u8] = &[0x04];
    let value: &[u8] = &[0xc0];
    let needle = [key, value].concat();
    let hit = frame
        .windows(needle.len())
        .rposition(|window| window == needle)
        .expect("`deep-response seed`: QueryResult.value null leaf must be present");
    let value_at = hit + key.len();
    let mut deep = Vec::with_capacity(frame.len() + depth);
    deep.extend_from_slice(&frame[..value_at]);
    deep.extend(std::iter::repeat_n(0x91, depth));
    deep.push(0xc0);
    deep.extend_from_slice(&frame[value_at + value.len()..]);
    vec![deep]
}

/// The declaration-order root variant id of `DbRequest::Execute`, from the
/// crate's own id table (snapshot-tested against the wire dictionary).
pub(crate) fn execute_variant_byte() -> u8 {
    crate::wire::preflight::numeric_caps::IDS.db_request_execute as u8
}
