//! Hostile-input matrix for the login challenge/finish and binding decoders.
//!
//! Red oracle: every structural case MUST be refused; in the single-byte
//! replacement matrix a different decoded value is tolerated (no integrity
//! field, the SCRAM transcript binds the DTOs) but `AcceptedSame` is a RED
//! FINDING. The two verdicts are distinct, never smuggled through
//! `ClientError::Protocol`. Production decoder sites named in red panics:
//! - `decode_challenge`: `client/handshake/token/login_wire.rs:124`
//! - `decode_finish`: `client/handshake/token/login_wire.rs:198`
//! - `decode_binding`: `client/handshake/token/bearer.rs:59`
//!
//! MessagePack mutations are derived from the actual producer seeds by
//! parsing the wire (`SeedWire`/`skip_value`): map headers, key/value
//! boundaries and original markers/widths come from the parsed bytes; no
//! hand-typed wire fixtures and no marker-byte scanning.
//!
//! Watchdog: every case runs on a worker thread; the parent waits 2 s on a
//! channel. A `std::thread` CANNOT be preempted or terminated — a timed-out
//! synchronous CPU loop keeps running on its abandoned worker. The async
//! `read_binding` cases use `tokio::time::timeout`, which CAN drop the
//! future; elapsed-after-return timing is not used anywhere.
//!
//! Allocation note: the single `#[global_allocator]`
//! (`src/tests/auth/allocation_oracle_tests.rs:101`) exposes per-thread
//! counters private to that module, and a second allocator is forbidden, so
//! allocation windows are not measured here. Over-cap refusals are asserted
//! structurally (`interner_cache/resume/security.rs:94-100` checks the
//! declared length before allocating). `read_binding` itself has NO byte
//! cap; the effective message cap is tungstenite configuration
//! (`client/transport/token/dial_ws.rs:140-141`, MAX_FRAME_SIZE_DEFAULT).

use std::fmt::Write;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use serde::Serialize;
use shamir_query_types::wire::DbResponse;
use tokio::io::duplex;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

use crate::client::handshake::read_binding;
use crate::client::handshake::token::{decode_binding, decode_challenge, decode_finish};
use crate::client::transport::token::map_login_failure;
use crate::client::transport::token::TokenReply;
use crate::error::{ClientError, CloseCause};

// ---------------------------------------------------------------- harness

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes.iter().take(128) {
        let _ = write!(out, "{byte:02x}");
    }
    if bytes.len() > 128 {
        out.push_str("...");
    }
    out
}

fn watched<T: Send + 'static>(
    case: &str,
    input: &[u8],
    check: impl FnOnce(&[u8]) -> T + Send + 'static,
) -> T {
    let owned = input.to_vec();
    let diag = hex(input);
    let name = case.to_owned();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(check(&owned));
    });
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(value) => value,
        Err(err) => panic!("watchdog case={name} err={err} input={diag}"),
    }
}

/// Distinct acceptance outcomes; never converted into a `ClientError`.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Decoder accepted and the decoded value equals the producer seed.
    AcceptedSame,
    /// Decoder accepted with a different decoded value.
    AcceptedDifferent,
}

type Checked = Result<Verdict, ClientError>;

/// Control path: the unmutated producer seed must decode to exactly the
/// seed value.
fn require_accepted_same(case: &str, outcome: Checked, decoder: &'static str) {
    match outcome {
        Ok(Verdict::AcceptedSame) => {}
        other => {
            panic!("case={case} decoder={decoder} expected accepted-same control, got {other:?}")
        }
    }
}

/// Red oracle for mutation/structural cases: only a typed decoder refusal
/// passes. Any acceptance is a red finding reported against the decoder's
/// real production site.
fn require_refusal(
    case: &str,
    offset: usize,
    byte: Option<u8>,
    input: &[u8],
    outcome: Checked,
    decoder: &'static str,
) {
    match outcome {
        Ok(same) => panic!(
            "RED FINDING: decoder accepted hostile input accepted={same:?} \
             case={case} offset={offset} byte={byte:?} input={} decoder={decoder}",
            hex(input)
        ),
        Err(ClientError::Protocol(_)) => {}
        Err(error) => panic!(
            "case={case} offset={offset} byte={byte:?} input={} decoder={decoder} \
             expected typed Protocol refusal, got {error}",
            hex(input)
        ),
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

// -------------------------------------------------- msgpack seed parsing

/// Parsed producer seed map: header span plus one key/value span pair per
/// entry. Everything below is derived from this parse.
struct SeedWire {
    header_len: usize,
    entries: usize,
    pairs: Vec<(usize, usize, usize, usize)>, // key_start, key_end, val_start, val_end
}

fn map_header(buf: &[u8], pos: usize) -> Result<(usize, usize), String> {
    let byte = *buf.get(pos).ok_or("empty map header")?;
    match byte {
        0x80..=0x8f => Ok(((byte & 0x0f) as usize, pos + 1)),
        0xde => {
            let n = u16::from_be_bytes(
                buf.get(pos + 1..pos + 3)
                    .ok_or("truncated map16 header")?
                    .try_into()
                    .unwrap(),
            ) as usize;
            Ok((n, pos + 3))
        }
        0xdf => {
            let n = u32::from_be_bytes(
                buf.get(pos + 1..pos + 5)
                    .ok_or("truncated map32 header")?
                    .try_into()
                    .unwrap(),
            ) as usize;
            Ok((n, pos + 5))
        }
        other => Err(format!("not a map header at {pos}: {other:#04x}")),
    }
}

/// Returns the offset just past the msgpack value starting at `pos`.
fn skip_value(buf: &[u8], pos: usize) -> Result<usize, String> {
    let byte = *buf
        .get(pos)
        .ok_or(format!("value header past end at {pos}"))?;
    let width = |n: usize| -> Result<usize, String> {
        buf.get(pos + 1 + n..)
            .map(|_| pos + 1 + n)
            .ok_or_else(|| format!("truncated value at {pos}"))
    };
    let sized = |size: usize| -> Result<usize, String> {
        let len = match buf.get(pos + 1..pos + 1 + size) {
            Some(slice) => slice
                .iter()
                .rev()
                .enumerate()
                .fold(0usize, |acc, (index, byte)| {
                    acc | ((*byte as usize) << (8 * index))
                }),
            None => return Err(format!("truncated length at {pos}")),
        };
        buf.get(pos + 1 + size + len..)
            .map(|_| pos + 1 + size + len)
            .ok_or_else(|| format!("value at {pos} claims {len} bytes past end"))
    };
    match byte {
        0x00..=0x7f | 0xe0..=0xff | 0xc0..=0xc3 => Ok(pos + 1),
        0xca => Ok(pos + 5),
        0xcb => Ok(pos + 9),
        0x80..=0x8f | 0xde | 0xdf => {
            let (entries, end) = map_header(buf, pos)?;
            let mut next = end;
            for _ in 0..entries {
                next = skip_value(buf, next)?;
                next = skip_value(buf, next)?;
            }
            Ok(next)
        }
        0x90..=0x9f => {
            let mut next = pos + 1;
            for _ in 0..(byte & 0x0f) {
                next = skip_value(buf, next)?;
            }
            Ok(next)
        }
        0xa0..=0xbf => width((byte & 0x1f) as usize),
        0xc4..=0xc6 => sized(1 << (byte - 0xc4)),
        0xc7..=0xc9 => {
            let after = sized(1 << (byte - 0xc7))?;
            Ok(after + 1) // ext type byte
        }
        0xcc..=0xd3 => Ok(pos + 1 + (1 << (byte & 0x03))),
        0xd4..=0xd8 => Ok(pos + 2 + (1 << (byte - 0xd4))),
        0xd9 => sized(1),
        0xda => sized(2),
        0xdb => sized(4),
        0xdc => {
            let mut next = pos + 3;
            for _ in 0..(u16::from_be_bytes(
                buf.get(pos + 1..pos + 3)
                    .ok_or("truncated array16")?
                    .try_into()
                    .unwrap(),
            )) {
                next = skip_value(buf, next)?;
            }
            Ok(next)
        }
        0xdd => {
            let mut next = pos + 5;
            for _ in 0..(u32::from_be_bytes(
                buf.get(pos + 1..pos + 5)
                    .ok_or("truncated array32")?
                    .try_into()
                    .unwrap(),
            )) {
                next = skip_value(buf, next)?;
            }
            Ok(next)
        }
    }
}

fn seed_wire(buf: &[u8]) -> Result<SeedWire, String> {
    let (entries, header_len) = map_header(buf, 0)?;
    let mut pos = header_len;
    let mut pairs = Vec::with_capacity(entries);
    for _ in 0..entries {
        let key_start = pos;
        pos = skip_value(buf, pos).map_err(|e| format!("key: {e}"))?;
        let key_end = pos;
        let val_start = pos;
        pos = skip_value(buf, pos).map_err(|e| format!("value: {e}"))?;
        pairs.push((key_start, key_end, val_start, pos));
    }
    if pos != buf.len() {
        return Err(format!("trailing bytes after map: {pos} != {}", buf.len()));
    }
    Ok(SeedWire {
        header_len,
        entries,
        pairs,
    })
}

fn seed(buf: &[u8]) -> SeedWire {
    seed_wire(buf).unwrap_or_else(|e| panic!("producer seed did not parse: {e} input={}", hex(buf)))
}

/// Rebuilds the seed header declaring `entries` entries.
fn rewrite_header(seed_buf: &[u8], parsed: &SeedWire, entries: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(seed_buf.len() + 8);
    if entries <= 15 {
        out.push(0x80 | entries as u8);
    } else if entries <= u16::MAX as usize {
        out.push(0xde);
        out.extend_from_slice(&(entries as u16).to_be_bytes());
    } else {
        out.push(0xdf);
        out.extend_from_slice(&(entries as u32).to_be_bytes());
    }
    out.extend_from_slice(&seed_buf[parsed.header_len..]);
    out
}

/// Duplicate the first map entry: the declared count is raised by one and
/// the parsed first key/value pair is appended verbatim.
fn duplicate_first_pair(seed_buf: &[u8]) -> Vec<u8> {
    let parsed = seed(seed_buf);
    let (key_start, key_end, val_start, val_end) = parsed.pairs[0];
    let mut out = rewrite_header(seed_buf, &parsed, parsed.entries + 1);
    out.extend_from_slice(&seed_buf[key_start..key_end]);
    out.extend_from_slice(&seed_buf[val_start..val_end]);
    out
}

/// Inflate the declared map count to u32::MAX while keeping the real entries.
fn inflate_map_count(seed_buf: &[u8]) -> Vec<u8> {
    let parsed = seed(seed_buf);
    let mut out = vec![0xdf];
    out.extend_from_slice(&u32::MAX.to_be_bytes());
    out.extend_from_slice(&seed_buf[parsed.header_len..]);
    out
}

/// Inflate the first str/bin value's declared length to 0xFFFF (str32
/// header), keeping only the original value bytes: truncated on arrival.
fn inflate_first_str_or_bin(seed_buf: &[u8]) -> Option<Vec<u8>> {
    let parsed = seed(seed_buf);
    let &(_, _, val_start, val_end) = parsed.pairs.iter().find(|pair| {
        matches!(
            seed_buf[pair.2],
            0xa0..=0xbf | 0xd9 | 0xda | 0xdb | 0xc4..=0xc6
        )
    })?;
    // Original value-header width, derived from the parsed marker itself.
    let value_header_len = match seed_buf[val_start] {
        0xa0..=0xbf => 1,
        0xd9 | 0xc4 => 2,
        0xda | 0xc5 => 3,
        0xdb | 0xc6 => 5,
        _ => 2,
    };
    let mut out = seed_buf[..val_start].to_vec();
    // A valid 32-bit length header of the SAME family as the parsed marker
    // (str32 for str values, bin32 for bin values), declaring 0xFFFF bytes
    // while only the original payload bytes follow: the decoder must hit the
    // truncation instead of trusting the declared length.
    match seed_buf[val_start] {
        0xa0..=0xbf | 0xd9 | 0xda | 0xdb => out.extend_from_slice(&[0xdb, 0x00, 0x00, 0xff, 0xff]),
        0xc4..=0xc6 => out.extend_from_slice(&[0xc6, 0x00, 0x00, 0xff, 0xff]),
        other => panic!("parsed value marker is not str/bin: {other:#04x}"),
    }
    out.extend_from_slice(&seed_buf[val_start + value_header_len..val_end]);
    Some(out)
}

// ------------------------------------------------------------------ seeds

#[derive(Serialize)]
struct Challenge {
    protocol_version: u8,
    binding_mode: u8,
    security: u8,
    #[serde(with = "serde_bytes")]
    listener_id: [u8; 16],
    #[serde(with = "serde_bytes")]
    handshake_id: [u8; 32],
    #[serde(with = "serde_bytes")]
    salt: [u8; 16],
    kdf: &'static str,
    memory_kb: u32,
    time: u32,
    parallelism: u32,
    argon2_version: u8,
    #[serde(with = "serde_bytes")]
    server_nonce: [u8; 32],
}

#[derive(Serialize)]
struct ChallengeExtra {
    extra: u8,
    #[serde(flatten)]
    base: Challenge,
}

/// Challenge seed with wrong-width `bin` fields for the dedicated
/// binary-width mutations (widths chosen per case, not fixed by the type).
#[derive(Serialize)]
struct ChallengeWidths<'a> {
    protocol_version: u8,
    binding_mode: u8,
    security: u8,
    #[serde(with = "serde_bytes")]
    listener_id: &'a [u8],
    #[serde(with = "serde_bytes")]
    handshake_id: &'a [u8],
    #[serde(with = "serde_bytes")]
    salt: &'a [u8],
    kdf: &'static str,
    memory_kb: u32,
    time: u32,
    parallelism: u32,
    argon2_version: u8,
    #[serde(with = "serde_bytes")]
    server_nonce: &'a [u8],
}

#[derive(Serialize)]
struct Finish {
    protocol_version: u8,
    #[serde(with = "serde_bytes")]
    server_signature: [u8; 32],
    token: String,
    #[serde(with = "serde_bytes")]
    id: [u8; 16],
    label: String,
    owner: String,
    mode: &'static str,
    channels: &'static str,
    databases: Option<Vec<String>>,
    created_at_ns: u64,
    expires_at_ns: u64,
}

#[derive(Serialize)]
struct FinishExtra {
    extra: u8,
    #[serde(flatten)]
    base: Finish,
}

/// Finish seed with wrong-width `bin` fields for the dedicated
/// binary-width mutations.
#[derive(Serialize)]
struct FinishWidths<'a> {
    protocol_version: u8,
    #[serde(with = "serde_bytes")]
    server_signature: &'a [u8],
    token: String,
    #[serde(with = "serde_bytes")]
    id: &'a [u8],
    label: String,
    owner: String,
    mode: &'static str,
    channels: &'static str,
    databases: Option<Vec<String>>,
    created_at_ns: u64,
    expires_at_ns: u64,
}

#[derive(Serialize)]
struct BindingWire<'a> {
    ok: bool,
    #[serde(with = "serde_bytes")]
    sid: &'a [u8],
    expires_at_ns: u64,
}

#[derive(Serialize)]
struct BindingExtra<'a> {
    extra: u8,
    #[serde(flatten)]
    base: BindingWire<'a>,
}

const SID: [u8; 32] = [7; 32];
const EXPIRY: u64 = 1_900_000_000_000_000_000;

const CHALLENGE_DECODER: &str = "client/handshake/token/login_wire.rs:124 decode_challenge";
const FINISH_DECODER: &str = "client/handshake/token/login_wire.rs:198 decode_finish";
const BINDING_DECODER: &str = "client/handshake/token/bearer.rs:59 decode_binding";

fn challenge_dto() -> Challenge {
    Challenge {
        protocol_version: 1,
        binding_mode: 3,
        security: 1,
        listener_id: [0x11; 16],
        handshake_id: [3; 32],
        salt: [7; 16],
        kdf: "argon2id",
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
        server_nonce: [5; 32],
    }
}

fn finish_dto() -> Finish {
    Finish {
        protocol_version: 1,
        server_signature: [0xab; 32],
        token: format!(
            "shk1.{}.{}",
            shamir_connect::server::token::TokenId([9; 16]).to_b64(),
            "A".repeat(43)
        ),
        id: [9; 16],
        label: "http-login".to_owned(),
        owner: "alice".to_owned(),
        mode: "read_write",
        channels: "both",
        databases: Some(vec!["alpha".to_owned(), "zeta".to_owned()]),
        created_at_ns: 1_000,
        expires_at_ns: 2_000,
    }
}

fn challenge_seed() -> Vec<u8> {
    rmp_serde::to_vec_named(&challenge_dto()).unwrap()
}

fn finish_seed() -> Vec<u8> {
    rmp_serde::to_vec_named(&finish_dto()).unwrap()
}

fn binding_seed() -> Vec<u8> {
    rmp_serde::to_vec_named(&BindingWire {
        ok: true,
        sid: &SID,
        expires_at_ns: EXPIRY,
    })
    .unwrap()
}

// -------------------------------------------------------- value checkers

fn check_challenge(input: &[u8]) -> Checked {
    let seed_dto = challenge_dto();
    let value = decode_challenge(input)?;
    if value.security == seed_dto.security
        && value.listener_id == seed_dto.listener_id
        && value.handshake_id == seed_dto.handshake_id
        && value.salt == seed_dto.salt
        && value.memory_kb == seed_dto.memory_kb
        && value.time == seed_dto.time
        && value.parallelism == seed_dto.parallelism
        && value.argon2_version == seed_dto.argon2_version
        && value.server_nonce == seed_dto.server_nonce
    {
        Ok(Verdict::AcceptedSame)
    } else {
        Ok(Verdict::AcceptedDifferent)
    }
}

fn check_finish(input: &[u8]) -> Checked {
    let seed_dto = finish_dto();
    let value = decode_finish(input)?;
    if value.server_signature == seed_dto.server_signature
        && value.token.as_str() == seed_dto.token
        && value.id == seed_dto.id
        && value.label == seed_dto.label
        && value.owner == seed_dto.owner
        && value.mode == crate::client::LoginMode::ReadWrite
        && value.channels == crate::client::LoginChannels::Both
        && value.databases == seed_dto.databases
        && value.created_at_ns == seed_dto.created_at_ns
        && value.expires_at_ns == seed_dto.expires_at_ns
    {
        Ok(Verdict::AcceptedSame)
    } else {
        Ok(Verdict::AcceptedDifferent)
    }
}

fn check_binding(input: &[u8]) -> Checked {
    let value = decode_binding(input)?;
    if value.sid == SID && value.expires_at_ns == EXPIRY {
        Ok(Verdict::AcceptedSame)
    } else {
        Ok(Verdict::AcceptedDifferent)
    }
}

// ------------------------------------------------------------------ tests

fn matrix(seed_bytes: &[u8], name: &str, decode: fn(&[u8]) -> Checked, decoder: &'static str) {
    // Empty input and every proper prefix.
    for end in 0..seed_bytes.len() {
        let input = &seed_bytes[..end];
        let outcome = watched(&format!("{name}/prefix/{end}"), input, decode);
        require_refusal(
            &format!("{name}/prefix/{end}"),
            end,
            None,
            input,
            outcome,
            decoder,
        );
    }
    // 00/ff/7f/80 at every offset; a "flip" that does not change the byte is skipped.
    for (offset, original) in seed_bytes.iter().enumerate() {
        for replacement in [0x00u8, 0xff, 0x7f, 0x80] {
            if replacement == *original {
                continue;
            }
            let mut input = seed_bytes.to_vec();
            input[offset] = replacement;
            let outcome = watched(&format!("{name}/replace"), &input, decode);
            // No integrity field here (SCRAM binds the DTOs): a different value is fine.
            if matches!(outcome, Ok(Verdict::AcceptedDifferent)) {
                continue;
            }
            require_refusal(name, offset, Some(replacement), &input, outcome, decoder);
        }
    }
    // Pseudo-random strings, fixed-seed xorshift.
    let mut rng = Rng(0x2161_5eed_cafe_babe);
    for index in 0..32 {
        let size = (rng.next() as usize) % 96;
        let mut input = Vec::with_capacity(size);
        for _ in 0..size {
            input.push(rng.next() as u8);
        }
        let outcome = watched(&format!("{name}/random/{index}"), &input, decode);
        require_refusal(
            &format!("{name}/random/{index}"),
            usize::MAX,
            None,
            &input,
            outcome,
            decoder,
        );
    }
    // Nesting bomb: 10,000 repeated one-element array headers around nil.
    let mut bomb = seed_bytes.to_vec();
    bomb.truncate(1);
    bomb.extend(vec![0x91u8; 10_000]);
    bomb.push(0xc0);
    let outcome = watched(&format!("{name}/nesting-bomb"), &bomb, decode);
    require_refusal(
        &format!("{name}/nesting-bomb"),
        usize::MAX,
        None,
        &bomb,
        outcome,
        decoder,
    );
    // Inflated declared length: the parsed first str/bin value is re-headed
    // as str32 claiming 0xFFFF bytes while keeping only the original bytes.
    let inflated = inflate_first_str_or_bin(seed_bytes)
        .unwrap_or_else(|| panic!("seed has no str/bin value: input={}", hex(seed_bytes)));
    let outcome = watched(&format!("{name}/inflated-length"), &inflated, decode);
    require_refusal(
        &format!("{name}/inflated-length"),
        usize::MAX,
        None,
        &inflated,
        outcome,
        decoder,
    );
    // Inflated map count: the parsed map header re-declared as map32 with
    // u32::MAX entries.
    let huge_map = inflate_map_count(seed_bytes);
    let outcome = watched(&format!("{name}/inflated-count"), &huge_map, decode);
    require_refusal(
        &format!("{name}/inflated-count"),
        usize::MAX,
        None,
        &huge_map,
        outcome,
        decoder,
    );
    // Trailing byte after a valid seed.
    let mut trailing = seed_bytes.to_vec();
    trailing.push(0);
    let outcome = watched(&format!("{name}/trailing"), &trailing, decode);
    require_refusal(
        &format!("{name}/trailing"),
        trailing.len() - 1,
        Some(0),
        &trailing,
        outcome,
        decoder,
    );
}

#[test]
fn challenge_wire_hostile_matrix() {
    let seed = challenge_seed();
    let control = watched("challenge/control", &seed, check_challenge);
    require_accepted_same("challenge/control", control, CHALLENGE_DECODER);
    matrix(&seed, "challenge", check_challenge, CHALLENGE_DECODER);
    // Unknown key (producer-encoded extra field).
    let extra = rmp_serde::to_vec_named(&ChallengeExtra {
        extra: 1,
        base: challenge_dto(),
    })
    .unwrap();
    let outcome = watched("challenge/unknown-key", &extra, check_challenge);
    require_refusal(
        "challenge/unknown-key",
        usize::MAX,
        None,
        &extra,
        outcome,
        CHALLENGE_DECODER,
    );
    // Duplicate key: parsed first entry appended with the declared count
    // raised by one.
    let duplicate = duplicate_first_pair(&seed);
    let outcome = watched("challenge/duplicate-key", &duplicate, check_challenge);
    require_refusal(
        "challenge/duplicate-key",
        usize::MAX,
        None,
        &duplicate,
        outcome,
        CHALLENGE_DECODER,
    );
    // Dedicated wrong binary widths (producer-encoded, one field at a time).
    for (field, widths) in [
        ("listener_id", [15usize, 17]),
        ("salt", [15, 17]),
        ("server_nonce", [31, 33]),
    ] {
        for width in widths {
            let dto = challenge_dto();
            let listener_override = vec![0x11u8; width];
            let salt_override = vec![7u8; width];
            let nonce_override = vec![5u8; width];
            let encoded = rmp_serde::to_vec_named(&ChallengeWidths {
                protocol_version: dto.protocol_version,
                binding_mode: dto.binding_mode,
                security: dto.security,
                listener_id: match field {
                    "listener_id" => &listener_override[..],
                    _ => &dto.listener_id,
                },
                handshake_id: &dto.handshake_id,
                salt: match field {
                    "salt" => &salt_override[..],
                    _ => &dto.salt,
                },
                kdf: dto.kdf,
                memory_kb: dto.memory_kb,
                time: dto.time,
                parallelism: dto.parallelism,
                argon2_version: dto.argon2_version,
                server_nonce: match field {
                    "server_nonce" => &nonce_override[..],
                    _ => &dto.server_nonce,
                },
            })
            .unwrap();
            let case = format!("challenge/bin-width/{field}/{width}");
            let outcome = watched(&case, &encoded, check_challenge);
            require_refusal(
                &case,
                usize::MAX,
                None,
                &encoded,
                outcome,
                CHALLENGE_DECODER,
            );
        }
    }
}

#[test]
fn finish_wire_hostile_matrix() {
    let seed = finish_seed();
    let control = watched("finish/control", &seed, check_finish);
    require_accepted_same("finish/control", control, FINISH_DECODER);
    matrix(&seed, "finish", check_finish, FINISH_DECODER);
    let extra = rmp_serde::to_vec_named(&FinishExtra {
        extra: 1,
        base: finish_dto(),
    })
    .unwrap();
    let outcome = watched("finish/unknown-key", &extra, check_finish);
    require_refusal(
        "finish/unknown-key",
        usize::MAX,
        None,
        &extra,
        outcome,
        FINISH_DECODER,
    );
    // Duplicate key: parsed first entry appended with the declared count
    // raised by one.
    let duplicate = duplicate_first_pair(&seed);
    let outcome = watched("finish/duplicate-key", &duplicate, check_finish);
    require_refusal(
        "finish/duplicate-key",
        usize::MAX,
        None,
        &duplicate,
        outcome,
        FINISH_DECODER,
    );
    // Dedicated wrong binary widths (producer-encoded, one field at a time).
    for (field, widths) in [("server_signature", [31usize, 33]), ("id", [15, 17])] {
        for width in widths {
            let dto = finish_dto();
            let signature_override = vec![0xabu8; width];
            let id_override = vec![9u8; width];
            let encoded = rmp_serde::to_vec_named(&FinishWidths {
                protocol_version: dto.protocol_version,
                server_signature: match field {
                    "server_signature" => &signature_override[..],
                    _ => &dto.server_signature,
                },
                token: dto.token.clone(),
                id: match field {
                    "id" => &id_override[..],
                    _ => &dto.id,
                },
                label: dto.label.clone(),
                owner: dto.owner.clone(),
                mode: dto.mode,
                channels: dto.channels,
                databases: dto.databases.clone(),
                created_at_ns: dto.created_at_ns,
                expires_at_ns: dto.expires_at_ns,
            })
            .unwrap();
            let case = format!("finish/bin-width/{field}/{width}");
            let outcome = watched(&case, &encoded, check_finish);
            require_refusal(&case, usize::MAX, None, &encoded, outcome, FINISH_DECODER);
        }
    }
}

#[test]
fn binding_wire_hostile_matrix() {
    let seed = binding_seed();
    let control = watched("binding/control", &seed, check_binding);
    require_accepted_same("binding/control", control, BINDING_DECODER);
    matrix(&seed, "binding", check_binding, BINDING_DECODER);
    let extra = rmp_serde::to_vec_named(&BindingExtra {
        extra: 1,
        base: BindingWire {
            ok: true,
            sid: &SID,
            expires_at_ns: EXPIRY,
        },
    })
    .unwrap();
    let outcome = watched("binding/unknown-key", &extra, check_binding);
    require_refusal(
        "binding/unknown-key",
        usize::MAX,
        None,
        &extra,
        outcome,
        BINDING_DECODER,
    );
    // Duplicate `ok` key: parsed first entry appended with the declared
    // count raised by one.
    let duplicate = duplicate_first_pair(&seed);
    let outcome = watched("binding/duplicate-key", &duplicate, check_binding);
    require_refusal(
        "binding/duplicate-key",
        usize::MAX,
        None,
        &duplicate,
        outcome,
        BINDING_DECODER,
    );
    // Wrong binary width: SID of 31 and 33 bytes.
    for len in [31usize, 33] {
        let sid_override = vec![7u8; len];
        let short = rmp_serde::to_vec_named(&BindingWire {
            ok: true,
            sid: &sid_override[..],
            expires_at_ns: EXPIRY,
        })
        .unwrap();
        let case = format!("binding/sid-width/{len}");
        let outcome = watched(&case, &short, check_binding);
        require_refusal(&case, usize::MAX, None, &short, outcome, BINDING_DECODER);
    }
}

#[test]
fn login_failure_reply_bytes_are_refused_or_safely_mapped() {
    let seed = rmp_serde::to_vec_named(&DbResponse::Error {
        fault: Box::new(shamir_query_types::wire::WireFault::code(
            shamir_query_types::wire::WireFaultCode::InvalidRequest,
        )),
    })
    .unwrap();
    let control_reply = TokenReply {
        status: 400,
        content_type_msgpack: true,
        has_content_encoding: false,
        retry_after: None,
        body: Bytes::from(seed.clone()),
    };
    let control = watched("login-failure/control", &seed, move |_| {
        map_login_failure(&control_reply)
    });
    assert!(
        matches!(control, ClientError::Http { status: 400, .. }),
        "case=login-failure/control input={}",
        hex(&seed)
    );
    for end in 0..seed.len() {
        let body = Bytes::copy_from_slice(&seed[..end]);
        let reply = TokenReply {
            status: 400,
            content_type_msgpack: true,
            has_content_encoding: false,
            retry_after: None,
            body,
        };
        let outcome = watched(
            &format!("login-failure/prefix/{end}"),
            &seed[..end],
            move |_| map_login_failure(&reply),
        );
        assert!(
            matches!(outcome, ClientError::Http { status: 400, .. }),
            "case=login-failure/prefix/{end} offset={end} byte=NA input={}",
            hex(&seed[..end])
        );
    }
}

// ----------------------------------------------------------- read_binding

async fn ws_pair() -> (
    WebSocketStream<tokio::io::DuplexStream>,
    WebSocketStream<tokio::io::DuplexStream>,
) {
    let (client_io, server_io) = duplex(64 * 1024);
    let client = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
    let server = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
    (client, server)
}

/// Async futures CAN be preempted: `tokio::time::timeout` drops the future.
async fn watched_async<T>(
    case: &str,
    input: &[u8],
    read: impl std::future::Future<Output = T>,
) -> T {
    timeout(Duration::from_secs(2), read)
        .await
        .unwrap_or_else(|_| panic!("watchdog expired case={case} input={}", hex(input)))
}

#[tokio::test]
async fn read_binding_accepts_producer_frame() {
    use futures::SinkExt;
    let seed = binding_seed();
    let (mut client, mut server) = ws_pair().await;
    server
        .send(Message::Binary(seed.clone().into()))
        .await
        .unwrap();
    let bound = watched_async("read-binding/accepted", &seed, read_binding(&mut client))
        .await
        .expect("producer binding control refused");
    assert_eq!(bound.sid, SID, "case=read-binding/accepted");
    assert_eq!(bound.expires_at_ns, EXPIRY, "case=read-binding/accepted");
}

#[tokio::test]
async fn read_binding_typed_close_and_eof() {
    use futures::SinkExt;
    let close_input = Vec::new();
    let (mut client, mut server) = ws_pair().await;
    server
        .send(Message::Close(Some(CloseFrame {
            code: CloseCode::from(4011),
            reason: "token_revoked".into(),
        })))
        .await
        .unwrap();
    let closed = watched_async(
        "read-binding/close",
        &close_input,
        read_binding(&mut client),
    )
    .await;
    match closed {
        Err(ClientError::ConnectionClosed(CloseCause::PeerClosed { code, .. })) => {
            assert_eq!(code, 4011, "case=read-binding/close");
        }
        other => panic!("case=read-binding/close expected PeerClosed(4011), got {other:?}"),
    }

    let eof_input = Vec::new();
    let (mut client, server) = ws_pair().await;
    drop(server);
    let eof = watched_async("read-binding/eof", &eof_input, read_binding(&mut client)).await;
    // A dropped peer is PeerEof or the transport's typed reset-without-close error.
    let typed = matches!(
        eof,
        Err(ClientError::ConnectionClosed(CloseCause::PeerEof) | ClientError::Handshake { .. })
    );
    assert!(typed, "read-binding/eof untyped: {eof:?}");
}
