//! Guard hygiene for the thread-local indexed-wire mode.

use std::panic::{catch_unwind, AssertUnwindSafe};

use crate::wire::codec::mode::{is_wire_mode, WireModeGuard};
use crate::wire::codec::wire_encode;
use crate::wire::DbRequest;

#[test]
fn nested_guard_restores_previous_mode() {
    assert!(!is_wire_mode());
    let outer = WireModeGuard::enter();
    assert!(is_wire_mode());
    {
        let _inner = WireModeGuard::enter();
        assert!(is_wire_mode());
    }
    assert!(is_wire_mode());
    drop(outer);
    assert!(!is_wire_mode());
}

#[test]
fn guard_restores_mode_after_unwind() {
    assert!(!is_wire_mode());
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _guard = WireModeGuard::enter();
        assert!(is_wire_mode());
        panic!("exercise guard drop during unwind");
    }));
    assert!(result.is_err());
    assert!(!is_wire_mode());
}

#[test]
fn wire_mode_is_thread_local() {
    assert!(!is_wire_mode());
    let _guard = WireModeGuard::enter();
    assert!(is_wire_mode());
    let other_thread_mode = std::thread::spawn(is_wire_mode).join().unwrap();
    assert!(!other_thread_mode);
    assert!(is_wire_mode());
}

#[test]
fn wire_encode_restores_mode_for_later_named_encoding() {
    let request = DbRequest::Ping;
    let indexed = wire_encode(&request).expect("wire encoding succeeds");
    assert_eq!(indexed, [0x81, 0x00, 0xc0]);
    assert!(!is_wire_mode());

    let named = rmp_serde::to_vec_named(&request).expect("named encoding succeeds");
    assert_eq!(
        named,
        [0x81, 0xa2, b'o', b'p', 0xa4, b'p', b'i', b'n', b'g']
    );
}

#[test]
fn named_encoder_called_inside_guard_inherits_wire_mode() {
    let request = DbRequest::Ping;
    let _guard = WireModeGuard::enter();

    // to_vec_named selects map keys for ordinary structs, but the guarded
    // DbRequest Serialize impl emits the indexed enum map; it must not invoke
    // a nested named encoder to serialize its payload. This checks both the
    // current hazard and the wire impl's direct serializer forwarding.
    let encoded = rmp_serde::to_vec_named(&request).expect("nested named call succeeds");
    assert_eq!(encoded, [0x81, 0x00, 0xc0]);
    assert!(is_wire_mode());
}
