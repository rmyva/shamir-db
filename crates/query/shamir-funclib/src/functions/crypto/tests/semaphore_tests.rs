//! Scalar-path tests for the `argon2id` concurrency gate.

use crate::functions::crypto::core::{
    try_acquire_argon2id_permit, ARGON2ID_BUSY_CODE, ARGON2ID_CONCURRENCY_CAP,
};
use crate::functions::crypto::register;
use crate::registry::ScalarRegistry;
use shamir_types::types::value::QueryValue;

#[test]
fn scalar_argon2id_returns_server_busy_without_blocking_when_gate_is_full() {
    let cap = ARGON2ID_CONCURRENCY_CAP as usize;
    let mut held = Vec::with_capacity(cap);
    for _ in 0..cap {
        held.push(try_acquire_argon2id_permit().expect("place available up to cap"));
    }

    let mut r = ScalarRegistry::new();
    register(&mut r);

    let err = r
        .call(
            "argon2id",
            &[
                QueryValue::Bin(b"pw".to_vec()),
                QueryValue::Bin(b"0123456789abcdef".to_vec()),
            ],
        )
        .unwrap_err();
    assert_eq!(err.code, ARGON2ID_BUSY_CODE);
    assert_eq!(err.code, "server_busy");

    let bad_params_err = r
        .call(
            "argon2id",
            &[
                QueryValue::Bin(b"pw".to_vec()),
                QueryValue::Bin(b"0123456789abcdef".to_vec()),
                QueryValue::Int(8),
                QueryValue::Int(1),
                QueryValue::Int(1),
                QueryValue::Int(9999),
            ],
        )
        .unwrap_err();
    assert_eq!(bad_params_err.code, "out_of_range");

    drop(held);
}
