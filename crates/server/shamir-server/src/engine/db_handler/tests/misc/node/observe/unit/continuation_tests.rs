//! The text of a continuation: every place survives it, nothing else is one.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use shamir_connect::common::crypto::sha256;
use shamir_server_security::ops::{AuditContinuation, FileContinuation, LogCursor};

use super::{Continuation, CHECKSUM_BYTES, MAX_TEXT};

fn every_kind() -> Vec<Continuation> {
    let mut all = vec![
        Continuation::Ring(LogCursor { ring_id: 0, seq: 0 }),
        Continuation::Ring(LogCursor {
            ring_id: u64::MAX,
            seq: u64::MAX - 1,
        }),
        Continuation::File(FileContinuation {
            offset: 7,
            file_id: [u64::MAX, 1],
        }),
    ];
    for archive in [None, Some(0), Some(u64::MAX)] {
        for file_id in [None, Some([0, 0]), Some([3, u64::MAX])] {
            for newest_archive in [None, Some(0), Some(9)] {
                all.push(Continuation::Audit(AuditContinuation {
                    archive,
                    file_id,
                    offset: 5,
                    discard_end: u64::MAX,
                    newest_archive,
                }));
            }
        }
    }
    all
}

/// The text of `body` with the checksum that belongs to it.
fn sealed(body: &[u8]) -> String {
    let mut bytes = body.to_vec();
    bytes.extend_from_slice(&sha256(body)[..CHECKSUM_BYTES]);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn body_of(text: &str) -> Vec<u8> {
    let mut bytes = URL_SAFE_NO_PAD.decode(text).expect("base64");
    bytes.truncate(bytes.len() - CHECKSUM_BYTES);
    bytes
}

#[test]
fn every_place_comes_back_as_it_was() {
    for place in every_kind() {
        let text = place.encode();
        assert!(text.len() <= MAX_TEXT);
        assert_eq!(Continuation::decode(&text), Some(place));
        assert_eq!(sealed(&body_of(&text)), text);
    }
}

#[test]
fn a_text_with_one_changed_or_missing_character_is_none() {
    for place in every_kind() {
        let text = place.encode();
        for at in 0..text.len() {
            let mut changed = text.clone().into_bytes();
            changed[at] = if changed[at] == b'A' { b'B' } else { b'A' };
            let changed = String::from_utf8(changed).expect("text");
            assert_eq!(Continuation::decode(&changed), None, "{text} at {at}");
            assert_eq!(Continuation::decode(&text[..at]), None, "{text} to {at}");
        }
    }
}

/// The checksum of these is right: the layout itself is refused.
#[test]
fn another_version_kind_or_length_is_none() {
    for place in every_kind() {
        let body = body_of(&place.encode());
        let mut older = body.clone();
        older[0] = 0;
        let mut newer = body.clone();
        newer[0] = 2;
        let mut unknown = body.clone();
        unknown[1] = b'z';
        let longer = [&body[..], &[0]].concat();
        let shorter = body[..body.len() - 8].to_vec();
        for body in [older, newer, unknown, longer, shorter] {
            assert_eq!(Continuation::decode(&sealed(&body)), None, "{body:?}");
        }
    }
}

#[test]
fn an_absent_number_that_has_a_value_is_none() {
    let place = Continuation::Audit(AuditContinuation::default());
    let body = body_of(&place.encode());
    // Flags, archive, file id, offset, end of a discarded row, newest archive.
    for (number, allowed) in [
        (0, false),
        (1, false),
        (2, false),
        (3, false),
        (4, true),
        (5, true),
        (6, false),
    ] {
        let mut changed = body.clone();
        // The highest flag bit means nothing.
        changed[2 + number * 8] = 0x80;
        let found = Continuation::decode(&sealed(&changed));
        assert_eq!(found.is_some(), allowed, "number {number}");
    }
}

#[test]
fn other_texts_are_none() {
    let long = "A".repeat(MAX_TEXT + 1);
    for text in ["", "A", "====", "not base64!", "\u{5d0}", "AAAA", &long] {
        assert_eq!(Continuation::decode(text), None, "{text}");
    }
}
