//! Service-level hostile-refusal tests: rejected bodies must not advance the
//! login exchange, create or consume pending entries, leak admission slots, or
//! change observable verdicts.
//!
//! Metrics note: outcome counters go through the process-global recorder and
//! this crate has no local-recorder dev-dependency, so metric deltas are not
//! asserted here.
//!
//! Observation (RED ORACLE, suspected production defect): `finish_inner`
//! (crates/server/shamir-server-security/src/security/perimeter/http_login/
//! service/finish.rs) claims and takes the pending entry *before* proof
//! verification, so a correctly-shaped body with a wrong proof currently
//! consumes its entry and answers `authentication_failed`. The task requires
//! rejected input not to consume a pending entry, so the tests below assert
//! the required behavior and are expected to fail against current production
//! code (claim at the `pending.claim` call, `claim.take()` ahead of
//! `verify_http_login_proof`). Parse-refused bodies return before the claim
//! and must not touch any state.
//!
//! Admission note: hostile refusals must not leak admission slots, so after
//! each refusal batch the documented per-source capacity (16 base-prefix
//! slots, `BASE_SLOT_LIMIT`) must still be fillable and then enforce the cap.

use std::time::{Duration, Instant};

use rmp_serde::from_slice;
use serde::Deserialize;
use serde_bytes::ByteBuf;

use super::service_fixture::{client_proof, insert_pending, service_fixture, source};
use super::support::{begin_seed, finish_seed, hex_prefix, run_case, Xorshift, FINISH_ID};
use crate::http_login::admission::{AdmissionError, Source};
use crate::http_login::pending::PendingId;
use crate::http_login::service::{begin, begin_with_id_generator, finish};

/// Documented per-source (base-prefix) admission slot capacity.
const BASE_SLOT_LIMIT: usize = 16;

/// After hostile refusals, fill and hold the documented per-source slot
/// capacity from exactly the same `source()` the BEGIN/FINISH refusals used:
/// every slot must be available (no leak by refusals) and the next admit must
/// hit the cap.
async fn assert_no_admission_slot_leak(
    fixture: &super::service_fixture::ServiceFixture,
    label: &str,
) {
    let slot_source = source();
    let mut permits = Vec::new();
    for index in 0..BASE_SLOT_LIMIT {
        permits.push(
            fixture
                .context
                .admission
                .admit_slot_for_test(slot_source)
                .await
                .unwrap_or_else(|error| {
                    panic!(
                        "{label}: documented per-source slot capacity leaked \
                         (slot {index} of {BASE_SLOT_LIMIT} unavailable: {error:?})"
                    )
                }),
        );
    }
    assert!(
        matches!(
            fixture
                .context
                .admission
                .admit_slot_for_test(slot_source)
                .await,
            Err(AdmissionError::SourceSlots)
        ),
        "{label}: slot cap not enforced at the documented capacity of {BASE_SLOT_LIMIT}"
    );
    drop(permits);
}

#[derive(Deserialize)]
struct ChallengeId {
    handshake_id: ByteBuf,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
}

fn assert_refusal(
    status: u16,
    body: &[u8],
    case: &str,
    input: &[u8],
    expected_status: u16,
    expected_code: &str,
) {
    let diagnostic = format!(
        "case {case}; offset/byte: not applicable (non-mutation case); input hex \
         (first <=128 bytes): {}",
        hex_prefix(input)
    );
    assert_eq!(status, expected_status, "{diagnostic}: wrong status");
    let decoded: ErrorBody =
        from_slice(body).unwrap_or_else(|error| panic!("{diagnostic}: {error}"));
    assert_eq!(
        decoded.error, expected_code,
        "{diagnostic}: wrong error kind"
    );
}

/// Fail the case after its awaited service call returns if the call exceeded
/// the 2-second budget. Synchronous CPU loops inside the service cannot be
/// preempted by this check; it can only observe the overrun after return.
fn assert_service_within_budget(case: &str, input: &[u8], started: Instant) {
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "case {case} service call exceeded the 2s budget ({}ms); synchronous CPU loops \
         cannot be preempted by this check; input hex (first <=128 bytes): {}",
        elapsed.as_millis(),
        hex_prefix(input)
    );
}

fn begin_refusals() -> Vec<(&'static str, Vec<u8>)> {
    let seed = begin_seed();
    let mut prng = Xorshift::new(0x2146_0004);
    let mutated = {
        let mut value = seed.clone();
        value[seed.len() / 2] ^= 0xff;
        value
    };
    let oversized = {
        let mut value = seed.clone();
        value.resize(4097, 0x00);
        value
    };
    vec![
        ("empty", Vec::new()),
        ("truncated", seed[..seed.len() / 2].to_vec()),
        ("mutated", mutated),
        ("oversized", oversized),
        ("random", prng.bytes(512)),
    ]
}

/// Hostile BEGIN bodies are refused 400 and leave the pending table and the
/// admission pin budget untouched; an accepted control body then creates
/// exactly one pending entry.
#[tokio::test(start_paused = true)]
async fn begin_refusals_leave_login_state_untouched() {
    let fixture = service_fixture().await;
    assert_eq!(
        fixture.context.pending.count().await,
        0,
        "fixture starts empty"
    );

    for (case, body) in begin_refusals() {
        let started = Instant::now();
        let response = begin(&fixture.context, source(), &body).await;
        assert_service_within_budget(case, &body, started);
        let body_bytes = response.body().to_vec();
        let status = response.status().as_u16();
        run_case(case, &body, || {
            assert_refusal(status, &body_bytes, case, &body, 400, "invalid_request");
        });
    }
    assert_eq!(
        fixture.context.pending.count().await,
        0,
        "refused begin must not create pending entries"
    );
    // The admission pin budget and per-source slot capacity must not have
    // been consumed by refusals.
    assert_no_admission_slot_leak(&fixture, "hostile begin refusals").await;
    for index in 0..128_u8 {
        let address = std::net::IpAddr::from([10_u8, 0, 0, index]);
        let pins = fixture
            .context
            .admission
            .pin_source(Source::from_ip(address))
            .await;
        assert!(
            pins.is_some(),
            "admission pin budget leaked by refused begins"
        );
        drop(pins);
    }

    // Accepted control: a valid body creates exactly one pending entry.
    let id = [0x5a; 32];
    let seed = begin_seed();
    let started = Instant::now();
    let response = begin_with_id_generator(&fixture.context, source(), &seed, || Some(id)).await;
    assert_service_within_budget("accepted begin control", &seed, started);
    assert_eq!(response.status().as_u16(), 200, "accepted begin control");
    let challenge: ChallengeId = from_slice(response.body()).expect("decode challenge id");
    assert_eq!(challenge.handshake_id.as_slice(), &id);
    assert_eq!(
        fixture.context.pending.count().await,
        1,
        "one pending entry"
    );
    assert!(
        fixture.context.pending.contains_id(PendingId(id)).await,
        "created pending entry present"
    );
}

/// Hostile FINISH bodies are refused 400 and neither consume nor evict live
/// pending entries; entries stay claimable, and the valid round-trip control
/// then consumes its entry and issues a token.
#[tokio::test(start_paused = true)]
async fn finish_refusals_leave_pending_entries_claimable() {
    let fixture = service_fixture().await;
    let scope = super::support::scope_seed();
    let transcript = insert_pending(&fixture, FINISH_ID, &scope).await;
    let other_id = [0x6b; 32];
    let other_transcript = insert_pending(&fixture, other_id, &scope).await;
    let proof = client_proof(&transcript);
    assert_eq!(fixture.context.pending.count().await, 2, "two live entries");

    let seed = finish_seed();
    let mut prng = Xorshift::new(0x2146_0005);
    let mutated = {
        let mut value = seed.clone();
        value[3] ^= 0x80;
        value
    };
    let oversized = {
        let mut value = seed.clone();
        value.resize(257, 0x00);
        value
    };
    let parse_refusals: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("truncated", seed[..seed.len() / 2].to_vec()),
        ("mutated", mutated),
        ("oversized", oversized),
        ("random", prng.bytes(256)),
    ];
    let started = Instant::now();
    for (case, body) in &parse_refusals {
        let started = Instant::now();
        let response = finish(&fixture.context, source(), body).await;
        assert_service_within_budget(case, body, started);
        let body_bytes = response.body().to_vec();
        let status = response.status().as_u16();
        run_case(case, body, || {
            assert_refusal(status, &body_bytes, case, body, 400, "invalid_request");
        });
    }
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "hostile finish batch overran its watchdog budget; synchronous CPU loops cannot be \
         preempted by this check"
    );
    assert_no_admission_slot_leak(&fixture, "hostile finish refusals").await;
    assert_eq!(
        fixture.context.pending.count().await,
        2,
        "refused finish must not consume pending entries"
    );
    assert!(
        fixture
            .context
            .pending
            .contains_id(PendingId(FINISH_ID))
            .await,
        "first entry still live"
    );

    // Unknown handshake id: shape-valid, claim fails, nothing consumed.
    let unknown_body = finish_body([0x11; 32], proof);
    let started = Instant::now();
    let response = finish(&fixture.context, source(), &unknown_body).await;
    assert_service_within_budget("unknown id", &unknown_body, started);
    assert_refusal(
        response.status().as_u16(),
        response.body(),
        "unknown id",
        &unknown_body,
        401,
        "authentication_failed",
    );
    assert_eq!(fixture.context.pending.count().await, 2, "nothing consumed");

    // Wrong proof: the service claims (and takes) the entry *before* proof
    // verification (finish.rs finish_inner, claim at the pending.claim call,
    // claim.take() ahead of verify_http_login_proof). The task requires
    // rejected input not to consume a pending entry, so this is a red oracle
    // against the suspected production defect: assert both entries survive.
    let mut wrong_proof = proof;
    wrong_proof[0] ^= 1;
    let wrong_body = finish_body(FINISH_ID, wrong_proof);
    let started = Instant::now();
    let response = finish(&fixture.context, source(), &wrong_body).await;
    assert_service_within_budget("wrong proof", &wrong_body, started);
    assert_refusal(
        response.status().as_u16(),
        response.body(),
        "wrong proof",
        &wrong_body,
        401,
        "authentication_failed",
    );
    assert_eq!(
        fixture.context.pending.count().await,
        2,
        "RED ORACLE: wrong-proof refusal must not consume a pending entry; production \n         claims at finish.rs finish_inner (pending.claim then claim.take() before \n         verify_http_login_proof) and currently consumes it"
    );
    assert!(
        fixture
            .context
            .pending
            .contains_id(PendingId(FINISH_ID))
            .await,
        "RED ORACLE: claimed entry must still be present after wrong-proof refusal"
    );
    assert!(
        fixture
            .context
            .pending
            .contains_id(PendingId(other_id))
            .await,
        "RED ORACLE: untouched entry must still be present"
    );

    // Valid controls prove both entries remain claimable after the refusals:
    // each valid proof consumes its own entry and issues a token.
    let valid_first = finish_body(FINISH_ID, proof);
    let started = Instant::now();
    let response = finish(&fixture.context, source(), &valid_first).await;
    assert_service_within_budget("valid finish control (first)", &valid_first, started);
    assert_eq!(
        response.status().as_u16(),
        200,
        "valid finish issues (first)"
    );
    assert_eq!(
        fixture.context.pending.count().await,
        1,
        "first entry consumed by its valid proof"
    );
    let valid = finish_body(other_id, client_proof(&other_transcript));
    let started = Instant::now();
    let response = finish(&fixture.context, source(), &valid).await;
    assert_service_within_budget("valid finish control (second)", &valid, started);
    assert_eq!(response.status().as_u16(), 200, "valid finish issues");
    assert_eq!(
        fixture.context.pending.count().await,
        0,
        "all entries consumed"
    );
}

fn finish_body(id: [u8; 32], proof: [u8; 32]) -> Vec<u8> {
    rmp_serde::to_vec_named(&FinishWireBody {
        protocol_version: 1,
        handshake_id: serde_bytes::Bytes::new(&id),
        client_proof: serde_bytes::Bytes::new(&proof),
    })
    .expect("named finish encoding")
}

#[derive(serde::Serialize)]
struct FinishWireBody<'a> {
    protocol_version: u8,
    handshake_id: &'a serde_bytes::Bytes,
    client_proof: &'a serde_bytes::Bytes,
}
