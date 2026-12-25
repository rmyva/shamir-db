//! Per-instance limits that also draw on the engine-wide memory budget.

use std::sync::Arc;
use wasmtime::{ResourceLimiter, StoreLimits};

use super::call_gate::CallGate;

/// [`StoreLimits`] plus the share of the engine budget this Store holds; the
/// share is returned on drop.
pub(crate) struct InstanceLimits {
    inner: StoreLimits,
    gate: Option<Arc<CallGate>>,
    held: usize,
    /// The engine budget (not the instance's own limit) refused a growth.
    pub(crate) budget_refused: bool,
}

impl InstanceLimits {
    pub(crate) fn new(inner: StoreLimits, gate: Option<Arc<CallGate>>) -> Self {
        Self {
            inner,
            gate,
            held: 0,
            budget_refused: false,
        }
    }
}

impl ResourceLimiter for InstanceLimits {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if !self.inner.memory_growing(current, desired, maximum)? {
            return Ok(false);
        }
        let Some(gate) = &self.gate else {
            return Ok(true);
        };
        let growth = desired.saturating_sub(current);
        if !gate.reserve_memory(growth) {
            self.budget_refused = true;
            return Ok(false);
        }
        self.held += growth;
        Ok(true)
    }

    fn memory_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.inner.memory_grow_failed(error)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.inner.table_growing(current, desired, maximum)
    }

    fn table_grow_failed(&mut self, error: wasmtime::Error) -> wasmtime::Result<()> {
        self.inner.table_grow_failed(error)
    }

    fn instances(&self) -> usize {
        self.inner.instances()
    }

    fn tables(&self) -> usize {
        self.inner.tables()
    }

    fn memories(&self) -> usize {
        self.inner.memories()
    }
}

impl Drop for InstanceLimits {
    fn drop(&mut self) {
        if let Some(gate) = &self.gate {
            gate.release_memory(self.held);
        }
    }
}
