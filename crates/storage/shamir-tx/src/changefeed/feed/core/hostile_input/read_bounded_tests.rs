//! Hostile reopen tests for `RepoChangefeed::read_from_bounded`
//! (inventory row I:223, task #2191 lane 5).
//!
//! Consumer: `crates/storage/shamir-tx/src/changefeed/feed/core.rs:423`
//! `read_from_bounded` (pub; entered with a real `RepoChangefeed` over a
//! local `ChangelogStore` fake). Producer: the real writer encoder
//! `serialize_event` (`feed/core.rs:541-545`, `rmp_serde::to_vec`); every
//! seed byte comes from it. Oracle: a damaged stored event must not
//! advance replay — the read must skip it, signal the gap
//! (`JournalRead.gap_at`, `first_gap_version()`), and preserve the valid
//! sibling; `bound` must cut the ascending prefix.

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use shamir_types::access::Actor;

use super::prng::{hex_head, Xorshift};
// `serialize_event` is `pub(super)` on the parent production module; this
// module is its grandchild, so the parent is `super::super` (no widening).
use super::super::serialize_event;
use super::watchdog::run_case;
use crate::changefeed::{ChangelogError, ChangelogEvent, ChangelogStore, RepoChangefeed};

fn event(version: u64) -> ChangelogEvent {
    ChangelogEvent {
        repo: "main".into(),
        commit_version: version,
        tx_id: version,
        actor: Actor::System,
        timestamp_ns: 0,
        changes: Vec::new(),
        table_incarnations: Vec::new(),
    }
}

fn encoded(version: u64) -> Bytes {
    serialize_event(&event(version)).unwrap_or_else(|error| panic!("seed encode failed: {error}"))
}

#[derive(Default)]
struct SeededStore {
    rows: Mutex<Vec<(Bytes, Bytes)>>,
}

impl SeededStore {
    /// Upsert by version key: an HONEST fake — writes are stored, never
    /// discarded — so repair via the production write path is observable.
    fn seed(&self, version: u64, value: Bytes) {
        let key = Bytes::from(version.to_be_bytes().to_vec());
        let mut rows = self.rows.lock().expect("rows lock");
        match rows.iter_mut().find(|(existing, _)| *existing == key) {
            Some((_, stored)) => *stored = value,
            None => rows.push((key, value)),
        }
    }
}

#[async_trait::async_trait]
impl ChangelogStore for SeededStore {
    async fn put(&self, key: Bytes, value: Bytes) -> Result<(), ChangelogError> {
        // Honest put: the bytes land in the same row set `range_from`
        // reads, so any production write through this store is visible.
        let version = u64::from_be_bytes(
            key.as_ref()
                .try_into()
                .map_err(|_| ChangelogError::Journal("non-version key".into()))?,
        );
        self.seed(version, value);
        Ok(())
    }

    async fn range_from(
        &self,
        from_key: Bytes,
        limit: usize,
    ) -> Result<Vec<Bytes>, ChangelogError> {
        let rows = self.rows.lock().expect("rows lock");
        let mut keys: Vec<&(Bytes, Bytes)> =
            rows.iter().filter(|(key, _)| key >= &from_key).collect();
        keys.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(keys
            .into_iter()
            .take(limit)
            .map(|(_, value)| value.clone())
            .collect())
    }
}

/// Drive one bounded read for a single-read case: the feed is created and
/// read inside the SAME block_on (the writer task it spawns stays on a
/// live runtime); the async `read_from_bounded` call is awaited.
fn run_async_case(
    name: &str,
    input: &[u8],
    rows: Arc<SeededStore>,
    from_version: u64,
    limit: usize,
    bound: u64,
    expect: impl FnOnce(Vec<ChangelogEvent>, Option<u64>, u64) + Send + 'static,
) {
    run_case(name, input, move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("current-thread runtime");
        let store: Arc<dyn ChangelogStore> = rows.clone();
        let outcome = runtime.block_on(async move {
            let feed = RepoChangefeed::new(Arc::clone(&store));
            let read = feed
                .read_from_bounded(&store, from_version, limit, bound)
                .await;
            let gap = feed.first_gap_version();
            (read.events, read.gap_at, gap)
        });
        expect(outcome.0, outcome.1, outcome.2);
    });
}

/// Control: an undamaged journal reads back its event, reports no gap and
/// does not advance the gap watermark.
#[test]
fn control_valid_event_reads_back() {
    let rows = Arc::new(SeededStore::default());
    rows.seed(5, encoded(5));
    let snapshot = encoded(5).to_vec();
    run_async_case(
        "control",
        &snapshot,
        rows,
        5,
        10,
        10,
        |events, gap_at, first_gap| {
            assert_eq!(events.len(), 1, "valid sibling must be returned");
            assert_eq!(
                events[0].commit_version, 5,
                "decoded value must match the seed"
            );
            assert_eq!(gap_at, None, "no gap on undamaged journal");
            assert_eq!(first_gap, 0, "gap watermark must stay zero");
        },
    );
}

/// Shared damaged-entry case: valid sibling at 5, damaged entry at 6.
/// Outcome must be EITHER the typed damaged outcome (one valid sibling,
/// gap Some(5), gap watermark 5) OR the entry decoding as a CHANGED valid
/// event (two events, no gap, second differs from the seed and is stable
/// under producer re-encode via `serialize_event`). Lesson 14: afterwards
/// the damaged row is repaired on the SAME store and the SAME feed
/// instance (no fresh feed whose gap watermark would be empty — the feed
/// is constructed and both reads run inside one block_on), and the
/// repaired read must return both events with the CF-1 watermark contract
/// preserved. Every case runs on its own watchdog.
fn refuse_repair_case(case: &str, damaged: Vec<u8>) {
    let snapshot = damaged.clone();
    // Separate diagnostic clone: `run_case` borrows its input argument, so
    // the closure must capture a DIFFERENT value (E0505). The case label is
    // likewise moved in as an owned `String` (a borrowed `&str` would not
    // satisfy the closure's `+ 'static` bound).
    let diag = snapshot.clone();
    let label = case.to_owned();
    let rows = Arc::new(SeededStore::default());
    rows.seed(5, encoded(5));
    rows.seed(6, Bytes::from(snapshot.clone()));
    run_case(case, &diag, {
        let case = label;
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("current-thread runtime");
            let store: Arc<dyn ChangelogStore> = rows.clone();
            runtime.block_on(async move {
                // ONE feed instance for the damaged read AND the repaired read:
                // its private gap watermark survives the repair (verified via
                // the public `first_gap_version`, no visibility widened).
                let feed = RepoChangefeed::new(Arc::clone(&store));
                // bound = u64::MAX: a mutated entry that still decodes may
                // carry ANY commit_version; production cuts the prefix at the
                // bound (core.rs:452-454), which would make the outcome
                // oracle ambiguous (1 returned event, no gap). The unbounded
                // bound keeps every valid mutated event observable so the
                // accept/refuse dichotomy stays exact.
                let read = feed.read_from_bounded(&store, 5, 10, u64::MAX).await;
                let first_gap = feed.first_gap_version();
                let events = read.events;
                let gap_at = read.gap_at;
                let mut gap_marked = false;
                if events.len() == 1 && gap_at == Some(5) {
                    gap_marked = true;
                    assert_eq!(
                        events[0],
                        event(5),
                        "case '{case}': valid sibling must decode to the seed event; \
                     input hex(head)={}",
                        hex_head(&snapshot)
                    );
                    assert_eq!(
                        first_gap, 5,
                        "case '{case}': gap watermark must record the refusal"
                    );
                } else if events.len() == 2 {
                    assert_ne!(
                        events[1],
                        event(6),
                        "case '{case}': damaged entry decoded to the seed event: byte ignored; \
                     input hex(head)={}",
                        hex_head(&snapshot)
                    );
                    // Producer re-encode -> decode stability for the accepted value.
                    let reencoded = serialize_event(&events[1])
                        .expect("producer re-encode of the accepted event")
                        .to_vec();
                    let again: ChangelogEvent = rmp_serde::from_slice(&reencoded)
                        .expect("re-decode of the re-encoded accepted event");
                    assert_eq!(
                        again, events[1],
                        "case '{case}': accepted mutation must be stable under producer re-encode"
                    );
                    assert_eq!(
                        first_gap, 0,
                        "case '{case}': an accepted event must not mark the gap watermark"
                    );
                } else {
                    panic!(
                        "case '{case}': expected damaged refusal (1 event, gap Some(5)) or a \
                     changed valid event (2 events); got events={} gap_at={gap_at:?}; \
                     len={}; hex(head)={}",
                        events.len(),
                        snapshot.len(),
                        hex_head(&snapshot)
                    );
                }
                // Lesson 14: repair on the SAME store AND the SAME feed; the
                // write goes through the store's own (honest) put path.
                rows.seed(6, encoded(6));
                // Same unbounded bound as the damaged read so the repaired
                // page is fully observable under the same oracle.
                let repaired = feed.read_from_bounded(&store, 5, 10, u64::MAX).await;
                let repaired_gap = feed.first_gap_version();
                assert_eq!(
                    repaired.events.len(),
                    2,
                    "case '{case}': repaired journal must read both events; \
                 input hex(head)={}",
                    hex_head(&snapshot)
                );
                assert_eq!(
                    repaired.events[1],
                    event(6),
                    "case '{case}': repaired sibling must decode to the seed event"
                );
                // CF-1 conservative over-signal: once a corrupt entry marks the
                // gap (feed/core.rs:458-464), later reads on the SAME feed from
                // at/below that watermark keep reporting it even after repair; a
                // never-marked (accepted) case must still report no gap.
                let expected_repaired_gap = if gap_marked { Some(5) } else { None };
                assert_eq!(
                    repaired.gap_at, expected_repaired_gap,
                    "case '{case}': repaired read gap must match the CF-1 watermark contract"
                );
                assert_eq!(
                    repaired_gap,
                    expected_repaired_gap.unwrap_or(0),
                    "case '{case}': the same feed's gap watermark must be preserved after repair"
                );
            });
        }
    });
}

/// Corpus over the producer-encoded seed `encoded(6)`: empty input, every
/// proper prefix, single-byte replacements by 00/ff/7f/80 at every offset
/// (no-op flips skipped), the header-parsed map32 inflation, and 16
/// deterministic pseudo-random strings.
#[test]
fn damaged_entry_corpus() {
    let seed = encoded(6);
    // Layout DERIVED from the producer bytes: `serialize_event` is
    // `rmp_serde::to_vec` on the plain `ChangelogEvent` struct (no
    // container attribute, feed/events.rs:44-59), so the seed is a SEQUENCE
    // — a fixarray whose low nibble is the field count — asserted here, not
    // assumed.
    assert!(
        (seed[0] & 0xf0) == 0x90,
        "seed must start with a fixarray marker, got {:#04x}",
        seed[0]
    );
    refuse_repair_case("empty", Vec::new());
    for cut in 0..seed.len() {
        let case = format!("prefix@{cut}");
        refuse_repair_case(&case, seed[..cut].to_vec());
    }
    for offset in 0..seed.len() {
        for &byte in &[0x00u8, 0xff, 0x7f, 0x80] {
            let mut input = seed.to_vec();
            if input[offset] == byte {
                continue; // mutation changed nothing: skip no-op flips
            }
            input[offset] = byte;
            let case = format!("repl@{offset}:{byte:02x}");
            refuse_repair_case(&case, input);
        }
    }
    // array32 with u32::MAX elements, a full five-byte rewrite of the
    // producer's one-byte fixarray marker (0xdd = array32).
    let mut inflated = Vec::with_capacity(seed.len() + 4);
    inflated.push(0xdd);
    inflated.extend_from_slice(&u32::MAX.to_be_bytes());
    inflated.extend_from_slice(&seed[1..]);
    refuse_repair_case("inflated_array32", inflated);
    let mut rng = Xorshift::new(0x5EED_0223);
    for n in 0..16u32 {
        let len = (rng.next_u64() as usize % 96) + 1;
        let damaged = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        refuse_repair_case(&case, damaged);
    }
}

/// The confirmed bound cuts the ascending prefix: entries above the bound
/// are not returned even though the store holds them.
#[test]
fn bound_cuts_prefix() {
    let rows = Arc::new(SeededStore::default());
    rows.seed(7, encoded(7));
    rows.seed(8, encoded(8));
    let snapshot = encoded(8).to_vec();
    run_async_case(
        "bound_cut",
        &snapshot,
        rows,
        7,
        10,
        7,
        |events, gap_at, _| {
            assert_eq!(events.len(), 1, "entries above bound must be cut");
            assert_eq!(events[0].commit_version, 7);
            assert_eq!(gap_at, None, "a bound cut is not a gap");
        },
    );
}

/// A failing store must not fabricate events: empty read, gap signalled at
/// the read start.
#[derive(Default)]
struct FailingStore;

#[async_trait::async_trait]
impl ChangelogStore for FailingStore {
    async fn put(&self, _key: Bytes, _value: Bytes) -> Result<(), ChangelogError> {
        Err(ChangelogError::Journal("store unavailable".into()))
    }

    async fn range_from(
        &self,
        _from_key: Bytes,
        _limit: usize,
    ) -> Result<Vec<Bytes>, ChangelogError> {
        Err(ChangelogError::Journal("store unavailable".into()))
    }
}

#[test]
fn store_error_reports_gap_without_events() {
    run_case("store_error", &[], || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("current-thread runtime");
        let store: Arc<dyn ChangelogStore> = Arc::new(FailingStore);
        runtime.block_on(async move {
            let feed = RepoChangefeed::new(Arc::clone(&store));
            let read = feed.read_from_bounded(&store, 5, 10, 10).await;
            assert!(
                read.events.is_empty(),
                "a failed range read must return no events"
            );
            assert_eq!(
                read.gap_at,
                Some(5),
                "a failed range read must signal the gap"
            );
        });
    });
}

/// A trailing byte on a stored event is a corrupt entry: the read must
/// not hand the event to replay silently — it must skip the entry and
/// signal the gap (the same `mark_gap(from_version)` / `JournalRead
/// .gap_at` path any corrupt journal entry takes), never fabricate a
/// clean read. The journal contract is canonical stored bytes
/// (`put_event_if_missing`, journal.rs:56-80).
#[test]
fn trailing_byte_must_signal_gap() {
    let seed = encoded(6);
    let mut damaged = seed.to_vec();
    damaged.push(0xc0); // one trailing nil byte
    let rows = Arc::new(SeededStore::default());
    rows.seed(6, Bytes::from(damaged.clone()));
    let snapshot = damaged;
    run_async_case(
        "trailing",
        &snapshot,
        rows,
        6,
        10,
        10,
        |events, gap_at, _| match gap_at {
            Some(_) => {}
            None => panic!(
                "trailing byte accepted silently, {} events handed to \
                 replay without a gap signal",
                events.len()
            ),
        },
    );
}
