//! Private std-only test helpers for the `token_ws` hostile-input tests,
//! defined locally so they do not depend on any sibling test module's
//! visibility (`scram/resume::tests` is a plain private `#[cfg(test)]`
//! module). Includes the xorshift corpus PRNG, hex panic context, the
//! mandated replacement/prefix/random corpora, the MessagePack
//! declared-length inflater and the per-case worker-thread watchdog.
//!
//! Every seed byte comes from the numeric-only producers (`wire_encode` for
//! DB bodies and `RequestEnvelope::to_msgpack` for the outer positional tuple).

/// Per-case watchdog budget (all corpora are bounded small vectors).
pub(crate) const CASE_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);
/// Mandated single-byte replacement set.
pub(crate) const REPLACE_BYTES: [u8; 4] = [0x00, 0xFF, 0x7F, 0x80];
/// Panic-context hex dumps are capped at this many bytes.
pub(crate) const HEX_DUMP_LIMIT: usize = 128;

/// Fixed-seed xorshift64* PRNG (deterministic; std only).
pub(crate) struct XorShift(u64);

impl XorShift {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub(crate) fn next_byte(&mut self) -> u8 {
        // Bits 24..32 of the generator output (the byte the fixture
        // PRNG has always selected), taken without a narrowing cast.
        self.next_u64().to_le_bytes()[3]
    }
}

/// Hex dump of at most [`HEX_DUMP_LIMIT`] bytes for panic context.
pub(crate) fn hex_head(frame: &[u8]) -> String {
    let take = frame.len().min(HEX_DUMP_LIMIT);
    let mut out = String::with_capacity(take * 2);
    for b in &frame[..take] {
        out.push_str(&format!("{b:02X}"));
    }
    if frame.len() > take {
        out.push_str("...");
    }
    out
}

/// Run `f` on a dedicated 32 MiB worker thread under [`CASE_BUDGET`].
/// On expiry the worker is intentionally leaked and the case fails with
/// its name. A thread watchdog cannot preempt a CPU-only loop that never
/// awaits; it only detects a missing completion signal.
pub(crate) fn with_watchdog<R, F>(case: String, f: F) -> R
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::Builder::new()
        .name("token-hostile-case".to_owned())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let r = f();
            let _ = tx.send(());
            r
        })
        .expect("spawn token hostile-input worker");
    match rx.recv_timeout(CASE_BUDGET) {
        Ok(()) => match handle.join() {
            Ok(r) => r,
            Err(payload) => std::panic::resume_unwind(payload),
        },
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("watchdog: case {case} exceeded 2s; worker intentionally leaked");
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => match handle.join() {
            Ok(r) => r,
            Err(payload) => std::panic::resume_unwind(payload),
        },
    }
}

/// Read-only audit appender recording event names for state assertions.
#[derive(Default)]
pub(crate) struct RecordingAppender {
    events: std::sync::Mutex<Vec<String>>,
}

impl shamir_connect::server::audit_chain::AuditAppender for RecordingAppender {
    fn append_entry(
        &self,
        entry: &shamir_connect::server::audit_chain::AuditEntry,
    ) -> std::result::Result<(), std::io::Error> {
        self.events.lock().unwrap().push(entry.event.clone());
        Ok(())
    }

    fn checkpoint(
        &self,
        _next_seq: u64,
        _prev_hmac: &[u8; 32],
    ) -> std::result::Result<(), std::io::Error> {
        Ok(())
    }
}

/// Every single-byte replacement from [`REPLACE_BYTES`] that changes the
/// byte, as `(offset, byte, frame)` triples.
pub(crate) fn replacement_triples(seed: &[u8]) -> Vec<(usize, u8, Vec<u8>)> {
    let mut out = Vec::new();
    for pos in 0..seed.len() {
        for &b in REPLACE_BYTES.iter() {
            if seed[pos] == b {
                continue;
            }
            let mut frame = seed.to_vec();
            frame[pos] = b;
            out.push((pos, b, frame));
        }
    }
    out
}

/// Every proper prefix of `seed`, empty prefix included.
pub(crate) fn proper_prefixes(seed: &[u8]) -> Vec<Vec<u8>> {
    (0..seed.len()).map(|cut| seed[..cut].to_vec()).collect()
}

/// `n` pseudo-random full byte strings of `len` bytes from a fixed seed.
pub(crate) fn random_frames(len: usize, n: usize, rng_seed: u64) -> Vec<Vec<u8>> {
    let mut rng = XorShift::new(rng_seed);
    (0..n)
        .map(|_| (0..len).map(|_| rng.next_byte()).collect::<Vec<u8>>())
        .collect()
}

/// Nesting bomb: one fixarray marker repeated `depth` times plus a leaf.
pub(crate) fn nesting_bomb(depth: usize) -> Vec<u8> {
    std::iter::repeat_n(0x91u8, depth).chain([0x01u8]).collect()
}

/// MessagePack walk primitives used by the declared-length inflater.
mod mp {
    pub(crate) fn read_u8(buf: &[u8], pos: usize) -> Option<(u8, usize)> {
        buf.get(pos).map(|&b| (b, pos + 1))
    }

    pub(crate) fn read_width(buf: &[u8], pos: usize, width: usize) -> Option<usize> {
        if pos + width > buf.len() {
            return None;
        }
        let mut v: usize = 0;
        for i in 0..width {
            v = (v << 8) | usize::from(buf[pos + i]);
        }
        Some(v)
    }

    /// Byte length of the value starting at `pos`; `None` on any format
    /// this fixture does not need to walk past (seeds contain only maps,
    /// strings, bin fields and small ints).
    pub(crate) fn value_len(buf: &[u8], pos: usize) -> Option<usize> {
        let (marker, after) = read_u8(buf, pos)?;
        match marker {
            0x00..=0x7F | 0xE0..=0xFF | 0xC0..=0xC3 => Some(after - pos),
            0xCC => Some(1 + read_width(buf, after, 1)?),
            0xCD => Some(1 + read_width(buf, after, 2)?),
            0xCE => Some(1 + read_width(buf, after, 4)?),
            0xCF => Some(1 + read_width(buf, after, 8)?),
            0xD0..=0xD3 => Some(1 + (1 << (usize::from(marker) - 0xD0))),
            0xA0..=0xBF => Some(1 + usize::from(marker & 0x1F)),
            0xC4 => Some(1 + 1 + read_width(buf, after, 1)?),
            0xC5 => Some(1 + 2 + read_width(buf, after, 2)?),
            0xC6 => Some(1 + 4 + read_width(buf, after, 4)?),
            0xD9 => Some(1 + 1 + read_width(buf, after, 1)?),
            0xDA => Some(1 + 2 + read_width(buf, after, 2)?),
            0xDB => Some(1 + 4 + read_width(buf, after, 4)?),
            0x80..=0x8F => {
                let n = usize::from(marker & 0x0F);
                let mut p = after;
                for _ in 0..n {
                    let k = value_len(buf, p)?;
                    p += k;
                    let v = value_len(buf, p)?;
                    p += v;
                }
                Some(p - pos)
            }
            0xDE => {
                let n = read_width(buf, after, 2)?;
                map_len(buf, after + 2, n, pos)
            }
            _ => None,
        }
    }

    fn map_len(buf: &[u8], mut p: usize, n: usize, pos: usize) -> Option<usize> {
        for _ in 0..n {
            let k = value_len(buf, p)?;
            p += k;
            let v = value_len(buf, p)?;
            p += v;
        }
        Some(p - pos)
    }
}

/// Locate the REAL MessagePack bin header of a positional request-envelope field.
/// Returns `(field_start, payload_start)` for `sid` or `req`; the header
/// includes the marker and encoded declared-length bytes.
pub(crate) fn locate_bin_field(frame: &[u8], key: &str) -> Option<(usize, usize)> {
    let (marker, pos) = mp::read_u8(frame, 0)?;
    if marker != 0x94 {
        return None;
    }
    let target = match key {
        "sid" => 1,
        "req" => 3,
        _ => return None,
    };
    let mut current = pos;
    for index in 0..4 {
        let value_marker = *frame.get(current)?;
        let total = mp::value_len(frame, current)?;
        if index == target {
            let width = match value_marker {
                0xC4 => 1,
                0xC5 => 2,
                0xC6 => 4,
                _ => return None,
            };
            if current.checked_add(1 + width)? > frame.len() {
                return None;
            }
            return Some((current, current + 1 + width));
        }
        current = current.checked_add(total)?;
    }
    None
}

/// Rewrite the REAL MessagePack bin header of a request-envelope field
/// so it declares `new_len` bytes, keeping the original payload bytes
/// (which are then shorter than declared, or longer). The header is
/// located by [`locate_bin_field`], never by arithmetic. A declared
/// length equal to the original one preserves the original marker width,
/// so the rewrite is byte-identical; a different length is re-encoded at
/// its minimal marker-compatible width (`0xC4`+u8, `0xC5`+u16be,
/// `0xC6`+u32be — the exact widths rmp's `write_bin_len` produces).
/// `None` when the frame does not parse, the field is not a bin value,
/// or `new_len` does not fit any bin header.
pub(crate) fn inflate_bin_declared_len(frame: &[u8], key: &str, new_len: u64) -> Option<Vec<u8>> {
    let (field_start, payload_start) = locate_bin_field(frame, key)?;
    // Bounds: the located header (marker + declared length) must exist.
    if payload_start > frame.len() {
        return None;
    }
    let marker = frame[field_start];
    let orig_width = match marker {
        0xC4 => 1,
        0xC5 => 2,
        0xC6 => 4,
        _ => return None,
    };
    let orig_declared = mp::read_width(frame, field_start + 1, orig_width)?;
    if u64::try_from(orig_declared).ok()? == new_len {
        // Same declared length: preserve the original marker width so the
        // rewrite is byte-identical (the byte-identity control).
        return Some(frame.to_vec());
    }
    let mut out = Vec::with_capacity(frame.len() + 4);
    // Frame prefix copied verbatim up to the bin marker.
    out.extend_from_slice(&frame[..field_start]);
    // New marker + fixed-width declared length only.
    if let Ok(len) = u8::try_from(new_len) {
        out.push(0xC4);
        out.push(len);
    } else if let Ok(len) = u16::try_from(new_len) {
        out.push(0xC5);
        out.extend_from_slice(&len.to_be_bytes());
    } else {
        let len = u32::try_from(new_len).ok()?;
        out.push(0xC6);
        out.extend_from_slice(&len.to_be_bytes());
    }
    // Payload starts after the ORIGINAL header's declared-length bytes.
    out.extend_from_slice(&frame[payload_start..]);
    Some(out)
}

/// Read the producer request-envelope array header: marker, element count,
/// and encoded header width.
pub(crate) fn read_map_header(frame: &[u8]) -> Option<(u8, usize, usize)> {
    let marker = *frame.first()?;
    match marker {
        0x90..=0x9F => Some((marker, usize::from(marker & 0x0F), 1)),
        0xDC => Some((marker, mp::read_width(frame, 1, 2)?, 3)),
        0xDD => Some((marker, mp::read_width(frame, 1, 4)?, 5)),
        _ => None,
    }
}

/// Rewrite a producer envelope's declared array element count.
pub(crate) fn rewrite_map_count(frame: &[u8], new_count: usize) -> Option<Vec<u8>> {
    let (_, _, old_width) = read_map_header(frame)?;
    let mut out = Vec::with_capacity(frame.len() + 4);
    match new_count {
        0..=15 => out.push(0x90 | u8::try_from(new_count).ok()?),
        16..=65_535 => {
            out.push(0xDC);
            out.extend_from_slice(&u16::try_from(new_count).ok()?.to_be_bytes());
        }
        _ => {
            out.push(0xDD);
            out.extend_from_slice(&u32::try_from(new_count).ok()?.to_be_bytes());
        }
    }
    out.extend_from_slice(&frame[old_width..]);
    Some(out)
}

/// Append one extra array element to an encoded request envelope.
pub(crate) fn append_unknown_map_field(frame: &[u8], _key: &str, value: &[u8]) -> Option<Vec<u8>> {
    let (_, count, _) = read_map_header(frame)?;
    let mut out = rewrite_map_count(frame, count.checked_add(1)?)?;
    out.extend_from_slice(value);
    Some(out)
}

#[cfg(test)]
mod locator_controls {
    use super::*;
    use shamir_connect::common::envelope::RequestEnvelope;
    use shamir_query_builder::batch::Batch;
    use shamir_query_builder::Query;
    use shamir_query_types::wire::codec::wire_encode;
    use shamir_query_types::wire::DbRequest;

    /// Producer-generated control seed — NO hand-written wire bytes: a
    /// real `RequestEnvelope` whose `sid` is 32 bytes (bin8 header
    /// `0xC4` + 1-byte length) and whose `req` is the encoded producer
    /// `DbRequest::Execute` over a builder-built read query against a
    /// typed table identifier longer than 255 bytes, so `req` exceeds 255
    /// bytes and is encoded with the bin16 header (`0xC5` + 2-byte length).
    fn producer_envelope_seed() -> Vec<u8> {
        let table = format!("long_table_{}", "n".repeat(260));
        let mut batch = Batch::new();
        batch.id(1);
        batch
            .try_query("read_all", Query::from(table))
            .expect("seed query builds");
        let req = wire_encode(&DbRequest::Execute {
            query_version: 1,
            db: "main".to_owned(),
            batch: batch.build(),
        })
        .expect("encode numeric DbRequest::Execute");
        assert!(
            req.len() > 255,
            "producer req body must exceed 255 bytes to force the bin16 header"
        );
        let mut sid = [0u8; 32];
        sid.fill(0x2A);
        RequestEnvelope::new(sid, Some(1), req)
            .to_msgpack()
            .expect("encode RequestEnvelope seed")
    }

    /// Control for BOTH marker widths over the PRODUCER frame: the
    /// located spans hold the real bin headers (marker plus ALL encoded
    /// declared-length bytes) and the payloads follow them exactly with
    /// the producer bytes; a same-length rewrite is byte-identical and
    /// decodes to the same `RequestEnvelope`; a changed declared length
    /// is re-encoded at minimal width and refused by
    /// `RequestEnvelope::from_msgpack`. No manual offsets: every index
    /// is derived from the locator's returned
    /// `field_start`/`payload_start`.
    #[test]
    fn located_span_holds_marker_encoded_len_and_payload() {
        let frame = producer_envelope_seed();
        let decoded_seed = RequestEnvelope::from_msgpack(&frame)
            .unwrap_or_else(|e| panic!("producer envelope seed does not decode: {e}"));
        // bin8 field (sid).
        let sid = decoded_seed.session_id.clone();
        assert_eq!(sid.len(), 32, "producer sid must be 32 bytes");
        let (fs, ps) = locate_bin_field(&frame, "sid").expect("sid located");
        assert_eq!(frame[fs], 0xC4, "sid marker must be bin8");
        assert_eq!(
            usize::from(frame[fs + 1]),
            32,
            "sid declared length is not 32"
        );
        assert_eq!(
            ps - fs,
            2,
            "bin8 header span must be marker + one length byte"
        );
        assert_eq!(
            &frame[ps..ps + sid.len()],
            sid.as_slice(),
            "payload does not hold the producer sid bytes"
        );
        let same = inflate_bin_declared_len(&frame, "sid", 32).expect("same-length rewrite");
        assert_eq!(same, frame, "same declared length must be byte-identical");
        let decoded: RequestEnvelope = RequestEnvelope::from_msgpack(&same)
            .unwrap_or_else(|e| panic!("same-length rewrite does not decode: {e}"));
        assert_eq!(
            decoded, decoded_seed,
            "same-length rewrite changed the value"
        );
        let inflated = inflate_bin_declared_len(&frame, "sid", 33).expect("sid +1 rewrite");
        assert!(
            RequestEnvelope::from_msgpack(&inflated).is_err(),
            "changed declared sid length was not refused by the decoder"
        );
        // bin16 field (req).
        let req = decoded_seed.req.clone();
        let (fs, ps) = locate_bin_field(&frame, "req").expect("req located");
        assert_eq!(frame[fs], 0xC5, "req marker must be bin16");
        let declared = u16::from_be_bytes([frame[fs + 1], frame[fs + 2]]);
        assert_eq!(
            usize::from(declared),
            req.len(),
            "req declared length is not the producer body length"
        );
        assert_eq!(
            ps - fs,
            3,
            "bin16 header span must be marker + two length bytes"
        );
        assert_eq!(
            &frame[ps..ps + req.len()],
            req.as_slice(),
            "payload does not hold the producer req bytes"
        );
        assert_eq!(ps + req.len(), frame.len(), "req payload ends the frame");
        let same =
            inflate_bin_declared_len(&frame, "req", u64::try_from(req.len()).expect("req len"))
                .expect("same-length rewrite");
        assert_eq!(same, frame, "same declared length must be byte-identical");
        let decoded: RequestEnvelope = RequestEnvelope::from_msgpack(&same)
            .unwrap_or_else(|e| panic!("same-length rewrite does not decode: {e}"));
        assert_eq!(
            decoded, decoded_seed,
            "same-length rewrite changed the value"
        );
        // `req` ends the frame: a shorter declared length would leave a
        // trailing byte, which the decoder does not check (see the red
        // trailing-byte oracle). A longer one overruns the frame.
        let longer = inflate_bin_declared_len(
            &frame,
            "req",
            u64::try_from(req.len()).expect("req len") + 1,
        )
        .expect("req +1 rewrite");
        assert!(
            RequestEnvelope::from_msgpack(&longer).is_err(),
            "changed declared req length was not refused by the decoder"
        );
        // Not-a-bin and unparseable frames.
        assert_eq!(locate_bin_field(&[0x91, 0x01], "sid"), None);
        assert_eq!(locate_bin_field(&[], "sid"), None);
    }
}
