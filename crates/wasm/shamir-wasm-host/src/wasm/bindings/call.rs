use super::super::fuel::{pool_refund, FuelLease};
use super::super::wasm_function::{read_guest_mem, write_bytes_to_guest, HostState};
use crate::builtin::scalar_call::{
    prepare_scalar, scalar_input_fuel, MAX_SCALAR_ARG_BYTES, MAX_SCALAR_NAME_BYTES,
};
use crate::runtime::context::decode_guest_value;
use crate::runtime::context::{FnBatch, FnCtx};
use crate::runtime::error::FunctionError;
use crate::runtime::params::Params;
use shamir_lang::api::CompileLimits;
use std::sync::atomic::Ordering;

// ── Async host import: scalar_call ────────────────────────────────────

fn scalar_fault(message: String) -> wasmtime::Error {
    wasmtime::Error::new(FunctionError::Compute(format!("scalar_call: {message}")))
}

/// A guest length within `0..=max`.
fn scalar_length(length: i32, max: usize, what: &str) -> Result<usize, wasmtime::Error> {
    usize::try_from(length)
        .ok()
        .filter(|length| *length <= max)
        .ok_or_else(|| scalar_fault(format!("{what} length {length} outside 0..={max}")))
}

/// The guest bytes `[ptr, ptr + length)`.
fn scalar_window(data: &[u8], ptr: i32, length: usize) -> Result<&[u8], wasmtime::Error> {
    usize::try_from(ptr)
        .ok()
        .and_then(|start| data.get(start..start.checked_add(length)?))
        .ok_or_else(|| scalar_fault("pointer outside guest memory".to_string()))
}

/// Takes `units` from the running Store; the invocation's lease settlement
/// counts them as spent like executed instructions.
fn charge_fuel(
    caller: &mut wasmtime::Caller<'_, HostState>,
    units: u64,
) -> Result<(), wasmtime::Error> {
    let rest = caller
        .get_fuel()?
        .checked_sub(units)
        .ok_or_else(|| wasmtime::Error::new(FunctionError::FuelExhausted))?;
    caller.set_fuel(rest)
}

/// Host implementation of `scalar_call(name_ptr, name_len, args_ptr,
/// args_len) -> i64`: one pure builtin of the host allowlist. Fuel is taken
/// for the input before it is read and for the result before it is computed.
pub(in crate::wasm) fn host_scalar_call(
    mut caller: wasmtime::Caller<'_, HostState>,
    (name_ptr, name_len, args_ptr, args_len): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let name_len = scalar_length(name_len, MAX_SCALAR_NAME_BYTES, "name")?;
        let args_len = scalar_length(args_len, MAX_SCALAR_ARG_BYTES, "arguments")?;
        charge_fuel(&mut caller, scalar_input_fuel(args_len))?;
        let prepared = {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| scalar_fault("missing export `memory`".to_string()))?;
            let data = memory.data(&caller);
            let name = scalar_window(data, name_ptr, name_len)?;
            let args = scalar_window(data, args_ptr, args_len)?;
            prepare_scalar(name, args).map_err(wasmtime::Error::new)?
        };
        charge_fuel(&mut caller, prepared.output_fuel())?;
        let encoded = prepared.run().map_err(wasmtime::Error::new)?;
        write_bytes_to_guest(&mut caller, &encoded).await
    })
}

// ── Async host import: call ───────────────────────────────────────────
//
// Borrow-dance across await:
// 1. Read name + params bytes from guest memory into owned Vecs (sync).
// 2. Clone Arc<BatchContext>, Arc<GlobalVars>, Option<Arc<FunctionRegistry>>,
//    depth, depth_limit from caller.data() into owned locals.
// 3. Drop all borrows on Caller.
// 4. .await the registry.invoke call (may take arbitrary time).
// 5. Re-acquire Caller (mutable), get memory + shamir_alloc, write result.

/// Decodes guest call parameters: msgpack `QueryValue` map → `Params`.
///
/// Map keys are preserved verbatim (RV-WASM-HOST-B1A78B5B); the legacy
/// typed-prefix interpretation is confined to `LegacyPrefixed` in
/// `shamir-types` and never runs on guest input.
pub(crate) fn decode_guest_params(bytes: &[u8]) -> Result<Params, wasmtime::Error> {
    let params_value = decode_guest_value(bytes)
        .map_err(|e| wasmtime::Error::msg(format!("params decode error: {e}")))?;
    Params::from_value(params_value)
        .map_err(|e| wasmtime::Error::msg(format!("params not a map: {e}")))
}

/// Host implementation of `call(name_ptr, name_len, params_ptr, params_len) -> i64`.
///
/// Invokes another registered function by name. The callee shares the same
/// batch context and globals. On error (depth exceeded, function not found,
/// callee trapped), the host import traps — propagating as the caller's
/// `FunctionError::Compute`.
///
/// # Borrow dance across await
///
/// 1. Read `name` + `params` bytes from guest memory via `Caller` (sync).
/// 2. Clone `Arc<BatchContext>`, `Arc<GlobalVars>`, `Option<Arc<FunctionRegistry>>`,
///    `depth`, `depth_limit` from `caller.data()` into owned locals.
/// 3. Drop the `&Caller` borrow on `memory` / `data`.
/// 4. `.await` the `registry.invoke` call.
/// 5. Re-acquire `Caller` (mutable), get `memory` + `shamir_alloc`, write result.
///
/// The `Caller<'_, HostState>` is kept alive for the entire future lifetime
/// because the returned `Box<dyn Future + Send + '_>` captures it. Wasmtime
/// guarantees `Caller` is `Send` when `T: Send` and async support is active.
pub(in crate::wasm) fn host_call(
    caller: wasmtime::Caller<'_, HostState>,
    (name_ptr, name_len, params_ptr, params_len): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    host_call_inner(caller, name_ptr, name_len, None, params_ptr, params_len)
}

/// Checked stored-call import with the exact six-i32 ABI.
pub(in crate::wasm) fn host_call_checked(
    caller: wasmtime::Caller<'_, HostState>,
    (name_ptr, name_len, signature_ptr, signature_len, params_ptr, params_len): (
        i32,
        i32,
        i32,
        i32,
        i32,
        i32,
    ),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    host_call_inner(
        caller,
        name_ptr,
        name_len,
        Some((signature_ptr, signature_len)),
        params_ptr,
        params_len,
    )
}

fn host_call_inner(
    mut caller: wasmtime::Caller<'_, HostState>,
    name_ptr: i32,
    name_len: i32,
    signature_bounds: Option<(i32, i32)>,
    params_ptr: i32,
    params_len: i32,
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        if let Some((_, signature_len)) = signature_bounds {
            let signature_len = usize::try_from(signature_len)
                .map_err(|_| wasmtime::Error::msg("call_checked: negative signature length"))?;
            let signature_limit = CompileLimits::default().max_static_bytes;
            if signature_len > signature_limit {
                return Err(wasmtime::Error::msg(format!(
                    "call_checked: signature length limit exceeded: {signature_len} bytes > {signature_limit} bytes"
                )));
            }
        }
        // ── Phase 1: read inputs + clone Arcs (all sync, before any await) ──
        let name_bytes;
        let signature_bytes;
        let params_bytes;
        let registry;
        let batch_ctx;
        let globals;
        let depth;
        let depth_limit;
        let fuel_pool;
        let baseline;
        let own_cap_left;
        let actor;
        let db_gateway;
        let repo;
        let db_name;
        let net_gateway;
        let http_deadline;
        let secret_grants;
        let stored_call_resolver;
        let active_call_path;
        let definer_owner;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("call: missing export `memory`"))?;

            name_bytes = read_guest_mem(memory.data(&caller), name_ptr, name_len)?;
            signature_bytes = signature_bounds
                .map(|(ptr, len)| read_guest_mem(memory.data(&caller), ptr, len))
                .transpose()?;
            params_bytes = read_guest_mem(memory.data(&caller), params_ptr, params_len)?;

            let state = caller.data();
            registry = state.registry.clone();
            batch_ctx = state.batch.clone();
            globals = state.globals.clone();
            depth = state.depth;
            depth_limit = state.depth_limit;
            fuel_pool = state.fuel_pool.clone();
            baseline = state.fuel_baseline.load(Ordering::Relaxed);
            own_cap_left = state.own_cap_left.load(Ordering::Relaxed);
            // RI-7: clone the per-invocation identity + capabilities so the
            // child FnCtx (Phase 2) inherits the SAME actor instead of
            // Actor::System, and keeps db/repo/net/secret-grant access
            // instead of silently losing them (same unfinished-plumbing site).
            actor = state.actor.clone();
            db_gateway = state.db.clone();
            repo = state.repo.clone();
            db_name = state.db_name.clone();
            net_gateway = state.net.clone();
            http_deadline = state.http_deadline;
            secret_grants = state.secret_grants.clone();
            stored_call_resolver = state.stored_call_resolver.clone();
            active_call_path = state.active_call_path.clone();
            definer_owner = state.definer_owner.clone();
        }
        // Borrows on caller (memory, data) are dropped. Caller itself is still alive.
        #[cfg(test)]
        let observer = caller.data().observer.clone();

        // RV-WASM-HOST-6F709AC2 (exclusive-lease design): suspend the parent —
        // REVOKE its executable fuel first, then release the reservation, so the
        // child can draw the parent's unused capacity while the parent holds
        // nothing executable. Segment consumption is charged against the parent's
        // own cap.
        let parent_unused = caller.get_fuel().unwrap_or(0);
        let parent_spent = baseline.saturating_sub(parent_unused);
        caller
            .set_fuel(0)
            .map_err(|e| wasmtime::Error::msg(format!("call: suspend parent fuel: {e}")))?;
        // Charge the suspended segment only after revocation succeeds; if the
        // revoke fails, AccountedStore remains responsible for settling it.
        caller.data().metrics.add_fuel(parent_spent);
        {
            let state = caller.data();
            state.fuel_baseline.store(0, Ordering::Relaxed);
            state
                .own_cap_left
                .store(own_cap_left.saturating_sub(parent_spent), Ordering::Relaxed);
        }
        pool_refund(&fuel_pool, parent_unused);
        #[cfg(test)]
        if let Some(obs) = observer.as_ref() {
            // Observe the REAL fuel after the revoke (must be 0) and record
            // the parent's segment consumption baseline − before.
            let after = caller.get_fuel().unwrap_or(0);
            let store_id = caller.data().store_id;
            obs.record_suspend(store_id, baseline, parent_unused, after);
        }

        let name = String::from_utf8(name_bytes)
            .map_err(|_| wasmtime::Error::msg("call: name is not valid UTF-8"))?;

        // RV-WASM-HOST-B1A78B5B: literal guest map keys are preserved here —
        // the legacy typed-prefix interpretation lives only in
        // `shamir_types::types::value::LegacyPrefixed`.
        let params = decode_guest_params(&params_bytes)
            .map_err(|e| wasmtime::Error::msg(format!("call: params decode error: {e}")))?;

        // ── Depth check ──
        let next_depth = depth.saturating_add(1);
        if next_depth > depth_limit {
            return Err(wasmtime::Error::msg(format!(
                "call depth limit exceeded: {next_depth} > {depth_limit}"
            )));
        }

        let mut parent_ctx = FnCtx::with_globals(globals)
            .with_depth(depth)
            .with_depth_limit(depth_limit)
            .with_actor(actor)
            .with_shared_secret_grants(secret_grants)
            .with_fuel_budget(fuel_pool.clone())
            .with_http_deadline(http_deadline)
            .with_call_runtime(stored_call_resolver, active_call_path, definer_owner);
        if let Some(registry) = registry {
            parent_ctx = parent_ctx.with_registry(registry);
        }
        #[cfg(test)]
        if let Some(obs) = observer.clone() {
            parent_ctx = parent_ctx.with_fuel_observer(obs);
        }
        if let Some(db) = db_gateway {
            parent_ctx = parent_ctx.with_db(db, repo);
        }
        if let Some(name) = db_name {
            parent_ctx = parent_ctx.with_db_name(name);
        }
        if let Some(net) = net_gateway {
            parent_ctx = parent_ctx.with_net(net);
        }
        let child_batch = FnBatch::with_context(batch_ctx);

        let invoked = match signature_bytes.as_deref() {
            Some(signature) => {
                parent_ctx
                    .call_stored_checked(&name, signature, &child_batch, &params)
                    .await
            }
            None => parent_ctx.call_stored(&name, &child_batch, &params).await,
        };
        // Reacquire for the parent BEFORE any parent guest code runs again (the
        // shamir_alloc below) and BEFORE propagating the child's result or error.
        // The ceiling is min(own_cap_left, the amount just relinquished) — the
        // suspended parent gave up `parent_unused`, so it may reclaim at most
        // that much, AND at most its own remaining cap. A failed `set_fuel`
        // install refunds through the [`FuelLease`] drop on the `?` path.
        {
            let cap_left = caller.data().own_cap_left.load(Ordering::Relaxed);
            let lease = FuelLease::take(&fuel_pool, cap_left.min(parent_unused));
            let reacquired = lease.amount();
            caller
                .set_fuel(reacquired)
                .map_err(|e| wasmtime::Error::msg(format!("call: resume parent fuel: {e}")))?;
            lease.consume();
            caller
                .data()
                .fuel_baseline
                .store(reacquired, Ordering::Relaxed);
            #[cfg(test)]
            if let Some(obs) = observer.as_ref() {
                // Observe the REAL fuel after the reacquire install.
                let actual = caller.get_fuel().unwrap_or(0);
                let store_id = caller.data().store_id;
                obs.record_install(store_id, reacquired, actual, cap_left);
            }
        }
        // Preserve the child's typed cause (fuel / interrupt / aggregate) by
        // wrapping the `FunctionError` as the SOURCE of the wasmtime error —
        // never stringified here; `map_wasm_error` recovers it by downcast.
        let result = invoked.map_err(wasmtime::Error::new)?;

        // ── Phase 3: write result back into guest memory ──
        let encoded = result
            .to_bytes()
            .map_err(|e| wasmtime::Error::msg(format!("call: result encode error: {e}")))?;

        let alloc_fn = caller
            .get_export("shamir_alloc")
            .and_then(|e| e.into_func())
            .ok_or_else(|| wasmtime::Error::msg("call: missing export `shamir_alloc`"))?;
        let alloc_typed = alloc_fn.typed::<i32, i32>(&caller)?;

        let out_len =
            i32::try_from(encoded.len()).map_err(|_| wasmtime::Error::msg("result too large"))?;
        let out_ptr = alloc_typed.call_async(&mut caller, out_len).await?;

        if out_ptr < 0 {
            return Err(wasmtime::Error::msg(
                "shamir_alloc returned negative pointer",
            ));
        }

        let memory = caller
            .get_export("memory")
            .and_then(|e| e.into_memory())
            .ok_or_else(|| wasmtime::Error::msg("call: missing export `memory`"))?;
        let start = out_ptr as usize;
        let end = start.saturating_add(encoded.len());
        if end > memory.data_size(&caller) {
            return Err(wasmtime::Error::msg(
                "shamir_alloc returned pointer outside memory bounds",
            ));
        }
        memory.data_mut(&mut caller)[start..end].copy_from_slice(&encoded);

        let packed = ((out_ptr as i64) << 32) | (encoded.len() as i64 & 0xFFFF_FFFF);
        Ok(packed)
    })
}
