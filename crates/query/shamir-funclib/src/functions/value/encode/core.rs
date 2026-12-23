//! `/encode` scalar category — binary/text encoding & escaping primitives.
//!
//! Functions registered locally by `register` (plain names): direct category
//! registration stores these names verbatim; `register_builtins` dispatches them
//! under the production `encode/` folder prefix.
//! `base64_enc base64_dec base64url_enc base64url_dec hex_enc hex_dec
//!  base32_enc base32_dec url_encode url_decode html_escape json_escape
//!  to_json parse_json`.
//!
//! Conventions (mirroring `math.rs`):
//! - Encoders accept bytes (`Bin`) **or** text (`Str`, taken as UTF-8 bytes)
//!   and return a `Str`. Decoders accept a `Str` and return `Bin`; malformed
//!   input yields `ScalarError("decode_failed")`.
//! - `url_encode` / `url_decode` operate on UTF-8 text and return a `Str`;
//!   `url_decode` rejects non-UTF-8 percent sequences with `"decode_failed"`.
//! - `html_escape` / `str_escape_chars` (registered as `json_escape`) are text→text escapers (return `Str`).
//! - `to_json(v)` / `parse_json(s)` bridge between `QueryValue` and JSON text
//!   via the existing `Value<Key>` serde impl (`serde_json::to_string` /
//!   `from_str`). These conversions are not lossless for every variant;
//!   non-finite F64 values serialize as JSON `null`, so only finite F64 values
//!   belong to the lossless round-trip domain. `to_json` maps serialization
//!   failures to `"encode_failed"`; `parse_json` maps parse failures to
//!   `"decode_failed"` (matching the existing decode-error convention).
//!
//!   Type-decay caveats (same limitations as this codebase's msgpack
//!   round-trip — documented behavior, not bugs):
//!   - `Dec`, and a `Big` outside `(i64::MAX, u64::MAX]`, → JSON string →
//!     `Str`. A `Big` inside that range is a JSON number and parses back as
//!     `Big`.
//!   - `Set` → JSON array → `List` (not `Set`).
//!   - `Bin` → JSON array of byte numbers → `List` of `Int` (not `Bin`).
//!   - `Null`/`Bool`/`Int`/finite `F64`/`Str`/`List`/`Map` round-trip losslessly.
//! - Every function here is pure + deterministic.

use crate::registry::{arg_str, v_bytes, v_str, FnEntry, ScalarError, ScalarRegistry};
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use base64::Engine as _;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use shamir_types::types::value::QueryValue;

/// Register the `/encode` functions.
pub fn register(reg: &mut ScalarRegistry) {
    reg.register(
        "base64_enc",
        FnEntry::pure(|a| Ok(v_str(STANDARD.encode(in_bytes(a, 0)?))), 1, Some(1)),
    );
    reg.register(
        "base64_dec",
        FnEntry::pure(
            |a| {
                STANDARD
                    .decode(arg_str(a, 0)?)
                    .map(v_bytes)
                    .map_err(|_| ScalarError::builtin("decode_failed"))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "base64url_enc",
        FnEntry::pure(|a| Ok(v_str(URL_SAFE.encode(in_bytes(a, 0)?))), 1, Some(1)),
    );
    reg.register(
        "base64url_dec",
        FnEntry::pure(
            |a| {
                URL_SAFE
                    .decode(arg_str(a, 0)?)
                    .map(v_bytes)
                    .map_err(|_| ScalarError::builtin("decode_failed"))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "hex_enc",
        FnEntry::pure(|a| Ok(v_str(hex::encode(in_bytes(a, 0)?))), 1, Some(1)),
    );
    reg.register(
        "hex_dec",
        FnEntry::pure(
            |a| {
                hex::decode(arg_str(a, 0)?)
                    .map(v_bytes)
                    .map_err(|_| ScalarError::builtin("decode_failed"))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "base32_enc",
        FnEntry::pure(
            |a| Ok(v_str(data_encoding::BASE32.encode(in_bytes(a, 0)?))),
            1,
            Some(1),
        ),
    );
    reg.register(
        "base32_dec",
        FnEntry::pure(
            |a| {
                data_encoding::BASE32
                    .decode(arg_str(a, 0)?.as_bytes())
                    .map(v_bytes)
                    .map_err(|_| ScalarError::builtin("decode_failed"))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "url_encode",
        FnEntry::pure(
            |a| {
                let s = arg_str(a, 0)?;
                Ok(v_str(utf8_percent_encode(s, NON_ALPHANUMERIC).to_string()))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "url_decode",
        FnEntry::pure(
            |a| {
                let s = arg_str(a, 0)?;
                percent_decode_str(s)
                    .decode_utf8()
                    .map(|cow| v_str(cow.into_owned()))
                    .map_err(|_| ScalarError::builtin("decode_failed"))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "html_escape",
        FnEntry::pure(|a| Ok(v_str(html_escape(arg_str(a, 0)?))), 1, Some(1)),
    );
    reg.register(
        "json_escape",
        FnEntry::pure(|a| Ok(v_str(str_escape_chars(arg_str(a, 0)?))), 1, Some(1)),
    );
    reg.register(
        "to_json",
        FnEntry::pure(
            |a| {
                let v = a
                    .first()
                    .ok_or_else(|| ScalarError::builtin("missing_arg"))?;
                serde_json::to_string(v)
                    .map(v_str)
                    .map_err(|_| ScalarError::builtin("encode_failed"))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "parse_json",
        FnEntry::pure(
            |a| {
                let s = arg_str(a, 0)?;
                serde_json::from_str::<QueryValue>(s)
                    .map_err(|_| ScalarError::builtin("decode_failed"))
            },
            1,
            Some(1),
        ),
    );
}

/// Extract encoder input as bytes: a `Bin` is used verbatim, a `Str` is taken as
/// its UTF-8 bytes. Any other variant is a `"type_mismatch"`.
fn in_bytes(args: &[QueryValue], i: usize) -> Result<&[u8], ScalarError> {
    match args
        .get(i)
        .ok_or_else(|| ScalarError::builtin("missing_arg"))?
    {
        QueryValue::Bin(b) => Ok(b.as_slice()),
        QueryValue::Str(s) => Ok(s.as_bytes()),
        _ => Err(ScalarError::builtin("type_mismatch")),
    }
}

/// Escape the five XML/HTML metacharacters (`& < > " '`).
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Escape a string for embedding inside a text-format string literal (no
/// surrounding quotes). Control characters below U+0020 use `\uXXXX`.
/// This is the backing implementation for the `str_escape_chars` / `json_escape` public function.
fn str_escape_chars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}
