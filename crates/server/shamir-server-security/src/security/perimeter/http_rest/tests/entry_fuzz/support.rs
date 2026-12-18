//! Fixture: real TokenService over a temp dir, a minted read-only token
//! verified through the RestGate, and a recording ScopedHandler executor,
//! mirroring the sibling gate tests' fixture shape.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::token::{OwnerFloors, TokenChannels, TokenMode, Verified};
use shamir_connect::server::TokenSessionStore;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::CURRENT_QUERY_LANG_VERSION;
use shamir_query_types::wire::{DbRequest, DbResponse};
use tempfile::TempDir;
use zeroize::Zeroizing;

use bytes::Bytes;
use shamir_transport_http::{
    AuthHeader, Endpoint as HttpEndpoint, ExecOutcome, ExecStatus, GateDecision, PeerInfo,
    RequestMetadata, RestExecutor, TokenGate,
};

use super::super::super::executor::{RestHandler, ScopedHandler};
use super::super::super::gate::{RestGate, RestGateRails};
use crate::config::TokensConfig;
use crate::security::tokens::{NewToken, TokenService, TokenServiceOptions};

/// Two-second watchdog bound for one execute call. A timeout cannot preempt
/// a CPU loop that never awaits; every loop in this suite is bounded.
pub(crate) const EXEC_BOUND: Duration = Duration::from_secs(2);

/// Fixed clock reading for the fixture.
pub(crate) const NOW: u64 = 20_000_000_000;

struct Owners {
    present: AtomicBool,
}
impl OwnerFloors for Owners {
    fn floor_if_present(&self, id: &[u8; 16]) -> Option<u64> {
        (*id == [7; 16] && self.present.load(Ordering::SeqCst)).then_some(0)
    }
}

struct Audit {
    entries: Mutex<Vec<AuditEntry>>,
}
impl AuditAppender for Audit {
    fn append_entry(&self, entry: &AuditEntry) -> Result<(), std::io::Error> {
        self.entries
            .lock()
            .expect("audit entries lock")
            .push(entry.clone());
        Ok(())
    }
    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

/// Fixture service plus the verified-grant producer.
pub(crate) struct Fixture {
    service: Arc<TokenService>,
    gate: RestGate,
    _temp: TempDir,
}

/// Builds the fixture with a real token store on disk.
pub(crate) async fn fixture() -> Fixture {
    let temp = TempDir::new().expect("tempdir");
    let owners = Arc::new(Owners {
        present: AtomicBool::new(true),
    });
    let audit = Arc::new(Audit {
        entries: Mutex::new(Vec::new()),
    });
    let audit_writer = Arc::new(AuditChainWriter::new(AuditChain::new([2; 32]), audit));
    let service = Arc::new(
        TokenService::open(TokenServiceOptions {
            data_dir: temp.path().to_path_buf(),
            token_key: Zeroizing::new([3; 32]),
            owners: owners.clone(),
            sessions: Arc::new(TokenSessionStore::new()),
            audit: audit_writer,
            config: TokensConfig::default(),
            read_only_node: false,
            clock: Arc::new(|| Some(NOW)),
        })
        .await
        .expect("service"),
    );
    let gate = RestGate::new(
        Arc::clone(&service),
        Arc::new(|| Some(NOW)),
        RestGateRails {
            plaintext_remote: false,
            allow_plaintext_write: false,
        },
    );
    Fixture {
        service,
        gate,
        _temp: temp,
    }
}

/// Mints a fresh read-only REST-channel token (the crate's own producer).
pub(crate) async fn mint_rest_token(f: &Fixture, label: &str) -> String {
    f.service
        .create(NewToken {
            owner_user_id: [7; 16],
            owner_roles: vec![String::from("reader")],
            label: String::from(label),
            ttl_secs: Some(60),
            mode: TokenMode::ReadOnly,
            channels: TokenChannels::Rest,
            databases: None,
        })
        .await
        .expect("create token")
        .token
        .as_str()
        .to_owned()
}

/// Verifies a minted token through the real gate into a `Verified` grant.
pub(crate) async fn verified_grant(f: &Fixture, token: &str) -> Verified {
    let header = format!("Bearer {token}");
    match f
        .gate
        .authenticate(
            AuthHeader::Single(header.as_bytes()),
            HttpEndpoint::Rest,
            peer(),
        )
        .await
    {
        GateDecision::Allow(grant) => grant,
        other => {
            let allowed = matches!(other, GateDecision::Allow(_));
            assert!(allowed, "fixture token must verify through the real gate");
            unreachable!("Allow handled above")
        }
    }
}

/// Shuts the fixture gate down cleanly.
pub(crate) async fn shutdown_gate(f: &Fixture) {
    f.gate.shutdown().await;
}

/// Dictionary scope for fuzz fixtures: the single textual field `f` all
/// nested filter fixtures reference, mapped to a fixed id.
pub(crate) fn fuzz_scope() -> Rc<dyn FieldResolver> {
    let dict = LocalFieldDictionary::from_pairs([("f", FieldId::new(1).expect("field id"))])
        .expect("fuzz dictionary");
    Rc::new(dict)
}

fn peer() -> PeerInfo {
    PeerInfo {
        addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), 7340),
        tls: false,
        forwarded_for: Vec::new(),
    }
}

/// Encodes a valid `DbRequest::Execute` with the crate's real builder
/// and strict numeric wire encoder.
pub(crate) fn execute_request() -> Vec<u8> {
    let mut b = Batch::new();
    b.id(1);
    b.query("all", Query::from("items").build().expect("query builder"));
    let request = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: String::from("prod"),
        batch: b.build(),
    };
    wire_encode(&request).expect("encode valid numeric request")
}

/// What the recording handler observed and what the executor returned.
pub(crate) struct ExecuteOutcome {
    /// Executor status.
    pub(crate) status: ExecStatus,
    /// Decoded body when it parses as a DbResponse.
    pub(crate) response: Option<DbResponse>,
}

/// Recording executor: the native call counter plus every decoded request
/// the native handler observed (so accepted mutations can be compared
/// canonically against the seed).
pub(crate) struct RecordingExecutor {
    /// The executor under test.
    pub(crate) handler: RestHandler,
    /// Native handler invocation count.
    pub(crate) calls: Arc<AtomicU64>,
    /// Requests the native handler received, in order.
    pub(crate) requests: Arc<Mutex<Vec<DbRequest>>>,
}

impl RecordingExecutor {
    /// Native handler invocation count so far.
    pub(crate) fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    /// Canonical numeric re-encoding of the most recently observed request.
    pub(crate) fn last_request_canonical(&self) -> Vec<u8> {
        let requests = self.requests.lock().expect("requests lock");
        let last = requests.last().expect("native handler recorded a request");
        wire_encode(last).expect("re-encode observed request canonically")
    }
}

/// The native handler shape `ScopedHandler::with_handler` accepts.
type NativeHandlerFn = Arc<
    dyn for<'a> Fn(
            &'a shamir_connect::server::session::Session,
            DbRequest,
            &'a shamir_connect::server::conn_services::ConnectionServices,
            BodyCodec,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + Send + 'a>,
        > + Send
        + Sync,
>;

/// Builds a `RestHandler` whose native handler records executions and the
/// decoded request bytes it observed.
pub(crate) fn recording_executor(f: &Fixture) -> RecordingExecutor {
    let calls = Arc::new(AtomicU64::new(0));
    let calls_in_handler = Arc::clone(&calls);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let requests_in_handler = Arc::clone(&requests);
    let handler: NativeHandlerFn = Arc::new(move |_session, request, _conn, _codec| {
        calls_in_handler.fetch_add(1, Ordering::SeqCst);
        requests_in_handler
            .lock()
            .expect("requests lock")
            .push(request);
        Box::pin(async move { Ok(Vec::new()) })
    });
    let executor = RestHandler::with_scoped_handler(
        Arc::clone(&f.service),
        ScopedHandler::with_handler(handler),
        Arc::new(|| Some(NOW)),
        Arc::new(|_: &[u8; 16]| String::from("entry-fuzz")),
    );
    RecordingExecutor {
        handler: executor,
        calls,
        requests,
    }
}

/// `ExecStatus` has no `PartialEq`; compares variants by discriminant.
pub(crate) fn same_status(a: ExecStatus, b: ExecStatus) -> bool {
    std::mem::discriminant(&a) == std::mem::discriminant(&b)
}

/// Runs one execute under a caller-chosen watchdog bound and decodes the
/// outcome; a watchdog expiry is a typed test failure naming the case and
/// input. The timeout MUST be awaited inside a runtime context (`tokio::time::timeout`
/// built outside `block_on` panics); callers running on a dedicated thread
/// build that context with a current-thread runtime inside the worker.
pub(crate) async fn execute_bounded(
    executor: &RestHandler,
    grant: &Verified,
    case: &str,
    body: Vec<u8>,
    bound: Duration,
) -> ExecuteOutcome {
    let outcome: ExecOutcome = match tokio::time::timeout(
        bound,
        executor.execute_with_metadata(
            grant,
            Bytes::from(body.clone()),
            RequestMetadata::default(),
        ),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(_) => panic!(
            "case {case}: execute exceeded {bound:?} (watchdog only fires at await points); hex {}",
            hex_head(&body)
        ),
    };
    // Refusals from these strict numeric request fixtures are decoded only
    // through the numeric wire contract.
    let response = wire_decode::<DbResponse>(&outcome.body).ok();
    ExecuteOutcome {
        status: outcome.status,
        response,
    }
}

/// Runs one execute under the two-second watchdog and decodes the outcome;
/// a watchdog expiry is a typed test failure naming the case and input.
pub(crate) async fn execute(
    executor: &RestHandler,
    grant: &Verified,
    case: &str,
    body: Vec<u8>,
) -> ExecuteOutcome {
    execute_bounded(executor, grant, case, body, EXEC_BOUND).await
}

/// Producer-encoded numeric request nested iteratively in the encoded filter
/// region; no deep Rust filter value is constructed or dropped.
pub(crate) fn spliced_nested_execute_request(depth: usize) -> Vec<u8> {
    let shallow = nested_execute_request(1);
    assert!(
        assert_producer_bytes(&shallow),
        "depth-1 request must be valid numeric wire"
    );
    let needle = [0x81_u8, 0x06_u8, 0x91_u8, 0x00_u8];
    let hits: Vec<usize> = shallow
        .windows(needle.len())
        .enumerate()
        .filter(|(_, window)| *window == needle)
        .map(|(at, _)| at)
        .collect();
    assert_eq!(
        hits.len(),
        1,
        "numeric FilterValue::Array leaf must be unique"
    );
    let at = hits[0] + 3;
    let mut out = Vec::with_capacity(shallow.len() + depth + 1);
    out.extend_from_slice(&shallow[..at]);
    out.extend(std::iter::repeat_n(0x91_u8, depth));
    out.push(0x00);
    out.extend_from_slice(&shallow[at + 1..]);
    out
}

/// Hex-encodes at most the first 128 bytes for failure messages.
pub(crate) fn hex_head(input: &[u8]) -> String {
    let end = input.len().min(128);
    let mut out = String::new();
    for byte in &input[..end] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Numeric producer control gate for the map-header locators.
fn assert_producer_bytes(bytes: &[u8]) -> bool {
    wire_decode::<DbRequest>(bytes).is_ok()
}

/// Parses one MessagePack value and returns the first offset after it.
fn value_end(bytes: &[u8], at: usize) -> Option<usize> {
    let marker = *bytes.get(at)?;
    let start = at.checked_add(1)?;
    match marker {
        0x00..=0x7f | 0xe0..=0xff | 0xc0..=0xc3 => Some(start),
        0xa0..=0xbf => start.checked_add(usize::from(marker & 0x1f)),
        0x90..=0x9f => sequence_end(bytes, start, usize::from(marker & 0x0f)),
        0x80..=0x8f => map_end(bytes, start, usize::from(marker & 0x0f)),
        0xcc | 0xd0 => start.checked_add(1),
        0xcd | 0xd1 => start.checked_add(2),
        0xce | 0xd2 | 0xca => start.checked_add(4),
        0xcf | 0xd3 | 0xcb => start.checked_add(8),
        0xc4 | 0xd9 => length_prefixed_end(bytes, start, 1),
        0xc5 | 0xda => length_prefixed_end(bytes, start, 2),
        0xc6 | 0xdb => length_prefixed_end(bytes, start, 4),
        0xdc => {
            let payload = start.checked_add(2)?;
            sequence_end(bytes, payload, read_len(bytes, start, 2)?)
        }
        0xdd => {
            let payload = start.checked_add(4)?;
            sequence_end(bytes, payload, read_len(bytes, start, 4)?)
        }
        0xde => {
            let payload = start.checked_add(2)?;
            map_end(bytes, payload, read_len(bytes, start, 2)?)
        }
        0xdf => {
            let payload = start.checked_add(4)?;
            map_end(bytes, payload, read_len(bytes, start, 4)?)
        }
        _ => None,
    }
}

fn read_len(bytes: &[u8], at: usize, width: usize) -> Option<usize> {
    let mut len = 0usize;
    for byte in bytes.get(at..at.checked_add(width)?)? {
        len = len.checked_mul(256)?.checked_add(usize::from(*byte))?;
    }
    Some(len)
}

fn length_prefixed_end(bytes: &[u8], at: usize, width: usize) -> Option<usize> {
    let len = read_len(bytes, at, width)?;
    at.checked_add(width)?.checked_add(len)
}

fn sequence_end(bytes: &[u8], mut at: usize, count: usize) -> Option<usize> {
    for _ in 0..count {
        at = value_end(bytes, at)?;
    }
    Some(at)
}

fn map_end(bytes: &[u8], mut at: usize, count: usize) -> Option<usize> {
    for _ in 0..count {
        at = value_end(bytes, at)?;
        at = value_end(bytes, at)?;
    }
    Some(at)
}

fn map_value_offset(bytes: &[u8], map_at: usize, key_id: u64) -> Option<usize> {
    let (header_len, count) = map_header_at(bytes, map_at)?;
    let mut at = map_at.checked_add(header_len)?;
    for _ in 0..count {
        let (id, key_len) = match *bytes.get(at)? {
            marker @ 0x00..=0x7f => (u64::from(marker), 1),
            0xcc => (u64::from(*bytes.get(at + 1)?), 2),
            0xcd => (
                u64::from(u16::from_be_bytes([
                    *bytes.get(at + 1)?,
                    *bytes.get(at + 2)?,
                ])),
                3,
            ),
            0xce => (
                u64::from(u32::from_be_bytes([
                    *bytes.get(at + 1)?,
                    *bytes.get(at + 2)?,
                    *bytes.get(at + 3)?,
                    *bytes.get(at + 4)?,
                ])),
                5,
            ),
            0xcf => (
                u64::from_be_bytes([
                    *bytes.get(at + 1)?,
                    *bytes.get(at + 2)?,
                    *bytes.get(at + 3)?,
                    *bytes.get(at + 4)?,
                    *bytes.get(at + 5)?,
                    *bytes.get(at + 6)?,
                    *bytes.get(at + 7)?,
                    *bytes.get(at + 8)?,
                ]),
                9,
            ),
            _ => return None,
        };
        if id == key_id {
            return at.checked_add(key_len);
        }
        at = value_end(bytes, at.checked_add(key_len)?)?;
    }
    None
}

/// Parses the map header at `at`: returns its encoded byte length and
/// declared entry count (marker-only parse; no value walking).
fn map_header_at(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let (header_len, count) = match *bytes.get(at)? {
        marker @ 0x80..=0x8f => (1usize, usize::from(marker & 0x0f)),
        0xde => (
            3usize,
            usize::from(u16::from_be_bytes([
                *bytes.get(at + 1)?,
                *bytes.get(at + 2)?,
            ])),
        ),
        0xdf => (
            5usize,
            usize::try_from(u32::from_be_bytes([
                *bytes.get(at + 1)?,
                *bytes.get(at + 2)?,
                *bytes.get(at + 3)?,
                *bytes.get(at + 4)?,
            ]))
            .ok()?,
        ),
        _ => return None,
    };
    Some((header_len, count))
}

/// Parses the map header that follows the byte offset `key_end` (the
/// header of the value of the key that ends there). Returns `(header byte
/// offset, header byte length, declared entry count)`.
fn map_header_after(bytes: &[u8], key_end: usize) -> Option<(usize, usize, usize)> {
    let (header_len, count) = map_header_at(bytes, key_end)?;
    Some((key_end, header_len, count))
}

/// Numeric root entries and request struct fields use unsigned ids. The
/// path [2, 2, 7] uses `DbRequest.Execute` variant id 2, `Execute.batch`
/// field id 2, and `BatchRequest.queries` field id 7 as listed in
/// `wire-dictionary.json` and the declaration-index semantics document.
pub(crate) fn locate_map_header(bytes: &[u8], path: &[u64]) -> Option<(usize, usize, usize)> {
    assert!(
        assert_producer_bytes(bytes),
        "control: locate_map_header only accepts strict numeric producer bytes"
    );
    let mut map_at = 0usize;
    for &key_id in path {
        map_at = map_value_offset(bytes, map_at, key_id)?;
    }
    map_header_after(bytes, map_at)
}

/// Rewrites the numeric map header at `path` to declare `new_len` entries,
/// leaving every payload byte untouched.
pub(crate) fn inflate_declared_map_count(bytes: &[u8], path: &[u64], new_len: usize) -> Vec<u8> {
    let (offset, header_len, _) = locate_map_header(bytes, path).expect("map header located");
    let mut header = if new_len <= usize::from(u16::MAX) {
        let mut map16 = vec![0xde_u8];
        let encoded = u16::try_from(new_len).expect("declared count fits u16");
        map16.extend_from_slice(&encoded.to_be_bytes());
        map16
    } else {
        let mut map32 = vec![0xdf_u8];
        let encoded = u32::try_from(new_len).expect("declared count fits u32");
        map32.extend_from_slice(&encoded.to_be_bytes());
        map32
    };
    let mut out = Vec::with_capacity(bytes.len() - header_len + header.len());
    out.extend_from_slice(&bytes[..offset]);
    out.append(&mut header);
    out.extend_from_slice(&bytes[offset + header_len..]);
    out
}

/// Builds a strict numeric `DbRequest::Execute` whose filter nesting depth
/// is constructed as typed values and encoded by the numeric producer.
pub(crate) fn nested_execute_request(depth: usize) -> Vec<u8> {
    let mut value = FilterValue::Null;
    for _ in 0..depth {
        value = FilterValue::Array(vec![value]);
    }
    let mut b = Batch::new();
    b.id(1);
    let query = Query::from("items")
        .with_scope(fuzz_scope())
        .where_eq("f", value)
        .build()
        .expect("query builder");
    b.query("all", query);
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: String::from("prod"),
        batch: b.build(),
    };
    wire_encode(&req).expect("encode nested request")
}
