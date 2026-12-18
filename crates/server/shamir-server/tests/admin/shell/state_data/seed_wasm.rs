//! Seed-time WASM payload and the deterministic stub dictionary for the
//! shell harness (split out of `harness.rs` for the 1000-line file limit).

use base64::Engine as _;

/// Identity-echo WASM (slice-2 ABI) — same no-toolchain shape as
/// `create_function_gating.rs`.
/// Identity-echo WASM (slice-2 ABI) — same no-toolchain shape as
/// `create_function_gating.rs`.
const FN_ECHO_WAT: &str = r#"
(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 1024))
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr))
  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    (i64.or
      (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
      (i64.extend_i32_u (local.get $len)))))
"#;

/// OWNER NEED (FK field-id wire follow-up): the shell harness drives a REAL
/// server over TLS, and no public wire API yet exposes the repo dictionary
/// or its incarnation to a client (the BatchOp-61 touch reply carries no
/// incarnation token). Until that follow-up lands, the seed steps that
/// lower textual field spellings (schema rules, index fields) resolve
/// through this deterministic stub; the affected seed steps must be
/// revisited together with the wire-side dictionary exposure.
pub(crate) struct SeedStubDict;

impl shamir_query_builder::dict::FieldResolver for SeedStubDict {
    fn field(
        &self,
        name: &str,
    ) -> Result<shamir_query_types::read::FieldId, shamir_query_builder::dict::DictError> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        shamir_query_types::read::FieldId::new(hash).ok_or(
            shamir_query_builder::dict::DictError::UnknownField(name.to_string()),
        )
    }
}

pub(crate) fn echo_wasm_b64() -> String {
    let wasm = wat::parse_str(FN_ECHO_WAT).expect("echo WAT parses");
    base64::engine::general_purpose::STANDARD.encode(&wasm)
}
