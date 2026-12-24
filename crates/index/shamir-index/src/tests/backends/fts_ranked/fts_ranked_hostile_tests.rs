//! Hostile-input tests for `FtsRankedBackend::scan_token_with_values`
//! (task #2171, group E). The decoder reads fixed 8-byte posting payloads
//! (`FtsPostingValue { tf, doc_len }`, two LE `u32`s — see
//! `crate::fts_ranked_backend::POSTING_PAYLOAD_BYTES`) back from the store,
//! so every stored byte is adversary-chosen through a damaged data dir. The
//! payload layout is unchanged by the postcard migration on purpose: the
//! recovery replay path copies posting values as opaque bytes.
//!
//! Seeds come ONLY from the crate's own producer path: `plan_insert` on a
//! deterministic record (`RecordId::from_ts_seq`), applied through the real
//! `apply_index_ops` on the SAME backend/store instance the test then
//! queries (`install_seed`); the hostile bytes then overwrite the exact key
//! the producer emitted, and the public `IndexBackend::lookup` path reaches
//! the private scan decoder. No hand-made payloads, no guessed key
//! bytes, and the seeded index stats (`BumpFtsStats`) are always present.
//!
//! Oracles: a typed `IndexError::Backend` refusal (variant, never Display)
//! or a documented `Ok`. For an 8-byte mutated payload the outcome is fully
//! determined by the two LE `u32`s the bytes parse to (the real wire
//! layout, verified by the control test): valid invariants -> `Ok` whose
//! row score equals the crate's own `bm25::term_score` over those values
//! (decode/re-encode stability), invalid -> `Backend` refusal. A nonempty
//! producer value always has len != 8 or a bad payload after any real
//! change, so a decode equal to the seed after a byte change is impossible
//! here; the trailing-byte leniency instead manifests as the length guard
//! refusing, asserted as its own case.
//!
//! Allocation bound derivation: `scan_token_with_values` reserves
//! `Vec::with_capacity(16)` postings (~16 * 24 B = 384 B) plus key/prefix
//! scratch; the posting payload is fixed 8 B with NO input-driven
//! reservation; the rest is futures plumbing. 64 KiB leaves two orders of
//! margin and is derived, not guessed. The crate's single
//! `#[global_allocator]` counting allocator
//! (`src/tests/support/allocation_counter.rs`) counts requested bytes on
//! the measuring thread only; never a second allocator here.
//!
//! Watchdog: each case runs on its own worker thread with a 32 MiB stack
//! and a 30 s join timeout. A CPU loop that never awaits CANNOT be
//! preempted by it — an expiry just names the non-terminating case.

use bytes::Bytes;
use futures::executor::block_on;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::{Interner, InternerKey, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use smallvec::SmallVec;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::backend::{FtsMode, IndexBackend, IndexError, IndexQuery, IndexResult};
use crate::bm25::{idf, term_score, Bm25Params, FtsPostingValue};
use crate::descriptor::IndexDescriptor;
use crate::kind::{IndexKind, TokenizerKind};
use crate::model::runtime::write_ops::IndexWriteOp;
use crate::tests::support::allocation_counter::Window;
use crate::tokenizer::token_identity;

/// Derived cap, see module doc.
const MAX_ALLOC_BYTES: usize = 64 * 1024;
const WATCHDOG: Duration = Duration::from_secs(30);
const WORKER_STACK: usize = 32 * 1024 * 1024;
const MUTANT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
const BASE_TS: i64 = 1_700_000_000_000_000;
/// Single distinct token repeated 3x: exactly one SetPosting, tf=3,
/// doc_len=3 (tokenizer dedups text_freq; tf = occurrences, doc_len = sum).
const SEED_TEXT: &str = "alpha alpha alpha";
fn seed_rid() -> RecordId {
    RecordId::from_ts_seq(BASE_TS, 7)
}

fn intern(i: &Interner, s: &str) -> u64 {
    match i.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

fn make_rec(interner: &Interner, body: &str) -> InnerValue {
    let mut m = new_map_wc(1);
    m.insert(
        InternerKey::new(intern(interner, "body")),
        InnerValue::Str(body.into()),
    );
    InnerValue::Map(m)
}

fn make_backend(
    interner: &Interner,
    store: Arc<dyn Store>,
) -> crate::fts_ranked_backend::FtsRankedBackend {
    let desc = IndexDescriptor::new(
        20,
        "body_fts_ranked",
        intern(interner, "body_fts_ranked"),
        SmallVec::new(),
        IndexKind::Fts {
            tokenizer: TokenizerKind::Whitespace,
            language: None,
        },
    );
    crate::fts_ranked_backend::FtsRankedBackend::new(desc, vec![intern(interner, "body")], store)
}

/// Parses the two LE u32 fields of a producer posting payload — the real wire
/// layout of `FtsPostingValue`, asserted by the control test.
fn parse_payload(payload: &[u8]) -> (u32, u32) {
    (
        u32::from_le_bytes(payload[0..4].try_into().unwrap()),
        u32::from_le_bytes(payload[4..8].try_into().unwrap()),
    )
}

fn valid_posting(tf: u32, doc_len: u32) -> bool {
    tf != 0 && doc_len != 0 && tf <= doc_len
}

/// Producer + persist path on the caller's OWN backend/store: plan the
/// insert for `text`, apply every op (SetPosting AND BumpFtsStats) through
/// the real `apply_index_ops`, and return the exact `SetPosting`
/// key/value bytes `plan_insert` emitted. A single distinct repeated token
/// (e.g. "alpha alpha alpha") guarantees exactly one SetPosting; the
/// tokenizer dedups `text_freq`, so per-token tf equals the number of
/// occurrences and doc_len sums the counts (tf=3, doc_len=3).
fn install_seed(
    backend: &crate::fts_ranked_backend::FtsRankedBackend,
    store: &Arc<dyn Store>,
    interner: &Interner,
    text: &str,
    rid: RecordId,
) -> (Vec<u8>, Vec<u8>, RecordId) {
    let ops =
        block_on(backend.plan_insert(rid, &make_rec(interner, text))).expect("plan_insert seed");
    let (key, value) = ops
        .iter()
        .find_map(|op| match op {
            IndexWriteOp::SetPosting { key, value, .. } => Some((key.to_vec(), value.to_vec())),
            _ => None,
        })
        .expect("plan_insert emitted a SetPosting");
    block_on(crate::apply_index_ops(&ops, store, backend)).expect("apply seed ops");
    (key, value, rid)
}

/// Observed average document length from the backend's own BM25
/// aggregates (populated by the real `BumpFtsStats` apply path).
fn observed_avgdl(backend: &crate::fts_ranked_backend::FtsRankedBackend) -> f64 {
    let n = backend.doc_count();
    if n == 0 {
        return 1.0;
    }
    backend.sum_doc_len() as f64 / n as f64
}

/// Standalone producer for the byte-mutation test bodies (own interner / store /
/// backend, real apply path).
fn produce() -> (Vec<u8>, Vec<u8>, RecordId) {
    let interner = Interner::new();
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let backend = make_backend(&interner, Arc::clone(&store));
    install_seed(&backend, &store, &interner, SEED_TEXT, seed_rid())
}

fn lookup_seed(
    backend: &crate::fts_ranked_backend::FtsRankedBackend,
) -> Result<Vec<(RecordId, f32)>, IndexError> {
    let query = IndexQuery::Fts {
        tokens: vec![token_identity("alpha")],
        mode: FtsMode::OrAny,
        limit: None,
    };
    match block_on(backend.lookup(query))? {
        IndexResult::Ranked(rows) => Ok(rows),
        other => panic!("expected Ranked, got {other:?}"),
    }
}

fn hex_head(bytes: &[u8]) -> String {
    let end = bytes.len().min(128);
    let mut out = String::new();
    for b in &bytes[..end] {
        out.push_str(&format!("{b:02x}"));
    }
    if bytes.len() > end {
        out.push_str("...");
    }
    out
}

/// Runs one case on a watchdog worker thread; a panic or a 30 s expiry fails
/// the test with the case name. A never-awaiting CPU loop cannot be
/// preempted by this.
fn run_case(name: &str, case: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel::<String>();
    let label = name.to_string();
    thread::Builder::new()
        .name(label.clone())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(case));
            let _ = tx.send(match result {
                Ok(()) => String::new(),
                Err(_) => format!("case {label} panicked"),
            });
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(msg) if msg.is_empty() => {}
        Ok(msg) => panic!("{msg}"),
        Err(_) => panic!("case {name} did not terminate within {WATCHDOG:?}"),
    }
}

/// One hostile value case on a fresh store/backend; the seed is installed
/// on that SAME instance via the real apply path. Valid control on the
/// SAME instance, then the hostile value under the allocation window.
fn run_value_case(name: String, hostile: Vec<u8>, expect_refusal: Option<&'static str>) {
    let case_name = name.clone();
    run_case(&case_name, move || {
        let interner = Interner::new();
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let backend = make_backend(&interner, Arc::clone(&store));
        let (key, seed, rid) = install_seed(&backend, &store, &interner, SEED_TEXT, seed_rid());
        // Control on the same instance: the applied store bytes are exactly
        // the producer value and decode to the seeded posting.
        {
            let stored = block_on(store.get(key.clone().into())).expect("control get");
            assert_eq!(
                &stored[..],
                &seed[..],
                "case {name}: applied store bytes must equal the producer value"
            );
            let rows = lookup_seed(&backend).expect("control lookup of seed");
            assert_eq!(rows.len(), 1, "case {name}: control rows");
            assert_eq!(rows[0].0, rid, "case {name}: control rid");
            let (ctf, cdl) = parse_payload(&seed);
            let expected = term_score(
                &Bm25Params::default(),
                ctf,
                cdl,
                observed_avgdl(&backend),
                idf(1, 1),
            ) as f32;
            assert_eq!(rows[0].1, expected, "case {name}: control score");
        }
        let window = Window::start();
        block_on(store.set(key.into(), Bytes::from(hostile.clone()))).expect("hostile set");
        let result = lookup_seed(&backend);
        let used = window.finish();
        assert!(
            used <= MAX_ALLOC_BYTES,
            "case {name}: allocated {used} B, input {}",
            hex_head(&hostile)
        );
        let (tf, doc_len) = if hostile.len() == 8 {
            parse_payload(&hostile)
        } else {
            (0, 0)
        };
        let refused = matches!(&result, Err(IndexError::Backend(_)));
        match (result, valid_posting(tf, doc_len)) {
            (Err(IndexError::Backend(_)), false) => {}
            (Err(IndexError::Backend(e)), true) => panic!(
                "case {name}: refused a valid payload ({tf}, {doc_len}): {e}, input {}",
                hex_head(&hostile)
            ),
            (Err(e), _) => panic!(
                "case {name}: non-Backend error {e}, input {}",
                hex_head(&hostile)
            ),
            (Ok(rows), true) => {
                let params = Bm25Params::default();
                let expected =
                    term_score(&params, tf, doc_len, observed_avgdl(&backend), idf(1, 1)) as f32;
                assert_eq!(
                    rows.len(),
                    1,
                    "case {name}: stable decode must surface the posting, input {}",
                    hex_head(&hostile)
                );
                assert_eq!(
                    rows[0].0,
                    rid,
                    "case {name}: rid, input {}",
                    hex_head(&hostile)
                );
                assert_eq!(
                    rows[0].1,
                    expected,
                    "case {name}: decoded value not stable under re-encode, input {}",
                    hex_head(&hostile)
                );
            }
            (Ok(rows), false) => panic!(
                "case {name}: accepted an invalid payload ({tf}, {doc_len}) as {rows:?}, \
                 expected {expect_refusal:?} refusal, input {}",
                hex_head(&hostile)
            ),
        }
        // State validation: a refused lookup must not advance the derived
        // BM25 aggregates on the same backend.
        if refused {
            assert_eq!(
                backend.doc_count(),
                1,
                "case {name}: refusal leaked doc_count, input {}",
                hex_head(&hostile)
            );
            assert_eq!(
                backend.sum_doc_len(),
                3,
                "case {name}: refusal leaked sum_doc_len, input {}",
                hex_head(&hostile)
            );
        }
    });
}

/// GREEN control: the producer seed, applied through the real apply path
/// on the same backend/store that is queried, is accepted; its wire layout
/// parses to the seeded `(tf=3, doc_len=3)` and re-encodes to the identical
/// bytes (the payload is a canonical fixed 4-byte LE pair), and the public lookup
/// path surfaces the seeded record with the crate's own BM25 score over the
/// observed stats (N=1, df=1, avgdl=3). Also the refusal-state oracle:
/// nothing observable advanced on a refused lookup.
#[test]
fn seed_control_accepted_layout_canonical_and_score_stable() {
    run_case(
        "seed_control_accepted_layout_canonical_and_score_stable",
        || {
            let interner = Interner::new();
            let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
            let backend = make_backend(&interner, Arc::clone(&store));
            let (key, seed, rid) = install_seed(&backend, &store, &interner, SEED_TEXT, seed_rid());
            assert_eq!(seed.len(), 8, "producer value must be the 8-byte payload");
            let (tf, doc_len) = parse_payload(&seed);
            assert_eq!(
                (tf, doc_len),
                (3, 3),
                "producer layout must be (tf, doc_len) LE u32s"
            );
            let re =
                crate::fts_ranked_backend::encode_posting_value(&FtsPostingValue { tf, doc_len });
            assert_eq!(
                re.as_ref(),
                seed.as_slice(),
                "producer encoding must be canonical; actual {:02x?}, expected {:02x?}, \
                 first differing offset {}",
                re.as_ref(),
                seed,
                re.iter()
                    .zip(seed.iter())
                    .position(|(a, b)| a != b)
                    .unwrap_or(0)
            );
            let rows = lookup_seed(&backend).expect("seed lookup");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].0, rid);
            let expected = term_score(
                &Bm25Params::default(),
                tf,
                doc_len,
                observed_avgdl(&backend),
                idf(1, 1),
            ) as f32;
            assert_eq!(rows[0].1, expected);
            let before = backend.doc_count();
            // Refused lookup must not advance observable state.
            block_on(store.set(key.into(), Bytes::new())).expect("empty value set");
            assert!(lookup_seed(&backend).is_err());
            assert_eq!(backend.doc_count(), before, "refusal leaked state");
            assert_eq!(backend.sum_doc_len(), 3, "refusal leaked state");
        },
    );
}

/// Every proper prefix of the real producer value, including the EMPTY
/// value: each hits the length guard and is refused as `Backend`.
#[test]
fn every_prefix_refused_as_backend() {
    let (_key, seed, _rid) = produce();
    for len in 0..seed.len() {
        let name = format!("prefix len {len} refused");
        let prefix = seed[..len].to_vec();
        run_value_case(name, prefix, Some("length guard"));
    }
}

/// Single-byte replacement by 00, ff, 7f, 80 at every offset of the real
/// producer payload. No-op replacements are skipped. Oracle: valid parsed
/// invariants -> stable `Ok`, invalid -> `Backend` refusal.
#[test]
fn single_byte_replacements_refuse_or_stable() {
    let (_key, seed, _rid) = produce();
    for offset in 0..seed.len() {
        for byte in MUTANT_BYTES {
            if seed[offset] == byte {
                continue;
            }
            let mut hostile = seed.clone();
            hostile[offset] = byte;
            let name = format!("replace offset {offset} with {byte:#04x}");
            run_value_case(name, hostile, Some("invariant refusal"));
        }
    }
}

/// Trailing bytes appended to the real producer value: the length guard
/// (documented leniency of this format is refusal, not prefix tolerance)
/// rejects every such value as `Backend`.
#[test]
fn trailing_bytes_refused_as_backend() {
    let (_key, seed, _rid) = produce();
    let mut one = seed.clone();
    one.push(0x00);
    run_value_case(
        "trailing one zero byte refused".to_string(),
        one,
        Some("length guard"),
    );
    let mut eight = seed.clone();
    eight.extend_from_slice(&[0u8; 8]);
    run_value_case(
        "trailing eight zero bytes refused".to_string(),
        eight,
        Some("length guard"),
    );
    let mut ffs = seed.clone();
    ffs.extend_from_slice(&[0xffu8; 8]);
    run_value_case(
        "trailing eight ff bytes refused".to_string(),
        ffs,
        Some("length guard"),
    );
}

/// GREEN: a 300-byte token stored by the real producer is retrievable over
/// the real public query path (`tokenize_query` yields the digest identity
/// as the scan's canonical input), with the seeded tf/doc_len.
#[test]
fn long_token_digest_query_returns_seed_posting() {
    run_case("long_token_digest_query_returns_seed_posting", || {
        let interner = Interner::new();
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let backend = make_backend(&interner, Arc::clone(&store));
        let rid = RecordId::from_ts_seq(BASE_TS, 9);
        let long = "z".repeat(300);
        let ops = block_on(backend.plan_insert(rid, &make_rec(&interner, &long)))
            .expect("plan_insert long token");
        block_on(crate::apply_index_ops(&ops, &store, &backend)).expect("apply long ops");
        let query = IndexQuery::Fts {
            tokens: vec![token_identity(&long)],
            mode: FtsMode::OrAny,
            limit: None,
        };
        let rows = match block_on(backend.lookup(query)).expect("digest query lookup") {
            IndexResult::Ranked(rows) => rows,
            other => panic!("expected Ranked, got {other:?}"),
        };
        assert_eq!(rows.len(), 1, "digest query must reach the long posting");
        assert_eq!(rows[0].0, rid);
        let expected = term_score(&Bm25Params::default(), 1, 1, 1.0, idf(1, 1)) as f32;
        assert_eq!(rows[0].1, expected);
    });
}

/// GREEN: a 300-byte token stored by the real producer is retrievable over
/// the real public query path. The producer (`plan_insert`) stores postings
/// under the digest identity (`token_identity`), and
/// `IndexBackend::tokenize_query` maps token text to that same canonical
/// identity — so the canonical (digest-form) query token reaches the
/// stored posting. The raw 300-byte token text is NOT the canonical key
/// form; querying raw bytes is out of contract here.
#[test]
fn long_token_canonical_query_returns_seed_posting() {
    run_case("long_token_canonical_query_returns_seed_posting", || {
        let interner = Interner::new();
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let backend = make_backend(&interner, Arc::clone(&store));
        let rid = RecordId::from_ts_seq(BASE_TS, 9);
        let long = "z".repeat(300);
        let ops = block_on(backend.plan_insert(rid, &make_rec(&interner, &long)))
            .expect("plan_insert long token");
        block_on(crate::apply_index_ops(&ops, &store, &backend)).expect("apply long ops");
        // The canonical query token, per the backend's own query tokenizer.
        let tokens = backend.tokenize_query(&long).expect("tokenize_query");
        assert_eq!(tokens.len(), 1, "one whitespace token expected");
        assert_eq!(
            tokens[0],
            token_identity(&long),
            "tokenize_query must map token text to the canonical identity"
        );
        let query = IndexQuery::Fts {
            tokens,
            mode: FtsMode::OrAny,
            limit: None,
        };
        let rows = match block_on(backend.lookup(query)).expect("canonical lookup") {
            IndexResult::Ranked(rows) => rows,
            other => panic!("expected Ranked, got {other:?}"),
        };
        assert_eq!(
            rows.len(),
            1,
            "canonical long-token query must reach the stored posting, found {rows:?}"
        );
        assert_eq!(
            rows[0].0, rid,
            "canonical query must surface the exact seed rid"
        );
    });
}
