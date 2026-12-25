//! Admission of guest instances: places in the pool and their total memory.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::runtime::error::{FnResult, FunctionError};

/// Places of one engine. Their sum must not exceed the pool size (128).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallLimits {
    /// Root calls; a call waits for a place within its own deadline.
    pub root: usize,
    /// Nested calls; never waited for.
    pub nested: usize,
    /// Validators, which call nothing and therefore always finish.
    pub validators: usize,
    /// Linear memory of all live instances together, in bytes.
    pub memory_bytes: usize,
}

impl Default for CallLimits {
    fn default() -> Self {
        Self {
            root: 64,
            nested: 32,
            validators: 32,
            memory_bytes: 2 * 1024 * 1024 * 1024,
        }
    }
}

/// What kind of place an instance needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallClass {
    Root,
    Nested,
    Validator,
}

#[derive(Debug)]
pub(crate) struct CallGate {
    root: Arc<Semaphore>,
    nested: Arc<Semaphore>,
    validators: Arc<Semaphore>,
    memory_used: AtomicUsize,
    memory_max: usize,
}

impl CallGate {
    pub(crate) fn new(limits: CallLimits) -> Self {
        Self {
            root: Arc::new(Semaphore::new(limits.root)),
            nested: Arc::new(Semaphore::new(limits.nested)),
            validators: Arc::new(Semaphore::new(limits.validators)),
            memory_used: AtomicUsize::new(0),
            memory_max: limits.memory_bytes,
        }
    }

    /// A parent keeps its place while a nested call runs, so a nested call
    /// only tries: waiting there could deadlock the whole pool.
    pub(crate) async fn admit(
        &self,
        class: CallClass,
        wait: Duration,
    ) -> FnResult<OwnedSemaphorePermit> {
        let queue = match class {
            CallClass::Root => &self.root,
            CallClass::Validator => &self.validators,
            CallClass::Nested => {
                return Arc::clone(&self.nested)
                    .try_acquire_owned()
                    .or_else(|_| Arc::clone(&self.root).try_acquire_owned())
                    .map_err(|_| busy("no free place for a nested call"));
            }
        };
        match tokio::time::timeout(wait, Arc::clone(queue).acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(busy("no free place for the call within its deadline")),
        }
    }

    pub(crate) fn reserve_memory(&self, bytes: usize) -> bool {
        self.memory_used
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(bytes).filter(|n| *n <= self.memory_max)
            })
            .is_ok()
    }

    pub(crate) fn release_memory(&self, bytes: usize) {
        self.memory_used.fetch_sub(bytes, Ordering::AcqRel);
    }

    #[cfg(test)]
    pub(crate) fn memory_used(&self) -> usize {
        self.memory_used.load(Ordering::Acquire)
    }
}

pub(crate) fn busy(what: &str) -> FunctionError {
    FunctionError::Busy(what.to_string())
}
