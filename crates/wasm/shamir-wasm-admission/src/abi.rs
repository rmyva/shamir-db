//! The guest-module ABI contract shared by admission and the runtime.

/// Name of the required linear-memory export.
pub const EXPORT_MEMORY: &str = "memory";
/// Name of the required allocator export (`(i32) -> i32`).
pub const EXPORT_ALLOC: &str = "shamir_alloc";
/// Name of the required entrypoint export (`(i32, i32) -> i64`).
pub const EXPORT_CALL: &str = "shamir_call";
/// Checked stored-call import name.
pub const IMPORT_CALL_CHECKED: &str = "call_checked";
/// Pure-compute funclib import: `(name_ptr: i32, name_len: i32,
/// args_ptr: i32, args_len: i32) -> i64`. The name is the canonical
/// `folder/name`, the arguments a MessagePack array, the result a packed
/// `(ptr << 32) | len` of one MessagePack value. The host admits only its own
/// allowlist and checks every argument.
pub const IMPORT_SCALAR_CALL: &str = "scalar_call";

/// Dictionary snapshot import: `(out_ptr: i32, out_cap: i32) -> i64`.
///
/// Returns the `DictionarySnapshot` bytes of the function's implicit repo
/// (the invocation target), written into the guest memory at `out_ptr`
/// truncated to `out_cap` bytes; the returned `i64` is the full length
/// (truncation is observable: `len > out_cap` means the caller must
/// retry with a larger buffer). Read sufficient: backed server-side by
/// the BatchOp-60 dump path. Snapshot payload shape is fixed by lane
/// fkw1: the BatchOp-60 reply payload `{1: Inc(BIN16), 2: W,
/// 3: [[F, name]...]}`. Counted under the guest fuel/limits budget like
/// every `db_*` import; errors surface as flat numeric `WireFault`s.
/// No id may be minted here — the snapshot only reports server-owned ids.
pub const IMPORT_DB_DICTIONARY: &str = "db_dictionary";

/// Dictionary touch import: `(names_ptr: i32, names_len: i32,
/// out_ptr: i32, out_cap: i32) -> i64`.
///
/// Request is a MessagePack array of UTF-8 field names; duplicate spellings
/// are deduplicated with first occurrence winning and first-seen order
/// preserved. The sole successful reply is a `DictionarySnapshot` payload
/// `{1: Inc(BIN16), 2: W, 3: [[id, name], ...]}` holding exactly the
/// distinct requested spellings in request order, including already
/// registered names; a legacy bare IDs array is not accepted. Write
/// permission is mandatory and quota is enforced; persistence happens
/// before success, and a denial or a second miss fails closed with a flat
/// numeric `WireFault` (zero data frames). Only the server mints ids.
pub const IMPORT_DB_TOUCH_FIELDS: &str = "db_touch_fields";

/// Dictionary refresh import: `(since: i64, out_ptr: i32, out_cap: i32)
/// -> i64`.
///
/// `since` is the watermark the guest already knows (u64 in an i64
/// cell); the reply carries the entries with id > `since` from the live
/// snapshot, encoded as the BatchOp-60 payload shape above. `Inc` is
/// validated host-side against the live repo handle before the payload
/// is produced; length convention as [`IMPORT_DB_DICTIONARY`]. Read
/// sufficient; fuel/limits budgeted; never mints ids.
pub const IMPORT_DB_REFRESH: &str = "db_refresh";
/// Name of the ABI-version custom section.
pub const ABI_SECTION: &str = "shamir.abi";
/// Name of the origin-claim custom section.
pub const ORIGIN_SECTION: &str = "shamir.origin";
/// The one ABI version this build accepts (the default when the section is absent).
pub const SUPPORTED_ABI_VERSION: u32 = 1;
/// Longest accepted `shamir.origin` payload in bytes.
pub const MAX_ORIGIN_BYTES: usize = 64;
