//! Server-wide budget for the bytes of request bodies.
//!
//! It is separate from the response budget, and a request gives its bytes back
//! before its reply is queued: a request holding them may wait for response
//! bytes, but whoever holds response bytes never waits for these.

use std::sync::LazyLock;
use std::time::Duration;

use crate::byte_budget::{ByteBudget, ByteBudgetGuard};
use crate::framer::FramerError;

/// Bytes of request bodies the process holds at once.
pub const MAX_INFLIGHT_REQUEST_BYTES: usize = 256 * 1024 * 1024;
/// Bodies up to this size are not charged, so they never wait for big ones.
pub const UNCHARGED_REQUEST_BYTES: usize = 64 * 1024;
/// How long a body waits for room, and how long a charged one may take to arrive.
const REQUEST_BUDGET_TIMEOUT: Duration = Duration::from_secs(30);

static PROCESS_BYTES: LazyLock<ByteBudget> =
    LazyLock::new(|| ByteBudget::new(Some(MAX_INFLIGHT_REQUEST_BYTES)));

/// The budget a connection takes its request bodies from.
#[derive(Clone)]
pub struct RequestBudget {
    bytes: ByteBudget,
    timeout: Duration,
}

impl Default for RequestBudget {
    /// The budget all listeners of this process share.
    fn default() -> Self {
        Self::new(PROCESS_BYTES.clone(), REQUEST_BUDGET_TIMEOUT)
    }
}

impl RequestBudget {
    /// A budget over `bytes`, waiting at most `timeout`.
    pub fn new(bytes: ByteBudget, timeout: Duration) -> Self {
        Self { bytes, timeout }
    }

    /// The deadline for the wait, and for the arrival of a charged body.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Charge a body of `len` bytes. `None` for an uncharged small body;
    /// [`FramerError::Busy`] when no room came in time.
    pub async fn admit(&self, len: usize) -> Result<Option<ByteBudgetGuard>, FramerError> {
        if len <= UNCHARGED_REQUEST_BYTES {
            return Ok(None);
        }
        match self.bytes.acquire_within(len, self.timeout).await {
            Some(guard) => Ok(Some(guard)),
            None => Err(FramerError::Busy),
        }
    }
}
