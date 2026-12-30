//! HMAC-chained audit log per spec IMPL §3.3 NORMATIVE.
//!
//! Append-only structured event log where each entry's HMAC links to the
//! previous one's HMAC. Tampering with ANY entry breaks the chain and is
//! detected on verification (typically at startup).
//!
//! ## Chain construction
//!
//! ```text
//! entry.hmac = HMAC-SHA256(audit_chain_key, canonical_bytes(entry_without_hmac))
//! ```
//!
//! `canonical_bytes` ends with the 32-byte `prev_hmac`, so the previous link
//! is authenticated as part of those bytes. Implementations MUST NOT prepend
//! a second copy of `prev_hmac`.
//!
//! First entry uses `prev_hmac = bytes(32) zeros`, `seq = 1`. Each
//! subsequent entry sets `prev_hmac = previous_entry.hmac` and
//! `seq = previous_entry.seq + 1`.
//!
//! ## canonical_bytes layout (per spec §3.3)
//!
//! ```text
//! u64_be(seq)
//! u64_be(ts_ns)
//! u16_be(byte_len(event)) || event_utf8
//! u8(byte_len(transport))  || transport_utf8
//! u8(byte_len(user))       || user_utf8        // empty if null
//! u8(byte_len(ip_subnet))  || ip_subnet_utf8
//! bytes(8) session_id_prefix                    // zeros if null
//! u8(byte_len(result))     || result_utf8
//! u32_be(byte_len(details_msgpack)) || details_canonical_msgpack
//! prev_hmac(32)
//! ```
//!
//! ## Truncation defence
//!
//! `last_audit_hmac` checkpoint persisted to `server_meta` periodically
//! (every 60s OR every 1000 events, whichever first). On startup the
//! verifier walks the log and asserts the final `hmac` matches
//! `last_audit_hmac`. A truncation attack (delete trailing entries)
//! produces a different final hmac → `audit_chain_verify_failed` event.

use crate::common::crypto::{constant_time_eq, hmac_sha256};
use crate::common::types::limits::MAX_FRAME_SIZE_DATA;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;

/// One audit log entry per spec §3.3.
#[derive(Debug, Clone)]
pub struct AuditEntry {
    /// Sequence number — starts at 1, monotonically increases per chain.
    pub seq: u64,
    /// Wall-clock timestamp (unix nanos).
    pub ts_ns: u64,
    /// Event name — see spec §3.2 for the enum (e.g. "auth_success",
    /// "auth_failed", "session_evicted", "rotateServerIdentity", etc.).
    pub event: String,
    /// Transport identifier (e.g. "tcp", "wss", "wss-browser").
    pub transport: String,
    /// Username (post-PRECIS) or empty string if not applicable.
    pub user: String,
    /// IP subnet of the connecting client (e.g. "192.0.2.0/24").
    pub ip_subnet: String,
    /// First 8 bytes of session_id (or zeros for non-session events).
    pub session_id_prefix: [u8; 8],
    /// Outcome: "ok", "failed", "rate_limited", "lockout", etc.
    pub result: String,
    /// Event-specific details — caller supplies canonical MessagePack bytes.
    pub details_canonical_msgpack: Vec<u8>,
    /// HMAC of the previous entry (32 zeros for the first entry).
    pub prev_hmac: [u8; 32],
    /// HMAC of this entry — populated by [`AuditChain::append`].
    pub hmac: [u8; 32],
}

/// Decimal digit count of a u64 column (bounded: at most 20).
fn decimal_len(value: u64) -> usize {
    value.checked_ilog10().map_or(1, |e| e as usize + 1)
}

/// Extra bytes added by the appender's field escaping (`\`, tab, LF
/// become two-byte sequences; every other character keeps its UTF-8
/// byte length).
fn escape_extra(field: &str) -> usize {
    field
        .bytes()
        .filter(|&b| b == b'\\' || b == b'\t' || b == b'\n')
        .count()
}

/// Byte length of the URL-safe **unpadded** base64 encoding of `n`
/// bytes: full 3-byte groups emit 4 chars, a 1-byte remainder emits 2
/// and a 2-byte remainder emits 3 (8 bytes → 11, 32 bytes → 43).
fn base64_len(n: usize) -> Option<usize> {
    (n / 3).checked_mul(4)?.checked_add(match n % 3 {
        0 => 0,
        1 => 2,
        _ => 3,
    })
}

impl AuditEntry {
    /// Exact byte length of the fixed-format log line the durable
    /// appender emits for this entry, including the terminating LF:
    /// `seq` and `ts_ns` as decimal, five escaped text fields, the
    /// 11-char base64 of the 8-byte session prefix, unpadded base64 of
    /// the details (variable), 43-char base64 per 32-byte HMAC, ten
    /// tabs and one LF. `None` on arithmetic overflow (treated as too
    /// large). `seq` must already be assigned: its decimal width is
    /// part of the line, so validating at a zero placeholder would
    /// under-count by up to 19 bytes.
    fn emitted_log_line_len(&self) -> Option<usize> {
        self.emitted_len_without_seq()?
            .checked_add(decimal_len(self.seq))
    }

    /// Line length without `seq`'s decimal width — an allocation-free
    /// preflight lower bound when combined with at least one seq digit.
    fn emitted_len_without_seq(&self) -> Option<usize> {
        let mut len = decimal_len(self.ts_ns);
        for field in [
            &self.event,
            &self.transport,
            &self.user,
            &self.ip_subnet,
            &self.result,
        ] {
            len = len
                .checked_add(field.len())?
                .checked_add(escape_extra(field))?;
        }
        len = len
            .checked_add(base64_len(self.session_id_prefix.len())?)?
            .checked_add(base64_len(self.details_canonical_msgpack.len())?)?
            .checked_add(base64_len(self.prev_hmac.len())?)?
            .checked_add(base64_len(self.hmac.len())?)?
            .checked_add(10)? // tabs between the eleven columns
            .checked_add(1)?; // terminating LF
        Some(len)
    }

    /// Shared exact-size admission: refuse any entry whose emitted log
    /// line would exceed [`MAX_RECORD_BYTES`] (the recovery reader's
    /// ceiling), so nothing the writer accepts can be rejected at boot.
    /// Typed input refusal, evaluated before any state change; call it
    /// only after `seq` has been assigned.
    pub fn validate_log_record_size(&self) -> Result<(), AuditError> {
        match self.emitted_log_line_len() {
            Some(len) if len <= MAX_RECORD_BYTES => Ok(()),
            _ => Err(AuditError::RecordTooLarge),
        }
    }
}

/// Build the canonical byte-string of an entry (excluding `hmac`).
///
/// Per spec §3.3 — deterministic concatenation that any conforming
/// implementation (Rust, JS, Python) must reproduce byte-identically.
/// Returns an error when a field length cannot be represented by its prefix.
pub fn canonical_bytes(entry: &AuditEntry) -> Result<Vec<u8>, AuditError> {
    let user_bytes = entry.user.as_bytes();
    let event_bytes = entry.event.as_bytes();
    let transport_bytes = entry.transport.as_bytes();
    let ip_bytes = entry.ip_subnet.as_bytes();
    let result_bytes = entry.result.as_bytes();
    let details = &entry.details_canonical_msgpack;

    let event_len = u16::try_from(event_bytes.len())
        .map_err(|_| AuditError::FieldTooLong { field: "event" })?;
    let transport_len = u8::try_from(transport_bytes.len())
        .map_err(|_| AuditError::FieldTooLong { field: "transport" })?;
    let user_len =
        u8::try_from(user_bytes.len()).map_err(|_| AuditError::FieldTooLong { field: "user" })?;
    let ip_len = u8::try_from(ip_bytes.len())
        .map_err(|_| AuditError::FieldTooLong { field: "ip_subnet" })?;
    let result_len = u8::try_from(result_bytes.len())
        .map_err(|_| AuditError::FieldTooLong { field: "result" })?;
    let details_len =
        u32::try_from(details.len()).map_err(|_| AuditError::FieldTooLong { field: "details" })?;

    let cap = 8                                   // seq
        + 8                                       // ts_ns
        + 2 + event_bytes.len()
        + 1 + transport_bytes.len()
        + 1 + user_bytes.len()
        + 1 + ip_bytes.len()
        + 8                                       // session_id_prefix
        + 1 + result_bytes.len()
        + 4 + details.len()
        + 32; // prev_hmac

    let mut out = Vec::with_capacity(cap);
    out.extend_from_slice(&entry.seq.to_be_bytes());
    out.extend_from_slice(&entry.ts_ns.to_be_bytes());
    out.extend_from_slice(&event_len.to_be_bytes());
    out.extend_from_slice(event_bytes);
    out.push(transport_len);
    out.extend_from_slice(transport_bytes);
    out.push(user_len);
    out.extend_from_slice(user_bytes);
    out.push(ip_len);
    out.extend_from_slice(ip_bytes);
    out.extend_from_slice(&entry.session_id_prefix);
    out.push(result_len);
    out.extend_from_slice(result_bytes);
    out.extend_from_slice(&details_len.to_be_bytes());
    out.extend_from_slice(details);
    out.extend_from_slice(&entry.prev_hmac);
    debug_assert_eq!(out.len(), cap);
    Ok(out)
}

/// Compute the HMAC for an entry given the chain key.
pub fn compute_entry_hmac(
    audit_chain_key: &[u8; 32],
    entry: &AuditEntry,
) -> Result<[u8; 32], AuditError> {
    Ok(hmac_sha256(audit_chain_key, &canonical_bytes(entry)?))
}

/// HMAC chain state — append-only writer + tamper-detection verifier.
///
/// Synchronous sequencing mutex protects sequence, predecessor and state
/// publication. The shared durable gate additionally serializes append writes
/// and checkpoints; gate-before-inner is the lock order. The durable writer
/// holds that gate across input conversion, canonical allocation, retained
/// cloning and persistence. Lock contention serializes each synchronous event;
/// no await or fairness guarantee is involved.
pub struct AuditChain {
    audit_chain_key: [u8; 32],
    /// Synchronous durable gate serializes appends and checkpoints across every
    /// writer sharing this chain. It is distinct from `inner`; lock order is
    /// durable gate then inner, and no await occurs while either is held.
    durable_gate: Mutex<()>,
    persistence_failed: std::sync::atomic::AtomicBool,
    /// Sequencing state (seq/prev_hmac/retained window). Contention model
    /// (RV-CONNECT-34144ECE): every audit append takes this lock briefly —
    /// HMAC of a single canonical entry — while the durable gate above
    /// serializes the expensive persistence phase; lock order is durable
    /// gate then inner, and inner is never held across I/O.
    inner: Mutex<ChainInner>,
}

/// Bound on entries retained in-memory by `snapshot()`. The HMAC chain,
/// `seq`/`prev_hmac` state, `checkpoint()` and the durable `AuditAppender`
/// are all independent of this Vec — durable storage keeps full history
/// for `verify_chain`/`verify_against_checkpoint`, so only the in-memory
/// debug/test window is capped.
pub const RETAINED_ENTRIES: usize = 4096;

/// Maximum accepted byte length of one emitted audit log line,
/// including its terminating LF — the same ceiling the recovery reader
/// enforces (base64-encoded `MAX_FRAME_SIZE_DATA` post-auth frame plus
/// maximum escaped text lengths, two decimal u64 columns, the fixed
/// base64 columns (11 for the 8-byte session prefix, 43 per 32-byte
/// HMAC), ten tabs and LF/optional CR). The writer refuses any record
/// above this so no record it persists can be refused at boot.
pub const MAX_RECORD_BYTES: usize = MAX_FRAME_SIZE_DATA.div_ceil(3) * 4
    + 2 * (u16::MAX as usize + 4 * u8::MAX as usize)
    + 2 * 20
    + 11
    + 2 * 43
    + 10
    + 2;

struct ChainInner {
    next_seq: u64,
    prev_hmac: [u8; 32],
    /// Most recent entries, bounded at [`RETAINED_ENTRIES`] (tests +
    /// simple deployments). Full history lives in durable storage; this
    /// Vec must never be treated as the complete audit log.
    entries: VecDeque<AuditEntry>,
}

impl core::fmt::Debug for AuditChain {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let g = self.inner.lock();
        f.debug_struct("AuditChain")
            .field("audit_chain_key", &"<REDACTED:32>")
            .field("next_seq", &g.next_seq)
            .field("prev_hmac", &"<REDACTED:32>")
            .field("entries_in_memory", &g.entries.len())
            .finish()
    }
}

impl AuditChain {
    /// Fresh chain — `prev_hmac = zeros`, `seq` starts at 1.
    pub fn new(audit_chain_key: [u8; 32]) -> Self {
        Self {
            audit_chain_key,
            durable_gate: Mutex::new(()),
            persistence_failed: std::sync::atomic::AtomicBool::new(false),
            inner: Mutex::new(ChainInner {
                next_seq: 1,
                prev_hmac: [0u8; 32],
                entries: VecDeque::new(),
            }),
        }
    }

    /// Construct from a checkpoint (e.g. after restart): the next entry
    /// will have `seq = next_seq` and chain from `prev_hmac`.
    pub fn from_checkpoint(audit_chain_key: [u8; 32], next_seq: u64, prev_hmac: [u8; 32]) -> Self {
        Self {
            audit_chain_key,
            durable_gate: Mutex::new(()),
            persistence_failed: std::sync::atomic::AtomicBool::new(false),
            inner: Mutex::new(ChainInner {
                next_seq,
                prev_hmac,
                entries: VecDeque::new(),
            }),
        }
    }

    /// Append an event. Caller supplies the entry fields; this method
    /// fills in `seq`, `prev_hmac`, computes `hmac`, and updates state.
    /// Returns the persisted [`AuditEntry`] or an error for oversized fields.
    #[allow(clippy::too_many_arguments)] // audit fields are per-spec, not groupable
    pub fn append(
        &self,
        event: impl Into<String>,
        transport: impl Into<String>,
        user: impl Into<String>,
        ip_subnet: impl Into<String>,
        session_id_prefix: [u8; 8],
        result: impl Into<String>,
        details_canonical_msgpack: Vec<u8>,
        ts_ns: u64,
    ) -> Result<AuditEntry, AuditError> {
        let event = event.into();
        let transport = transport.into();
        let user = user.into();
        let ip_subnet = ip_subnet.into();
        let result = result.into();
        let mut entry = AuditEntry {
            seq: 0,
            ts_ns,
            event,
            transport,
            user,
            ip_subnet,
            session_id_prefix,
            result,
            details_canonical_msgpack,
            prev_hmac: [0u8; 32],
            hmac: [0u8; 32],
        };
        // Allocation-free preflight BEFORE any clone or canonical
        // allocation of the unbounded details: with at least one seq
        // digit this is a lower bound on the emitted line, so a refusal
        // here is final. The exact check runs under `inner` once `seq`
        // is assigned, still before any state change or publication.
        let len_without_seq = entry
            .emitted_len_without_seq()
            .ok_or(AuditError::RecordTooLarge)?;
        if len_without_seq
            .checked_add(1)
            .ok_or(AuditError::RecordTooLarge)?
            > MAX_RECORD_BYTES
        {
            return Err(AuditError::RecordTooLarge);
        }
        let mut retained = entry.clone();
        let mut canonical = canonical_bytes(&entry)?;
        let mut g = self.inner.lock();
        entry.seq = g.next_seq;
        entry.prev_hmac = g.prev_hmac;
        // Exact seq-width admission before any state mutation.
        if len_without_seq
            .checked_add(decimal_len(entry.seq))
            .ok_or(AuditError::RecordTooLarge)?
            > MAX_RECORD_BYTES
        {
            return Err(AuditError::RecordTooLarge);
        }
        // The durable format requires a checkpoint successor below u64::MAX.
        if g.next_seq >= u64::MAX - 1 {
            return Err(AuditError::SequenceExhausted { next: g.next_seq });
        }
        canonical[..8].copy_from_slice(&entry.seq.to_be_bytes());
        let prev_at = canonical.len() - 32;
        canonical[prev_at..].copy_from_slice(&entry.prev_hmac);
        entry.hmac = hmac_sha256(&self.audit_chain_key, &canonical);
        retained.seq = entry.seq;
        retained.prev_hmac = entry.prev_hmac;
        retained.hmac = entry.hmac;
        g.prev_hmac = entry.hmac;
        g.next_seq += 1; // guarded above: at most `MAX - 2` here
        if g.entries.len() >= RETAINED_ENTRIES {
            g.entries.pop_front();
        }
        g.entries.push_back(retained);
        drop(g);
        Ok(entry)
    }

    /// Checkpoint shared state through the same durable appender/gate.
    pub fn checkpoint_with_appender(&self, appender: &dyn AuditAppender) -> Result<(), AuditError> {
        let _gate = self.durable_gate.lock();
        if self
            .persistence_failed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(AuditError::Persistence(
                "audit chain persistence failure latched".into(),
            ));
        }
        let (next_seq, prev_hmac) = self.checkpoint();
        if let Err(error) = appender.checkpoint(next_seq, &prev_hmac) {
            self.persistence_failed
                .store(true, std::sync::atomic::Ordering::Release);
            return Err(AuditError::Persistence(error.to_string()));
        }
        Ok(())
    }

    /// Snapshot the current chain checkpoint: `(next_seq, prev_hmac)`.
    /// Persist this to `server_meta.last_audit_hmac` periodically per
    /// spec §3.3 truncation defence.
    pub fn checkpoint(&self) -> (u64, [u8; 32]) {
        let g = self.inner.lock();
        (g.next_seq, g.prev_hmac)
    }

    /// Snapshot the retained in-memory window (test helper) — at most
    /// [`RETAINED_ENTRIES`] most recent entries, not the full log.
    pub fn snapshot(&self) -> Vec<AuditEntry> {
        self.inner.lock().entries.iter().cloned().collect()
    }

    /// Verify a sequence of entries against this chain key. Returns
    /// `Ok(())` if every entry's hmac matches its canonical bytes AND
    /// the chain links are intact.
    ///
    /// Use after loading entries from durable storage at startup.
    pub fn verify_chain(
        audit_chain_key: &[u8; 32],
        entries: &[AuditEntry],
    ) -> Result<(), AuditError> {
        let mut expected_seq = 1u64;
        let mut expected_prev = [0u8; 32];
        for (idx, e) in entries.iter().enumerate() {
            if e.seq != expected_seq {
                return Err(AuditError::SequenceGap {
                    at: idx,
                    expected: expected_seq,
                    found: e.seq,
                });
            }
            if !constant_time_eq(&e.prev_hmac, &expected_prev) {
                return Err(AuditError::ChainBroken { at: idx });
            }
            let computed = compute_entry_hmac(audit_chain_key, e)?;
            if !constant_time_eq(&e.hmac, &computed) {
                return Err(AuditError::HmacMismatch { at: idx });
            }
            expected_prev = e.hmac;
            expected_seq = expected_seq.saturating_add(1);
        }
        Ok(())
    }

    /// Truncation-defence verifier: first verify the complete chain, then
    /// authenticate the checkpoint at its recorded position. `checkpoint_seq`
    /// is the next sequence number, so its authenticated digest is the
    /// preceding entry's HMAC, not necessarily the current tail's HMAC.
    pub fn verify_against_checkpoint(
        entries: &[AuditEntry],
        checkpoint_seq: u64,
        checkpoint_hmac: &[u8; 32],
    ) -> Result<(), AuditError> {
        if entries.is_empty() {
            if checkpoint_seq == 1 && constant_time_eq(checkpoint_hmac, &[0u8; 32]) {
                return Ok(());
            }
            return Err(AuditError::TruncationDetected {
                checkpoint_seq,
                final_seq: 0,
            });
        }
        let last_seq = entries.last().map_or(0, |entry| entry.seq);
        if checkpoint_seq == 0 {
            return Err(AuditError::TruncationDetected {
                checkpoint_seq,
                final_seq: last_seq,
            });
        }
        let checkpoint_hmac_at_position = if checkpoint_seq == 1 {
            Some([0u8; 32])
        } else {
            let index = usize::try_from(checkpoint_seq - 2).ok();
            index.and_then(|i| entries.get(i)).map(|entry| entry.hmac)
        };
        if !checkpoint_hmac_at_position
            .as_ref()
            .is_some_and(|expected| constant_time_eq(expected, checkpoint_hmac))
        {
            return Err(AuditError::TruncationDetected {
                checkpoint_seq,
                final_seq: last_seq,
            });
        }
        Ok(())
    }
}

/// Errors raised by [`AuditChain::verify_chain`] /
/// [`AuditChain::verify_against_checkpoint`].
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuditError {
    /// Entry's `seq` doesn't match the expected position.
    #[error("sequence gap at {at}: expected {expected}, found {found}")]
    SequenceGap {
        /// Index of the entry in the verified slice.
        at: usize,
        /// Expected `seq` value.
        expected: u64,
        /// Actual `seq` value found.
        found: u64,
    },
    /// Entry's `prev_hmac` doesn't match the previous entry's `hmac`.
    #[error("audit chain broken at {at}")]
    ChainBroken {
        /// Index where the chain link was found broken.
        at: usize,
    },
    /// Persistence failure (message preserved without requiring `Error: Clone`).
    #[error("audit persistence: {0}")]
    Persistence(String),
    /// A field exceeds the maximum length representable by its canonical prefix.
    #[error("audit field too long: {field}")]
    FieldTooLong {
        /// Name of the field whose encoded length exceeded its prefix.
        field: &'static str,
    },
    /// A log record's emitted line exceeds [`MAX_RECORD_BYTES`] — the
    /// same ceiling the recovery reader enforces. The writer refuses
    /// such input before publication; this is a typed input refusal,
    /// not a persistence failure (no fail-closed latch).
    #[error(
        "audit record exceeds the {}-byte log record ceiling",
        MAX_RECORD_BYTES
    )]
    RecordTooLarge,
    /// Sequence space is exhausted: the next record would produce a
    /// checkpoint successor that recovery cannot resume (`u64::MAX` or
    /// overflow). Refused before publication without latching persistence.
    #[error("audit sequence space exhausted: refusing to consume sequence {next}")]
    SequenceExhausted {
        /// The sequence the append would have consumed.
        next: u64,
    },
    /// The writer latched an append refusal: an event was requested and
    /// never written, so a checkpoint must not certify the log as complete.
    /// The latch trips on ANY inner-chain refusal — sequence exhaustion and
    /// typed-input refusals (e.g. `FieldTooLong`, `RecordTooLarge`) alike.
    /// The variant name is kept for its existing callers, which all match
    /// the variant rather than its text; it therefore means "an audit event
    /// was requested and not written", not specifically exhaustion. Raised
    /// by [`AuditChainWriter::checkpoint_now`].
    #[error(
        "an audit event was requested and was not written; the audit \
         checkpoint cannot certify the log"
    )]
    SequenceExhaustedUnaudited,
    /// Entry's `hmac` doesn't match its canonical bytes.
    #[error("audit HMAC mismatch at {at}")]
    HmacMismatch {
        /// Index where the hmac mismatch was found.
        at: usize,
    },
    /// Persisted checkpoint is past the loaded entries — trailing entries
    /// were truncated.
    #[error("audit truncation: checkpoint {checkpoint_seq}, final sequence {final_seq}")]
    TruncationDetected {
        /// Persisted `next_seq` from the checkpoint.
        checkpoint_seq: u64,
        /// `seq` of the last loaded entry.
        final_seq: u64,
    },
}

/// Pluggable backend for streaming audit entries to durable storage.
///
/// Production deployments wrap an `AuditChain` + a `AuditAppender` so
/// each `append` also persists the entry's canonical bytes + hmac to
/// sqlite / etc.
pub trait AuditAppender: Send + Sync {
    /// Persist one entry. The implementation is free to batch BUT must
    /// fsync at least every 5 seconds (per spec §3.3 + IMPL §1.3).
    fn append_entry(&self, entry: &AuditEntry) -> Result<(), std::io::Error>;

    /// Make every entry appended so far durable. An implementation that
    /// batches must override this; it may block the calling thread.
    fn flush(&self) -> Result<(), std::io::Error> {
        Ok(())
    }

    /// Persist the (next_seq, hmac) checkpoint for truncation defence.
    /// Should be called at least every 60s OR every 1000 events.
    fn checkpoint(&self, next_seq: u64, prev_hmac: &[u8; 32]) -> Result<(), std::io::Error>;
}

/// Wrap an `AuditChain` so each `append` ALSO calls the appender.
///
/// The chain is held behind an `Arc` so the writer and the scheduler
/// (which periodically calls `checkpoint_now`) share a single mutable
/// chain state. Without this share both sides would otherwise operate
/// on independent `AuditChain` instances — producing a split-brain
/// where audit events advance one chain while the truncation-defence
/// checkpoint persists the *other* chain's (empty) state. See
/// `audit_writer_and_checkpoint_share_chain_state` for the invariant.
pub struct AuditChainWriter {
    chain: Arc<AuditChain>,
    appender: Arc<dyn AuditAppender>,
    /// Latched by [`Self::append`] when the inner chain refuses an event for
    /// ANY reason — [`AuditError::SequenceExhausted`] or a typed-input refusal
    /// such as [`AuditError::RecordTooLarge`] / [`AuditError::FieldTooLong`]:
    /// that event was never written. Latching only the exhaustion case left
    /// every other refusal certifiable, which let a caller that ignores the
    /// append error (the token service warns and continues) deliver a secret
    /// whose audit event does not exist.
    ///
    /// LIMIT — this is NOT a gate on every checkpoint write. The flag is read
    /// only by [`Self::checkpoint_now`]; the writer's own periodic checkpoint
    /// after an append (`Self::append`, every 1000 entries) and the appender's
    /// rotation/close hooks still persist checkpoints after a refusal. Those
    /// checkpoints stay sequence-consistent because a refusal consumes no
    /// sequence, predecessor HMAC or retained-window entry — what remains
    /// uncertifiable is the audit trail as a whole, not the counter.
    /// Monotonic — never cleared — and atomic only, so it adds no lock and no
    /// ordering constraint.
    append_failed: std::sync::atomic::AtomicBool,
    /// Events [`Self::append`] refused or failed to persist since the start.
    lost_events: std::sync::atomic::AtomicU64,
}

impl AuditChainWriter {
    /// Construct from an owned chain. Backwards-compatible convenience:
    /// wraps the supplied chain in an `Arc` internally. Callers that need
    /// to share the chain with the scheduler (the production path) MUST
    /// use [`Self::new_with_shared`] instead.
    pub fn new(chain: AuditChain, appender: Arc<dyn AuditAppender>) -> Self {
        Self {
            chain: Arc::new(chain),
            appender,
            append_failed: std::sync::atomic::AtomicBool::new(false),
            lost_events: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Construct from a *shared* chain. The same `Arc<AuditChain>` MUST
    /// also be handed to the scheduler so `checkpoint_now` observes the
    /// state mutated by `append`.
    pub fn new_with_shared(chain: Arc<AuditChain>, appender: Arc<dyn AuditAppender>) -> Self {
        Self {
            chain,
            appender,
            append_failed: std::sync::atomic::AtomicBool::new(false),
            lost_events: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Snapshot of the shared chain handle — useful when the writer
    /// was built with [`Self::new`] but the caller now needs the same
    /// chain reference for an external checkpoint task. Returns a clone
    /// of the internal `Arc`.
    pub fn chain(&self) -> Arc<AuditChain> {
        Arc::clone(&self.chain)
    }

    /// Events this writer refused or failed to persist since it was created.
    /// Work continues without them, so an operator has to be told.
    pub fn lost_events(&self) -> u64 {
        self.lost_events.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Append + appender.append + appender.checkpoint (every 1000 entries).
    ///
    /// A refusal leaves the chain state untouched but latches
    /// [`Self::checkpoint_now`]: that event was never written, so the writer
    /// never certifies the log again. An append failure from the appender
    /// latches `persistence_failed` instead, which fails both `append` and
    /// `checkpoint_now`.
    #[allow(clippy::too_many_arguments)]
    pub fn append(
        &self,
        event: impl Into<String>,
        transport: impl Into<String>,
        user: impl Into<String>,
        ip_subnet: impl Into<String>,
        session_id_prefix: [u8; 8],
        result: impl Into<String>,
        details_canonical_msgpack: Vec<u8>,
        ts_ns: u64,
    ) -> Result<AuditEntry, AuditError> {
        let appended = self.append_or_latch(
            event.into(),
            transport.into(),
            user.into(),
            ip_subnet.into(),
            session_id_prefix,
            result.into(),
            details_canonical_msgpack,
            ts_ns,
        );
        if appended.is_err() {
            self.lost_events
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        appended
    }

    #[allow(clippy::too_many_arguments)] // the fields of one audit record
    fn append_or_latch(
        &self,
        event: String,
        transport: String,
        user: String,
        ip_subnet: String,
        session_id_prefix: [u8; 8],
        result: String,
        details_canonical_msgpack: Vec<u8>,
        ts_ns: u64,
    ) -> Result<AuditEntry, AuditError> {
        let _gate = self.chain.durable_gate.lock();
        if self
            .chain
            .persistence_failed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(AuditError::Persistence(
                "audit writer is fail-closed".into(),
            ));
        }
        let entry = match self.chain.append(
            event,
            transport,
            user,
            ip_subnet,
            session_id_prefix,
            result,
            details_canonical_msgpack,
            ts_ns,
        ) {
            Ok(entry) => entry,
            // ANY refusal means THIS event was never written. Latch it — not
            // only sequence exhaustion — so a later checkpoint cannot certify
            // a log that lost an event; the refusal itself is unchanged and
            // stays before publication, and no state (sequence, predecessor
            // HMAC, retained window) was consumed by it.
            Err(other) => {
                self.append_failed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                return Err(other);
            }
        };
        self.appender.append_entry(&entry).map_err(|error| {
            self.chain
                .persistence_failed
                .store(true, std::sync::atomic::Ordering::Release);
            AuditError::Persistence(error.to_string())
        })?;
        // Checkpoint every 1000 entries (truncation defence).
        if entry.seq.is_multiple_of(1000) {
            let (next_seq, prev_hmac) = self.chain.checkpoint();
            self.appender
                .checkpoint(next_seq, &prev_hmac)
                .map_err(|error| {
                    self.chain
                        .persistence_failed
                        .store(true, std::sync::atomic::Ordering::Release);
                    AuditError::Persistence(error.to_string())
                })?;
        }
        Ok(entry)
    }

    /// Make the events appended so far durable, for a caller that must not go
    /// on before its event is on the disk: [`Self::append`] leaves that to the
    /// appender, which may write in batches. Blocks the calling thread. Other
    /// appends go on meanwhile, except that every 1000th writes a checkpoint: it
    /// waits for this flush, and the appends after it wait for that one.
    ///
    /// A failure counts as one lost event and latches the writer like a failed
    /// append.
    pub fn flush(&self) -> Result<(), AuditError> {
        self.appender.flush().map_err(|error| {
            self.chain
                .persistence_failed
                .store(true, std::sync::atomic::Ordering::Release);
            self.lost_events
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            AuditError::Persistence(error.to_string())
        })
    }

    /// Force checkpoint NOW (caller schedules this every 60s for
    /// tighter truncation-detection bounds).
    ///
    /// Refuses with [`AuditError::SequenceExhaustedUnaudited`] once
    /// [`Self::append`] has latched ANY append failure (sequence exhaustion
    /// and every typed-input refusal alike): the log is missing an event, so
    /// reporting a successful checkpoint would let the caller treat the audit
    /// trail as complete. The variant keeps its name for its existing callers;
    /// its `Display` text was reworded to "an audit event was requested and
    /// was not written" and is not asserted anywhere — only that reworded
    /// wording's absence of the old "sequence space is exhausted" phrase is
    /// pinned, by `audit_recovery_gate_tests`.
    pub fn checkpoint_now(&self) -> Result<(), AuditError> {
        if self.append_failed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(AuditError::SequenceExhaustedUnaudited);
        }
        let _gate = self.chain.durable_gate.lock();
        if self
            .chain
            .persistence_failed
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(AuditError::Persistence(
                "audit writer is fail-closed".into(),
            ));
        }
        let (next_seq, prev_hmac) = self.chain.checkpoint();
        self.appender
            .checkpoint(next_seq, &prev_hmac)
            .map_err(|error| {
                self.chain
                    .persistence_failed
                    .store(true, std::sync::atomic::Ordering::Release);
                AuditError::Persistence(error.to_string())
            })?;
        Ok(())
    }
}

// Tests live in crate::server::tests::infra_tests::audit_chain_tests.
