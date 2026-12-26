//! Regression for the `encode_pull_page` budget: the reserved prefix must use
//! the array header the codec really writes (fixarray 1 byte, array 16/32 —
//! 3/5 bytes), not a fixed worst case. With the old fixed 5-byte reservation a
//! single event that fits under a fixarray header was refused as `Ok(None)`.

use shamir_db::access::{principal64, Actor};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::replicated::{
    ReplicatedChangeOp, ReplicatedEvent as WireEvent, ReplicatedRecordChange,
};

use crate::replication::source::encode_pull_page;

/// One benign event whose encoded length is tunable through the record value.
fn benign_event(payload_bytes: usize) -> WireEvent {
    WireEvent {
        repo: "main".to_string(),
        commit_version: 1,
        tx_id: 1,
        actor: Actor::User(principal64([1u8; 16])),
        timestamp_ns: 0,
        changes: vec![ReplicatedRecordChange {
            table: "items".to_string(),
            key: b"k".to_vec(),
            op: ReplicatedChangeOp::Put,
            value: Some(vec![0xAB; payload_bytes]),
            incarnation: None,
        }],
        field_bindings: Vec::new(),
        dictionary: None,
    }
}

fn benign_events(count: usize, payload_bytes: usize) -> Vec<WireEvent> {
    (0..count)
        .map(|i| WireEvent {
            commit_version: u64::try_from(i + 1).expect("fixture version"),
            ..benign_event(payload_bytes)
        })
        .collect()
}

fn decoded_page_is(page: &[u8], events: &[WireEvent]) {
    let decoded: Vec<WireEvent> = wire_decode(page).expect("page decodes");
    assert_eq!(decoded.len(), events.len(), "page event count");
    if !events.is_empty() {
        assert_eq!(decoded, events, "page contents");
    }
}

#[test]
fn first_event_fits_under_its_fixarray_header() {
    // Two events so a one-event budget cannot be satisfied by the full-page
    // encoding the function returns untouched when everything fits.
    let events = benign_events(2, 64);
    let one = wire_encode(&events[..1]).expect("encode").len();
    // Exact budget: the fixarray header plus the one event, all inside `one`.
    let page = encode_pull_page(&events, one)
        .expect("encode")
        .expect("one event fits its real header");
    assert_eq!(page.len(), one);
    decoded_page_is(&page, &events[..1]);
    // One below: not even the first event fits.
    assert_eq!(encode_pull_page(&events, one - 1).expect("encode"), None);
}

#[test]
fn header_grows_from_fixarray_to_array16_at_sixteen() {
    // 17 events so the budget for 16 forces the truncation path.
    let events = benign_events(17, 64);
    let one = wire_encode(&events[0]).expect("encode").len();
    let sixteen = wire_encode(&events[..16]).expect("encode").len();
    // Exact budget: array 16 header (3 bytes) plus sixteen events.
    let page = encode_pull_page(&events, sixteen)
        .expect("encode")
        .expect("sixteen events fit under array 16");
    assert_eq!(page.len(), sixteen);
    decoded_page_is(&page, &events[..16]);
    // One below: the sixteenth no longer fits, fifteen remain under fixarray.
    let page = encode_pull_page(&events, sixteen - 1)
        .expect("encode")
        .expect("fifteen events still fit");
    assert_eq!(page.len(), 1 + 15 * one);
    decoded_page_is(&page, &events[..15]);
}

#[test]
fn full_page_is_unchanged_and_empty_page_holds() {
    let events = benign_events(3, 64);
    let all = wire_encode(&events).expect("encode");
    let page = encode_pull_page(&events, all.len())
        .expect("encode")
        .expect("full page fits");
    assert_eq!(page, all, "full page is byte-identical to one encoding");
    decoded_page_is(&page, &events);

    // Empty journal page: the empty fixarray alone, or nothing.
    let empty: Vec<WireEvent> = Vec::new();
    let page = encode_pull_page(&empty, 1)
        .expect("encode")
        .expect("empty page fits one byte");
    decoded_page_is(&page, &empty);
    assert_eq!(encode_pull_page(&empty, 0).expect("encode"), None);
}
