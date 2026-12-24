//! Hostile mux `decode_frame` matrix. The demux returns `None` on any
//! refusal; accepted envelopes must equal the producer control exactly.
//!
//! Watchdog: every case runs on a worker thread; the parent waits 30 s. A
//! `std::thread` CANNOT be preempted or terminated — a synchronous CPU loop
//! that never returns keeps the detached worker alive after the timeout.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use shamir_connect::common::envelope::ResponseEnvelope;

use super::super::hostile_input::reader_tests::{hex, Rng};
use super::{decode_frame, DemuxResult};
use crate::tests::auth::allocation_oracle_tests::allocated_bytes;

/// Runs `check` on a worker thread bounded by a 30 s watchdog. On expiry the
/// worker is abandoned (not killed): CPU loops cannot be preempted.
fn watched<T: Send + 'static>(
    case: &str,
    input: &[u8],
    check: impl FnOnce(&[u8]) -> T + Send + 'static,
) -> T {
    let owned = input.to_vec();
    let diag = hex(input);
    let name = case.to_owned();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(check(&owned));
    });
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(value) => value,
        Err(err) => panic!("watchdog case={name} err={err} input={diag}"),
    }
}

fn refused(case: &str, offset: usize, byte: Option<u8>, input: &[u8], result: Option<DemuxResult>) {
    assert!(
        result.is_none(),
        "case={case} offset={offset} byte={byte:?} input={} outcome={}",
        hex(input),
        if result.is_some() {
            "decoded-result-present (red finding)"
        } else {
            "refused"
        }
    );
}

#[test]
fn producer_control_and_full_matrix() {
    let seed = ResponseEnvelope::ok(Some(17), vec![1, 2, 3, 4])
        .to_msgpack()
        .unwrap();
    let control = watched("mux/control", &seed, decode_frame);
    let Some(DemuxResult::Response { rid, payload }) = control else {
        panic!("producer control refused: input={}", hex(&seed));
    };
    assert_eq!(rid, Some(17));
    assert_eq!(payload, vec![1, 2, 3, 4]);

    // Empty + every proper prefix.
    for end in 0..seed.len() {
        let input = &seed[..end];
        let result = watched(&format!("mux/prefix/{end}"), input, decode_frame);
        refused(&format!("mux/prefix/{end}"), end, None, input, result);
    }
    // Single-byte replacements 00/ff/7f/80 at every offset, unchanged skipped.
    for (offset, original) in seed.iter().enumerate() {
        for replacement in [0x00u8, 0xff, 0x7f, 0x80] {
            if replacement == *original {
                continue;
            }
            let mut input = seed.clone();
            input[offset] = replacement;
            let result = watched(
                &format!("mux/replace/{offset}/{replacement:02x}"),
                &input,
                decode_frame,
            );
            // The envelope has no integrity field: a replaced byte (e.g. in a key
            // name) may decode to a different valid envelope. Only an accepted
            // result equal to the control means a changed byte was ignored.
            let same = matches!(
                &result,
                Some(DemuxResult::Response { rid: Some(17), payload })
                    if payload.as_slice() == [1, 2, 3, 4]
            );
            if result.is_some() && !same {
                continue;
            }
            refused("mux/replace", offset, Some(replacement), &input, result);
        }
    }
    // Pseudo-random strings (fixed-seed xorshift).
    let mut rng = Rng(0x2161_5eed_cafe_babe);
    for index in 0..32 {
        let size = (rng.next() as usize) % 96;
        let mut input = Vec::with_capacity(size);
        for _ in 0..size {
            input.push(rng.next() as u8);
        }
        let result = watched(&format!("mux/random/{index}"), &input, decode_frame);
        refused(
            &format!("mux/random/{index}"),
            usize::MAX,
            None,
            &input,
            result,
        );
    }
    // Nesting bomb: 10,000 repeated fixarray headers around one nil.
    let mut bomb = seed.clone();
    bomb.truncate(1);
    bomb.extend(vec![0x91u8; 10_000]);
    bomb.push(0xc0);
    let result = watched("mux/nesting-bomb", &bomb, decode_frame);
    refused("mux/nesting-bomb", usize::MAX, None, &bomb, result);
}

/// A frame full of nils is refused without a value per element.
#[test]
fn hostile_element_count_costs_no_memory() {
    const NILS: u32 = 1 << 20;
    // [1 (response), 7, [nil; NILS]]
    let mut frame = vec![0x93, 0x01, 0x07, 0xdd];
    frame.extend_from_slice(&NILS.to_be_bytes());
    frame.resize(frame.len() + NILS as usize, 0xc0);
    let (result, bytes) = allocated_bytes(|| decode_frame(&frame));
    assert!(result.is_none(), "a nil array is not a payload");
    assert!(bytes < 4096, "decode allocated {bytes} bytes");
}
