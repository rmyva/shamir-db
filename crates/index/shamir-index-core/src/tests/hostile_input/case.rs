//! Shared hostile-case runner: panic isolation (`catch_unwind`), the
//! 30-second watchdog, allocation caps and case diagnostics.

use std::panic::{self, AssertUnwindSafe};
use std::time::{Duration, Instant};

use shamir_storage::error::DbError;

use crate::tests::hostile_input::counting_alloc::{tally_of, AllocStats};

/// Watchdog bound per case. EXPLICIT LIMITATION: a synchronous CPU
/// loop cannot be preempted by this watchdog — it is an elapsed-time
/// bound asserted after the case returns. A truly hung synchronous
/// decoder never reaches the assertion; the hung thread can only be
/// killed externally (CI process teardown) and the red result is then
/// a lost/timeout test, not this assertion. Asynchronous store-backed
/// cases (tokio current-thread runtime) complete inline and ARE fully
/// bounded by it.
pub const WATCHDOG: Duration = Duration::from_secs(30);

/// Diagnostic input hex is truncated to this many bytes.
pub const DIAG_HEX_MAX: usize = 128;

/// Outcome of one hostile case, before the caller's typed assertions.
#[derive(Debug)]
pub struct CaseOutcome {
    /// Panic message if the decoder panicked (payload stringified).
    pub panicked: Option<String>,
    /// Error text if the decoder returned `Err` (already `Display`ed;
    /// diagnostics only — assertions MUST use [`CaseOutcome::error_kind`]).
    pub error: Option<String>,
    /// Structural classification of the returned `DbError` variant.
    pub error_kind: Option<DbErrorKind>,
    /// Elapsed wall time of the decode call.
    pub elapsed: Duration,
    /// Allocation observation for the window.
    pub stats: AllocStats,
    /// Bounded input diagnostic attached to every formatted outcome.
    pub input_diagnostic: String,
}

impl CaseOutcome {
    pub fn diagnostic(&self, context: &str) -> String {
        format!("{context}; {}", self.input_diagnostic)
    }

    /// True iff the decode completed, returned `Ok` and stayed within
    /// the watchdog and allocation caps.
    pub fn accepted(&self) -> bool {
        self.panicked.is_none()
            && self.error.is_none()
            && self.elapsed < WATCHDOG
            && self.stats.within_caps()
    }

    /// True iff the decode completed with a typed `Err` (no panic)
    /// and stayed within the watchdog and allocation caps.
    pub fn refused(&self) -> bool {
        self.panicked.is_none()
            && self.error.is_some()
            && self.elapsed < WATCHDOG
            && self.stats.within_caps()
    }

    /// True iff the decode completed with a typed `Err` (no panic)
    /// whose `DbError` variant is one of `kinds`, staying within the
    /// watchdog and allocation caps.
    pub fn refused_as(&self, kinds: &[DbErrorKind]) -> bool {
        self.refused() && self.error_kind.is_some_and(|k| kinds.contains(&k))
    }
}

/// Structural classification of the `DbError` every hostile case
/// closure returns. Assertions match these variants; matching the
/// `Display` text ("Codec error:" / "Internal error:" prefixes) is
/// forbidden — the prefixes drift, the variants do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbErrorKind {
    /// `DbError::Codec(_)` — malformed payload bytes.
    Codec,
    /// `DbError::Internal(_)` — envelope/persistence-level refusal.
    Internal,
    /// Any other `DbError` variant (storage backend, I/O, ...).
    Other,
}

/// Classifies a `DbError` by its variant, never by its `Display` text.
pub fn db_error_kind(error: &DbError) -> DbErrorKind {
    match error {
        DbError::Codec(_) => DbErrorKind::Codec,
        DbError::Internal(_) => DbErrorKind::Internal,
        _ => DbErrorKind::Other,
    }
}

/// Formats at most the first [`DIAG_HEX_MAX`] bytes of `bytes` as hex.
pub fn hex_prefix(bytes: &[u8]) -> String {
    let shown = bytes.len().min(DIAG_HEX_MAX);
    let mut out = String::with_capacity(shown * 3 + 3);
    for byte in &bytes[..shown] {
        out.push_str(&format!("{byte:02x} "));
    }
    if bytes.len() > shown {
        out.push_str("... (");
        out.push_str(&bytes.len().to_string());
        out.push_str(" total)");
    }
    out
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_string())
}

/// Runs one hostile case and asserts the shared oracles: no panic, no
/// watchdog overrun, no unbounded allocation. The caller asserts the
/// typed accept/refuse outcome on the returned [`CaseOutcome`].
///
/// `name` identifies the case; `offset`/`byte` describe the mutation
/// (if any); `input` must be the actual mutated hostile input used for diagnostics.
pub fn assert_case<T>(
    name: &str,
    offset: Option<(usize, Option<u8>)>,
    input: &[u8],
    case: impl FnOnce() -> Result<T, DbError>,
) -> CaseOutcome {
    let started = Instant::now();
    let (result, stats) = tally_of(|| panic::catch_unwind(AssertUnwindSafe(case)));
    let elapsed = started.elapsed();
    let (panicked, error, error_kind) = match &result {
        Err(payload) => (Some(panic_message(payload.as_ref())), None, None),
        Ok(Ok(_)) => (None, None, None),
        Ok(Err(e)) => (None, Some(e.to_string()), Some(db_error_kind(e))),
    };
    let outcome = CaseOutcome {
        panicked,
        error,
        error_kind,
        elapsed,
        stats,
        input_diagnostic: format!(
            "input len {} hex[<=128]: {}",
            input.len(),
            hex_prefix(input)
        ),
    };
    let where_at = match offset {
        Some((off, byte)) => format!(
            "offset {off}{}",
            byte.map(|b| format!(" byte {b:#04x}")).unwrap_or_default()
        ),
        None => "unmutated".to_string(),
    };
    if let Some(panic_text) = &outcome.panicked {
        panic!(
            "hostile case '{name}' ({where_at}) PANICKED: {panic_text}; \
             input len {} hex[<=128]: {}",
            input.len(),
            hex_prefix(input)
        );
    }
    assert!(
        outcome.elapsed < WATCHDOG,
        "hostile case '{name}' ({where_at}) exceeded the 30s watchdog \
         (elapsed {:?}); this watchdog cannot preempt synchronous CPU loops; \
         timeout is observed only after the decoder returns",
        outcome.elapsed
    );
    assert!(
        outcome.stats.within_caps(),
        "hostile case '{name}' ({where_at}) exceeded allocation caps \
         (gross {} bytes, {} calls; caps 4 MiB / 8192); input len {} \
         hex[<=128]: {}",
        outcome.stats.gross_bytes,
        outcome.stats.calls,
        input.len(),
        hex_prefix(input)
    );
    outcome
}
