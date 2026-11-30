use serde::{Deserialize, Serialize};
use std::io::Cursor;

use crate::admin::{ActivityRequestState, ActivityRow, ActivityTxState, RequestExecId};
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ActivityRowTwin {
    Session {
        session_handle: u64,
        user: String,
        transport: String,
        created_at_ns: u64,
        idle_ns: u64,
        open_transactions: usize,
        open_cursors: usize,
    },
    Request {
        request_exec_id: RequestExecId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_handle: Option<u64>,
        user: String,
        db: String,
        op_kind: String,
        state: ActivityRequestState,
        elapsed_ns: u64,
    },
    Transaction {
        tx_handle: u64,
        session_handle: u64,
        user: String,
        state: ActivityTxState,
        idle_ns: u64,
    },
    Cursor {
        cursor_id: u64,
        session_handle: u64,
        user: String,
        table: String,
        pinned_version: u64,
        open_ns: u64,
    },
}

fn assert_named(value: ActivityRow, twin: ActivityRowTwin) -> Vec<u8> {
    let bytes = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(bytes, rmp_serde::to_vec_named(&twin).unwrap());
    assert_eq!(rmp_serde::from_slice::<ActivityRow>(&bytes).unwrap(), value);
    bytes
}

fn assert_numeric_roundtrip(value: ActivityRow) {
    let bytes = wire_encode(&value).unwrap();
    assert_eq!(wire_decode::<ActivityRow>(&bytes).unwrap(), value);
}

#[test]
fn activity_row_named_twin_and_numeric_goldens() {
    let session = ActivityRow::Session {
        session_handle: 1,
        user: "a".into(),
        transport: "t".into(),
        created_at_ns: 2,
        idle_ns: 3,
        open_transactions: 4,
        open_cursors: 5,
    };
    let session_twin = ActivityRowTwin::Session {
        session_handle: 1,
        user: "a".into(),
        transport: "t".into(),
        created_at_ns: 2,
        idle_ns: 3,
        open_transactions: 4,
        open_cursors: 5,
    };
    // Literal named map: {kind: session, session_handle: 1, user: a, transport: t,
    // created_at_ns: 2, idle_ns: 3, open_transactions: 4, open_cursors: 5}.
    const NAMED_SESSION: &[u8] = &[
        0x88, 0xa4, b'k', b'i', b'n', b'd', 0xa7, b's', b'e', b's', b's', b'i', b'o', b'n', 0xae,
        b's', b'e', b's', b's', b'i', b'o', b'n', b'_', b'h', b'a', b'n', b'd', b'l', b'e', 0x01,
        0xa4, b'u', b's', b'e', b'r', 0xa1, b'a', 0xa9, b't', b'r', b'a', b'n', b's', b'p', b'o',
        b'r', b't', 0xa1, b't', 0xad, b'c', b'r', b'e', b'a', b't', b'e', b'd', b'_', b'a', b't',
        b'_', b'n', b's', 0x02, 0xa7, b'i', b'd', b'l', b'e', b'_', b'n', b's', 0x03, 0xb1, b'o',
        b'p', b'e', b'n', b'_', b't', b'r', b'a', b'n', b's', b'a', b'c', b't', b'i', b'o', b'n',
        b's', 0x04, 0xac, b'o', b'p', b'e', b'n', b'_', b'c', b'u', b'r', b's', b'o', b'r', b's',
        0x05,
    ];
    let named_bytes = rmp_serde::to_vec_named(&session).unwrap();
    let mut named_reader = Cursor::new(named_bytes.as_slice());
    let decoded_named = rmpv::decode::read_value(&mut named_reader).unwrap();
    assert_eq!(decoded_named.as_map().unwrap().len(), 8);
    assert_eq!(named_bytes, NAMED_SESSION);
    assert_eq!(assert_named(session.clone(), session_twin), NAMED_SESSION);
    assert_eq!(
        rmp_serde::from_slice::<ActivityRow>(NAMED_SESSION).unwrap(),
        session
    );
    // Session has variant ID 0 and declaration-index field IDs 0..6. Hand-derived bytes:
    // {0: {0: 1, 1: "a", 2: "t", 3: 2, 4: 3, 5: 4, 6: 5}.
    assert_eq!(
        wire_encode(&session).unwrap(),
        [
            0x81, 0x00, 0x87, 0x00, 0x01, 0x01, 0xa1, b'a', 0x02, 0xa1, b't', 0x03, 0x02, 0x04,
            0x03, 0x05, 0x04, 0x06, 0x05,
        ]
    );
    let session_numeric = [
        0x81, 0x00, 0x87, 0x00, 0x01, 0x01, 0xa1, b'a', 0x02, 0xa1, b't', 0x03, 0x02, 0x04, 0x03,
        0x05, 0x04, 0x06, 0x05,
    ];
    assert_eq!(
        wire_decode::<ActivityRow>(&session_numeric).unwrap(),
        session
    );

    let cursor = ActivityRow::Cursor {
        cursor_id: 11,
        session_handle: 1,
        user: "a".into(),
        table: "t".into(),
        pinned_version: 2,
        open_ns: 3,
    };
    let cursor_twin = ActivityRowTwin::Cursor {
        cursor_id: 11,
        session_handle: 1,
        user: "a".into(),
        table: "t".into(),
        pinned_version: 2,
        open_ns: 3,
    };
    // Variant 3 with Cursor field IDs 0..5, all values in its scalar/String closed boundary.
    let cursor_numeric = [
        0x81, 0x03, 0x86, 0x00, 0x0b, 0x01, 0x01, 0x02, 0xa1, b'a', 0x03, 0xa1, b't', 0x04, 0x02,
        0x05, 0x03,
    ];
    assert_eq!(wire_encode(&cursor).unwrap(), cursor_numeric);
    assert_eq!(wire_decode::<ActivityRow>(&cursor_numeric).unwrap(), cursor);
    assert_named(cursor, cursor_twin);
}

#[test]
fn activity_row_named_twin_covers_all_variants_and_optional_field() {
    // Request is excluded from numeric hex oracles: RequestExecId and ActivityRequestState are
    // unconverted/outside the closed scalar boundary. Transaction is likewise excluded because
    // ActivityTxState is unconverted. Both remain covered on the named twin path below.
    for session_handle in [Some(7), None] {
        let request = ActivityRow::Request {
            request_exec_id: RequestExecId(42),
            session_handle,
            user: "alice".into(),
            db: "main".into(),
            op_kind: "read".into(),
            state: ActivityRequestState::Running,
            elapsed_ns: 12,
        };
        let twin = ActivityRowTwin::Request {
            request_exec_id: RequestExecId(42),
            session_handle,
            user: "alice".into(),
            db: "main".into(),
            op_kind: "read".into(),
            state: ActivityRequestState::Running,
            elapsed_ns: 12,
        };
        let named = assert_named(request.clone(), twin);
        let mut reader = Cursor::new(named.as_slice());
        let value = rmpv::decode::read_value(&mut reader).unwrap();
        let has_session_handle = value
            .as_map()
            .unwrap()
            .iter()
            .any(|(key, _)| key.as_str() == Some("session_handle"));
        assert_eq!(has_session_handle, session_handle.is_some());
        // Exercise present/absent Option in numeric mode without a hex oracle: this payload also
        // contains unconverted RequestExecId and ActivityRequestState.
        let numeric = wire_encode(&request).unwrap();
        assert_eq!(wire_decode::<ActivityRow>(&numeric).unwrap(), request);
        let mut numeric_reader = Cursor::new(numeric.as_slice());
        let indexed = rmpv::decode::read_value(&mut numeric_reader).unwrap();
        let outer = indexed.as_map().unwrap();
        assert_eq!(outer.len(), 1);
        assert_eq!(outer[0].0.as_u64(), Some(1));
        let fields = outer[0].1.as_map().unwrap();
        assert_eq!(
            fields.iter().any(|(key, _)| key.as_u64() == Some(1)),
            session_handle.is_some()
        );
    }

    let transaction = ActivityRow::Transaction {
        tx_handle: 7,
        session_handle: 8,
        user: "alice".into(),
        state: ActivityTxState::AwaitingCommit,
        idle_ns: 9,
    };
    let transaction_twin = ActivityRowTwin::Transaction {
        tx_handle: 7,
        session_handle: 8,
        user: "alice".into(),
        state: ActivityTxState::AwaitingCommit,
        idle_ns: 9,
    };
    assert_named(transaction, transaction_twin);
}

#[test]
fn activity_row_integer_boundaries_roundtrip() {
    // Safe numeric variants: Session fields use indices 0..6; Cursor fields use indices 0..5.
    for boundary in [0, u64::MAX] {
        assert_numeric_roundtrip(ActivityRow::Session {
            session_handle: boundary,
            user: "u".into(),
            transport: "t".into(),
            created_at_ns: boundary,
            idle_ns: boundary,
            open_transactions: boundary as usize,
            open_cursors: boundary as usize,
        });
        assert_numeric_roundtrip(ActivityRow::Cursor {
            cursor_id: boundary,
            session_handle: boundary,
            user: "u".into(),
            table: "t".into(),
            pinned_version: boundary,
            open_ns: boundary,
        });
    }
    // usize fields exercise their own upper boundary, independently of u64's width.
    for boundary in [0, usize::MAX] {
        assert_numeric_roundtrip(ActivityRow::Session {
            session_handle: 1,
            user: "u".into(),
            transport: "t".into(),
            created_at_ns: 2,
            idle_ns: 3,
            open_transactions: boundary,
            open_cursors: boundary,
        });
    }

    // Named-only integer boundary coverage for Request and Transaction; the nested state enums are
    // deliberately not traversed by any hand-written numeric hex oracle.
    for boundary in [0, u64::MAX] {
        let request = ActivityRow::Request {
            request_exec_id: RequestExecId(boundary),
            session_handle: Some(boundary),
            user: "u".into(),
            db: "d".into(),
            op_kind: "o".into(),
            state: ActivityRequestState::Done,
            elapsed_ns: boundary,
        };
        let request_twin = ActivityRowTwin::Request {
            request_exec_id: RequestExecId(boundary),
            session_handle: Some(boundary),
            user: "u".into(),
            db: "d".into(),
            op_kind: "o".into(),
            state: ActivityRequestState::Done,
            elapsed_ns: boundary,
        };
        assert_named(request, request_twin);

        let transaction = ActivityRow::Transaction {
            tx_handle: boundary,
            session_handle: boundary,
            user: "u".into(),
            state: ActivityTxState::ExpiredPendingReap,
            idle_ns: boundary,
        };
        let transaction_twin = ActivityRowTwin::Transaction {
            tx_handle: boundary,
            session_handle: boundary,
            user: "u".into(),
            state: ActivityTxState::ExpiredPendingReap,
            idle_ns: boundary,
        };
        assert_named(transaction, transaction_twin);
    }
}

#[test]
fn activity_row_has_manual_typed_error_cases() {
    // The shared helper requires unit variant id 0 plus payload variant id 1; ActivityRow has only
    // struct variants, so its equivalent typed-error matrix is enumerated directly here.
    let valid_session_payload = [
        0x87, 0x00, 0x01, 0x01, 0xa1, b'a', 0x02, 0xa1, b't', 0x03, 0x02, 0x04, 0x03, 0x05, 0x04,
        0x06, 0x05,
    ];
    let mut two_entries = vec![0x82, 0x00];
    two_entries.extend_from_slice(&valid_session_payload);
    two_entries.extend_from_slice(&[0x01, 0x80]);
    let mut trailing = vec![0x81, 0x00];
    trailing.extend_from_slice(&valid_session_payload);
    trailing.push(0xff);

    let cases: Vec<(Vec<u8>, typed_error_contract::Expected)> = vec![
        (
            vec![0x81, 0x63, 0xc0],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (
            vec![0x81, 0xd0, 0x00, 0x80],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (
            vec![0x81, 0xa1, b'x', 0x80],
            typed_error_contract::Expected::InvalidIdentifier,
        ),
        (vec![0x80], typed_error_contract::Expected::InvalidShape),
        (vec![0xc0], typed_error_contract::Expected::InvalidShape),
        (
            vec![0xa1, b'x'],
            typed_error_contract::Expected::InvalidShape,
        ),
        (vec![0x90], typed_error_contract::Expected::InvalidShape),
        (two_entries, typed_error_contract::Expected::MultipleEntries),
        (
            vec![0x81, 0x00, 0xa1, b'x'],
            typed_error_contract::Expected::Decode,
        ),
        (trailing, typed_error_contract::Expected::Decode),
    ];
    for (bytes, expected) in cases {
        let error = wire_decode::<ActivityRow>(&bytes).unwrap_err();
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?} gave {error:?}, expected {expected:?}"
        );
    }
}

#[test]
fn activity_row_rejects_unknown_ids_and_positional_structs() {
    let unknown_variant = [0x81, 0x04, 0x80];
    let error = wire_decode::<ActivityRow>(&unknown_variant).unwrap_err();
    assert!(typed_error_contract::matches(
        &error,
        typed_error_contract::Expected::InvalidIdentifier
    ));

    let positional = [
        0x81, 0x00, 0x97, 0x01, 0xa1, b'a', 0xa1, b't', 0x02, 0x03, 0x04, 0x05,
    ];
    assert!(matches!(
        wire_decode::<ActivityRow>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}
