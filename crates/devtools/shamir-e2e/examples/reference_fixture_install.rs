//! In-process reference fixture function installer: opens the generated
//! reference data directory with the embedded executor (`ShamirDb`) and
//! installs the scenario-contract stored functions `ref_wasm_fn` (compiled
//! echo WASM) and `ref_lang_fn` (`shamir` scalar `x + 1` with persisted
//! call signature).
//!
//! The generator (`scripts/runners/make_reference_datadir.py`) runs this
//! binary between the first boot's clean stop and the second boot, while the
//! data directory is unlocked.
//!
//! CLI contract:
//!
//! ```text
//! reference_fixture_install --data-dir <path>
//! ```
//!
//! Success prints `REFERENCE_INSTALL_OK` and exits 0; any failure prints a
//! single reason line to stderr and exits 1.

use std::path::PathBuf;
use std::process::ExitCode;

use shamir_db::access::Actor;
use shamir_db::engine::function::CreateFunctionOptions;
use shamir_db::shamir_db::FunctionSource;
use shamir_db::{ShamirDb, SystemStoreConfig};

const LANG_FN: &str = "ref_lang_fn";
const WASM_FN: &str = "ref_wasm_fn";

/// A `shamir` scalar `x + 1`; the host source service compiles it in-process
/// and persists the call signature.
const LANG_FN_SOURCE: &str = "@entry scalar ref_lang_fn(x: i64) -> i64 { return x + 1; }";

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => {
            println!("REFERENCE_INSTALL_OK");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            eprintln!("reference_fixture_install failed: {reason}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let args = Args::parse()?;

    // Offline open path of the boot diagnostics (boot/config/diagnostics/
    // doctor.rs): the system store lives at `<data_dir>/shamir_db_meta.redb`,
    // and the server is stopped, so a single open attempt suffices.
    let shamir = ShamirDb::init(SystemStoreConfig::Fjall(
        args.data_dir.join("shamir_db_meta.redb"),
    ))
    .await
    .map_err(|e| format!("open data dir {} failed: {e}", args.data_dir.display()))?;

    shamir
        .create_function_with_opts_as(
            WASM_FN,
            FunctionSource::Wasm(&ref_wasm_fn_bytes()),
            CreateFunctionOptions::default(),
            Actor::System,
        )
        .await
        .map_err(|e| format!("install {WASM_FN} failed: {e}"))?;
    shamir
        .create_function_with_opts_as(
            LANG_FN,
            FunctionSource::Shamir(LANG_FN_SOURCE),
            CreateFunctionOptions::default(),
            Actor::System,
        )
        .await
        .map_err(|e| format!("install {LANG_FN} failed: {e}"))?;

    if shamir.function_meta(WASM_FN).is_none() {
        return Err(format!("{WASM_FN} missing after install"));
    }
    if shamir.function_meta(LANG_FN).is_none() {
        return Err(format!("{LANG_FN} missing after install"));
    }
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════
// CLI parsing
// ═══════════════════════════════════════════════════════════════════════

struct Args {
    data_dir: PathBuf,
}

impl Args {
    fn parse() -> Result<Self, String> {
        let mut data_dir = None;
        let mut iter = std::env::args().skip(1);
        while let Some(flag) = iter.next() {
            match flag.as_str() {
                "--data-dir" => {
                    let raw = iter.next().ok_or("--data-dir requires a value")?;
                    data_dir = Some(PathBuf::from(raw));
                }
                other => return Err(format!("unknown argument '{other}'")),
            }
        }
        Ok(Self {
            data_dir: data_dir.ok_or("missing required --data-dir <path>")?,
        })
    }
}

// ═══════════════════════════════════════════════════════════════════════
// Echo WASM module — moved verbatim from the network-phase helper
// (`reference_fixture.rs`), which previously sent these exact bytes as
// base64 over the wire.
// ═══════════════════════════════════════════════════════════════════════

/// LEB128-encode an unsigned value.
fn leb_u(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            return;
        }
    }
}

/// LEB128-encode a signed value.
fn leb_s(mut value: i64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        let done = (value == 0 && byte & 0x40 == 0) || (value == -1 && byte & 0x40 != 0);
        if done {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn section(id: u8, payload: &[u8], out: &mut Vec<u8>) {
    out.push(id);
    leb_u(payload.len() as u64, out);
    out.extend_from_slice(payload);
}

fn wasm_name(name: &str, out: &mut Vec<u8>) {
    let raw = name.as_bytes();
    leb_u(raw.len() as u64, out);
    out.extend_from_slice(raw);
}

/// The echo module: exports `memory`, `shamir_alloc` and `shamir_call`;
/// `shamir_call` decodes the guest i64 payload and echoes it back.
fn ref_wasm_fn_bytes() -> Vec<u8> {
    // types: 0 = (i32) -> i32, 1 = (i32, i32) -> i64
    let types: Vec<u8> = [
        vec![0x02, 0x60, 0x01, 0x7f, 0x01, 0x7f],
        vec![0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7e],
    ]
    .concat();
    let funcs: Vec<u8> = vec![0x02, 0x00, 0x01];
    let memories: Vec<u8> = vec![0x01, 0x00, 0x02];
    let mut globals: Vec<u8> = vec![0x01, 0x7f, 0x01, 0x41];
    leb_s(1024, &mut globals);
    globals.push(0x0b);
    let mut exports: Vec<u8> = vec![0x03];
    wasm_name("memory", &mut exports);
    exports.extend_from_slice(&[0x02, 0x00]);
    wasm_name("shamir_alloc", &mut exports);
    exports.extend_from_slice(&[0x00, 0x00]);
    wasm_name("shamir_call", &mut exports);
    exports.extend_from_slice(&[0x00, 0x01]);
    // shamir_alloc body: ptr = global.get $bump; bump += len; return ptr.
    let body0: Vec<u8> = [
        vec![0x23, 0x00, 0x21, 0x01],
        vec![0x23, 0x00, 0x20, 0x00, 0x6a, 0x24, 0x00],
        vec![0x20, 0x01, 0x0b],
    ]
    .concat();
    // shamir_call body: (i64(ptr) << 32) | i64(len), echoing the input buffer.
    let mut body1: Vec<u8> = vec![0x20, 0x00, 0xad, 0x42];
    leb_s(32, &mut body1);
    body1.extend_from_slice(&[0x86, 0x20, 0x01, 0xad, 0x84, 0x0b]);
    let code0: Vec<u8> = [vec![0x01, 0x01, 0x7f], body0].concat(); // 1 local group: 1 x i32
    let mut code1: Vec<u8> = vec![0x00];
    code1.extend_from_slice(&body1);
    let mut codes: Vec<u8> = Vec::new();
    leb_u(2, &mut codes);
    leb_u(code0.len() as u64, &mut codes);
    codes.extend_from_slice(&code0);
    leb_u(code1.len() as u64, &mut codes);
    codes.extend_from_slice(&code1);

    let mut module: Vec<u8> = b"\x00asm\x01\x00\x00\x00".to_vec();
    section(1, &types, &mut module);
    section(3, &funcs, &mut module);
    section(5, &memories, &mut module);
    section(6, &globals, &mut module);
    section(7, &exports, &mut module);
    section(10, &codes, &mut module);
    module
}
