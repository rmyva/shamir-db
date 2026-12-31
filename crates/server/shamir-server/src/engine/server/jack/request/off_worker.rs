//! Reading and writing large texts beside the async work.

use tokio::runtime::{Handle, RuntimeFlavor};

/// Texts above this are read and written off the async worker.
const OFF_WORKER_BYTES: usize = 256 * 1024;

/// Run `work` over `bytes` bytes. A multi-thread runtime moves the other tasks
/// of this worker away first when that is much.
pub(super) fn off_worker<T>(bytes: usize, work: impl FnOnce() -> T) -> T {
    let much = bytes > OFF_WORKER_BYTES;
    if much && Handle::current().runtime_flavor() == RuntimeFlavor::MultiThread {
        return tokio::task::block_in_place(work);
    }
    work()
}
