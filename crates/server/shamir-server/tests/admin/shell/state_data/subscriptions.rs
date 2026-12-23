//! R5 PR3 shell state/data tests: the configured-subscription golden over
//! a real builder-seeded subscription. Drives the REAL production shell
//! through the shared helpers of [`super::state_data_common`].

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::admin::{ReplDirection, ReplMode};
use shamir_query_types::hmac as canon;
use tokio::time::timeout;
use zeroize::Zeroizing;

use super::harness::{
    overwrite_profile, run_shell, seed_catalogue, ShellFixture, DB_NAME, REPO_NAME,
};
use super::secure_fixture::boot_secure;
use super::state_data_common::{data, leaf_u64, scram_profile, BOUND};

/// Authorized defensive hostile marker embedded in the subscription's
/// `upstream` field for the fallback capture: if the projector ever echoed
/// a non-allowlisted field raw, this text would break the JSON envelope or
/// leak into the human output. It is never a secret and never a real key.
const HOSTILE_UPSTREAM: &str = "tcp://127.0.0.1:1\"}</script><script>alert(1)</script>";

// ── Configured-subscription golden ────────────────────────────────────

/// Seed a REAL configured subscription over the builder-only wire: a
/// publication, a Pull/ReadOnly replication profile scoped to the fixture
/// repository, and a PAUSED subscription bound to it (no live peer is
/// dialed; the upstream is a well-formed `tcp://` URL at a bound-then-
/// closed port, the same shape the existing paused fixtures seed).
/// Returns after the batch is acknowledged.
fn seed_subscription(fixture: &ShellFixture) {
    fixture.guard.mark("seed: configured subscription");
    let addr = fixture.tls_addr;
    let pin = fixture.pin;
    let password = Zeroizing::new(fixture.canary.as_bytes().to_vec());
    fixture.rt.run(async move {
        let client = timeout(
            BOUND,
            super::harness::connect_tls_owned(addr, pin, password),
        )
        .await
        .expect("subscription seed connect hang bound")
        .expect("subscription seed verified TLS connect");
        let scope = ddl::repl_scope(DB_NAME).repo(REPO_NAME).build();
        let mut batch = Batch::new();
        batch.op(
            "publication",
            ddl::publication("state_data_pub")
                .scope(scope.clone())
                .build(),
        );
        batch.op(
            "profile",
            ddl::replication_profile("state_data_prof").stream(
                scope,
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            ),
        );
        batch.op(
            "sub",
            ddl::paused_subscription(
                "state_data_sub",
                "tcp://127.0.0.1:1",
                "state_data_pub",
                "state_data_prof",
            ),
        );
        let response = timeout(BOUND, client.execute(DB_NAME, batch.build()))
            .await
            .expect("subscription seed hang bound")
            .expect("subscription seed batch executes");
        for slot in 0..3u64 {
            let result = response
                .results
                .get(&shamir_query_types::read::OpSlot(slot))
                .unwrap_or_else(|| panic!("subscription seed lost slot {slot}"));
            assert!(
                !result.skipped,
                "subscription seed op slot {slot} was skipped"
            );
        }
        // Bounded teardown: `close` awaits a write lock and the transport
        // shutdown, so it carries the same hang bound as every other step.
        timeout(BOUND, async move { client.close().await })
            .await
            .expect("subscription seed close hang bound");
    })
}

/// `replication subscriptions` against a CONFIGURED subscription (the
/// empty-fixture golden above is not enough): the projection carries
/// EXACTLY the allowlisted fields of the engine's subscription record
/// (`execute/replication_seed/status.rs`) under the root
/// `{ subscriptions: [...] }` shape — identities, state, installation
/// state, bookmark/pull versions, the consistent version and the
/// certified gap endpoints — and NEVER the dropped hostile fields
/// (`status_message`, `last_terminal_reason`, source paths,
/// `schema_digest`, `subscription_state`). No secret material and no
/// upstream address appear in the output.
#[test]
fn replication_subscriptions_configured_golden() {
    let secure = boot_secure("replication_subscriptions_configured_golden");
    let fixture = &secure.shell;
    seed_catalogue(fixture);
    seed_subscription(fixture);
    overwrite_profile(
        fixture,
        &scram_profile(fixture, "tls-tcp", &fixture.tls_addr.to_string()),
    );
    let run = run_shell(fixture, &["replication", "subscriptions"]);
    assert!(
        !run.contains_canary(fixture.canary.as_str()),
        "shell secret leaked"
    );
    let payload = data(&run, "subscriptions");
    let entries = payload["subscriptions"]
        .as_array()
        .expect("subscriptions array");
    assert_eq!(entries.len(), 1, "exactly the configured subscription");
    let entry = &entries[0];
    // The configured identities, exactly as bound above.
    assert_eq!(entry["name"].as_str(), Some("state_data_sub"));
    assert_eq!(entry["db"].as_str(), Some(DB_NAME));
    assert_eq!(entry["repo"].as_str(), Some(REPO_NAME));
    assert_eq!(
        entry["state"].as_str(),
        Some("paused"),
        "a paused subscription must report its configured state"
    );
    assert_eq!(
        entry["installation_state"].as_str(),
        Some("ordinary"),
        "a subscription without a seed install reports the ordinary state"
    );
    // Version fields render as decimal strings; the certified gap
    // endpoints are NULL on an ORDINARY repo (no seed receipt, no
    // certified interval) — null OR a decimal string is accepted, but the
    // bookmark/pull/consistent versions are always present on a bound
    // repo. Assert each class exactly.
    for field in [
        "upstream_bookmark",
        "next_pull_version",
        "local_consistent_version",
    ] {
        assert!(
            leaf_u64(&entry[field]).is_some(),
            "subscription field `{field}` must render as a decimal string"
        );
    }
    for field in ["certified_gap_first", "certified_gap_through"] {
        assert!(
            entry[field].is_null() || leaf_u64(&entry[field]).is_some(),
            "gap endpoint `{field}` must be null (ordinary repo) or a decimal string"
        );
    }
    // The allowlist: dropped engine fields never appear, projected or not.
    let text = serde_json::to_string(entry).expect("entry serializes");
    for dropped in [
        "status_message",
        "last_terminal_reason",
        "source_db",
        "source_repo",
        "schema_digest",
        "subscription_state",
        "tcp://127.0.0.1:1",
    ] {
        assert!(
            !text.contains(dropped),
            "projected subscription leaked the non-allowlisted field `{dropped}`"
        );
    }
    // The entry carries ONLY allowlisted keys (no peer extras survive).
    if let Some(fields) = entry.as_object() {
        for key in fields.keys() {
            assert!(
                [
                    "db",
                    "repo",
                    "name",
                    "state",
                    "installation_state",
                    "recorded_identity",
                    "observed_identity",
                    "upstream_bookmark",
                    "next_pull_version",
                    "local_consistent_version",
                    "certified_gap_first",
                    "certified_gap_through",
                    "artifact_digest",
                    "source_lineage_id",
                    "source_history_epoch",
                    "seed_source_version",
                    "local_baseline_version",
                ]
                .contains(&key.as_str()),
                "non-allowlisted subscription key `{key}` was projected"
            );
        }
    }
}

// ── Fallback capture (profile dropped after creation) ─────────────────

/// Seed a REAL configured subscription whose `upstream` carries
/// [`HOSTILE_UPSTREAM`], then DROP the replication profile over the same
/// builder-only wire, so the status producer cannot expand the row and
/// must serve the FALLBACK branch (`entries.push(record)`): the raw
/// catalogue record, with all its non-allowlisted fields, reaches the
/// shell projector.
fn seed_fallback_subscription(fixture: &ShellFixture) {
    fixture.guard.mark("seed: fallback subscription");
    let addr = fixture.tls_addr;
    let pin = fixture.pin;
    let password = Zeroizing::new(fixture.canary.as_bytes().to_vec());
    fixture.rt.run(async move {
        let client = timeout(
            BOUND,
            super::harness::connect_tls_owned(addr, pin, password),
        )
        .await
        .expect("fallback seed connect hang bound")
        .expect("fallback seed verified TLS connect");
        let scope = ddl::repl_scope(DB_NAME).repo(REPO_NAME).build();
        let mut batch = Batch::new();
        batch.op(
            "publication",
            ddl::publication("fallback_pub")
                .scope(scope.clone())
                .build(),
        );
        batch.op(
            "profile",
            ddl::replication_profile("fallback_prof").stream(
                scope,
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            ),
        );
        batch.op(
            "sub",
            ddl::paused_subscription(
                "state_data_sub",
                HOSTILE_UPSTREAM,
                "fallback_pub",
                "fallback_prof",
            ),
        );
        let response = timeout(BOUND, client.execute(DB_NAME, batch.build()))
            .await
            .expect("fallback seed hang bound")
            .expect("fallback seed batch executes");
        for alias in ["publication", "profile", "sub"] {
            let result = response
                .results
                .get(&shamir_query_types::read::OpSlot(0))
                .unwrap_or_else(|| panic!("fallback seed lost alias {alias}"));
            assert!(!result.skipped, "fallback seed op `{alias}` was skipped");
        }
        // Fallback trigger: the profile disappears while the subscription
        // row keeps pointing at it, so no stream resolves and the status
        // producer returns the record unchanged.
        // The server checks the destructive-op tag against the session key:
        // build with a placeholder, canonicalize, sign, rebuild.
        let unsigned = ddl::drop_replication_profile("fallback_prof")
            .hmac("0".repeat(64))
            .build()
            .expect("drop profile op builds (placeholder tag)");
        let key = canon::derive_session_hmac_key(&client.session_id());
        let canonical = canon::canonical_batch_op(DB_NAME, &unsigned)
            .expect("canonical form of the drop-profile op");
        let tag = canon::compute_tag_hex(&key, &canonical);
        let mut drop_batch = Batch::new();
        drop_batch.op(
            "drop_profile",
            ddl::drop_replication_profile("fallback_prof")
                .hmac(&tag)
                .build()
                .expect("drop profile op builds"),
        );
        let dropped = timeout(BOUND, client.execute(DB_NAME, drop_batch.build()))
            .await
            .expect("profile drop hang bound")
            .expect("profile drop executes");
        let drop_result = dropped
            .results
            .get(&shamir_query_types::read::OpSlot(0))
            .unwrap_or_else(|| panic!("profile drop lost alias"));
        assert!(!drop_result.skipped, "profile drop was skipped");
        timeout(BOUND, async move { client.close().await })
            .await
            .expect("fallback seed close hang bound");
    })
}

/// The FALLBACK shell capture: with no resolvable profile the producer
/// serves the raw catalogue record, and the projector must still keep ONLY
/// the allowlisted fields that record actually carries — here `name` and
/// `state` — while `upstream` (hostile text), `publication`, `profile` and
/// the binding fields are dropped, `installation_state` and the
/// identity/version fields stay ABSENT (absent never becomes null), and
/// the human/JSON envelope fields are unchanged (JSON v1, `kind: result`,
/// one LF-terminated line, empty stderr).
#[test]
fn replication_subscriptions_fallback_drops_hostile_text_and_keeps_allowlist() {
    let secure = boot_secure("replication_subscriptions_fallback");
    let fixture = &secure.shell;
    seed_catalogue(fixture);
    seed_fallback_subscription(fixture);
    overwrite_profile(
        fixture,
        &scram_profile(fixture, "tls-tcp", &fixture.tls_addr.to_string()),
    );
    let run = run_shell(fixture, &["replication", "subscriptions"]);
    assert!(
        !run.contains_canary(fixture.canary.as_str()),
        "shell secret leaked"
    );
    let text = String::from_utf8_lossy(&run.stdout);
    assert!(
        !text.contains(HOSTILE_UPSTREAM),
        "projected fallback output leaked the raw upstream field"
    );
    let payload = data(&run, "subscriptions");
    let entries = payload["subscriptions"]
        .as_array()
        .expect("subscriptions array");
    assert_eq!(entries.len(), 1, "exactly the fallback subscription");
    let entry = &entries[0];
    assert_eq!(entry["name"].as_str(), Some("state_data_sub"));
    assert_eq!(
        entry["state"].as_str(),
        Some("paused"),
        "the fallback record keeps its configured state"
    );
    // Only the fields the RAW record carries and the allowlist admits
    // survive: everything else is absent, not null.
    let keys: Vec<&str> = entry
        .as_object()
        .expect("fallback entry is an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys.len(), 2, "exactly name and state survive: {keys:?}");
    for absent in [
        "installation_state",
        "recorded_identity",
        "observed_identity",
        "upstream_bookmark",
        "next_pull_version",
        "local_consistent_version",
        "certified_gap_first",
        "certified_gap_through",
        "artifact_digest",
        "source_lineage_id",
        "source_history_epoch",
        "seed_source_version",
        "local_baseline_version",
        "upstream",
        "publication",
        "profile",
        "binding_version",
        "binding_generation",
        "binding_destinations",
    ] {
        assert!(
            entry.get(absent).is_none(),
            "absent fallback field `{absent}` must not be projected"
        );
    }
}
