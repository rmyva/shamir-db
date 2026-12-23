//! Stack budget of the request decoder on nested batches.
//!
//! The raw walk admits `MAX_RAW_WIRE_DEPTH` containers and the planner checks
//! `max_nesting_depth` only after decoding, so the typed decoder bounds batch
//! nesting itself: every body the walk admits must decode or be refused on a
//! 2 MiB stack (tokio's default worker stack).
//! An overflow aborts the process, which nextest reports for that test alone.

use rmpv::Value;
use shamir_query_types::batch::MAX_BATCH_OP_DEPTH;
use shamir_query_types::wire::db_message::CURRENT_QUERY_LANG_VERSION;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
use shamir_query_types::wire::preflight::{decode_db_request, RequestDecodeError};

const WORKER_STACK: usize = 2 * 1024 * 1024;
/// Request, payload, root batch and the innermost empty `queries` map.
const FIXED_CONTAINERS: usize = 4;
/// `queries`, entry, op, sub-batch and batch maps of one nesting level.
const CONTAINERS_PER_LEVEL: usize = 5;
const DEEPEST: usize = (MAX_RAW_WIRE_DEPTH - FIXED_CONTAINERS) / CONTAINERS_PER_LEVEL;

fn map(items: Vec<(u64, Value)>) -> Value {
    Value::Map(
        items
            .into_iter()
            .map(|(id, value)| (Value::from(id), value))
            .collect(),
    )
}

fn batch(queries: Value) -> Value {
    map(vec![
        (0, Value::from(0)),
        (2, Value::from(false)),
        (7, queries),
        (8, Value::from(true)),
    ])
}

/// `Execute` with `levels` batches nested in each other (`BatchOp` id 66).
fn nested_execute(levels: usize) -> Vec<u8> {
    let mut current = batch(map(Vec::new()));
    for _ in 0..levels {
        let op = map(vec![(66, map(vec![(0, current), (1, map(Vec::new()))]))]);
        let entry = map(vec![(0, op), (1, Value::from(true))]);
        current = batch(map(vec![(0, entry)]));
    }
    let body = map(vec![(
        2,
        map(vec![
            (0, Value::from(u64::from(CURRENT_QUERY_LANG_VERSION))),
            (1, Value::from("main")),
            (2, current),
        ]),
    )]);
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, &body).expect("raw nested request");
    bytes
}

/// Decode on a worker-sized stack; `Err` carries the refusal text.
fn decode_on_worker_stack(levels: usize) -> Result<(), String> {
    let bytes = nested_execute(levels);
    std::thread::Builder::new()
        .stack_size(WORKER_STACK)
        .spawn(move || {
            decode_db_request(&bytes)
                .map(|_| ())
                .map_err(|error| error.to_string())
        })
        .expect("spawn decoder thread")
        .join()
        .expect("decoder thread")
}

#[test]
fn deepest_accepted_batch_nesting_fits_a_worker_stack() {
    assert_eq!(decode_on_worker_stack(MAX_BATCH_OP_DEPTH), Ok(()));
}

#[test]
fn nesting_past_the_bound_is_refused_without_exhausting_the_stack() {
    for levels in [MAX_BATCH_OP_DEPTH + 1, 25, DEEPEST] {
        let refusal = decode_on_worker_stack(levels).expect_err("too deep");
        assert!(
            refusal.contains("batch nesting exceeds the decode bound"),
            "{levels} levels: {refusal}"
        );
    }
}

/// The refusal is classified as a nesting one and names the decode bound.
#[test]
fn a_batch_nesting_refusal_names_its_limit() {
    let error = decode_db_request(&nested_execute(MAX_BATCH_OP_DEPTH + 1)).expect_err("too deep");
    assert_eq!(error.nesting_limit(), Some(MAX_BATCH_OP_DEPTH as u64));
}

/// The bound counts nesting, not operations: siblings and later requests on
/// the same thread start from zero again.
#[test]
fn refused_nesting_does_not_leak_into_the_next_decode() {
    for _ in 0..3 {
        assert!(decode_db_request(&nested_execute(MAX_BATCH_OP_DEPTH + 1)).is_err());
        assert!(decode_db_request(&nested_execute(1)).is_ok());
    }
}

#[test]
fn one_level_past_the_deepest_is_refused_before_typed_decode() {
    assert!(matches!(
        decode_db_request(&nested_execute(DEEPEST + 1)),
        Err(RequestDecodeError::NumericDepth(_))
    ));
}
