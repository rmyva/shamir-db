//! Test-only harness for hostile-input preflight tests (task #2166).
//! Deterministic xorshift PRNG, named watchdog workers, seed producers
//! (rmp_serde encodings of this crate's own DTOs only), a structural
//! MessagePack header locator/rewriter (structure-aware `skip_value`:
//! maps skip BOTH the key and the value of every pair, arrays skip every
//! item), and typed-refusal checks. No hand-typed seed bytes: every seed
//! is serialized from crate types.

use serde::ser::SerializeMap;
use serde::Serialize;

use shamir_collections::TMap;
use shamir_types::types::value::QueryValue;

use crate::batch::{
    BatchLimits, BatchOp, BatchRequest, IndexVisibility, IsolationLevel, QueryEntry,
    RequestDurability, SubBatchOp, VisibilityWait,
};
use crate::read::OpSlot;
use crate::wire::{
    codec::{wire_decode, wire_encode, StrictIdsError},
    DbRequest, CURRENT_QUERY_LANG_VERSION,
};

pub(crate) use super::wire_bytes::*;

/// Cap source: `MAX_ALIAS_ENTRIES = BatchLimits::CEILING.max_queries` at
/// numeric_caps.rs:55, fixed to 1000 at batch_limits.rs. The numeric alias
/// walk counts entries BEFORE materializing any value (numeric_caps.rs
/// `count_alias_map` / `count_return_only`), so the documented cap is
/// enforced before any proportional allocation.
pub const CAP: usize = BatchLimits::CEILING.max_queries;

/// 2-second watchdog for every synchronous case. Note: a CPU loop that
/// never awaits cannot be preempted by this watchdog; it only detects a
/// worker that never reports (including stack overflow, which kills the
/// worker thread).
const WATCHDOG: std::time::Duration = std::time::Duration::from_secs(2);

/// Workers exercise both bounds: the numeric raw walk is bounded by
/// `MAX_RAW_WIRE_DEPTH = 256` (raw_cursor.rs:28) and the typed rmp-serde
/// decode by its default 1024-frame depth limit; 32 MiB keeps every frame
/// well inside the guard page budget.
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
    wire_decode(bytes).map_err(|error| match error {
        StrictIdsError::Decode(error) => error,
        other => rmp_serde::decode::Error::Syntax(other.to_string()),
    })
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
    let Ok(first) = wire_decode::<DbRequest>(bytes) else {
        return false;
    };
    let Ok(re1) = wire_encode(&first) else {
        return false;
    };
    let Ok(second) = wire_decode::<DbRequest>(&re1) else {
        return false;
    };
    if !same_execute(&first, &second) {
        return false;
    }
    wire_encode(&second).is_ok_and(|re2| re1 == re2)
}

/// Canonical-encoding oracle for a producer seed: the decoded value
/// re-encodes to exactly the producer bytes.
pub fn reencode_matches(bytes: &[u8]) -> bool {
    let Ok(decoded) = wire_decode::<DbRequest>(bytes) else {
        return false;
    };
    wire_encode(&decoded).is_ok_and(|re| re == bytes)
}

/// Seed-control oracle: the decoded value compared against the actual
/// producer value. `DbRequest` has no `PartialEq`, so the `Execute` variant
/// is pattern-matched and its fields compared (`BatchRequest` derives
/// `PartialEq`).
pub fn decoded_execute_matches(bytes: &[u8], producer: &DbRequest) -> bool {
    let Ok(decoded) = wire_decode::<DbRequest>(bytes) else {
        return false;
    };
    same_execute(&decoded, producer)
}

pub fn queries_map(n: usize) -> TMap<OpSlot, QueryEntry> {
    (0..n)
        .map(|i| {
            (
                OpSlot(i as u64),
                QueryEntry {
                    op: BatchOp::CancelTx(0),
                    return_result: true,
                    after: Vec::new(),
                    when: None,
                    abort_on_skip: false,
                },
            )
        })
        .collect()
}

pub fn epochs_map(n: usize) -> TMap<String, u64> {
    (0..n).map(|i| (format!("r{i}"), i as u64)).collect()
}

fn base_batch() -> BatchRequest {
    BatchRequest {
        id: 0,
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
        scopes: Vec::new(),
    }
}

pub fn seed_batch() -> BatchRequest {
    base_batch()
}

fn encode(request: &DbRequest) -> Vec<u8> {
    wire_encode(request).expect("the crate's numeric encoder serializes its own DTO")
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
    batch.return_only = Some(vec![OpSlot(0), OpSlot(1)]);
    batch
}

/// Seed with a nested sub-batch: a `BatchOp::Batch(SubBatchOp)` whose inner
/// `batch` walks the preflight's `Shape::Op` branch, under the Request-level
/// `batch` envelope.
fn nested_batch() -> BatchRequest {
    let mut batch = seed_batch();
    let mut queries = shamir_collections::new_map();
    queries.insert(
        OpSlot(1),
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

/// Seed containing the capped collections non-empty: `batch.queries`
/// (2 entries) and `batch.return_only` (2 entries). `interner_epochs`
/// (member 11) is a retired tombstone (design FK1 §B) never emitted by
/// the numeric encoder; the locator self-check locates `batch.limits`
/// as its third map.
pub fn full_seed() -> Vec<u8> {
    encode(&execute(queries_batch()))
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
    batch.return_only = Some((0..n).map(|i| OpSlot(i as u64)).collect());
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
struct LastQueriesBatchWire {
    id: u64,
    queries: TMap<OpSlot, QueryEntry>,
}

impl Serialize for LastQueriesBatchWire {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, &self.queries)?;
        map.end()
    }
}

struct LastReturnOnlyBatchWire {
    id: u64,
    queries: TMap<OpSlot, QueryEntry>,
    return_only: Vec<OpSlot>,
}

impl Serialize for LastReturnOnlyBatchWire {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, &self.queries)?;
        map.serialize_entry(&9u64, &self.return_only)?;
        map.end()
    }
}

struct LastEpochsBatchWire {
    id: u64,
    queries: TMap<OpSlot, QueryEntry>,
    interner_epochs: TMap<String, u64>,
}

impl Serialize for LastEpochsBatchWire {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, &self.queries)?;
        map.serialize_entry(&11u64, &self.interner_epochs)?;
        map.end()
    }
}

/// Numeric DbRequest enum wrapper: `{2: {0: query_version, 1: db, 2: batch}}`.
struct LastFieldEnvelope<B> {
    batch: B,
}

impl<B: Serialize> Serialize for LastFieldEnvelope<B> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct ExecuteFields<'a, B> {
            query_version: u32,
            db: &'static str,
            batch: &'a B,
        }
        let fields = ExecuteFields {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: "x",
            batch: &self.batch,
        };
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&2u64, &fields)?;
        map.end()
    }
}

fn last_field_execute<B: Serialize>(batch: B) -> Vec<u8> {
    wire_encode(&LastFieldEnvelope { batch })
        .expect("the crate's numeric encoder serializes the minimal last-field producer")
}

/// Valid minimal Execute wire whose `batch` is exactly `{id, queries}` with
/// the `queries` map (n entries) LAST: after the n real entries the input
/// ends, so an inflated declared count fails at the missing next marker.
pub fn last_queries_wire(n: usize) -> Vec<u8> {
    last_field_execute(LastQueriesBatchWire {
        id: 0,
        queries: queries_map(n),
    })
}

/// Valid minimal Execute wire whose `batch` is `{id, queries(1),
/// return_only}` with the `return_only` array (n items) LAST.
pub fn last_return_only_wire(n: usize) -> Vec<u8> {
    last_field_execute(LastReturnOnlyBatchWire {
        id: 0,
        queries: queries_map(1),
        return_only: (0..n).map(|i| OpSlot(i as u64)).collect(),
    })
}

/// Valid minimal Execute wire whose `batch` is `{id, queries(1),
/// interner_epochs}` with the `interner_epochs` map (n entries) LAST.
pub fn last_epochs_wire(n: usize) -> Vec<u8> {
    last_field_execute(LastEpochsBatchWire {
        id: 0,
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
        serializer.collect_map((0..self.0).map(|_| {
            (
                OpSlot(1),
                QueryEntry {
                    op: BatchOp::CancelTx(0),
                    return_result: true,
                    after: Vec::new(),
                    when: None,
                    abort_on_skip: false,
                },
            )
        }))
    }
}

/// Inner sub-batch wire carrying `n` duplicate queries keys inside a
/// nested `SubBatchOp.batch`.
struct DupNestedBatchWire {
    id: u64,
    queries: DupQueries,
}

impl Serialize for DupNestedBatchWire {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, &self.queries)?;
        map.end()
    }
}

struct DupNestedEntry(DupNestedBatchWire);

impl Serialize for DupNestedEntry {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct SubBatch<'a>(&'a DupNestedBatchWire);
        impl Serialize for SubBatch<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry(&0u64, self.0)?;
                map.serialize_entry(&1u64, &shamir_collections::new_map::<String, QueryValue>())?;
                map.end()
            }
        }
        struct BatchVariant<'a>(&'a DupNestedBatchWire);
        impl Serialize for BatchVariant<'_> {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&66u64, &SubBatch(self.0))?;
                map.end()
            }
        }
        let mut map = serializer.serialize_map(Some(5))?;
        map.serialize_entry(&0u64, &BatchVariant(&self.0))?;
        map.serialize_entry(&1u64, &true)?;
        map.serialize_entry(&2u64, &Vec::<OpSlot>::new())?;
        map.serialize_entry(&3u64, &Option::<QueryValue>::None)?;
        map.serialize_entry(&4u64, &false)?;
        map.end()
    }
}

struct DupNestedQueries(TMap<OpSlot, DupNestedEntry>);

impl Serialize for DupNestedQueries {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

struct DupNestedTop {
    id: u64,
    queries: DupNestedQueries,
}

impl Serialize for DupNestedTop {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, &self.queries)?;
        map.end()
    }
}

struct DupNestedEnvelope(DupNestedTop);

impl Serialize for DupNestedEnvelope {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Execute<'a> {
            query_version: u32,
            db: &'static str,
            batch: &'a DupNestedTop,
        }
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(
            &2u64,
            &Execute {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "x",
                batch: &self.0,
            },
        )?;
        map.end()
    }
}

/// Wire request whose NESTED sub-batch (`batch.queries[slot].batch`)
/// queries map holds `n` wire entries all sharing the alias "dup". The
/// raw preflight counts them structurally before buffered typed decode.
pub fn nested_dup_queries_wire(n: usize) -> Vec<u8> {
    wire_encode(&DupNestedEnvelope(DupNestedTop {
        id: 0,
        queries: DupNestedQueries(
            [(
                OpSlot(1),
                DupNestedEntry(DupNestedBatchWire {
                    id: 0,
                    queries: DupQueries(n),
                }),
            )]
            .into_iter()
            .collect(),
        ),
    }))
    .expect("the numeric encoder serializes the nested duplicate-key producer")
}

struct DupBatchWire {
    id: u64,
    queries: DupQueries,
}

impl Serialize for DupBatchWire {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, &self.id)?;
        map.serialize_entry(&7u64, &self.queries)?;
        map.end()
    }
}

struct DupEnvelope(DupBatchWire);

impl Serialize for DupEnvelope {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Execute<'a> {
            query_version: u32,
            db: &'static str,
            batch: &'a DupBatchWire,
        }
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(
            &2u64,
            &Execute {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "x",
                batch: &self.0,
            },
        )?;
        map.end()
    }
}

pub fn dup_queries_wire(n: usize) -> Vec<u8> {
    wire_encode(&DupEnvelope(DupBatchWire {
        id: 0,
        queries: DupQueries(n),
    }))
    .expect("the numeric encoder serializes the duplicate-key producer")
}

/// Envelope for [`depth_wire`]: a shallow, structurally located field the
/// preflight skips with `IgnoredAny`. Serialized through an explicit
/// `serialize_map` so the produced bytes are ALWAYS the string-keyed map
/// `{"blob": nil}` (a derived struct would follow the crate's struct
/// encoding mode, which the string-key locator [`find_value_pos`] cannot
/// parse if it is not a map). No hand-authored wire bytes.
struct ShallowBlobWire {
    blob: QueryValue,
}

impl Serialize for ShallowBlobWire {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry("blob", &self.blob)?;
        map.end()
    }
}

/// Wire request with `n` levels of TRULY NESTED single-element arrays inside
/// an unknown key the numeric walk structurally skips via
/// `skip_value_at_depth` (raw_cursor.rs). Construction is ITERATIVE on the ordinary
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
    let frame = wire_encode(&[QueryValue::Null][..])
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
    // NAMED serialization: the fixture is a string-keyed top-level map
    // `{"blob": nil}` (an unknown member the preflight skips with
    // `IgnoredAny`), so the structural locator `find_value_pos` (which walks
    // string map keys) can find the `blob` value. `wire_encode` (the crate's
    // numeric field-ID encoder) would emit a numeric key that
    // `find_value_pos` cannot match; this depth fixture is a depth-walker
    // subject, not a query request, so the named encoder is the right
    // producer here.
    let shallow = rmp_serde::to_vec_named(&ShallowBlobWire {
        blob: QueryValue::Null,
    })
    .expect("the named serializer serializes the shallow envelope");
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
/// `queries`, no `return_only`; the retired tombstone members 11/12
/// (`interner_epochs`/`result_encoding`, design FK1 §B) are never emitted
/// by the numeric encoder, so the wire ends on the `limits` map — the
/// rewritten declared length of 1 exceeds the remaining bytes and fits
/// even str8's u8 width.
pub fn compact_seed() -> Vec<u8> {
    let mut batch = seed_batch();
    batch.queries = shamir_collections::new_map();
    batch.return_all = false;
    batch.return_only = None;
    encode(&execute(batch))
}

/// Compact raw numeric request map whose `batch.id` is deliberately binary.
/// This exercises raw bin handling and typed-decoder refusal.
pub fn compact_seed_with_bin(len: usize) -> Vec<u8> {
    struct BinaryBatch(usize);
    impl Serialize for BinaryBatch {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut map = serializer.serialize_map(Some(3))?;
            map.serialize_entry(&0u64, &QueryValue::Bin(vec![0xa5; self.0]))?;
            map.serialize_entry(&7u64, &shamir_collections::new_map::<OpSlot, QueryEntry>())?;
            map.serialize_entry(&8u64, &false)?;
            map.end()
        }
    }
    struct InvalidIdRequest(usize);
    impl Serialize for InvalidIdRequest {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            #[derive(Serialize)]
            struct Execute<B> {
                query_version: u32,
                db: &'static str,
                batch: B,
            }
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry(
                &2u64,
                &Execute {
                    query_version: CURRENT_QUERY_LANG_VERSION,
                    db: "x",
                    batch: BinaryBatch(self.0),
                },
            )?;
            map.end()
        }
    }
    let wire = wire_encode(&InvalidIdRequest(len))
        .expect("the numeric encoder serializes the raw request map");
    assert!(
        decode_typed(&wire).is_err(),
        "typed request must reject a binary ID"
    );
    wire
}
