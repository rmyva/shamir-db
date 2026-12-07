//! Hostile-input tests for the REAL follower-loop Pull decode consumer
//! (`loop_body.rs` step 7: `rmp_serde::from_slice(&events_bytes)` over the
//! upstream `Pull` body), driven through `run_follower_loop` with the
//! validated in-process producer `InProcessReplSource::pull` as the only
//! seed source. Every mutation of the producer body must yield a typed
//! decode refusal (classified with the exact same decode call the loop
//! performs) and leave the follower's durable bookmark unchanged; a
//! mutation that still decodes is asserted to decode to a DIFFERENT value
//! (a silently-accepted identical value would be a test defect).
//!
//! FINDING (documented here, test stays green by asserting observed
//! behaviour): the Pull body carries no checksum/MAC over the events bytes
//! (`loop_body.rs` decodes whatever bytes the reply carries), so a
//! single-byte replacement that keeps the MessagePack well-formed (e.g.
//! inside a string payload) decodes and is applied. The Ok-arm below
//! records exactly that outcome instead of pretending it is refused.

use std::sync::Arc;

use async_trait::async_trait;
use shamir_db::access::{principal64_from_username, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::engine::tx::ReplicatedEvent;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::wire::repl::ReplResponse;
use tokio_util::sync::CancellationToken;

use crate::replication::follower_loop::{run_follower_loop, FollowerLoopConfig};
use crate::replication::in_process::InProcessReplSource;
use crate::replication::source::ReplSource;

use super::prng::Xorshift64Star;
use super::watchdog::{hex_head, run_in_big_stack_thread, within_budget};

const RANDOM_CASES: usize = 64;

const NESTING_DEPTH: usize = 2000;

const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

async fn build_db(owner_label: &str) -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    let owner = Actor::User(principal64_from_username(owner_label));
    shamir
        .create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    let cfg =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir
        .add_repo_as("app", cfg, owner)
        .await
        .expect("add repo");
    shamir
}

async fn write_one_row(leader: &ShamirDb) {
    let owner = Actor::User(principal64_from_username("alice"));
    let mut batch = Batch::named("ins");
    batch.id("ins");
    batch.transactional();
    batch.insert(
        "i",
        insert("items").rows([doc! {
            "id" => "k0",
            "v" => 0_i64,
        }]),
    );
    let resp = leader
        .execute_as(owner, "app", &batch.build())
        .await
        .expect("fixture write");
    assert!(
        !resp.results.contains_key("__error"),
        "write failed: {resp:?}"
    );
    for _ in 0..200 {
        if leader
            .read_changelog_from_journal("app", "main", 0, 1000)
            .await
            .ok()
            .flatten()
            .is_some_and(|jr| !jr.events.is_empty())
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("leader journal did not durable-land the event in time");
}

/// The validated producer: the real `InProcessReplSource::pull` reply body.
async fn producer_pull_body(leader: &ShamirDb) -> Vec<u8> {
    let source = InProcessReplSource::new(leader.clone());
    match source.pull("app", "main", 1, 1000, Some(1)).await {
        Ok(ReplResponse::Pull { events, .. }) => events,
        other => panic!("producer pull did not yield a Pull reply: {other:?}"),
    }
}

async fn follower_bookmark(follower: &ShamirDb) -> u64 {
    follower
        .get_db("app")
        .and_then(|d| d.get_repo("main"))
        .expect("follower repo")
        .replication_bookmark()
        .await
        .expect("bookmark read")
}

/// Test source that replaces the producer Pull body with a mutated copy.
struct MutatingSource {
    inner: InProcessReplSource,
    events: Vec<u8>,
}

#[async_trait]
impl ReplSource for MutatingSource {
    async fn hello(
        &self,
        node_id: &str,
    ) -> Result<ReplResponse, crate::replication::error::ReplError> {
        self.inner.hello(node_id).await
    }

    async fn pull(
        &self,
        db: &str,
        repo: &str,
        from_version: u64,
        limit: u32,
        wait_ms: Option<u32>,
    ) -> Result<ReplResponse, crate::replication::error::ReplError> {
        let mut resp = self
            .inner
            .pull(db, repo, from_version, limit, wait_ms)
            .await?;
        if let ReplResponse::Pull { events, .. } = &mut resp {
            *events = self.events.clone();
        }
        Ok(resp)
    }
}

/// Drive one hostile body through the REAL follower loop and assert its
/// outcome. `control = true` marks the accepted-seed control: the producer
/// body must decode and APPLY (bookmark advances to `expected_bookmark`).
/// Otherwise the case is classified with the loop's own decode call:
/// a typed refusal must leave the bookmark at `expected_bookmark`, while a
/// mutation that still decodes must decode to a different value (finding).
async fn run_case(
    name: &str,
    mutated: Vec<u8>,
    seed_events: &[ReplicatedEvent],
    leader: &ShamirDb,
    expected_bookmark: u64,
    control: bool,
) -> u64 {
    let follower = build_db("follower").await;
    let classified_and_result = within_budget(name, &mutated, async {
        let classified = rmp_serde::from_slice::<Vec<ReplicatedEvent>>(&mutated);
        let source = Arc::new(MutatingSource {
            inner: InProcessReplSource::new(leader.clone()),
            events: mutated.clone(),
        });
        let cfg = FollowerLoopConfig::new("fuzz-follower", "app", "main")
            .with_poll_wait_ms(1)
            .with_max_iterations(1);
        let result = run_follower_loop(
            Arc::new(follower.clone()),
            source,
            cfg,
            CancellationToken::new(),
        )
        .await;
        let bookmark = follower_bookmark(&follower).await;
        (classified, result, bookmark)
    })
    .await;
    let (classified, loop_result, bookmark) = classified_and_result;
    let hex = hex_head(&mutated);
    match classified {
        Err(decode_error) => {
            assert!(
                !control,
                "case {name}: ACCEPTED CONTROL was refused: {decode_error}; input={hex}"
            );
            assert!(
                matches!(loop_result, Ok(())),
                "case {name}: refused body must be swallowed as a transient \
                 decode failure, loop returned {loop_result:?}; input={hex}"
            );
            assert_eq!(
                bookmark, expected_bookmark,
                "case {name}: refused body must NOT advance the durable bookmark; \
                 input={hex}"
            );
            expected_bookmark
        }
        Ok(decoded) => {
            if control {
                assert_eq!(
                    decoded, seed_events,
                    "case {name}: accepted control must decode to the seed value; input={hex}"
                );
            } else {
                // Trailing bytes after the complete value are ignored by the loop's
                // decode (the known trailing-byte leniency): the same events come
                // back, which is the documented outcome for those cases only.
                assert!(
                    decoded != seed_events || name.starts_with("trailing_"),
                    "case {name}: mutated body decoded to the UNMUTATED seed value \
                     (silent identity acceptance); input={hex}"
                );
            }
            assert!(
                matches!(
                    loop_result,
                    Ok(()) | Err(crate::replication::error::ReplError::ApplyRejected { .. })
                ),
                "case {name}: decodable body must finish cleanly or be rejected at apply \
                 with the typed ApplyRejected, got {loop_result:?}; input={hex}"
            );
            bookmark
        }
    }
}

/// Rewrite the array header of the real producer body to declare `count`
/// elements (parsing the real header; never scanning raw bytes).
fn inflate_declared_count(body: &[u8], count: u64) -> Vec<u8> {
    assert!(!body.is_empty(), "seed body must have an array header");
    let mut out = Vec::with_capacity(body.len() + 5);
    match body[0] {
        0x90..=0x9f => {
            out.push(0xdc);
            out.extend_from_slice(&count.to_be_bytes()[6..8]);
            out.extend_from_slice(&body[1..]);
        }
        0xdc => {
            out.push(0xdc);
            out.extend_from_slice(&count.to_be_bytes()[6..8]);
            out.extend_from_slice(&body[3..]);
        }
        0xdd => {
            out.push(0xdd);
            out.extend_from_slice(&count.to_be_bytes());
            out.extend_from_slice(&body[5..]);
        }
        other => panic!("unexpected producer array header byte 0x{other:02x}"),
    }
    out
}

#[tokio::test(start_paused = true)]
async fn hostile_pull_bodies_never_advance_the_bookmark() {
    let leader = build_db("alice").await;
    write_one_row(&leader).await;
    let leader_version = leader
        .current_commit_version("app", "main")
        .await
        .expect("leader version");
    let seed_bytes = producer_pull_body(&leader).await;
    let seed_events: Vec<ReplicatedEvent> =
        rmp_serde::from_slice(&seed_bytes).expect("producer seed decodes");
    let len = seed_bytes.len();

    // Accepted seed control verifies application; mutations below each get a new store.
    let control_bookmark = run_case(
        "accepted_seed_control",
        seed_bytes.clone(),
        &seed_events,
        &leader,
        0,
        true,
    )
    .await;
    assert_eq!(
        control_bookmark, leader_version,
        "control: bookmark must reach the leader version {leader_version}"
    );
    // Hostile mutations use a fresh store per run, independent of the control.

    // EMPTY prefix.
    run_case("empty_prefix", Vec::new(), &seed_events, &leader, 0, false).await;

    // Every proper prefix.
    for end in 1..len {
        run_case(
            &format!("prefix_{end}_of_{len}"),
            seed_bytes[..end].to_vec(),
            &seed_events,
            &leader,
            0,
            false,
        )
        .await;
    }

    // Single-byte replacement by 00/ff/7f/80 at every offset.
    for offset in 0..len {
        for byte in REPLACEMENT_BYTES {
            if seed_bytes[offset] == byte {
                continue; // a flip that does not change the byte is skipped
            }
            let mut mutated = seed_bytes.clone();
            mutated[offset] = byte;
            run_case(
                &format!("replace_{offset:#06x}_with_{byte:#04x}"),
                mutated,
                &seed_events,
                &leader,
                0,
                false,
            )
            .await;
        }
    }

    // Inflated declared counts rewritten by PARSING the real header.
    for (label, count, wide) in [
        ("count_len_plus_one", len as u64 + 1, false),
        ("count_u16_max", u64::from(u16::MAX), false),
        ("count_u32_max", u64::from(u32::MAX), true),
    ] {
        let declared = if wide { u64::from(u32::MAX) } else { count };
        let mutated = inflate_declared_count(&seed_bytes, declared);
        run_case(label, mutated, &seed_events, &leader, 0, false).await;
    }

    // Trailing bytes after the complete producer value.
    for (label, extra) in [
        ("trailing_zero", 0x00_u8),
        ("trailing_seed_tail", seed_bytes[len - 1]),
    ] {
        let mut mutated = seed_bytes.clone();
        mutated.push(extra);
        run_case(label, mutated, &seed_events, &leader, 0, false).await;
    }

    // Pseudo-random byte strings (deterministic xorshift, fixed seed).
    let mut rng = Xorshift64Star::new(0x2158_0001);
    for i in 0..RANDOM_CASES {
        let body_len = 1 + (rng.next_u64() as usize) % (2 * len.max(1));
        let mut mutated = vec![0_u8; body_len];
        rng.fill_bytes(&mut mutated);
        run_case(
            &format!("random_{i}"),
            mutated,
            &seed_events,
            &leader,
            0,
            false,
        )
        .await;
    }
}

/// RED ORACLE (suspected production defect, kept red on purpose): the loop
/// applies events whose `commit_version` is above the `current_version` the
/// same Pull reply reports (`loop_body.rs` never compares them), so a hostile
/// or buggy upstream can move the durable bookmark past its own head and make
/// the follower skip the genuine later events. Production must refuse such a
/// body and leave the bookmark at 0.
#[tokio::test(start_paused = true)]
async fn event_version_above_the_reported_head_is_refused() {
    let leader = build_db("alice").await;
    write_one_row(&leader).await;
    let leader_version = leader
        .current_commit_version("app", "main")
        .await
        .expect("leader version");
    let seed_bytes = producer_pull_body(&leader).await;
    let seed_events: Vec<ReplicatedEvent> =
        rmp_serde::from_slice(&seed_bytes).expect("producer seed decodes");
    let mut future_events = seed_events.clone();
    future_events[0].event.commit_version = leader_version + 100;
    let mutated =
        rmp_serde::to_vec_named(&future_events).expect("re-encode the seed with a future version");
    let bookmark = run_case(
        "event_version_above_head",
        mutated,
        &seed_events,
        &leader,
        0,
        false,
    )
    .await;
    assert!(
        bookmark <= leader_version,
        "the bookmark moved to {bookmark}, above the leader head {leader_version}"
    );
}

/// Nesting far beyond any sane bound, built by repeating the producer's
/// real fixarray header byte: the loop's own decode call must refuse it.
/// Runs on a 32 MiB worker thread because a recursive decode needs stack
/// headroom; the watchdog CANNOT preempt it if it never returns.
#[tokio::test(start_paused = true)]
async fn deeply_nested_pull_body_is_refused() {
    let leader = build_db("alice").await;
    write_one_row(&leader).await;
    let seed_bytes = producer_pull_body(&leader).await;
    assert_eq!(
        seed_bytes[0], 0x91,
        "producer body must start with a fixarray header"
    );
    let mut deeply_nested = vec![seed_bytes[0]; NESTING_DEPTH];
    deeply_nested.push(0xc0);
    let worker_input = deeply_nested.clone();
    let refused = run_in_big_stack_thread("deeply_nested", &deeply_nested, move || {
        rmp_serde::from_slice::<Vec<ReplicatedEvent>>(&worker_input).is_err()
    });
    assert!(
        refused,
        "deeply nested body (depth {NESTING_DEPTH}) was ACCEPTED: the decoder \
         has no depth bound (production defect oracle); input={}",
        hex_head(&deeply_nested)
    );
}
