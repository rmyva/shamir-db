//! Test-only harness for hostile-input preflight tests (task #2166).
//! Deterministic xorshift PRNG, named watchdog workers, seed producers
//! (rmp_serde encodings of this crate's own DTOs only), a structural
//! MessagePack header locator/rewriter (structure-aware `skip_value`:
//! maps skip BOTH the key and the value of every pair, arrays skip every
//! item), and typed-refusal checks. No hand-typed seed bytes: every seed
//! is serialized from crate types.

use serde::Serialize;

use shamir_collections::TMap;
use shamir_types::types::value::QueryValue;

use crate::batch::{
    BatchLimits, BatchOp, BatchRequest, IndexVisibility, IsolationLevel, QueryEntry,
    RequestDurability, ResultEncoding, SubBatchOp, VisibilityWait,
};
use crate::read::ReadQuery;
use crate::wire::{DbRequest, CURRENT_QUERY_LANG_VERSION};

/// Cap source: `MAX_ALIAS_ENTRIES = BatchLimits::CEILING.max_queries` at
/// wire_preflight.rs:11, fixed to 1000 at batch_limits.rs:131-133. The
/// preflight counts entries BEFORE materializing each value
/// (wire_preflight.rs:66-71 maps, wire_preflight.rs:110-119 sequences), so
/// the documented cap is enforced BEFORE any proportional allocation.
pub const CAP: usize = BatchLimits::CEILING.max_queries;

/// 2-second watchdog for every synchronous case. Note: a CPU loop that
/// never awaits cannot be preempted by this watchdog; it only detects a
/// worker that never reports (including stack overflow, which kills the
/// worker thread).
const WATCHDOG: std::time::Duration = std::time::Duration::from_secs(2);

/// Deep-nesting workers recurse up to rmp-serde's default 1024-frame depth;
/// 32 MiB keeps every frame well inside the guard page budget.
const WORKER_STACK: usize = 32 * 1024 * 1024;

/// Uniform failure diagnostics: `case=... offset=... byte=... input=<hex>`
/// (hex bounded to 128 bytes). Generic cases pass `None`/`None`; mutation
/// cases may pass the real offset/byte. When explicit values are absent,
/// the structured case labels (`.../prefix/off=17`,
/// `.../replace/off=17/byte=0x00`) are PARSED for `/off=<decimal>` and
/// `/byte=0xNN`, so worker panic/timeout diagnostics and assertion
/// diagnostics on mutation cases carry the actual mutation offset/byte;
/// generic labels print `offset=N/A byte=N/A`.
pub fn diag(case: &str, offset: Option<usize>, byte: Option<u8>, bytes: &[u8]) -> String {
    let offset = offset.map_or_else(
        || {
            label_decimal(case, "/off=")
                .map_or_else(|| "N/A".to_string(), |value| value.to_string())
        },
        |value| value.to_string(),
    );
    let byte = byte.map_or_else(
        || label_byte(case).map_or_else(|| "N/A".to_string(), |value| format!("{value:#04x}")),
        |value| format!("{value:#04x}"),
    );
    format!(
        "case={case} offset={offset} byte={byte} input={}",
        hex_head(bytes)
    )
}

/// Parse the decimal digits immediately after `tag` (e.g. `"/off="`) in a
/// structured case label. Bounded to the label itself; no scanning of the
/// input bytes.
fn label_decimal(case: &str, tag: &str) -> Option<usize> {
    let start = case.find(tag)?.checked_add(tag.len())?;
    let rest = case.get(start..)?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest.get(..end)?.parse().ok()
}

/// Parse the exactly-two-hex-digit value after `/byte=0x` in a structured
/// case label.
fn label_byte(case: &str) -> Option<u8> {
    const TAG: &str = "/byte=0x";
    let start = case.find(TAG)?.checked_add(TAG.len())?;
    let hex = case.get(start..)?.get(..2)?;
    u8::from_str_radix(hex, 16).ok()
}

/// Run `body` on a named worker thread with a large stack, bounded by the
/// 2-second watchdog. Every failure path (spawn failure, timeout, worker
/// panic, disconnected/no-report) carries the uniform diagnostic
/// `case=... offset=... byte=... input=<hex>` (hex bounded to 128 bytes).
pub fn watched<T: Send + 'static>(
    case: &str,
    bytes: &[u8],
    body: impl FnOnce(&[u8]) -> T + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    let owned = bytes.to_vec();
    let worker = std::thread::Builder::new()
        .name(case.to_string())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let _ = tx.send(body(&owned));
        })
        .unwrap_or_else(|err| {
            panic!(
                "cannot spawn decode worker: {err}; {}",
                diag(case, None, None, bytes)
            )
        });
    match rx.recv_timeout(WATCHDOG) {
        Ok(value) => {
            worker.join().unwrap_or_else(|panic| {
                panic!(
                    "decode worker panicked: {panic:?}; {}",
                    diag(case, None, None, bytes)
                )
            });
            value
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
            "watchdog: hostile preflight case exceeded 2 seconds; \
             a CPU loop that never awaits cannot be preempted by this watchdog; {}",
            diag(case, None, None, bytes),
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            worker.join().unwrap_or_else(|panic| {
                panic!(
                    "decode worker panicked without reporting: {panic:?}; {}",
                    diag(case, None, None, bytes)
                )
            });
            panic!(
                "decode worker ended without reporting; {}",
                diag(case, None, None, bytes)
            );
        }
    }
}

/// Bounded hex diagnostics: at most 128 bytes of the input.
pub fn hex_head(bytes: &[u8]) -> String {
    let head = &bytes[..bytes.len().min(128)];
    let mut out = String::with_capacity(head.len() * 2);
    for byte in head {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Test-only deterministic PRNG (xorshift64), fixed seeds, no dependency.
pub struct Xorshift(u64);

impl Xorshift {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub fn fill(&mut self, buf: &mut [u8]) {
        for byte in buf.iter_mut() {
            *byte = self.next_u64().to_le_bytes()[0];
        }
    }
}

/// Exhaustive-class documentation for `rmp_serde::decode::Error`: every
/// variant is a typed refusal. Hostile tests match each variant explicitly
/// (see `assert_sweep_refusal_class` there); [`is_cap_refusal`] distinguishes
/// the cap class for the true over-cap assertions.
///
/// Cap refusal class: raised through `serde::de::Error::custom`, which
/// rmp-serde surfaces as the `Syntax` variant ("decode cap exceeded: ..."
/// in the preflight, "... the decode cap of 1000 alias entries" in
/// decode_caps.rs:55/118/169). Checked by variant + message kind, never a
/// bare Display prefix.
pub fn is_cap_refusal(error: &rmp_serde::decode::Error) -> bool {
    matches!(
        error,
        rmp_serde::decode::Error::Syntax(msg) if msg.contains("decode cap")
    )
}

pub fn decode_typed(bytes: &[u8]) -> Result<DbRequest, rmp_serde::decode::Error> {
    rmp_serde::from_slice(bytes)
}

/// Decoded-value equality for `DbRequest` (which derives no `Eq`/`PartialEq`):
/// both sides are pattern-matched as `Execute` and the typed fields are
/// compared (`BatchRequest` derives `PartialEq`).
fn same_execute(a: &DbRequest, b: &DbRequest) -> bool {
    match (a, b) {
        (
            DbRequest::Execute {
                query_version: v1,
                db: d1,
                batch: b1,
            },
            DbRequest::Execute {
                query_version: v2,
                db: d2,
                batch: b2,
            },
        ) => v1 == v2 && d1 == d2 && b1 == b2,
        _ => false,
    }
}

/// Stability oracle for an accepted body: typed decode, re-encode, decode
/// again. The two DECODED VALUES must agree field-by-field (`DbRequest`
/// has no `Eq`, so `same_execute` compares the typed `Execute` fields per
/// producer); the canonical re-encodings are separately compared
/// byte-for-byte. MessagePack has no checksum, so a mutated value can be a
/// different valid value; stability, not seed equality, is the oracle.
pub fn stable_under_reencode(bytes: &[u8]) -> bool {
    let Ok(first) = rmp_serde::from_slice::<DbRequest>(bytes) else {
        return false;
    };
    let Ok(re1) = rmp_serde::to_vec_named(&first) else {
        return false;
    };
    let Ok(second) = rmp_serde::from_slice::<DbRequest>(&re1) else {
        return false;
    };
    if !same_execute(&first, &second) {
        return false;
    }
    rmp_serde::to_vec_named(&second).is_ok_and(|re2| re1 == re2)
}

/// Canonical-encoding oracle for a producer seed: the decoded value
/// re-encodes to exactly the producer bytes.
pub fn reencode_matches(bytes: &[u8]) -> bool {
    let Ok(decoded) = rmp_serde::from_slice::<DbRequest>(bytes) else {
        return false;
    };
    rmp_serde::to_vec_named(&decoded).is_ok_and(|re| re == bytes)
}

/// Seed-control oracle: the decoded value compared against the actual
/// producer value. `DbRequest` has no `PartialEq`, so the `Execute` variant
/// is pattern-matched and its fields compared (`BatchRequest` derives
/// `PartialEq`).
pub fn decoded_execute_matches(bytes: &[u8], producer: &DbRequest) -> bool {
    let Ok(decoded) = rmp_serde::from_slice::<DbRequest>(bytes) else {
        return false;
    };
    same_execute(&decoded, producer)
}

pub fn queries_map(n: usize) -> TMap<String, QueryEntry> {
    (0..n)
        .map(|i| (format!("a{i}"), QueryEntry::from(ReadQuery::new("t"))))
        .collect()
}

pub fn epochs_map(n: usize) -> TMap<String, u64> {
    (0..n).map(|i| (format!("r{i}"), i as u64)).collect()
}

fn base_batch() -> BatchRequest {
    BatchRequest {
        id: QueryValue::Null,
        name: None,
        transactional: false,
        isolation: None::<IsolationLevel>,
        durability: None::<RequestDurability>,
        index_visibility: None::<IndexVisibility>,
        visibility_wait: None::<VisibilityWait>,
        queries: queries_map(2),
        return_all: true,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: shamir_collections::new_map(),
        result_encoding: ResultEncoding::default(),
    }
}

pub fn seed_batch() -> BatchRequest {
    base_batch()
}

fn encode(request: &DbRequest) -> Vec<u8> {
    rmp_serde::to_vec_named(request).expect("the crate's own encoder serializes its own DTO")
}

/// The producer the client actually sends: `DbRequest::Execute`.
fn execute(batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x".to_string(),
        batch,
    }
}

/// Seed with an explicit `return_only` list (exercises the capped-sequence
/// walk of the preflight).
fn queries_batch() -> BatchRequest {
    let mut batch = seed_batch();
    batch.return_all = false;
    batch.return_only = Some(vec!["a0".to_string(), "a1".to_string()]);
    batch
}

/// Seed with a nested sub-batch: a `BatchOp::Batch(SubBatchOp)` whose inner
/// `batch` walks the preflight's `Shape::Op` branch, under the Request-level
/// `batch` envelope.
fn nested_batch() -> BatchRequest {
    let mut batch = seed_batch();
    let mut queries = shamir_collections::new_map();
    queries.insert(
        "sub".to_string(),
        QueryEntry {
            op: BatchOp::Batch(SubBatchOp {
                batch: seed_batch(),
                bind: shamir_collections::new_map(),
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    batch.queries = queries;
    batch
}

/// Seed containing ALL THREE capped collections non-empty: `batch.queries`
/// (2 entries), `batch.return_only` (2 entries), `batch.interner_epochs`
/// (2 entries). Used by the locator self-check.
pub fn full_seed() -> Vec<u8> {
    let mut batch = queries_batch();
    batch.interner_epochs = epochs_map(2);
    encode(&execute(batch))
}

/// Primary seed: the real request envelope the client sends.
pub fn request_seed() -> Vec<u8> {
    encode(&execute(seed_batch()))
}

/// Seed exercising the capped `queries` map plus `return_only` sequence.
pub fn queries_seed() -> Vec<u8> {
    encode(&execute(queries_batch()))
}

/// Nested sub-batch seed (exercises the `Op` walk of the preflight).
pub fn nested_seed() -> Vec<u8> {
    encode(&execute(nested_batch()))
}

/// The accepted seeds: static case name, canonical producer bytes, and the
/// actual producer value for decoded-value comparison.
pub fn seed_cases() -> Vec<(&'static str, Vec<u8>, DbRequest)> {
    vec![
        ("q302_seed_execute", request_seed(), execute(seed_batch())),
        (
            "q302_seed_execute_return_only",
            queries_seed(),
            execute(queries_batch()),
        ),
        (
            "q302_seed_execute_nested_batch",
            nested_seed(),
            execute(nested_batch()),
        ),
    ]
}

/// Real `DbRequest::Execute` payload whose `batch.return_only` array holds
/// `n` entries.
pub fn over_cap_return_only_wire(n: usize) -> Vec<u8> {
    let mut batch = seed_batch();
    batch.return_all = false;
    batch.return_only = Some((0..n).map(|i| format!("a{i}")).collect());
    encode(&execute(batch))
}

/// ---- Minimal valid last-field producers (declared-count inflation) ----
///
/// The full `BatchRequest` layout has FOLLOWING SIBLINGS after each capped
/// collection (`return_all` after `queries`, `limits` after `return_only`,
/// `result_encoding` after `interner_epochs`), so inflating the declared
/// count of a mid-body collection is ambiguous: the preflight can consume a
/// sibling as the extra "entry" (for queries, `return_all` becomes the
/// 1001st map key and the walk reports a cap `Syntax` instead of a missing
/// marker). Each producer below is therefore a valid MINIMAL
/// `DbRequest::Execute` wire shape whose SELECTED collection is the LAST
/// pair of the encoded `batch` map — every omitted field has a real serde
/// default on `BatchRequest`, so the unmodified at-cap seed both passes the
/// preflight AND typed-decodes to the full DTO. Test-only `Serialize`
/// structs over crate-owned DTO values; no hand-typed bytes, no new
/// dependencies. After the selected collection the input ENDS, so an
/// inflated declared count can only fail at the MISSING NEXT MARKER
/// (`InvalidMarkerRead`) on both the preflight and the typed decode.
///
/// Minimal `batch` whose LAST pair is `queries`.
#[derive(Serialize)]
struct LastQueriesBatchWire {
    id: QueryValue,
    queries: TMap<String, QueryEntry>,
}

/// Minimal `batch` whose LAST pair is `return_only` (a small REQUIRED
/// `queries` map precedes it).
#[derive(Serialize)]
struct LastReturnOnlyBatchWire {
    id: QueryValue,
    queries: TMap<String, QueryEntry>,
    return_only: Vec<String>,
}

/// Minimal `batch` whose LAST pair is `interner_epochs`.
#[derive(Serialize)]
struct LastEpochsBatchWire {
    id: QueryValue,
    queries: TMap<String, QueryEntry>,
    interner_epochs: TMap<String, u64>,
}

/// Envelope mirroring the real `DbRequest::Execute` wire layout.
#[derive(Serialize)]
struct LastFieldEnvelope<B> {
    op: &'static str,
    query_version: u32,
    db: &'static str,
    batch: B,
}

fn last_field_execute<B: Serialize>(batch: B) -> Vec<u8> {
    rmp_serde::to_vec_named(&LastFieldEnvelope {
        op: "execute",
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x",
        batch,
    })
    .expect("the crate's own encoder serializes the minimal last-field producer")
}

/// Valid minimal Execute wire whose `batch` is exactly `{id, queries}` with
/// the `queries` map (n entries) LAST: after the n real entries the input
/// ends, so an inflated declared count fails at the missing next marker.
pub fn last_queries_wire(n: usize) -> Vec<u8> {
    last_field_execute(LastQueriesBatchWire {
        id: QueryValue::Null,
        queries: queries_map(n),
    })
}

/// Valid minimal Execute wire whose `batch` is `{id, queries(1),
/// return_only}` with the `return_only` array (n items) LAST.
pub fn last_return_only_wire(n: usize) -> Vec<u8> {
    last_field_execute(LastReturnOnlyBatchWire {
        id: QueryValue::Null,
        queries: queries_map(1),
        return_only: (0..n).map(|i| format!("a{i}")).collect(),
    })
}

/// Valid minimal Execute wire whose `batch` is `{id, queries(1),
/// interner_epochs}` with the `interner_epochs` map (n entries) LAST.
pub fn last_epochs_wire(n: usize) -> Vec<u8> {
    last_field_execute(LastEpochsBatchWire {
        id: QueryValue::Null,
        queries: queries_map(1),
        interner_epochs: epochs_map(n),
    })
}

/// Duplicate keys cannot exist in a typed `TMap`, so wire-faithful custom
/// `Serialize` producers are the only source of duplicate-alias payloads.
/// All values come from the crate's own DTOs.
pub struct DupQueries(pub usize);

impl Serialize for DupQueries {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map((0..self.0).map(|_| ("dup", QueryEntry::from(ReadQuery::new("t")))))
    }
}

/// Inner sub-batch wire carrying `n` duplicate queries keys inside a
/// nested `SubBatchOp.batch`.
#[derive(Serialize)]
struct DupNestedBatchWire {
    id: QueryValue,
    queries: DupQueries,
}

/// The nested `QueryEntry`: the op map `{"batch": <sub-batch>}`
/// (`BatchOp::Batch` discriminant; `return_result` is defaulted).
#[derive(Serialize)]
struct DupNestedEntry {
    batch: DupNestedBatchWire,
}

/// The top-level `batch.queries` map: alias "sub" → the nested entry.
#[derive(Serialize)]
struct DupNestedQueries {
    sub: DupNestedEntry,
}

#[derive(Serialize)]
struct DupNestedTop {
    id: QueryValue,
    queries: DupNestedQueries,
}

#[derive(Serialize)]
struct DupNestedEnvelope {
    op: &'static str,
    query_version: u32,
    db: &'static str,
    batch: DupNestedTop,
}

/// Wire request whose NESTED sub-batch (`batch.queries["sub"].batch`)
/// queries map holds `n` wire entries all sharing the alias "dup". The
/// raw preflight counts them (Shape::Op → "batch" → Shape::Batch →
/// queries), while typed decoding buffers the nested `BatchOp` into a
/// `QueryValue` first, which collapses duplicates before any typed cap.
pub fn nested_dup_queries_wire(n: usize) -> Vec<u8> {
    rmp_serde::to_vec_named(&DupNestedEnvelope {
        op: "execute",
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x",
        batch: DupNestedTop {
            id: QueryValue::Null,
            queries: DupNestedQueries {
                sub: DupNestedEntry {
                    batch: DupNestedBatchWire {
                        id: QueryValue::Null,
                        queries: DupQueries(n),
                    },
                },
            },
        },
    })
    .expect("the crate's own encoder serializes the nested duplicate-key producer")
}

/// Wire request whose `batch.queries` map holds `n` wire entries all
/// sharing the alias "dup". The raw preflight counts them, while the typed
/// decode refuses the duplicates at decode_caps.rs:52-56 before any
/// collapse. Values are the crate's own `QueryEntry` DTO.
#[derive(Serialize)]
struct DupBatchWire {
    id: QueryValue,
    queries: DupQueries,
}

#[derive(Serialize)]
struct DupEnvelope {
    op: &'static str,
    query_version: u32,
    db: &'static str,
    batch: DupBatchWire,
}

pub fn dup_queries_wire(n: usize) -> Vec<u8> {
    rmp_serde::to_vec_named(&DupEnvelope {
        op: "execute",
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "x",
        batch: DupBatchWire {
            id: QueryValue::Null,
            queries: DupQueries(n),
        },
    })
    .expect("the crate's own encoder serializes the duplicate-key producer")
}

/// Envelope for [`depth_wire`]: a shallow, structurally located field the
/// preflight skips with `IgnoredAny`. Produced by the crate's own encoder —
/// no hand-authored wire bytes.
#[derive(Serialize)]
struct ShallowBlobWire {
    blob: QueryValue,
}

/// Wire request with `n` levels of TRULY NESTED single-element arrays inside
/// an unknown key the preflight skips with `IgnoredAny`
/// (wire_preflight.rs:44-46). Construction is ITERATIVE on the ordinary
/// test stack: `[QueryValue::Null]` is serialized ONCE by this crate's own
/// serializer, its array header is PARSED out of those serializer-produced
/// bytes with the existing structural header parser ([`read_header`]), and
/// ONLY that serializer-produced header is repeated `n` times, followed by
/// the serializer-produced `QueryValue::Null` leaf — one array opening
/// another, so nesting depth (not sibling count) grows with `n`. The nested
/// bytes are spliced at the structurally located `blob` value offset of the
/// serializer-produced shallow envelope `{"blob": nil}`. No recursive
/// fixture construction and no hand-typed MessagePack bytes: every byte
/// originates from the crate's serializer.
pub fn depth_wire(n: u32) -> Vec<u8> {
    let frame = rmp_serde::to_vec_named(&[QueryValue::Null][..])
        .expect("the crate's own encoder serializes the single-array frame");
    let header = read_header(&frame, 0)
        .expect("the serializer-produced frame must begin with an array header");
    // Serializer-produced header bytes only (no hand-typed markers), and the
    // serializer-produced leaf they open.
    let head = frame
        .get(..header.len)
        .expect("the parsed header length is inside the frame");
    let leaf = frame
        .get(header.len..)
        .expect("the frame carries a leaf after its array header");
    let shallow = rmp_serde::to_vec_named(&ShallowBlobWire {
        blob: QueryValue::Null,
    })
    .expect("the crate's own encoder serializes the shallow envelope");
    let pos = find_value_pos(&shallow, &["blob"]).expect("'blob' must be located structurally");
    let head_len = usize::try_from(n)
        .ok()
        .and_then(|count| count.checked_mul(head.len()))
        .expect("nested header repetition fits usize");
    let mut out = Vec::with_capacity(
        pos.checked_add(head_len)
            .and_then(|capacity| capacity.checked_add(leaf.len()))
            .expect("capacity does not overflow usize"),
    );
    out.extend_from_slice(&shallow[..pos]);
    for _ in 0..n {
        out.extend_from_slice(head); // each header opens a nested array
    }
    out.extend_from_slice(leaf);
    out
}

/// Compact VALID request (a real DTO encoding) with a tiny body: empty
/// `queries`, no `return_only`, empty `interner_epochs`. Because those
/// later fields are empty, the wire ENDS with the `result_encoding` string
/// ("name"), so that string has ZERO bytes after it — a rewritten declared
/// length of 1 exceeds the remaining bytes and fits even str8's u8 width.
pub fn compact_seed() -> Vec<u8> {
    let mut batch = seed_batch();
    batch.queries = shamir_collections::new_map();
    batch.return_all = false;
    batch.return_only = None;
    encode(&execute(batch))
}

/// Compact VALID request whose `batch.id` carries a real encoder-emitted
/// binary payload: `QueryValue::Bin` serializes via
/// `serializer.serialize_bytes` (shamir-types value.rs:73), which the real
/// MessagePack encoder emits as bin16 for lengths > 255 and bin32 for
/// lengths > 65535. `len` selects which bin form the encoder produces.
pub fn compact_seed_with_bin(len: usize) -> Vec<u8> {
    let mut batch = seed_batch();
    batch.queries = shamir_collections::new_map();
    batch.return_all = false;
    batch.return_only = None;
    batch.id = QueryValue::Bin(vec![0xa5; len]);
    encode(&execute(batch))
}

/// Parse the one-entry wire map's ROOT map header (a self-check that the
/// producer really emitted a map, and the source of the pair-body split).
fn tail_bin_pair_wire() -> Vec<u8> {
    let pair: TMap<String, QueryValue> =
        [("tail_bin".to_string(), QueryValue::Bin(vec![0xa5; 16]))]
            .into_iter()
            .collect();
    let wire = rmp_serde::to_vec_named(&pair)
        .expect("the crate's own encoder serializes the one-pair map");
    let root = root_header(&wire).expect("the one-pair map header parses");
    assert!(
        root.is_map && root.declared == 1,
        "the producer must emit exactly one map pair"
    );
    wire
}

/// Compact VALID request with a REAL request-level unknown key appended as
/// the LAST wire pair: the compact Execute seed's root map header is
/// PARSED (never scanned), its declared count is increased by one by
/// rewriting the parsed header (widest 32-bit map form), and the pair body
/// of an encoder-serialized one-entry `TMap<String, QueryValue>` — value
/// `QueryValue::Bin`, emitted by the real encoder as bin8 (≤255 bytes) —
/// is appended after it, excluding that map's own header. The preflight
/// recognizes the real `batch` and skips the final unknown `tail_bin` via
/// `IgnoredAny`, reaching the serialized bin8 value at end-of-input.
pub fn compact_seed_with_bin8_tail() -> Vec<u8> {
    let body = compact_seed();
    let one = tail_bin_pair_wire();
    let base = root_header(&body).expect("the compact seed root map header parses");
    assert!(base.is_map, "the compact seed root must parse as a map");
    let pair = root_header(&one).expect("the one-pair map root header parses");
    let mut out = inflate_collection(
        &body,
        &base,
        u32::try_from(base.declared + 1).expect("root count + 1 fits u32"),
    )
    .expect("the root header rewrite succeeds");
    // The one-pair map's pair body, EXCLUDING its map header.
    let start = pair
        .pos
        .checked_add(pair.len)
        .expect("pair body start does not overflow usize");
    out.extend_from_slice(one.get(start..).expect("pair body"));
    out
}

fn u16_at(bytes: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*bytes.get(pos)?, *bytes.get(pos + 1)?]))
}

fn u32_at(bytes: &[u8], pos: usize) -> Option<u32> {
    Some(u32::from_be_bytes([
        *bytes.get(pos)?,
        *bytes.get(pos + 1)?,
        *bytes.get(pos + 2)?,
        *bytes.get(pos + 3)?,
    ]))
}

/// Parse the root (byte-0) map/array header.
pub fn root_header(bytes: &[u8]) -> Option<Header> {
    read_header(bytes, 0)
}

/// `u32` → `usize` for length fields. `usize::from(u32)` does not exist in
/// std, so every conversion goes through the checked form; on this crate's
/// 64-bit test targets a u32 length always fits, and on a hypothetical
/// 16-bit target the conversion fails cleanly (`None`) instead of
/// truncating.
fn usize_of_u32(value: u32) -> Option<usize> {
    usize::try_from(value).ok()
}

/// One parsed MessagePack map/array header.
pub struct Header {
    pub is_map: bool,
    pub declared: u64,
    /// Byte offset of the first header byte.
    pub pos: usize,
    /// Header length in bytes.
    pub len: usize,
}

/// Parse the map/array header at `pos` (fix, 16 and 32 forms).
fn read_header(bytes: &[u8], pos: usize) -> Option<Header> {
    let marker = *bytes.get(pos)?;
    match marker {
        0x80..=0x8f => Some(Header {
            is_map: true,
            declared: u64::from(marker & 0x0f),
            pos,
            len: 1,
        }),
        0xde => Some(Header {
            is_map: true,
            declared: u64::from(u16_at(bytes, pos + 1)?),
            pos,
            len: 3,
        }),
        0xdf => Some(Header {
            is_map: true,
            declared: u64::from(u32_at(bytes, pos + 1)?),
            pos,
            len: 5,
        }),
        0x90..=0x9f => Some(Header {
            is_map: false,
            declared: u64::from(marker & 0x0f),
            pos,
            len: 1,
        }),
        0xdc => Some(Header {
            is_map: false,
            declared: u64::from(u16_at(bytes, pos + 1)?),
            pos,
            len: 3,
        }),
        0xdd => Some(Header {
            is_map: false,
            declared: u64::from(u32_at(bytes, pos + 1)?),
            pos,
            len: 5,
        }),
        _ => None,
    }
}

/// Structural MessagePack walker: returns the byte offset just past the
/// value starting at `pos`. Containers parse their DECLARED count of
/// members — a map skips BOTH the key and the associated value of each
/// pair, an array skips each item — with checked arithmetic and bounds
/// checks at every step; a declared member count larger than the actual
/// body yields `None` once the bytes run out.
fn skip_value(bytes: &[u8], pos: usize) -> Option<usize> {
    if pos >= bytes.len() {
        return None;
    }
    if let Some(header) = read_header(bytes, pos) {
        let mut end = pos.checked_add(header.len)?;
        for _ in 0..header.declared {
            end = skip_value(bytes, end)?; // key
            if header.is_map {
                end = skip_value(bytes, end)?; // associated value
            }
        }
        return (end <= bytes.len()).then_some(end);
    }
    let marker = *bytes.get(pos)?;
    let mut end = pos.checked_add(1)?;
    end = match marker {
        // fixstr / str8 / str16 / str32
        0xa0..=0xbf => end.checked_add(usize::from(marker & 0x1f))?,
        0xd9 => end.checked_add(usize::from(*bytes.get(pos + 1)?))?,
        0xda => end.checked_add(usize::from(u16_at(bytes, pos + 1)?))?,
        0xdb => end.checked_add(usize_of_u32(u32_at(bytes, pos + 1)?)?)?,
        // bin8 / bin16 / bin32
        0xc4 => end.checked_add(usize::from(*bytes.get(pos + 1)?))?,
        0xc5 => end.checked_add(usize::from(u16_at(bytes, pos + 1)?))?,
        0xc6 => end.checked_add(usize_of_u32(u32_at(bytes, pos + 1)?)?)?,
        // ext8 / ext16 / ext32: type byte + data
        0xc7 => end.checked_add(2usize.checked_add(usize::from(*bytes.get(pos + 1)?))?)?,
        0xc8 => end.checked_add(3usize.checked_add(usize::from(u16_at(bytes, pos + 1)?))?)?,
        0xc9 => end.checked_add(5usize.checked_add(usize_of_u32(u32_at(bytes, pos + 1)?)?)?)?,
        // fixext1/2/4/8/16: type byte + data
        0xd4 => end.checked_add(2)?,
        0xd5 => end.checked_add(3)?,
        0xd6 => end.checked_add(5)?,
        0xd7 => end.checked_add(9)?,
        0xd8 => end.checked_add(17)?,
        // float32 / float64
        0xca => end.checked_add(4)?,
        0xcb => end.checked_add(8)?,
        // uint8/16/32/64
        0xcc => end.checked_add(1)?,
        0xcd => end.checked_add(2)?,
        0xce => end.checked_add(4)?,
        0xcf => end.checked_add(8)?,
        // int8/16/32/64
        0xd0 => end.checked_add(1)?,
        0xd1 => end.checked_add(2)?,
        0xd2 => end.checked_add(4)?,
        0xd3 => end.checked_add(8)?,
        // positive fixint, nil, false, true, negative fixint
        0x00..=0x7f | 0xc0 | 0xc2 | 0xc3 | 0xe0..=0xff => end,
        // 0xc1 (never-used code) and any other marker: not a value.
        _ => return None,
    };
    (end <= bytes.len()).then_some(end)
}

fn string_at(bytes: &[u8], pos: usize) -> Option<String> {
    let marker = *bytes.get(pos)?;
    let (len, hdr) = match marker {
        0xa0..=0xbf => (usize::from(marker & 0x1f), 1),
        0xd9 => (usize::from(*bytes.get(pos + 1)?), 2),
        0xda => (usize::from(u16_at(bytes, pos + 1)?), 3),
        0xdb => (usize_of_u32(u32_at(bytes, pos + 1)?)?, 5),
        _ => return None,
    };
    let start = pos.checked_add(hdr)?;
    let slice = bytes.get(start..start.checked_add(len)?)?;
    String::from_utf8(slice.to_vec()).ok()
}

/// Walk a map at `pos` along `path` of string keys; returns the byte offset
/// of the VALUE under the full path. Non-string keys are skipped as values,
/// not fatal.
fn find_in_map(bytes: &[u8], path: &[&str], pos: usize) -> Option<usize> {
    let header = read_header(bytes, pos)?;
    if !header.is_map {
        return None;
    }
    let mut cursor = pos.checked_add(header.len)?;
    for _ in 0..header.declared {
        let key_end = skip_value(bytes, cursor)?;
        if let Some(key) = string_at(bytes, cursor) {
            if key == path[0] {
                return if path.len() == 1 {
                    Some(key_end)
                } else {
                    find_in_map(bytes, &path[1..], key_end)
                };
            }
        }
        cursor = skip_value(bytes, key_end)?;
    }
    None
}

/// Locate the collection header selected by `path` of map keys, starting at
/// the top-level request map. Parses the real MessagePack structure; raw
/// bytes are never scanned.
pub fn find_collection(bytes: &[u8], path: &[&str]) -> Option<Header> {
    let pos = find_in_map(bytes, path, 0)?;
    read_header(bytes, pos)
}

/// Byte offset of the value selected by `path` of map keys.
pub fn find_value_pos(bytes: &[u8], path: &[&str]) -> Option<usize> {
    find_in_map(bytes, path, 0)
}

/// String/binary header families exercised by declared-length inflation.
#[derive(Clone, Copy)]
pub enum StrBinKind {
    Str8,
    Str16,
    Str32,
    Bin8,
    Bin16,
    Bin32,
}

/// Parse the string/binary header ACTUALLY PRESENT at `pos` from the bytes
/// (real marker parsing, no scanning): `(declared length, header length)`.
/// Covers fixstr (the producers' short fields) and the str8/16/32,
/// bin8/16/32 forms written by [`inflate_string_len`].
pub fn strbin_header_at(bytes: &[u8], pos: usize) -> Option<(u64, usize)> {
    let marker = *bytes.get(pos)?;
    match marker {
        0xa0..=0xbf => Some((u64::from(marker & 0x1f), 1)),
        0xd9 | 0xc4 => Some((u64::from(*bytes.get(pos + 1)?), 2)),
        0xda | 0xc5 => Some((u64::from(u16_at(bytes, pos + 1)?), 3)),
        0xdb | 0xc6 => Some((u64::from(u32_at(bytes, pos + 1)?), 5)),
        _ => None,
    }
}

/// Rewrite the declared length of the string/binary value at `path` to one
/// larger than the bytes remaining after that value, so the DECLARED length
/// exceeds the actual body (inflation). The old header is PARSED (real
/// marker parsing — fixstr, str8/16/32, bin8/16/32), and the new declared
/// length must fit the selected header width exactly: if it does not fit,
/// this returns `None` instead of writing a truncated low byte (a wrapped
/// count would NOT prove a declared length beyond the remaining bytes).
pub fn inflate_string_len(bytes: &[u8], path: &[&str], kind: StrBinKind) -> Option<Vec<u8>> {
    let pos = find_value_pos(bytes, path)?;
    let (marker, hdr_len, max_len) = match kind {
        StrBinKind::Str8 => (0xd9, 2usize, u64::from(u8::MAX)),
        StrBinKind::Str16 => (0xda, 3, u64::from(u16::MAX)),
        StrBinKind::Str32 => (0xdb, 5, u64::from(u32::MAX)),
        StrBinKind::Bin8 => (0xc4, 2, u64::from(u8::MAX)),
        StrBinKind::Bin16 => (0xc5, 3, u64::from(u16::MAX)),
        StrBinKind::Bin32 => (0xc6, 5, u64::from(u32::MAX)),
    };
    let (_, old_hdr_len) = strbin_header_at(bytes, pos)?;
    let remaining = bytes.len().checked_sub(pos)?.checked_sub(old_hdr_len)?;
    let declared = u64::from(u32::try_from(remaining.checked_add(1)?).ok()?);
    if declared > max_len {
        // Widening the declared length beyond this header's width would wrap
        // and no longer exceed the remaining bytes.
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() + hdr_len - old_hdr_len);
    out.extend_from_slice(bytes.get(..pos)?);
    out.push(marker);
    let width = hdr_len - 1;
    out.extend_from_slice(&declared.to_be_bytes()[8 - width..]);
    out.extend_from_slice(bytes.get(pos.checked_add(old_hdr_len)?..)?);
    Some(out)
}

/// Rewrite the declared count of `header` to `new_count` using the widest
/// (32-bit) header form, keeping the body bytes unchanged.
pub fn inflate_collection(bytes: &[u8], header: &Header, new_count: u32) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len() + 4);
    out.extend_from_slice(bytes.get(..header.pos)?);
    out.push(if header.is_map { 0xdf } else { 0xdd });
    out.extend_from_slice(&new_count.to_be_bytes());
    out.extend_from_slice(bytes.get(header.pos.checked_add(header.len)?..)?);
    Some(out)
}
