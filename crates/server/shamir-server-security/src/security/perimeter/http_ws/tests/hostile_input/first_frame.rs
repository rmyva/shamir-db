//! Hostile first-frame tests for `read_browser_token`.
//!
//! The frame layout asserted here is derived from the parser source
//! (`http_ws/browser/first_frame.rs`): a masked final binary frame (opcode 2,
//! FIN set, MASK set), 7-bit or 16-bit big-endian declared lengths with
//! `short_len == 127` refused, length checked against `FIRST_FRAME_MAX` BEFORE
//! the mask or payload are read, and a MessagePack payload of exactly one
//! `{"token": <str>}` map (prefix `0x81`, fixstr key, `0xd9`-prefixed 71-byte
//! string value) with no trailing bytes. Controls are masked ping/pong frames
//! (`0x8..=0xA`, `short_len < 126`), capped at 8, with close frames refused.
//! The positive control uses a REAL token produced by `TokenService::create`
//! (`shk1.` prefix, exactly 71 ASCII bytes per `shamir-connect`
//! `token::format::{encode_token, TOKEN_LEN}`), not a fabricated string.

use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::token::{OwnerFloors, TokenChannels, TokenMode};
use shamir_connect::server::TokenSessionStore;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use zeroize::Zeroizing;

use super::super::super::browser::first_frame::{read_browser_token, FIRST_FRAME_MAX};
use crate::config::TokensConfig;
use crate::security::tokens::{NewToken, TokenService, TokenServiceOptions};

const WATCHDOG: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Deterministic test-only xorshift64 PRNG (fixed seeds, no global entropy).
// ---------------------------------------------------------------------------
struct Xorshift(u64);
impl Xorshift {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
    fn printable_string(&mut self, length: usize) -> String {
        (0..length)
            .map(|_| {
                let byte = self.below(0x7e - 0x21 + 1) + 0x21;
                byte as u8 as char
            })
            .collect()
    }
}

const PRNG_SEEDS: [u64; 2] = [0x0123_4567_89AB_CDEF, 0xFEDC_BA98_7654_3210];
const PRNG_INPUTS_PER_SEED: usize = 128;

// ---------------------------------------------------------------------------
// Real-token fixture (construction mirrors the crate's gate test fixture).
// ---------------------------------------------------------------------------
struct Owners;
impl OwnerFloors for Owners {
    fn floor_if_present(&self, _id: &[u8; 16]) -> Option<u64> {
        None
    }
}
struct Audit;
impl AuditAppender for Audit {
    fn append_entry(&self, _entry: &AuditEntry) -> Result<(), std::io::Error> {
        Ok(())
    }
    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

/// Produces one REAL token via `TokenService::create`; a synchronous helper
/// that drives the async producer on a short-lived runtime so each hostile
/// test stays `#[test]` (allocation-counting friendly and order-independent).
fn real_token() -> String {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("watchdog runtime");
        let token = runtime.block_on(async {
            let temp = TempDir::new().expect("tempdir");
            let service = TokenService::open(TokenServiceOptions {
                data_dir: temp.path().to_path_buf(),
                token_key: Zeroizing::new([3; 32]),
                owners: Arc::new(Owners),
                sessions: Arc::new(TokenSessionStore::new()),
                audit: Arc::new(AuditChainWriter::new(
                    AuditChain::new([2; 32]),
                    Arc::new(Audit),
                )),
                config: TokensConfig::default(),
                read_only_node: false,
                clock: Arc::new(|| Some(20_000_000_000)),
            })
            .await
            .expect("service");
            service
                .create(NewToken {
                    owner_user_id: [7; 16],
                    owner_roles: vec!["reader".into()],
                    label: "hostile-first-frame".into(),
                    ttl_secs: Some(60),
                    mode: TokenMode::ReadOnly,
                    channels: TokenChannels::Rest,
                    databases: None,
                })
                .await
                .expect("create")
                .token
                .as_str()
                .to_owned()
        });
        let _ = sender.send(token);
    });
    receiver
        .recv_timeout(WATCHDOG)
        .unwrap_or_else(|_| panic!("watchdog: TokenService::create exceeded 2s"))
}

// ---------------------------------------------------------------------------
// Frame encoding derived from the parser source layout (asserted in tests).
// ---------------------------------------------------------------------------
fn masked_frame(opcode: u8, fin: bool, declared_len_kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![(if fin { 0x80 } else { 0x00 }) | opcode];
    if declared_len_kind == 127 {
        bytes.push(127);
    } else if payload.len() < 126 && declared_len_kind == 0 {
        bytes.push(0x80 | payload.len() as u8);
    } else {
        bytes.push(0xfe);
        bytes.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    }
    let mask = [3, 9, 17, 33];
    bytes.extend_from_slice(&mask);
    bytes.extend(
        payload
            .iter()
            .enumerate()
            .map(|(index, byte)| byte ^ mask[index % 4]),
    );
    bytes
}

fn token_payload(token: &str) -> Vec<u8> {
    // Producer grammar (rmp_serde named map) cross-checked against the exact
    // byte layout derived from `decode_token_map`/`read_str` in the parser:
    // [0x81, 0xa5, "token", 0xd9, 71, <71 bytes>].
    let producer = rmp_serde::to_vec_named(&std::collections::BTreeMap::from([(
        "token",
        token.to_owned(),
    )]))
    .expect("MessagePack producer");
    let mut derived = vec![0x81, 0xa5];
    derived.extend_from_slice(b"token");
    derived.push(0xd9);
    derived.push(token.len() as u8);
    derived.extend_from_slice(token.as_bytes());
    assert_eq!(
        producer, derived,
        "producer layout must match parser source"
    );
    producer
}

/// Bounded diagnostic: case name, optional offset/byte, at most 128 input
/// bytes of hex.
fn diagnostic(name: &str, offset: Option<(usize, u8)>, bytes: &[u8]) -> String {
    let hex = bytes
        .iter()
        .take(128)
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    match offset {
        Some((offset, byte)) => {
            format!("{name}, offset={offset}, byte={byte:#04x}, input[0..128]={hex}")
        }
        None => format!("{name}, input[0..128]={hex}"),
    }
}

/// Feeds the bytes to `read_browser_token` under a 2-second watchdog and
/// returns its typed outcome. Note: `read_browser_token` itself enforces a
/// 5-second deadline; this watchdog additionally bounds pathological inputs.
/// Limitation: a Tokio timeout cannot preempt synchronous CPU work that never
/// awaits, so it is only a cooperative bound; for the synchronous watchdogs
/// in this suite the same limit applies to detached threads (a hung detached
/// child is leaked, not cancelled).
async fn outcome(bytes: Vec<u8>, name: &str) -> Result<String, ()> {
    let (mut writer, mut reader) = tokio::io::duplex(bytes.len().saturating_add(1));
    writer.write_all(&bytes).await.map_err(|_| ())?;
    drop(writer);
    tokio::time::timeout(WATCHDOG, read_browser_token(&mut reader))
        .await
        .unwrap_or_else(|_| panic!("watchdog: {}", diagnostic(name, None, &bytes)))
}

async fn assert_refused(bytes: Vec<u8>, name: &str) {
    let diagnostic = diagnostic(name, None, &bytes);
    assert_eq!(outcome(bytes, name).await, Err(()), "{diagnostic}");
}

#[test]
fn producer_control_is_a_real_token() {
    let token = real_token();
    // The parser contract (first_frame.rs:117-118) requires exactly 71 ASCII
    // bytes; assert the REAL producer satisfies it before using it as seed.
    assert_eq!(token.len(), 71, "real token must be 71 bytes");
    assert!(token.is_ascii(), "real token must be ASCII");
    let payload = token_payload(&token);
    assert_eq!(payload.len(), 80);
    let bytes = masked_frame(2, true, 0, &payload);
    // Header+mask only; payload hex would leak the real token.
    let header_diagnostic = bytes[..6].to_vec();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("watchdog runtime");
        let _ = sender.send(runtime.block_on(outcome(bytes, "real-token control")));
    });
    // Token-bearing outcome compared WITHOUT formatting the real token:
    // a failed assert_eq!(.., Ok(token)) would leak the credential into
    // failure output. Same equality oracle, redacted diagnostics.
    let result = receiver
        .recv_timeout(WATCHDOG)
        .unwrap_or_else(|_| panic!("watchdog: control case exceeded 2s"));
    assert!(
        matches!(&result, Ok(value) if value == &token),
        "{}",
        diagnostic("real-token control", None, &header_diagnostic)
    );
}

#[tokio::test]
async fn map_shapes_other_than_one_string_entry_are_refused() {
    let token = real_token();
    let value = token_payload(&token);

    // Non-map payload (a bare string with the same token bytes).
    let mut bare = vec![0xd9, 71];
    bare.extend_from_slice(token.as_bytes());
    assert_refused(bare, "non-map").await;

    // Wrong map key.
    let mut wrong_key = vec![0x81, 0xa5];
    wrong_key.extend_from_slice(b"tokan");
    wrong_key.extend_from_slice(&value[7..]);
    assert_refused(wrong_key, "wrong key").await;

    // Two pairs: token plus a second entry.
    let mut two_pairs = value.clone();
    two_pairs.push(0xa1);
    two_pairs.push(b'x');
    two_pairs.push(0x01);
    assert_refused(two_pairs, "two pairs").await;

    // Non-string value (bin8 marker per read_str's explicit rejection).
    let mut bin_value = value[..7].to_vec();
    bin_value.push(0xc4);
    bin_value.push(71);
    bin_value.extend(std::iter::repeat_n(b'x', 71));
    assert_refused(bin_value, "non-string value").await;

    // Invalid UTF-8 inside the string value.
    let mut bad_utf8 = value.clone();
    let last = bad_utf8.len() - 1;
    bad_utf8[last] = 0xff;
    assert_refused(bad_utf8, "invalid utf-8").await;

    // Trailing bytes after the single entry.
    let mut trailing = value.clone();
    trailing.push(0x00);
    assert_refused(trailing, "trailing bytes").await;
}

#[tokio::test]
async fn control_frames_and_cap_behaviour_matches_parser() {
    let token = real_token();
    let payload = token_payload(&token);
    let ping = |len: usize| masked_frame(0x9, true, 0, &vec![b'p'; len]);

    // Exactly 8 controls is accepted (MAX_CONTROLS, first_frame.rs:9).
    let mut eight = Vec::new();
    for _ in 0..8 {
        eight.extend(ping(0));
    }
    eight.extend(masked_frame(2, true, 0, &payload));
    let eight_result = outcome(eight, "eight controls").await;
    assert!(
        matches!(&eight_result, Ok(value) if value == &token),
        "eight-controls frame must yield the seed token"
    );

    // Nine controls is refused after the ninth control frame is read.
    let mut nine = Vec::new();
    for _ in 0..9 {
        nine.extend(ping(0));
    }
    nine.extend(masked_frame(2, true, 0, &payload));
    assert_refused(nine, "nine controls").await;

    // Close frame is refused (opcode 0x8 returns Err after mask/payload).
    assert_refused(masked_frame(0x8, true, 0, &[]), "close frame").await;

    // Control frames with reserved bits, unmasked, or long lengths refused.
    assert_refused(vec![0x89, 0], "unmasked control").await;
    assert_refused(masked_frame(0x9, true, 126, &[]), "long control").await;

    // Non-final data frame and non-binary opcodes refused (first & 0x70, opcode).
    assert_refused(masked_frame(2, false, 0, &payload), "non-final data").await;
    assert_refused(masked_frame(0x0, true, 0, &payload), "continuation").await;
    assert_refused(masked_frame(0x1, true, 0, &payload), "text opcode").await;
    assert_refused(masked_frame(0x3, true, 0, &payload), "reserved opcode").await;

    // Unmasked data frame refused.
    let mut unmasked_data = vec![0x82, payload.len() as u8];
    unmasked_data.extend_from_slice(&payload);
    assert_refused(unmasked_data, "unmasked data").await;

    // short_len == 127 (64-bit length form) refused.
    let mut eight_byte_length = vec![0x82, 0xff];
    eight_byte_length.extend_from_slice(&80_u64.to_be_bytes());
    let mask = [3, 9, 17, 33];
    eight_byte_length.extend_from_slice(&mask);
    eight_byte_length.extend(&payload);
    assert_refused(eight_byte_length, "64-bit length form").await;

    // 16-bit declared length below 126 refused (parser requires >= 126).
    let mut short_declared = vec![0x82, 0xfe];
    short_declared.extend_from_slice(&80_u16.to_be_bytes());
    let mask = [3, 9, 17, 33];
    short_declared.extend_from_slice(&mask);
    short_declared.extend(&payload);
    assert_refused(short_declared, "16-bit declared below 126").await;
}

#[tokio::test]
async fn declared_length_is_refused_before_payload_read() {
    assert_eq!(FIRST_FRAME_MAX, 256);
    // Declared 257 (> FIRST_FRAME_MAX) with NO payload or mask bytes at all:
    // the parser must refuse on the length check before reading mask/payload.
    let bytes = vec![0x82, 0xfe, 0x01, 0x01];
    assert_eq!(outcome(bytes.clone(), "declared 257").await, Err(()));
    // Declared 10_000 likewise, also carrying the 10,000-deep nested
    // repetition payload (repeated 0x81 map prefixes): the frame cap must
    // reject it before decoding, so depth is never reached.
    let nested = vec![0x81; 10_000];
    assert_eq!(
        outcome(masked_frame(2, true, 1, &nested), "nested depth 10000").await,
        Err(())
    );
    // The same nesting truncated to the 256-byte cap is refused by the
    // decoder (malformed map), proving depth repetition never yields Ok.
    let mut truncated = vec![0x81_u8; 256];
    let decoded = outcome(
        masked_frame(2, true, 0, &truncated),
        "nested truncated to cap",
    )
    .await;
    assert_eq!(decoded, Err(()));
    truncated.clear();
}

#[tokio::test]
async fn oversize_length_refused_before_mask_or_payload_read() {
    // DIRECT cap-before-read oracle: only the 4-byte header declaring
    // 257 > FIRST_FRAME_MAX is written and the duplex writer is KEPT OPEN.
    // A parser that tried to read mask/payload before the length check would
    // pend forever and hit the 2-second timeout (test failure); only a parser
    // that refuses on the length BEFORE reading returns Err(()) promptly.
    let (mut writer, mut reader) = tokio::io::duplex(4);
    writer
        .write_all(&[0x82, 0xfe, 0x01, 0x01])
        .await
        .expect("write header only");
    let result = tokio::time::timeout(WATCHDOG, read_browser_token(&mut reader)).await;
    let observed = match &result {
        Ok(Err(())) => "refused".to_owned(),
        Ok(Ok(value)) => format!("ACCEPTED token_len={}", value.len()),
        Err(_) => "watchdog timeout (parser blocked reading mask/payload)".to_owned(),
    };
    assert!(
        matches!(&result, Ok(Err(()))),
        "header=82fe0101 declared=257>FIRST_FRAME_MAX({FIRST_FRAME_MAX}) outcome={observed}"
    );
    drop(writer);
}

// ---------------------------------------------------------------------------
// MessagePack header parsing/rewriting derived from the REAL rmp-serde
// producer (token_payload). Offsets come from parsing the actual map/key/value
// string headers, never from scanning raw bytes for a byte pattern.
// ---------------------------------------------------------------------------
/// Parses the producer bytes: returns the fixed prefix (map header + fixstr
/// key bytes), the producer's value str marker, and its declared length.
fn parse_producer_headers(bytes: &[u8]) -> (Vec<u8>, u8, usize) {
    assert_eq!(bytes[0], 0x81, "producer fixmap(1) header");
    assert_eq!(bytes[1] & 0xe0, 0xa0, "producer fixstr key header");
    let key_len = usize::from(bytes[1] & 0x1f);
    let value_offset = 2 + key_len;
    let marker = bytes[value_offset];
    assert!(
        matches!(marker, 0xd9..=0xdb),
        "producer value must be a str header"
    );
    let declared = match marker {
        0xd9 => usize::from(bytes[value_offset + 1]),
        0xda => u16::from_be_bytes([bytes[value_offset + 1], bytes[value_offset + 2]]) as usize,
        _ => u32::from_be_bytes([
            bytes[value_offset + 1],
            bytes[value_offset + 2],
            bytes[value_offset + 3],
            bytes[value_offset + 4],
        ]) as usize,
    };
    (bytes[..value_offset].to_vec(), marker, declared)
}

/// Rebuilds a frame whose value str header is rewritten to `marker` with
/// `declared` length bytes while only `actual` value bytes are carried, so the
/// MessagePack is short (declared > actual) and the WS payload stays
/// <= FIRST_FRAME_MAX. Input is derived from the real encoder; only the
/// parsed length field is mutated and the payload truncated.
fn reframed_value_frame(token: &str, marker: u8, declared: u32, actual: usize) -> Vec<u8> {
    let producer = token_payload(token);
    let (prefix, producer_marker, producer_len) = parse_producer_headers(&producer);
    assert_eq!(
        (producer_marker, producer_len),
        (0xd9, token.len()),
        "producer must use str8 for the 71-byte token"
    );
    let mut payload = prefix;
    payload.push(marker);
    match marker {
        0xd9 => payload.push(declared as u8),
        0xda => payload.extend_from_slice(&(declared as u16).to_be_bytes()),
        _ => payload.extend_from_slice(&declared.to_be_bytes()),
    }
    let value = token.as_bytes();
    assert!(actual <= value.len(), "truncation bound");
    payload.extend_from_slice(&value[..actual]);
    masked_frame(2, true, 0, &payload)
}

/// Bytes of the frame header region only (map+key+str header); token value
/// bytes are never hex-dumped into diagnostics.
fn str_header_region_len(marker: u8) -> usize {
    let width: usize = match marker {
        0xd9 => 1,
        0xda => 2,
        _ => 4,
    };
    7 + 1 + width
}

/// Refusal assertion with token-redacted (header-region-only) diagnostics.
async fn assert_refused_header_only(bytes: Vec<u8>, name: &str, header_len: usize) {
    let diagnostic = diagnostic(name, None, &bytes[..header_len.min(bytes.len())]);
    let result = outcome(bytes, name).await;
    assert_eq!(result, Err(()), "{diagnostic}");
}

#[tokio::test]
async fn inflated_mp_length_headers_are_typed_refusals() {
    let token = real_token();
    // For EACH applicable str representation (str8/str16/str32), rewrite the
    // PARSED producer length field to (a) the maximum supported value for
    // that form and (b) one-over-actual shortfall, truncating the carried
    // value bytes so the WS payload stays <= FIRST_FRAME_MAX (256). All must
    // be typed refusals: the declared bytes cannot be read from the frame.
    let cases: [(&str, u8, u32, usize); 6] = [
        ("str8 declared max 255", 0xd9, 255, 0),
        ("str8 declared one-over", 0xd9, 72, 71),
        ("str16 declared max u16", 0xda, u16::MAX as u32, 0),
        ("str16 declared one-over", 0xda, 72, 71),
        ("str32 declared max u32", 0xdb, u32::MAX, 0),
        ("str32 declared one-over", 0xdb, 72, 71),
    ];
    for (label, marker, declared, actual) in cases {
        let frame = reframed_value_frame(&token, marker, declared, actual);
        assert!(
            frame.len() <= FIRST_FRAME_MAX,
            "{label}: payload must stay within the frame cap"
        );
        assert_refused_header_only(frame, label, str_header_region_len(marker)).await;
    }
}

#[tokio::test]
async fn noncanonical_mp_string_forms_are_red_oracles() {
    // RED ORACLE (intentionally failing): the brief requires refusal of
    // alternate, non-shortest MessagePack string encodings of the same value.
    // The production decoder `read_str` (browser/first_frame.rs:106-126)
    // accepts str16/str32 forms for the 71-byte token with NO shortest-form
    // enforcement, so these well-formed alternate encodings currently decode
    // successfully. Production is NOT changed here; these assert the desired
    // refusal `Err(())`. The old `http_ws/tests/first_frame_tests.rs:160-169`
    // cases are left untouched.
    let token = real_token();
    for (label, marker) in [
        ("str16 noncanonical", 0xda_u8),
        ("str32 noncanonical", 0xdb),
    ] {
        let frame = reframed_value_frame(&token, marker, 71, token.len());
        let diagnostic = diagnostic(label, None, &frame[..str_header_region_len(marker)]);
        let result = outcome(frame, label).await;
        // Boolean oracle: a failed assert_eq!(.., Err(())) would format the
        // real token (inside Ok(value)) into failure output.
        let refused = matches!(result, Err(()));
        assert!(
            refused,
            "RED oracle: noncanonical {label} must be refused ({diagnostic}; \
             read_str at browser/first_frame.rs:106-126 lacks shortest-form enforcement)"
        );
    }
}

#[tokio::test]
async fn every_prefix_and_replacement_is_typed_with_diagnostics() {
    let token = real_token();
    // The ONLY accepted producer control is the short-form 7-bit length
    // (masked_frame kind 0), proven accepted by
    // `producer_control_is_a_real_token` above. The extended 16-bit form is
    // NOT a seed: the parser (`first_frame.rs:54-55`) refuses the extended
    // encoding when the declared length is < 126 (80 bytes here), so it is
    // tested separately as a refusal below, never as an accepted producer.
    let seed = masked_frame(2, true, 0, &token_payload(&token));
    // Token-value byte range inside the FRAME, derived by parsing the
    // producer's MessagePack headers (never hand-computed): frame header
    // (2) + mask (4), then map header + fixstr key (prefix), then the
    // value str header width parsed from the actual marker.
    let payload = token_payload(&token);
    let (prefix, marker, declared) = parse_producer_headers(&payload);
    assert_eq!(
        declared,
        token.len(),
        "producer value length must be the token"
    );
    // Value str header = the marker byte plus its big-endian length field.
    let value_header_width = match marker {
        0xd9 => 2,
        0xda => 3,
        _ => 5,
    };
    let value_start = 6 + prefix.len() + value_header_width;
    let value_end = value_start + declared;
    assert_eq!(value_end, seed.len(), "value must end at frame end");
    {
        // Early EOF: every prefix is refused or yields the full token.
        for end in 0..seed.len() {
            let bytes = seed[..end].to_vec();
            let result = outcome(bytes.clone(), "prefix").await;
            match result {
                Err(()) => {}
                Ok(value) => {
                    // Redacted: boolean oracle + header-only hex (first 6
                    // bytes); never format the real token value itself.
                    let matched = value == token;
                    assert!(
                        matched,
                        "{}",
                        diagnostic(
                            "prefix complete",
                            Some((end, 0)),
                            &bytes[..6.min(bytes.len())]
                        )
                    );
                }
            }
        }
        // Single-byte replacements across ALL parser shapes (header, length,
        // mask, payload) with case/offset/byte diagnostics. Replacements
        // OUTSIDE the parsed token-value byte range must be refused.
        // Replacements INSIDE the value range are accepted only when the
        // decoded token differs from the seed token at exactly the
        // corresponding character and matches every other byte (or when the
        // parser returns a typed Err).
        for offset in 0..seed.len() {
            for replacement in [0x00, 0x7f, 0x80, 0xff] {
                if seed[offset] == replacement {
                    continue;
                }
                let mut bytes = seed.clone();
                bytes[offset] = replacement;
                let result = outcome(bytes.clone(), "replacement").await;
                match result {
                    Err(()) => {}
                    Ok(value) => {
                        let diagnostic = diagnostic(
                            "replacement accepted",
                            Some((offset, replacement)),
                            &bytes[..6],
                        );
                        if offset < value_start || offset >= value_end {
                            panic!(
                                "replacement outside the token-value byte range \
                                 [value_start..value_end) must be refused: {diagnostic}"
                            );
                        }
                        // Inside the value: frame payloads are masked, so
                        // changing the raw frame byte flips the decoded byte
                        // by XOR with the mask byte of its PAYLOAD position.
                        // The 4-byte mask key sits right after the 2-byte
                        // frame header (masked_frame); payload starts at 6.
                        let mask = &seed[2..6];
                        let index = offset - value_start;
                        let payload_index = offset - 6;
                        // Decoded-byte oracle: undo the WS mask on the raw
                        // frame byte; it must equal the seed token byte at
                        // this index (boolean form keeps the token out of
                        // failure output).
                        let seed_decoded = seed[offset] ^ mask[payload_index % 4];
                        let seed_bytes = token.as_bytes();
                        let seed_byte_matches = seed_decoded == seed_bytes[index];
                        assert!(
                            seed_byte_matches,
                            "unmasked frame byte must decode to the seed token byte: {diagnostic}"
                        );
                        // Changing the raw frame byte flips the decoded byte
                        // by XOR with the same mask byte.
                        let expected_decoded = replacement ^ mask[payload_index % 4];
                        let differing = value.len() == seed_bytes.len()
                            && value.as_bytes()[..index] == seed_bytes[..index]
                            && value.as_bytes()[index + 1..] == seed_bytes[index + 1..]
                            && value.as_bytes()[index] == expected_decoded;
                        assert!(
                            differing,
                            "accepted in-value replacement must differ from the seed token \
                             at exactly the replaced byte: {diagnostic}"
                        );
                    }
                }
            }
        }
    }
    // Extended 16-bit length form with an 80-byte (< 126) payload is a
    // REFUSAL (noncanonical extended encoding, first_frame.rs:54-55).
    assert_refused(
        masked_frame(2, true, 1, &token_payload(&token)),
        "extended 16-bit length below 126",
    )
    .await;
}

#[tokio::test]
async fn prng_frames_and_random_strings_are_typed() {
    let token = real_token();
    let payload = token_payload(&token);
    for seed in PRNG_SEEDS {
        let mut rng = Xorshift::new(seed);
        for index in 0..PRNG_INPUTS_PER_SEED {
            // Random strings: short random strings are valid MessagePack
            // strings; the parser accepts them only when exactly 71 ASCII
            // bytes (the real token's shape), never otherwise.
            let length = rng.below(128) as usize;
            let random = rng.printable_string(length);
            let string_payload = rmp_serde::to_vec_named(&std::collections::BTreeMap::from([(
                "token",
                random.clone(),
            )]))
            .expect("MessagePack producer");
            let bytes = masked_frame(2, true, 0, &string_payload);
            let result = outcome(bytes, "random string").await;
            if length == 71 {
                let matched = result == Ok(random.clone());
                assert!(
                    matched,
                    "seed={seed:#x} index={index} {}",
                    diagnostic("random string 71", None, &string_payload)
                );
            } else {
                assert_eq!(
                    result,
                    Err(()),
                    "seed={seed:#x} index={index} {}",
                    diagnostic("random string non-71", None, &string_payload)
                );
            }
            // Random full frames: outcome must be typed Err or the seed token.
            let random_payload = if rng.below(2) == 0 {
                payload.clone()
            } else {
                (0..rng.below(96) as usize)
                    .map(|_| rng.next() as u8)
                    .collect::<Vec<u8>>()
            };
            let bytes = masked_frame(
                [2, 0x9, 0x8, 0x1][rng.below(4) as usize],
                rng.below(2) == 0,
                [0, 0, 1, 127][rng.below(4) as usize],
                &random_payload,
            );
            let result = outcome(bytes, "random frame").await;
            match result {
                Err(()) => {}
                Ok(value) => {
                    // Boolean oracle: a failed assert_eq!(value, token) would
                    // format the real credential into failure output.
                    let matched = value == token;
                    assert!(
                        matched,
                        "seed={seed:#x} index={index} accepted frame must decode to the seed token"
                    );
                }
            }
        }
    }
}
