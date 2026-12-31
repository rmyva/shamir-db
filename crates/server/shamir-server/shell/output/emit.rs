//! Shell output contract: JSON Lines v1 envelope, typed error set with
//! stable code/message/exit mapping, bounded typed-record projection, and
//! display-neutral string escaping applied to every authorized string in
//! both streams. Design: `docs/dev-artifacts/design/admin-shell.md` §§5–6.

use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};

use serde::Serialize;
use serde_json::{json, Value as Json};

use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

use super::log_line::log_line;
use super::ShellError;

/// Projection recursion bound; exceeding it is a typed error, not a stack
/// overflow.
const MAX_PROJECTION_DEPTH: usize = 32;

/// Human value cap in `char`s; truncation happens after sanitization and is
/// backed up to a whole escape boundary, so an escape sequence is never cut
/// mid-sequence.
const HUMAN_VALUE_MAX_CHARS: usize = 200;

/// The same cap for a line of the server log: its message comes last, so a cut
/// takes nothing else.
const HUMAN_LOG_LINE_MAX_CHARS: usize = 1000;

/// Cap for human field labels in `char`s; labels are peer-supplied map keys
/// (already sanitized), capped with the same escape-safe truncation as
/// values so a column header can never flood the terminal.
const HUMAN_LABEL_MAX_CHARS: usize = 32;

/// JSON Lines v1 envelope. `data` is always present (`null` on error);
/// `code`/`message`/`retryable` appear on error records only. `node` carries the
/// OBSERVED role and node id only for the P1 status view (`Status` op:
/// `status` and `version show`); it stays `null` everywhere else — the
/// shell cannot invent an identity it never observed (§5/§6).
#[derive(Serialize)]
struct Envelope<'a> {
    version: u8,
    command: &'a str,
    kind: &'static str,
    op: Option<&'static str>,
    node: &'a Json,
    data: &'a Json,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    server_code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retryable: Option<bool>,
}

/// Emits the single output record of one command and returns the exit code.
///
/// Batch: exactly one LF-terminated JSON Lines v1 envelope on stdout.
/// Interactive: stdout silent; a fixed-width human table (or error block)
/// on stderr, only when stdout is an interactive TTY. `command` is the
/// stable command ID, never raw argv.
pub(in crate::shell) fn emit(
    batch: bool,
    command: &'static str,
    op: Option<&'static str>,
    result: Result<Json, ShellError>,
) -> u8 {
    if batch {
        let node = observed_node(op, result.as_ref().ok());
        let envelope = match &result {
            Ok(data) => Envelope {
                version: 1,
                command,
                kind: "result",
                op,
                node: &node,
                data,
                code: None,
                message: None,
                server_code: None,
                retryable: None,
            },
            Err(err) => Envelope {
                version: 1,
                command,
                kind: "error",
                op,
                node: &node,
                data: &Json::Null,
                code: Some(err.code()),
                message: Some(err.message()),
                server_code: err.server_code(),
                retryable: Some(err.retryable()),
            },
        };
        // A successful serialization returns 0 even when `result` is an
        // error envelope: the original error keeps its own exit code, and
        // only a failed stdout write overrides it with the shell-side
        // failure code. A successful result takes the write status.
        let write_status = write_envelope(&envelope);
        return match (&result, write_status) {
            (Ok(_), _) => write_status,
            (Err(err), 0) => err.exit(),
            (Err(_), _) => write_status,
        };
    }
    if !io::stdout().is_terminal() {
        return match &result {
            Ok(_) => 0,
            Err(err) => err.exit(),
        };
    }
    let stderr = io::stderr();
    let mut handle = stderr.lock();
    emit_human(&mut handle, command, result)
}

/// The observed node identity for the envelope `node` field: only the P1
/// status view (`op == "Status"`, i.e. `status` AND `version show`) has
/// one, and only when the payload actually OBSERVED a role (both fields
/// are copies of the ALREADY SANITIZED projected status payload; absent
/// leaves stay `null`). A payload without an observed role — or any
/// other command — is `null`: an all-null object is never emitted, and
/// the shell cannot invent an identity it never observed (§5/§6).
fn observed_node(op: Option<&str>, data: Option<&Json>) -> Json {
    let Some(data) = data else {
        return Json::Null;
    };
    match op {
        Some("Status") if data.get("role").and_then(Json::as_str).is_some() => json!({
            "role": data.get("role").cloned().unwrap_or(Json::Null),
            "node_id": data.get("node_id").cloned().unwrap_or(Json::Null),
        }),
        _ => Json::Null,
    }
}

/// Human rendering of one command result through an explicit writer, for the
/// shared interactive loop (real stderr or captured error output). Same
/// sanitized data and presentation as `emit`'s interactive path; returns the
/// exit code. Human output never changes the exit code on a write error.
pub(in crate::shell) fn emit_human(
    stderr: &mut dyn Write,
    command: &'static str,
    result: Result<Json, ShellError>,
) -> u8 {
    match &result {
        Ok(data) => {
            write_human_result(stderr, command, data);
            0
        }
        Err(err) => {
            write_human_error(stderr, err);
            err.exit()
        }
    }
}

/// Serializes and writes the envelope; a failed stdout write maps to the
/// shell-side failure exit and is never retried.
fn write_envelope(envelope: &Envelope<'_>) -> u8 {
    match serde_json::to_string(envelope) {
        Ok(line) => {
            let stdout = io::stdout();
            let mut handle = stdout.lock();
            match writeln!(handle, "{}", line).and_then(|()| handle.flush()) {
                Ok(()) => 0,
                Err(_) => ShellError::Usage.exit(),
            }
        }
        Err(_) => ShellError::Usage.exit(),
    }
}

/// Re-consult the per-command budget (design §5, §6) AFTER the last blocking
/// step and after the synchronous projection / credential scan, which the
/// outer [`crate::shell::parser::session::guarded`] `timeout` cannot preempt
/// because no further `.await` happens. Same pattern as the `data head`
/// deadline (`state.rs::head_tail`): an elapsed budget is the typed
/// `timeout_outcome_unknown` refusal (exit 7), never a silent success.
pub(in crate::shell) fn deadline_check<T>(
    started: tokio::time::Instant,
    outcome: Result<T, ShellError>,
) -> Result<T, ShellError> {
    if started.elapsed() >= crate::shell::connect::REQUEST_TIMEOUT {
        return Err(ShellError::Timeout);
    }
    outcome
}

/// The shared command tail: the projection outcome, then the synchronous
/// output scan, then the deadline consulted ONE LAST TIME — the ordering of
/// `data head` (`state.rs::head_tail`), so an already-elapsed budget is the
/// typed timeout (exit 7) even when the projection was refused by an
/// unrelated error or the scan came back clean (which would otherwise exit
/// 0 or exit 5). The scan is not interruptible: this is ordering, not
/// preemption.
pub(in crate::shell) fn finish_command<T>(
    started: tokio::time::Instant,
    projected: Result<T, ShellError>,
    scan: impl FnOnce(&T) -> Result<(), ShellError>,
) -> Result<T, ShellError> {
    let payload = projected.map_err(|error| deadline_error(started, error))?;
    deadline_check(started, scan(&payload))?;
    Ok(payload)
}

/// A refusal on an elapsed budget keeps the deadline's typed outcome: the
/// budget wins over any per-step error (mirrors `state.rs::head_error`).
fn deadline_error(started: tokio::time::Instant, error: ShellError) -> ShellError {
    if started.elapsed() >= crate::shell::connect::REQUEST_TIMEOUT {
        ShellError::Timeout
    } else {
        error
    }
}

/// Fixed-width FIELD/VALUE table (or a single `value` row) for stderr; every
/// cell sanitized before rendering, truncation after sanitization. A listing
/// command's non-empty array of objects renders one row per LINE; every
/// other command keeps the single-cell rendering.
fn write_human_result(stderr: &mut dyn Write, command: &str, data: &Json) {
    let expand_lists = matches!(
        command,
        "activity sessions"
            | "activity requests"
            | "activity transactions"
            | "activity cursors"
            | "data query"
            | "data apply"
            | "data watch"
            | "log"
            | "audit"
            | "metrics"
            | "shapes list"
            | "holds list"
            | "validator list"
            | "replication publications"
    );
    let mut rows: Vec<(String, String)> = Vec::new();
    match data {
        Json::Object(fields) => {
            for (field, item) in fields {
                // A listing renders one row per LINE: a non-empty array of
                // objects (the activity `rows` list, the principal directory)
                // becomes `rows[0]`, `rows[1]`, ... so a later entry is never
                // hidden behind the per-cell cap. Any other array keeps the
                // single-cell rendering.
                match item {
                    Json::Array(items)
                        if expand_lists
                            && !items.is_empty()
                            && items.iter().all(Json::is_object) =>
                    {
                        let label = display_cell(field, HUMAN_LABEL_MAX_CHARS);
                        for (index, element) in items.iter().enumerate() {
                            let line = log_line(element).filter(|_| command == "log");
                            rows.push((
                                display_cell(&format!("{label}[{index}]"), HUMAN_LABEL_MAX_CHARS),
                                line.map_or_else(
                                    || human_cell(element),
                                    |line| display_cell(&line, HUMAN_LOG_LINE_MAX_CHARS),
                                ),
                            ));
                        }
                    }
                    _ => rows.push((display_cell(field, HUMAN_LABEL_MAX_CHARS), human_cell(item))),
                }
            }
        }
        other => rows.push((String::from("value"), human_cell(other))),
    }
    let name_width = rows
        .iter()
        .map(|(name, _)| name.chars().count())
        .max()
        .unwrap_or(5)
        .max(5);
    let mut table = String::new();
    let _ = writeln!(table, "{:<width$}  value", "field", width = name_width);
    for (name, cell) in &rows {
        let _ = writeln!(table, "{:<width$}  {}", name, cell, width = name_width);
    }
    write_human(stderr, &format!("{}\n", command), &table);
}

/// Stable code plus fixed local message for stderr — never server text,
/// argv, or peer-supplied strings.
fn write_human_error(stderr: &mut dyn Write, err: &ShellError) {
    let mut body = format!(
        "{:<width$}  {}\n{:<width$}  {}\n{:<width$}  {}\n",
        "code",
        err.code(),
        "retryable",
        if err.retryable() { "yes" } else { "no" },
        "message",
        err.message(),
        width = 9
    );
    if let Some(server_code) = err.server_code() {
        let _ = writeln!(
            body,
            "{:<width$}  {}",
            "server_code",
            server_code,
            width = 9
        );
    }
    write_human(stderr, "error\n", &body);
}

#[cfg(test)]
#[path = "tests/error_output_tests.rs"]
mod error_output_tests;

fn write_human(stderr: &mut dyn Write, head: &str, body: &str) {
    let _ = stderr.write_all(head.as_bytes());
    let _ = stderr.write_all(body.as_bytes());
    let _ = stderr.flush();
}

fn human_cell(item: &Json) -> String {
    match item {
        // Projected strings are already sanitized; never re-escape them
        // (sanitize is injective, not idempotent).
        Json::String(text) => display_cell(text, HUMAN_VALUE_MAX_CHARS),
        other => {
            let rendered =
                serde_json::to_string(other).unwrap_or_else(|_| String::from("<unrenderable>"));
            display_cell(&sanitize(&rendered), HUMAN_VALUE_MAX_CHARS)
        }
    }
}

/// Fixed-width display text for an already-sanitized string: capped in
/// `char`s, and the cut is backed up to a whole escape boundary so a
/// `\uXXXX` sequence is never truncated mid-sequence.
fn display_cell(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return String::from(text);
    }
    let mut cut: String = text.chars().take(max_chars).collect();
    while let Some(pos) = cut.rfind('\\') {
        let suffix = &cut[pos + 1..];
        let mut chars = suffix.chars();
        let partial = matches!(chars.next(), Some('u'))
            && chars.count() < 4
            && suffix[1..].chars().all(|c| c.is_ascii_hexdigit());
        if !partial {
            break;
        }
        cut.truncate(pos);
    }
    cut.push_str("...");
    cut
}

/// Projects a typed server record onto the v1 payload conventions: decimal
/// strings for integer ids/counters, hex for binary, decimal strings for
/// decimals and big integers, explicit tags for non-finite floats, and
/// sanitized strings throughout. Depth-bounded.
pub(in crate::shell) fn value(item: &QueryValue) -> Result<Json, ShellError> {
    project(item, 0)
}

/// Projects a numeric `DVal` row body onto the same v1 payload conventions
/// as [`value`]. The shell carries no repo dictionary, so a `DVal::Map`
/// keyed by [`FieldId`] is spelled by its numeric id — never an invented
/// field name. Executable and reflective forms carry no display value and
/// are refused, not rendered.
pub(in crate::shell) fn dval_value(item: &DVal) -> Result<Json, ShellError> {
    dval_project(item, 0)
}

fn dval_project(item: &DVal, depth: usize) -> Result<Json, ShellError> {
    if depth > MAX_PROJECTION_DEPTH {
        return Err(ShellError::ProjectionLimit);
    }
    match item {
        DVal::Null => Ok(Json::Null),
        DVal::Bool(flag) => Ok(Json::Bool(*flag)),
        DVal::Int(number) => Ok(Json::String(number.to_string())),
        DVal::Uint(number) => Ok(Json::String(number.to_string())),
        DVal::Float(number) => {
            if number.is_nan() {
                Ok(tagged_nonfinite("nan"))
            } else if number.is_infinite() {
                Ok(tagged_nonfinite(if *number > 0.0 { "inf" } else { "-inf" }))
            } else {
                Ok(Json::Number(
                    serde_json::Number::from_f64(*number).ok_or(ShellError::ProjectionLimit)?,
                ))
            }
        }
        DVal::Binary(bytes) => Ok(Json::String(hex::encode(bytes))),
        DVal::String(text) => Ok(Json::String(sanitize(text))),
        DVal::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for element in items {
                out.push(dval_project(element, depth + 1)?);
            }
            Ok(Json::Array(out))
        }
        DVal::Map(fields) => {
            let mut out = serde_json::Map::new();
            for (key, element) in fields {
                out.insert(
                    escape_reserved_key(&key.get().to_string()),
                    dval_project(element, depth + 1)?,
                );
            }
            Ok(Json::Object(out))
        }
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => Err(ShellError::Server),
    }
}

fn project(item: &QueryValue, depth: usize) -> Result<Json, ShellError> {
    if depth > MAX_PROJECTION_DEPTH {
        return Err(ShellError::ProjectionLimit);
    }
    match item {
        QueryValue::Null => Ok(Json::Null),
        QueryValue::Bool(flag) => Ok(Json::Bool(*flag)),
        QueryValue::Int(number) => Ok(Json::String(number.to_string())),
        QueryValue::F64(number) => {
            if number.is_nan() {
                Ok(tagged_nonfinite("nan"))
            } else if number.is_infinite() {
                Ok(tagged_nonfinite(if *number > 0.0 { "inf" } else { "-inf" }))
            } else {
                Ok(Json::Number(
                    serde_json::Number::from_f64(*number).ok_or(ShellError::ProjectionLimit)?,
                ))
            }
        }
        QueryValue::Dec(number) => Ok(Json::String(number.to_string())),
        QueryValue::Big(number) => Ok(Json::String(number.to_string())),
        QueryValue::Str(text) => Ok(Json::String(sanitize(text))),
        QueryValue::Bin(bytes) => Ok(Json::String(hex::encode(bytes))),
        QueryValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for element in items {
                out.push(project(element, depth + 1)?);
            }
            Ok(Json::Array(out))
        }
        QueryValue::Set(items) => {
            let mut out = Vec::with_capacity(items.len());
            for element in items {
                out.push(project(element, depth + 1)?);
            }
            Ok(Json::Array(out))
        }
        QueryValue::Map(fields) => {
            let mut out = serde_json::Map::new();
            for (key, element) in fields {
                // Keys are unique in the source map, sanitization is
                // injective, and a key that would collide with the reserved
                // non-finite tag is escaped injectively, so no JSON object
                // key collides.
                out.insert(escape_reserved_key(key), project(element, depth + 1)?);
            }
            Ok(Json::Object(out))
        }
    }
}

/// The tag emitted for non-finite floats is reserved: it must never be
/// forgeable by a peer map key. Any raw key that is the reserved key, or
/// that starts with the escape prefix (a literal backslash), is prefixed
/// with a backslash before sanitization. Because sanitization is injective
/// and doubles only a bounded class, the mapping stays injective: a peer
/// key can never produce the escaped reserved form without itself having
/// been the reserved key.
fn escape_reserved_key(key: &str) -> String {
    const RESERVED: &str = "$nonfinite";
    if key == RESERVED || key.starts_with('\\') {
        let mut escaped = String::with_capacity(key.len() + 1);
        escaped.push('\\');
        escaped.push_str(key);
        sanitize(&escaped)
    } else {
        sanitize(key)
    }
}

fn tagged_nonfinite(tag: &'static str) -> Json {
    let mut tagged = serde_json::Map::new();
    tagged.insert(String::from("$nonfinite"), Json::String(String::from(tag)));
    Json::Object(tagged)
}

/// Display-neutral escaping for authorized strings in both streams.
///
/// The backslash is escaped first, which makes the mapping injective: an
/// original literal `\uXXXX` sequence can never be confused with an escape
/// produced here. Escaped as `\uXXXX`: every C0 control, DEL and the C1
/// range (`char::is_control()` covers U+0000–001F and U+007F–009F); the
/// Unicode bidirectional controls U+061C, U+200E, U+200F, U+202A–202E and
/// U+2066–2069; the zero-width format characters U+200B–200D, U+2060–2064
/// and U+FEFF; the line/paragraph separators U+2028 and U+2029. No terminal
/// control, direction switch, or invisible line break survives into either
/// stream.
pub(in crate::shell) fn sanitize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if character == '\\' || character.is_control() || is_display_control(character) {
            out.push_str(&format!("\\u{:04X}", character as u32));
        } else {
            out.push(character);
        }
    }
    out
}

fn is_display_control(character: char) -> bool {
    matches!(
        character,
        '\u{061C}'
            | '\u{200B}'..='\u{200D}'
            | '\u{200E}' | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{2028}' | '\u{2029}'
            | '\u{FEFF}'
    )
}

#[cfg(test)]
#[path = "../tests/human_rows_tests.rs"]
mod human_rows_tests;
