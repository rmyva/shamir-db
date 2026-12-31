//! How a page is cut to the room of its reply.

use std::sync::Arc;

use shamir_query_types::admin::observe::{LogLevel, LogRecord, ReadLogReply};
use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_tx::CancelHandle;

use super::{Deadline, Room};

/// `count` lines of about 1000 bytes.
fn page(count: usize) -> ReadLogReply {
    let line = LogRecord {
        seq: None,
        offset: None,
        time_ns: None,
        level: LogLevel::Info,
        target: "node".into(),
        message: "x".repeat(1000),
        truncated: false,
    };
    ReadLogReply {
        records: vec![line; count],
        ..ReadLogReply::default()
    }
}

fn room(cap: usize) -> Room {
    Room {
        cap,
        cancel: Arc::new(CancelHandle::default()),
        deadline: Deadline::of(u64::MAX),
    }
}

/// The limits that `fit` has asked for, and the lines of its page.
fn asked(room: &Room, limit: usize, lines: usize) -> (Vec<usize>, usize, u64) {
    let mut limits = Vec::new();
    let page = room
        .fit(limit, |limit| {
            limits.push(limit);
            Ok(page(limit.min(lines)))
        })
        .expect("a page");
    (limits, page.records.len(), page.too_long_lines)
}

fn code(answer: Result<ReadLogReply, Box<DbResponse>>) -> WireFaultCode {
    match answer.map_err(|refusal| *refusal) {
        Err(DbResponse::Error { fault }) => fault.code,
        other => panic!("a refusal was expected, not {other:?}"),
    }
}

#[test]
fn a_page_with_room_is_read_once() {
    assert_eq!(asked(&room(usize::MAX), 9, 3), (vec![9], 3, 0));
    assert_eq!(asked(&room(100), 9, 0), (vec![9], 0, 0));
}

#[test]
fn a_page_over_the_cap_is_read_again_with_what_fits() {
    assert_eq!(asked(&room(3500), 9, 9), (vec![9, 3], 3, 0));
}

#[test]
fn one_line_over_the_cap_is_counted_and_left_out() {
    assert_eq!(asked(&room(500), 9, 9), (vec![9, 1], 0, 1));
}

/// The budget of all replies shortens a page, but does not empty it: when not
/// even one line has room, the client asks again.
#[test]
fn the_budget_of_the_server_halves_the_page() {
    let limited = room(usize::MAX);
    limited.cancel.meter_results(|bytes| bytes <= 3000);
    assert_eq!(asked(&limited, 8, 8), (vec![8, 2], 2, 0));
    let full = room(usize::MAX);
    full.cancel.meter_results(|_| false);
    for lines in [0, 8] {
        let refusal = full.fit(8, |limit| Ok(page(limit.min(lines))));
        assert_eq!(code(refusal), WireFaultCode::ServerBusy);
    }
}

#[test]
fn a_request_that_nobody_waits_for_reads_no_further() {
    for abandon in [false, true] {
        let room = room(3500);
        let mut reads = 0;
        let refusal = room.fit(9, |limit| {
            reads += 1;
            if abandon {
                room.cancel.abandon();
            } else {
                room.cancel.try_cancel().expect("a running request");
            }
            Ok(page(limit))
        });
        assert_eq!(reads, 1);
        assert_eq!(code(refusal), WireFaultCode::Cancelled);
    }
}
