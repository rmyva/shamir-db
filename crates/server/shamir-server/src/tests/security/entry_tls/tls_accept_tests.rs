//! Hostile ClientHello properties derived from this crate's own
//! `TlsConnector` output: truncations and single-byte replacements of the
//! captured producer flight end in a typed handshake refusal; the accepted
//! control handshake keeps working on the same listener after every
//! refusal. No record offsets or byte literals are handwritten.

use super::support::{
    accept_hostile, accepted_control, fixture, hex_head, producer_flight, record_payload_span,
    AcceptOutcome, TlsFixture,
};

fn fail(case: &str, input: &[u8], detail: &str) -> String {
    format!("case {case}: {detail}; hex {}", hex_head(input))
}

/// Asserts the hostile outcome classes. An Accepted outcome on hostile
/// bytes is a finding; a watchdog expiry already panicked inside
/// `accept_hostile` naming the case and the input hex.
async fn assert_refused(f: &TlsFixture, case: &str, payload: &[u8]) {
    let outcome = accept_hostile(f, case, payload).await;
    match outcome {
        AcceptOutcome::Accepted => panic!(
            "{}",
            fail(case, payload, "hostile bytes completed a TLS handshake")
        ),
        AcceptOutcome::Refused { writer_diagnostic } => {
            if let Some(diagnostic) = writer_diagnostic {
                eprintln!("case {case}: refusal diagnostic: {diagnostic}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_seed_control_completes_tls13_with_exporter() {
    let f = fixture().await;
    accepted_control(&f).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mutated_producer_flights_are_typed_refusals() {
    let f = fixture().await;
    let flight = producer_flight(&f).await;
    let (payload_start, payload_end) = record_payload_span(&flight);
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();

    // EVERY proper prefix of the real producer flight, including the empty
    // prefix and the bare 5-byte record header, up to one byte short of the
    // full flight.
    for cut in 0..flight.len() {
        cases.push((format!("prefix_{cut}"), flight[..cut].to_vec()));
    }

    // Single-byte replacements inside the real producer payload. Payloads
    // of 512 bytes or fewer get every position; larger payloads use a fixed
    // 513-byte stride so the suite stays in its time budget while keeping
    // the stride deterministic and independent of the seed. The last
    // payload byte is always covered, and no-op flips are skipped.
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    let payload_len = payload_end - payload_start;
    let stride: usize = if payload_len <= 512 { 1 } else { 513 };
    let mut offsets: Vec<usize> = (payload_start..payload_end).step_by(stride).collect();
    if offsets.last() != Some(&(payload_end - 1)) {
        offsets.push(payload_end - 1);
    }
    for byte in REPLACEMENTS {
        for offset in &offsets {
            if flight[*offset] == byte {
                continue; // no-op flip: the producer byte already matches
            }
            let mut mutated = flight.clone();
            mutated[*offset] = byte;
            cases.push((format!("replace_{byte:02x}_at_{offset}"), mutated));
        }
    }

    for (case, payload) in &cases {
        assert_refused(&f, case, payload).await;
    }
    // Accepted control on the SAME listener after every refusal.
    accepted_control(&f).await;
}
