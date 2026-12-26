use super::super::wasm_function::{
    read_guest_mem, write_bytes_to_guest, write_value_to_guest, HostState,
};
use crate::gateway::db_gateway::DbGatewayError;
use crate::runtime::context::{check_guest_payload, decode_guest_value};
use crate::runtime::error::FunctionError;
use shamir_query_builder::shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_builder::shamir_query_types::wire::codec::wire_decode;
use shamir_query_builder::shamir_query_types::wire::WireFaultCode;
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

/// Wrap a gateway failure so a refusal's stable, server-minted code survives
/// the host-import boundary as a typed [`FunctionError::DbRefused`] instead of
/// trap text (guest code can never write this value).
///
/// The rendered message keeps the pre-existing `"<op>: <gateway error>"` form;
/// an uncoded gateway failure keeps its message and simply carries no code.
fn gateway_refusal(op: &str, error: DbGatewayError) -> wasmtime::Error {
    wasmtime::Error::new(FunctionError::DbRefused {
        code: error.code().map(str::to_string),
        message: format!("{op}: {error}"),
    })
}

// ── Async host imports: db_get / db_insert / db_query (slice 8b) ───────
//
// Same three-phase borrow dance as host_call:
// 1. Read table-name (utf8) + key/doc/filter bytes (msgpack) from guest.
// 2. Clone Arc<dyn DbGateway> + repo from caller.data().
// 3. Drop Caller borrows, await the gateway method.
// 4. Re-acquire Caller, alloc + write result.

/// Host implementation of `db_get(table_ptr, table_len, key_ptr, key_len) -> i64`.
///
/// Reads a record from `repo.table` by the given key (msgpack `QueryValue`).
/// Returns 0 if not found, or the packed pointer to the record's msgpack.
pub(in crate::wasm) fn host_db_get(
    mut caller: wasmtime::Caller<'_, HostState>,
    (table_ptr, table_len, key_ptr, key_len): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        // Phase 1: read inputs (sync).
        let table_bytes;
        let key_bytes;
        let db;
        let repo;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_get: missing export `memory`"))?;

            table_bytes = read_guest_mem(memory.data(&caller), table_ptr, table_len)?;
            key_bytes = read_guest_mem(memory.data(&caller), key_ptr, key_len)?;

            let state = caller.data();
            db = state.db.clone();
            repo = state.repo.clone();
        }

        let table = String::from_utf8(table_bytes)
            .map_err(|_| wasmtime::Error::msg("db_get: table name is not valid UTF-8"))?;
        let key = decode_guest_value(&key_bytes)
            .map_err(|e| wasmtime::Error::msg(format!("db_get: key decode error: {e}")))?;

        let gateway = db.ok_or_else(|| {
            wasmtime::Error::msg("db_get: no db gateway (invoke via invoke_function_in_db)")
        })?;

        // Test-only: observe the active Store's actual remaining fuel at the
        // import boundary (real `Store::get_fuel`, not a derived estimate) so
        // cancellation tests can snapshot the active child's segment spend.
        #[cfg(test)]
        if let Some(obs) = caller.data().observer.as_ref() {
            obs.record_gate_fuel(caller.get_fuel().unwrap_or(0));
        }

        // Phase 2: await the gateway.
        let result = gateway
            .get(&repo, &table, key)
            .await
            .map_err(|e| gateway_refusal("db_get", e))?;

        // Phase 3: write result back.
        write_value_to_guest(&mut caller, result).await
    })
}

/// Host implementation of `db_insert(table_ptr, table_len, doc_ptr, doc_len) -> i64`.
///
/// Inserts a document into `repo.table`. Returns the stored record as
/// packed msgpack.
pub(in crate::wasm) fn host_db_insert(
    mut caller: wasmtime::Caller<'_, HostState>,
    (table_ptr, table_len, doc_ptr, doc_len): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let table_bytes;
        let doc_bytes;
        let db;
        let repo;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_insert: missing export `memory`"))?;

            table_bytes = read_guest_mem(memory.data(&caller), table_ptr, table_len)?;
            doc_bytes = read_guest_mem(memory.data(&caller), doc_ptr, doc_len)?;

            let state = caller.data();
            db = state.db.clone();
            repo = state.repo.clone();
        }

        let table = String::from_utf8(table_bytes)
            .map_err(|_| wasmtime::Error::msg("db_insert: table name is not valid UTF-8"))?;
        let doc = decode_guest_value(&doc_bytes)
            .map_err(|e| wasmtime::Error::msg(format!("db_insert: doc decode error: {e}")))?;

        let gateway = db.ok_or_else(|| {
            wasmtime::Error::msg("db_insert: no db gateway (invoke via invoke_function_in_db)")
        })?;

        let result = gateway
            .insert(&repo, &table, doc)
            .await
            .map_err(|e| gateway_refusal("db_insert", e))?;

        write_value_to_guest(&mut caller, Some(result)).await
    })
}

/// Host implementation of `db_query(table_ptr, table_len, filter_ptr, filter_len) -> i64`.
///
/// Queries `repo.table` with an optional filter. The filter is a msgpack
/// `QueryValue`; zero-length bytes means `None` (no filter / return all).
/// Returns a msgpack `Value::List` of matching records, packed.
pub(in crate::wasm) fn host_db_query(
    mut caller: wasmtime::Caller<'_, HostState>,
    (table_ptr, table_len, filter_ptr, filter_len): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let table_bytes;
        let filter_bytes;
        let db;
        let repo;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_query: missing export `memory`"))?;

            table_bytes = read_guest_mem(memory.data(&caller), table_ptr, table_len)?;
            filter_bytes = read_guest_mem(memory.data(&caller), filter_ptr, filter_len)?;

            let state = caller.data();
            db = state.db.clone();
            repo = state.repo.clone();
        }

        let table = String::from_utf8(table_bytes)
            .map_err(|_| wasmtime::Error::msg("db_query: table name is not valid UTF-8"))?;

        let filter =
            if filter_bytes.is_empty() {
                None
            } else {
                Some(decode_guest_value(&filter_bytes).map_err(|e| {
                    wasmtime::Error::msg(format!("db_query: filter decode error: {e}"))
                })?)
            };

        let gateway = db.ok_or_else(|| {
            wasmtime::Error::msg("db_query: no db gateway (invoke via invoke_function_in_db)")
        })?;

        let records = gateway
            .query(&repo, &table, filter)
            .await
            .map_err(|e| gateway_refusal("db_query", e))?;

        // Pack as a Value::List.
        let list_value = QueryValue::List(records);
        write_value_to_guest(&mut caller, Some(list_value)).await
    })
}

/// Host implementation of `db_execute(req_ptr, req_len) -> i64`.
///
/// Numeric-only: the request must decode strictly as a `BatchRequest`
/// (named request bodies are refused by absence) and the gateway reply must
/// decode strictly as a `BatchResponse`; both byte buffers pass verbatim.
pub(in crate::wasm) fn host_db_execute(
    mut caller: wasmtime::Caller<'_, HostState>,
    (req_ptr, req_len): (i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let req_bytes;
        let db;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_execute: missing export `memory`"))?;
            req_bytes = read_guest_mem(memory.data(&caller), req_ptr, req_len)?;
            db = caller.data().db.clone();
        }
        let gateway = db.ok_or_else(|| {
            wasmtime::Error::msg("db_execute: no db gateway (invoke via invoke_function_in_db)")
        })?;
        check_guest_payload(&req_bytes).map_err(|e| {
            gateway_refusal(
                "db_execute",
                DbGatewayError::Execution(format!("execute: request refused: {e}")),
            )
        })?;
        wire_decode::<BatchRequest>(&req_bytes).map_err(|e| {
            gateway_refusal(
                "db_execute",
                DbGatewayError::Execution(format!("execute: request decode error: {e}")),
            )
        })?;
        let raw = gateway
            .execute(&req_bytes)
            .await
            .map_err(|e| gateway_refusal("db_execute", e))?;
        wire_decode::<BatchResponse>(&raw).map_err(|e| {
            gateway_refusal(
                "db_execute",
                DbGatewayError::Execution(format!("execute: response decode error: {e}")),
            )
        })?;
        write_bytes_to_guest(&mut caller, &raw).await
    })
}

// ── Dictionary imports (fkw4, design field-id-wasm-guest §2) ──────────
//
// Same length convention for all three: the reply payload is written into
// the guest-provided `[out_ptr, out_ptr + out_cap)` window truncated, and
// the returned i64 is the FULL reply length (`len > out_cap` = retry with
// a larger buffer). Gateway failures surface as flat numeric `WireFault`
// replies (`{0: code}`), never as trap text; only a missing gateway or a
// bad guest pointer traps.

/// One msgpack uint, shortest form (the guest decoder accepts only the
/// canonical width).
fn write_mp_uint(out: &mut Vec<u8>, value: u64) {
    if value < 0x80 {
        out.push(value as u8);
    } else if value <= u64::from(u8::MAX) {
        out.extend_from_slice(&[0xcc, value as u8]);
    } else if value <= u64::from(u16::MAX) {
        out.extend_from_slice(&[0xcd]);
        out.extend_from_slice(&(value as u16).to_be_bytes());
    } else if value <= u64::from(u32::MAX) {
        out.extend_from_slice(&[0xce]);
        out.extend_from_slice(&(value as u32).to_be_bytes());
    } else {
        out.extend_from_slice(&[0xcf]);
        out.extend_from_slice(&value.to_be_bytes());
    }
}

/// Flat numeric `WireFault` reply payload `{0: code}` — the closed
/// `WireFaultCode` numbers (AccessDenied = 3, InternerQuotaExceeded = 4,
/// Internal = 10), no text members.
fn wire_fault_reply(code: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(11);
    out.push(0x81); // fixmap 1
    out.push(0x00); // key 0 (code)
    write_mp_uint(&mut out, code);
    out
}

/// Map a gateway failure to its numeric `WireFaultCode`: a permission
/// refusal is AccessDenied (3); a structured interner quota refusal is
/// InternerQuotaExceeded (4); every other dictionary-path failure folds to
/// Internal (10).
fn dictionary_fault_code(error: &DbGatewayError) -> u64 {
    match error {
        DbGatewayError::Permission { .. } => WireFaultCode::AccessDenied as u64,
        _ if error
            .code()
            .is_some_and(|code| code == WireFaultCode::InternerQuotaExceeded.label()) =>
        {
            WireFaultCode::InternerQuotaExceeded as u64
        }
        _ => WireFaultCode::Internal as u64,
    }
}

/// Write `payload` into the guest's `[out_ptr, out_cap)` window, truncated
/// to the capacity; the return value is the full payload length.
fn write_out_buf(
    caller: &mut wasmtime::Caller<'_, HostState>,
    out_ptr: i32,
    out_cap: i32,
    payload: &[u8],
) -> Result<i64, wasmtime::Error> {
    if out_ptr < 0 || out_cap < 0 {
        return Err(wasmtime::Error::msg(
            "dictionary import: negative out pointer or capacity",
        ));
    }
    let len = i64::try_from(payload.len()).map_err(|_| wasmtime::Error::msg("reply too large"))?;
    let n = payload.len().min(out_cap as usize);
    let memory = caller
        .get_export("memory")
        .and_then(|e| e.into_memory())
        .ok_or_else(|| wasmtime::Error::msg("dictionary import: missing export `memory`"))?;
    let start = out_ptr as usize;
    let end = start + n;
    if end > memory.data_size(&mut *caller) {
        return Err(wasmtime::Error::msg(
            "dictionary import: out window past end of guest memory",
        ));
    }
    memory.data_mut(&mut *caller)[start..end].copy_from_slice(&payload[..n]);
    Ok(len)
}

/// No-gateway rejection, same shape as the other db imports.
fn no_gateway(op: &str) -> wasmtime::Error {
    wasmtime::Error::msg(format!(
        "{op}: no db gateway (invoke via invoke_function_in_db)"
    ))
}

/// Host implementation of `db_dictionary(out_ptr, out_cap) -> i64`.
///
/// Encoded dictionary-snapshot payload of the invocation repo. Read once
/// per invocation and cached in the Store's state (fkw4 §2); the guest
/// never re-dumps mid-invocation.
pub(in crate::wasm) fn host_db_dictionary(
    mut caller: wasmtime::Caller<'_, HostState>,
    (out_ptr, out_cap): (i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let db = caller.data().db.clone();
        let repo = caller.data().repo.clone();
        let gateway = db.ok_or_else(|| no_gateway("db_dictionary"))?;

        if let Some(snapshot) = caller.data().dictionary_snapshot.get().cloned() {
            return write_out_buf(&mut caller, out_ptr, out_cap, snapshot.as_slice());
        }
        match gateway.dictionary(&repo).await {
            Ok(payload) => {
                let snapshot = Arc::new(payload);
                let cached = Arc::clone(
                    caller
                        .data()
                        .dictionary_snapshot
                        .get_or_init(|| Arc::clone(&snapshot)),
                );
                write_out_buf(&mut caller, out_ptr, out_cap, cached.as_slice())
            }
            Err(e) => write_out_buf(
                &mut caller,
                out_ptr,
                out_cap,
                &wire_fault_reply(dictionary_fault_code(&e)),
            ),
        }
    })
}

/// Host implementation of
/// `db_touch_fields(names_ptr, names_len, out_ptr, out_cap) -> i64`.
///
/// Mints ids for the new field spellings in the msgpack names array; only
/// the server mints, read-only principals fail closed (the gateway folds a
/// denial into the flat fault reply).
pub(in crate::wasm) fn host_db_touch_fields(
    mut caller: wasmtime::Caller<'_, HostState>,
    (names_ptr, names_len, out_ptr, out_cap): (i32, i32, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let names_bytes;
        let db;
        let repo;
        {
            let memory = caller
                .get_export("memory")
                .and_then(|e| e.into_memory())
                .ok_or_else(|| wasmtime::Error::msg("db_touch_fields: missing export `memory`"))?;
            names_bytes = read_guest_mem(memory.data(&caller), names_ptr, names_len)?;
            let state = caller.data();
            db = state.db.clone();
            repo = state.repo.clone();
        }
        let gateway = db.ok_or_else(|| no_gateway("db_touch_fields"))?;

        if check_guest_payload(&names_bytes).is_err() {
            return write_out_buf(&mut caller, out_ptr, out_cap, &wire_fault_reply(0));
        }

        match gateway.touch_fields(&repo, &names_bytes).await {
            Ok(payload) => write_out_buf(&mut caller, out_ptr, out_cap, &payload),
            Err(e) => write_out_buf(
                &mut caller,
                out_ptr,
                out_cap,
                &wire_fault_reply(dictionary_fault_code(&e)),
            ),
        }
    })
}

/// Host implementation of `db_refresh(since, out_ptr, out_cap) -> i64`.
///
/// Encoded snapshot entries with id > `since` from the live dictionary; a
/// negative `since` (a guest bug — the watermark is u64 in an i64 cell)
/// folds to the flat InvalidRequest (0) fault reply.
pub(in crate::wasm) fn host_db_refresh(
    mut caller: wasmtime::Caller<'_, HostState>,
    (since, out_ptr, out_cap): (i64, i32, i32),
) -> Box<dyn std::future::Future<Output = Result<i64, wasmtime::Error>> + Send + '_> {
    Box::new(async move {
        let db = caller.data().db.clone();
        let repo = caller.data().repo.clone();
        let gateway = db.ok_or_else(|| no_gateway("db_refresh"))?;

        let Ok(since) = u64::try_from(since) else {
            return write_out_buf(&mut caller, out_ptr, out_cap, &wire_fault_reply(0));
        };
        match gateway.refresh(&repo, since).await {
            Ok(payload) => write_out_buf(&mut caller, out_ptr, out_cap, &payload),
            Err(e) => write_out_buf(
                &mut caller,
                out_ptr,
                out_cap,
                &wire_fault_reply(dictionary_fault_code(&e)),
            ),
        }
    })
}
