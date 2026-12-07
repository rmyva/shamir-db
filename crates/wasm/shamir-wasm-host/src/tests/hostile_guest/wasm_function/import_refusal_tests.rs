//! Hostile in-process import tests for the guest-to-host bindings surface:
//! `batch_put`, `global_set`, `db_get`, `db_insert`, `db_query`,
//! `db_execute`, `http_fetch`, `raise_error` (the real linker
//! registrations in wasm_function/linker.rs). All of these read guest
//! memory BEFORE touching any gateway, so hostile extents and malformed
//! values refuse with typed errors even with `db: None` / `net: None`.
//!
//! Layout note: placed in `wasm_function/tests` (was 6 entries) because
//! `bindings/` and `bindings/tests/` are both already at the 7-entry limit.
//!
//! Fixture policy: malformed-MessagePack inputs are derived from REAL
//! `QueryValue::to_bytes()` producer output and mutated; the invalid-UTF-8
//! input is derived by mutating an ordinary crate-local string fixture.
//! No handcrafted magic bytes as accept-shaped seed input. Data-segment
//! offsets/lengths are derived dynamically from the actual buffers via
//! [`lay_out`]; call operands are emitted in declaration order (p0 first).

use crate::tests::hostile_guest::wasm_function::watchdog::{hex_prefix, run_case};
use crate::wasm::test_linker_and_store;
use crate::WasmEngine;
use shamir_types::types::value::QueryValue;
use std::sync::Arc;
use wasmtime::Module;

/// Escape raw bytes as a WAT `data` segment string (printable ASCII
/// inlined, everything else as `\hh` hex escapes; `\` and `"` escaped).
fn wat_escape(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 4);
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\{b:02x}")),
        }
    }
    out
}

/// Lay out byte buffers as one concatenated data segment at offset 0.
/// Returns the escaped segment text and each buffer's (ptr, len) so the
/// call operands are derived from the real layout, never hardcoded.
fn lay_out(segments: &[&[u8]]) -> (String, Vec<(i32, i32)>) {
    let mut data = String::new();
    let mut offsets = Vec::with_capacity(segments.len());
    let mut off = 0i32;
    for seg in segments {
        offsets.push((off, i32::try_from(seg.len()).expect("segment fits i32")));
        data.push_str(&wat_escape(seg));
        off += i32::try_from(seg.len()).expect("segment fits i32");
    }
    (data, offsets)
}

/// One hostile import invocation: guest module calling
/// `shamir_host.<import>` with `args` (emitted in declaration order,
/// p0 first) and the concatenated `segments` as a data segment at
/// offset 0.
fn import_case_wat(
    import: &str,
    params: &str,
    drops_result: bool,
    args: &[i32],
    segments: &[&[u8]],
) -> String {
    let mut pushes = String::new();
    for arg in args {
        pushes.push_str(&format!("(i32.const {arg}) "));
    }
    let call = if drops_result {
        format!("(drop (call $h {pushes}))")
    } else {
        format!("(call $h {pushes})")
    };
    let (data, _) = lay_out(segments);
    format!(
        r#"(module
  (import "shamir_host" "{import}" (func $h {params}))
  (memory (export "memory") 1)
  (data (i32.const 0) "{data}")
  (func (export "run") {call}))
"#
    )
}

/// Malformed-MessagePack fixture: start from real `QueryValue::to_bytes()`
/// producer output, then replace the leading marker with 0xc1, the marker
/// the MessagePack spec reserves as invalid, so decoding refuses. (A 0xc1
/// inside a string body is NOT malformed: the decoder reads an invalid
/// UTF-8 string as binary.)
fn malformed_msgpack() -> Vec<u8> {
    let mut bytes = QueryValue::Str("payload".to_string())
        .to_bytes()
        .expect("QueryValue::to_bytes")
        .to_vec();
    bytes[0] = 0xc1;
    bytes
}

/// Invalid-UTF-8 fixture: mutate an ordinary crate-local string fixture
/// (`hello`) so its first byte is never valid UTF-8.
fn invalid_utf8() -> Vec<u8> {
    let mut bytes = VALID_KEY.as_bytes().to_vec();
    bytes[0] = 0xff;
    bytes
}

/// Drive the guest against the REAL linker and return the full error chain
/// text (the public mapping may only show outer context). The host state
/// fields are `pub(in crate::wasm)`, so this crate-level tree cannot read
/// them: state retention after a refusal is not asserted here.
fn run_guest(wat: &str) -> String {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let engine = Arc::new(WasmEngine::new().expect("engine"));
        let (linker, mut store) = test_linker_and_store(&engine).expect("linker and store");
        store.set_fuel(1_000_000).expect("fuel");
        store.set_epoch_deadline(u64::MAX);
        let module =
            Module::new(engine.engine(), wat::parse_str(wat).expect("wat")).expect("module");
        let instance = linker
            .instantiate_async(&mut store, &module)
            .await
            .expect("instantiate");
        let run = instance
            .get_typed_func::<(), ()>(&mut store, "run")
            .expect("run");
        let error = run
            .call_async(&mut store, ())
            .await
            .expect_err("must refuse");
        format!("{error:#}")
    })
}

/// Typed-outcome oracle: refusal message must contain the expected marker;
/// case label and bounded hex diagnostics of the actual WAT input are
/// always in the panic message.
fn assert_refusal(name: &str, wat: &str, expect: &str) {
    let input_hex = format!(
        "wat({} bytes) {} expect={expect}",
        wat.len(),
        hex_prefix(wat.as_bytes())
    );
    let label = name.to_string();
    let expect = expect.to_string();
    let wat = wat.to_string();
    let closure_hex = input_hex.clone();
    run_case(name, wat.len(), &input_hex, move || {
        let message = run_guest(&wat);
        assert!(
            message.contains(expect.as_str()),
            "case '{label}': refusal did not contain '{expect}'; input = [{closure_hex}]; got: {message}"
        );
    });
}

const P4: &str = "(param i32 i32 i32 i32)";
const P4R: &str = "(param i32 i32 i32 i32) (result i64)";
const P2R: &str = "(param i32 i32) (result i64)";
const P3: &str = "(param i32 i32 i32)";

const VALID_KEY: &str = "hello";

#[test]
fn sync_value_imports_refuse_hostile_extents_and_values() {
    let key = VALID_KEY.as_bytes();
    // batch_put(key_ptr, key_len, val_ptr, val_len): value extent far past
    // the 1-page memory (only the key segment needs to be resident).
    {
        let (_, off) = lay_out(&[key]);
        let (kptr, klen) = off[0];
        assert_refusal(
            "import/batch_put/val-extent-0x7FF000",
            &import_case_wat("batch_put", P4, false, &[kptr, klen, 0x7FF000, 16], &[key]),
            "host import read past end of guest memory",
        );
    }
    // batch_put: negative extent.
    {
        let (_, off) = lay_out(&[key]);
        let (kptr, klen) = off[0];
        assert_refusal(
            "import/batch_put/val-negative-len",
            &import_case_wat("batch_put", P4, false, &[kptr, klen, 6, -1], &[key]),
            "negative pointer or length",
        );
    }
    // batch_put: in-bounds but malformed msgpack value (mutated producer
    // output), so the value-decode path is genuinely exercised.
    {
        let val = malformed_msgpack();
        let (_, off) = lay_out(&[key, &val]);
        let (kptr, klen) = off[0];
        let (vptr, vlen) = off[1];
        assert_refusal(
            "import/batch_put/val-malformed",
            &import_case_wat(
                "batch_put",
                P4,
                false,
                &[kptr, klen, vptr, vlen],
                &[key, &val],
            ),
            "batch_put: value decode error",
        );
    }
    // global_set(key_ptr, key_len, val_ptr, val_len): key not UTF-8
    // (mutated ordinary string fixture).
    {
        let bad_key = invalid_utf8();
        let val = malformed_msgpack();
        let (_, off) = lay_out(&[&bad_key, &val]);
        let (kptr, klen) = off[0];
        let (vptr, vlen) = off[1];
        assert_refusal(
            "import/global_set/key-not-utf8",
            &import_case_wat(
                "global_set",
                P4,
                false,
                &[kptr, klen, vptr, vlen],
                &[&bad_key, &val],
            ),
            "global_set: key is not valid UTF-8",
        );
    }
    // global_set: malformed msgpack value (mutated producer output).
    {
        let val = malformed_msgpack();
        let (_, off) = lay_out(&[key, &val]);
        let (kptr, klen) = off[0];
        let (vptr, vlen) = off[1];
        assert_refusal(
            "import/global_set/val-malformed",
            &import_case_wat(
                "global_set",
                P4,
                false,
                &[kptr, klen, vptr, vlen],
                &[key, &val],
            ),
            "global_set: value decode error",
        );
    }
}

#[test]
fn db_imports_refuse_hostile_extents_and_malformed_values() {
    let table = VALID_KEY.as_bytes();
    // db_get(table_ptr, table_len, key_ptr, key_len): key extent past memory.
    {
        let (_, off) = lay_out(&[table]);
        let (tptr, tlen) = off[0];
        assert_refusal(
            "import/db_get/key-extent-0x7FF000",
            &import_case_wat("db_get", P4R, true, &[tptr, tlen, 0x7FF000, 16], &[table]),
            "host import read past end of guest memory",
        );
    }
    // db_get: table name not UTF-8 (mutated ordinary string fixture).
    {
        let bad_table = invalid_utf8();
        let key = malformed_msgpack();
        let (_, off) = lay_out(&[&bad_table, &key]);
        let (tptr, tlen) = off[0];
        let (kptr, klen) = off[1];
        assert_refusal(
            "import/db_get/table-not-utf8",
            &import_case_wat(
                "db_get",
                P4R,
                true,
                &[tptr, tlen, kptr, klen],
                &[&bad_table, &key],
            ),
            "db_get: table name is not valid UTF-8",
        );
    }
    // db_get: malformed msgpack key (mutated producer output).
    {
        let key = malformed_msgpack();
        let (_, off) = lay_out(&[table, &key]);
        let (tptr, tlen) = off[0];
        let (kptr, klen) = off[1];
        assert_refusal(
            "import/db_get/key-malformed",
            &import_case_wat(
                "db_get",
                P4R,
                true,
                &[tptr, tlen, kptr, klen],
                &[table, &key],
            ),
            "db_get: key decode error",
        );
    }
    // db_insert(table_ptr, table_len, doc_ptr, doc_len): malformed doc.
    {
        let doc = malformed_msgpack();
        let (_, off) = lay_out(&[table, &doc]);
        let (tptr, tlen) = off[0];
        let (dptr, dlen) = off[1];
        assert_refusal(
            "import/db_insert/doc-malformed",
            &import_case_wat(
                "db_insert",
                P4R,
                true,
                &[tptr, tlen, dptr, dlen],
                &[table, &doc],
            ),
            "db_insert: doc decode error",
        );
    }
    // db_query(table_ptr, table_len, filter_ptr, filter_len): malformed
    // filter (mutated producer output) — the filter-decode path is the one
    // under test, with the table segment a valid UTF-8 name.
    {
        let filter = malformed_msgpack();
        let (_, off) = lay_out(&[table, &filter]);
        let (tptr, tlen) = off[0];
        let (fptr, flen) = off[1];
        assert_refusal(
            "import/db_query/filter-malformed",
            &import_case_wat(
                "db_query",
                P4R,
                true,
                &[tptr, tlen, fptr, flen],
                &[table, &filter],
            ),
            "db_query: filter decode error",
        );
    }
}

#[test]
fn gateway_and_http_imports_refuse_hostile_inputs() {
    // db_execute(req_ptr, req_len) passes RAW bytes to the gateway (no
    // local decode preflight — inventory row 117); with no gateway the
    // typed refusal is the missing gateway message after a hostile
    // in-bounds body derived from mutated producer output.
    {
        let req = malformed_msgpack();
        let (_, off) = lay_out(&[&req]);
        let (rptr, rlen) = off[0];
        assert_refusal(
            "import/db_execute/no-gateway-after-in-bounds-body",
            &import_case_wat("db_execute", P2R, true, &[rptr, rlen], &[&req]),
            "db_execute: no db gateway",
        );
    }
    // http_fetch(req_ptr, req_len): malformed request (mutated producer
    // output), so the request-decode path is genuinely exercised.
    {
        let req = malformed_msgpack();
        let (_, off) = lay_out(&[&req]);
        let (rptr, rlen) = off[0];
        assert_refusal(
            "import/http_fetch/request-malformed",
            &import_case_wat("http_fetch", P2R, true, &[rptr, rlen], &[&req]),
            "http_fetch: request decode error",
        );
    }
}

#[test]
fn raise_error_refuses_hostile_memory_reads() {
    // raise_error(kind, ptr, len) — operands stay in declaration order.
    let payload = VALID_KEY.as_bytes();
    {
        assert_refusal(
            "import/raise_error/extent-0x7FF000",
            &import_case_wat("raise_error", P3, false, &[1, 0x7FF000, 16], &[payload]),
            "raise_error: guest memory out of bounds",
        );
    }
    {
        assert_refusal(
            "import/raise_error/negative-ptr",
            &import_case_wat("raise_error", P3, false, &[1, -1, 4], &[payload]),
            "raise_error: negative pointer or length",
        );
    }
}
