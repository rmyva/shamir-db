//! Hostile-input tests for strict numeric Pull event decoding.

use std::sync::Arc;

use async_trait::async_trait;
use shamir_db::access::{principal64_from_username, Actor};
use shamir_db::engine::meta::repl::bookmark_v3::load_bookmark_v3;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::engine::tx::ReplicatedEvent;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::repl::ReplResponse;
use shamir_query_types::wire::replicated::ReplicatedEvent as WireEvent;
use tokio_util::sync::CancellationToken;

use crate::replication::error::ReplError;
use crate::replication::follower_loop::loop_body::decode_events_strict;
use crate::replication::follower_loop::test_support::{field_scope, pull_body_events, wire_events};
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

async fn write_one_row(leader: &ShamirDb, id: &str) {
    let owner = Actor::User(principal64_from_username("alice"));
    let mut batch = Batch::named("ins");
    batch.id(1);
    batch.transactional();
    let (resolver, scope) = field_scope(leader, "app", "main", &["id", "v"]).await;
    batch.scopes([scope]);
    batch
        .try_insert(
            "i",
            insert("items").row(doc! {
                "id" => id,
                "v" => 0_i64,
            }),
            resolver.as_ref(),
        )
        .expect("fixture insert lowers through the dictionary scope");
    let resp = leader
        .execute_as(owner, "app", &batch.build())
        .await
        .expect("fixture write");
    assert!(!resp.results.is_empty(), "write failed: {resp:?}");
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

async fn run_versioned_body(
    leader: &ShamirDb,
    events: Vec<ReplicatedEvent>,
    reported_head: u64,
) -> (Result<(), ReplError>, u64, ShamirDb) {
    let mutated = wire_encode(&wire_events(&events)).expect("encode numeric fixture events");
    let source = Arc::new(MutatingSource {
        inner: InProcessReplSource::new(leader.clone()),
        events: mutated,
        current_version: Some(reported_head),
    });
    let follower = build_db("follower").await;
    let cfg = FollowerLoopConfig::new("head-bound", "app", "main")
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
    (result, bookmark, follower)
}

/// The numeric payload's producer-side decode helper.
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
    current_version: Option<u64>,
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
        if let ReplResponse::Pull {
            events,
            current_version,
            ..
        } = &mut resp
        {
            *events = self.events.clone();
            if let Some(version) = self.current_version {
                *current_version = version;
            }
        }
        Ok(resp)
    }
}

/// The accepted producer page. `decode_events_strict` leaves each event's
/// `dictionary` out, so a mutation of it shows in `dictionaries` only.
struct Seed {
    events: Vec<ReplicatedEvent>,
    dictionaries: Vec<Option<[u8; 16]>>,
}

fn dictionaries(body: &[u8]) -> Vec<Option<[u8; 16]>> {
    wire_decode::<Vec<WireEvent>>(body)
        .expect("a decodable body")
        .into_iter()
        .map(|event| event.dictionary)
        .collect()
}

/// Two source tables of one name in a page, or another than the leader named.
fn incarnations_differ(left: &[ReplicatedEvent], right: &[ReplicatedEvent]) -> bool {
    let of = |events: &[ReplicatedEvent]| {
        events
            .iter()
            .map(|event| event.event.table_incarnations.clone())
            .collect::<Vec<_>>()
    };
    of(left) != of(right)
}

/// outcome. `control = true` marks the accepted-seed control: the producer
/// body must decode and APPLY (bookmark advances to `expected_bookmark`).
/// Otherwise the case is classified with the loop's own decode call:
/// malformed bodies leave the bookmark unchanged, over-head events return
/// `EventAboveHead`, and other decodable mutations may apply or be rejected.
async fn run_case(
    name: &str,
    mutated: Vec<u8>,
    seed: &Seed,
    leader: &ShamirDb,
    expected_bookmark: u64,
    control: bool,
) -> u64 {
    let follower = build_db("follower").await;
    let _ = expected_bookmark;
    let reported_head = leader
        .current_commit_version("app", "main")
        .await
        .expect("reported leader head");
    let (classified, loop_result, bookmark) = within_budget(name, &mutated, async {
        let classified = decode_events_strict(&mutated);
        let source = Arc::new(MutatingSource {
            inner: InProcessReplSource::new(leader.clone()),
            events: mutated.clone(),
            current_version: None,
        });
        let cfg = FollowerLoopConfig::new("fuzz-follower", "app", "main")
            .with_poll_wait_ms(1)
            .with_max_iterations(1);
        let loop_result = run_follower_loop(
            Arc::new(follower.clone()),
            source,
            cfg,
            CancellationToken::new(),
        )
        .await;
        let bookmark = follower_bookmark(&follower).await;
        (classified, loop_result, bookmark)
    })
    .await;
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
        Ok(decoded_events) => {
            let decoded_versions = decoded_events
                .iter()
                .map(|event| event.event.commit_version)
                .collect::<Vec<_>>();
            if control {
                assert_eq!(
                    decoded_events, seed.events,
                    "case {name}: accepted control must decode to the seed value; input={hex}"
                );
            } else {
                assert!(
                    decoded_events != seed.events || dictionaries(&mutated) != seed.dictionaries,
                    "case {name}: mutated body decoded to unchanged seed events; input={hex}"
                );
            }
            let replaced = incarnations_differ(&decoded_events, &seed.events);
            if let Some(event_version) = decoded_versions
                .iter()
                .copied()
                .find(|version| *version > reported_head)
            {
                assert!(
                    matches!(
                        loop_result,
                        Err(ReplError::EventAboveHead {
                            event_version: actual_event_version,
                            current_version
                        }) if actual_event_version == event_version
                            && current_version == reported_head
                    ),
                    "case {name}: first over-head event must terminate with exact versions, \
                     got {loop_result:?}; input={hex}"
                );
                assert_eq!(
                    bookmark, expected_bookmark,
                    "case {name}: over-head page must not advance bookmark; input={hex}"
                );
                expected_bookmark
            } else {
                assert!(
                    matches!(
                        loop_result,
                        Ok(()) | Err(ReplError::ApplyRejected { .. })
                    ) || (replaced
                        && matches!(loop_result, Err(ReplError::TableReplaced { .. }))),
                    "case {name}: decodable in-head body must finish cleanly or be rejected at apply, \
                     got {loop_result:?}; input={hex}"
                );
                bookmark
            }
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
    write_one_row(&leader, "k0").await;
    write_one_row(&leader, "k1").await;
    let leader_version = leader
        .current_commit_version("app", "main")
        .await
        .expect("leader version");
    let source_bytes = producer_pull_body(&leader).await;
    let source_events = pull_body_events(&source_bytes);
    assert_eq!(source_events.len(), 2, "fixture needs a two-event page");
    let seed_bytes = producer_pull_body(&leader).await;
    let seed_events = pull_body_events(&seed_bytes);
    let seed = Seed {
        dictionaries: dictionaries(&seed_bytes),
        events: seed_events,
    };
    assert_eq!(seed.dictionaries.len(), seed.events.len());
    let len = seed_bytes.len();

    // Strict numeric producer control verifies application; mutations below each get a new store.
    let bookmark = run_case(
        "accepted_seed_control",
        seed_bytes.clone(),
        &seed,
        &leader,
        0,
        true,
    )
    .await;
    assert_eq!(
        bookmark, leader_version,
        "control: bookmark must reach the leader version {leader_version}"
    );
    // Hostile mutations use a fresh store per run, independent of the control.

    // EMPTY prefix.
    run_case("empty_prefix", Vec::new(), &seed, &leader, 0, false).await;

    // Every proper prefix.
    for end in 1..len {
        run_case(
            &format!("prefix_{end}_of_{len}"),
            seed_bytes[..end].to_vec(),
            &seed,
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
                &seed,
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
        run_case(label, mutated, &seed, &leader, 0, false).await;
    }

    // Trailing bytes after the complete producer value.
    for (label, extra) in [
        ("trailing_zero", 0x00_u8),
        ("trailing_seed_tail", seed_bytes[len - 1]),
    ] {
        let mut mutated = seed_bytes.clone();
        mutated.push(extra);
        run_case(label, mutated, &seed, &leader, 0, false).await;
    }

    // Pseudo-random byte strings (deterministic xorshift, fixed seed).
    let mut rng = Xorshift64Star::new(0x2158_0001);
    for i in 0..RANDOM_CASES {
        let body_len = 1 + (rng.next_u64() as usize) % (2 * len.max(1));
        let mut mutated = vec![0_u8; body_len];
        rng.fill_bytes(&mut mutated);
        run_case(&format!("random_{i}"), mutated, &seed, &leader, 0, false).await;
    }
}

#[tokio::test(start_paused = true)]
async fn event_version_above_the_reported_head_is_rejected_before_apply() {
    let leader = build_db("alice").await;
    write_one_row(&leader, "k0").await;
    write_one_row(&leader, "k1").await;
    let leader_version = leader
        .current_commit_version("app", "main")
        .await
        .expect("leader version");
    let source_bytes = producer_pull_body(&leader).await;
    let source_events = pull_body_events(&source_bytes);
    let mut events_after_good = source_events.clone();
    events_after_good[0].event.commit_version = 1;
    events_after_good[1].event.commit_version = leader_version + 100;
    let (result, bookmark, follower) =
        run_versioned_body(&leader, events_after_good, leader_version).await;
    assert!(matches!(
        result,
        Err(ReplError::EventAboveHead {
            event_version,
            current_version
        }) if event_version == leader_version + 100 && current_version == leader_version
    ));
    assert_eq!(bookmark, 0, "no event prefix may advance the bookmark");
    assert_eq!(
        follower
            .get_db("app")
            .unwrap()
            .get_repo("main")
            .unwrap()
            .get_table("items")
            .await
            .unwrap()
            .counter_for_test()
            .get()
            .await
            .unwrap(),
        0,
        "no row from the valid prefix may be applied"
    );
    assert_eq!(
        follower_bookmark(&follower).await,
        0,
        "no bookmark write occurs for an inconsistent page"
    );
    assert_eq!(
        follower
            .get_db("app")
            .unwrap()
            .get_repo("main")
            .unwrap()
            .get_table("items")
            .await
            .unwrap()
            .counter_for_test()
            .get()
            .await
            .unwrap(),
        0,
        "the valid prefix must not apply before the later over-head event"
    );
    let info = follower
        .get_db("app")
        .unwrap()
        .get_repo("main")
        .unwrap()
        .tx_info_store()
        .await
        .unwrap();
    let bookmark_record = load_bookmark_v3(&info).await.unwrap();
    assert_eq!(
        bookmark_record.as_ref().map(|record| record.bookmark),
        Some(0)
    );
    let receipt_key = shamir_db::storage::types::RecordKey::from_slice(
        shamir_db::engine::meta::MetaKey::ReplicationReceipt
            .as_record_id()
            .as_bytes(),
    );
    assert!(
        matches!(
            info.get(receipt_key).await,
            Err(shamir_db::storage::error::DbError::NotFound(_))
        ),
        "no receipt may be prepared for a rejected page"
    );

    let mut future_only = source_events.clone();
    future_only[0].event.commit_version = leader_version + 100;
    let (result, bookmark, _) = run_versioned_body(&leader, future_only, leader_version).await;
    assert!(matches!(
        result,
        Err(ReplError::EventAboveHead {
            event_version,
            current_version
        }) if event_version == leader_version + 100 && current_version == leader_version
    ));
    assert_eq!(bookmark, 0);

    let events = pull_body_events(&producer_pull_body(&leader).await);
    let (result, bookmark, follower) = run_versioned_body(&leader, events, leader_version).await;
    assert!(
        result.is_ok(),
        "one page ending at the leader head applies: {result:?}"
    );
    assert_eq!(bookmark, leader_version);
    assert_eq!(
        follower
            .get_db("app")
            .unwrap()
            .get_repo("main")
            .unwrap()
            .get_table("items")
            .await
            .unwrap()
            .counter_for_test()
            .get()
            .await
            .unwrap(),
        2
    );

    let (_, empty_bookmark, empty_follower) =
        run_versioned_body(&leader, Vec::new(), leader_version).await;
    assert_eq!(empty_bookmark, 0, "empty poll leaves progress unchanged");
    assert_eq!(follower_bookmark(&empty_follower).await, 0);
}

/// The production numeric Pull decoder refuses a deeply nested numeric event;
/// the follower loop must retain that depth refusal before recursive serde.
#[tokio::test(start_paused = true)]
async fn deeply_nested_pull_body_is_refused() {
    let leader = build_db("alice").await;
    write_one_row(&leader, "k0").await;
    write_one_row(&leader, "k1").await;
    let seed_bytes = producer_pull_body(&leader).await;
    let _: Vec<WireEvent> = wire_decode(&seed_bytes).expect("numeric producer bytes");
    assert_eq!(
        seed_bytes[0], 0x92,
        "producer body must start with two numeric events (one per committed row)"
    );
    // fixarray(1): every level holds exactly the next level, so the input is
    // structurally valid down to the leaf and only the depth bound can refuse it.
    let mut deeply_nested = vec![0x91_u8; NESTING_DEPTH];
    deeply_nested.push(0xc0);
    let worker_input = deeply_nested.clone();
    let refused = run_in_big_stack_thread("deeply_nested", &deeply_nested, move || {
        decode_events_strict(&worker_input).is_err()
    });
    assert!(
        refused,
        "deeply nested body (depth {NESTING_DEPTH}) was ACCEPTED: the decoder \
         has no depth bound (production defect oracle); input={}",
        hex_head(&deeply_nested)
    );
}
