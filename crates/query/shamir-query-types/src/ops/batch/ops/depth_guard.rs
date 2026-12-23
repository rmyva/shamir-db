//! Decode-time nesting bound of [`BatchOp`](super::batch_op::BatchOp).

use serde::de::Error;
use std::cell::Cell;

/// Maximum number of [`BatchOp`](super::batch_op::BatchOp)s nested in each
/// other that the decoder accepts.
///
/// `BatchLimits::max_nesting_depth` (default 4) is checked by the planner only
/// after the whole body is decoded, and the raw walk admits far deeper bodies
/// than the recursive decoder can hold on a worker stack.
pub const MAX_BATCH_OP_DEPTH: usize = 10;

/// Static refusal text; never echoes request bytes.
pub(crate) const BATCH_NESTING_TOO_DEEP: &str =
    "batch nesting exceeds the decode bound, nesting limit 10";

thread_local! {
    /// Nesting depth of the `BatchOp` decode in progress on this thread.
    static BATCH_OP_DECODE_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Restores the thread's decode depth on return, error or unwind.
pub(crate) struct BatchOpDepthGuard;

impl BatchOpDepthGuard {
    pub(crate) fn enter<E: Error>() -> Result<Self, E> {
        BATCH_OP_DECODE_DEPTH.with(|depth| {
            if depth.get() >= MAX_BATCH_OP_DEPTH {
                return Err(E::custom(BATCH_NESTING_TOO_DEEP));
            }
            depth.set(depth.get() + 1);
            Ok(Self)
        })
    }
}

impl Drop for BatchOpDepthGuard {
    fn drop(&mut self) {
        BATCH_OP_DECODE_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}
