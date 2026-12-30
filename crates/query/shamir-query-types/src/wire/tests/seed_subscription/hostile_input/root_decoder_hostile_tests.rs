//! Hostile-input lane (task #2132 stage D): the root request and response
//! decoders of the numeric wire codec, numeric and named forms.
//!
//! ROUTING (by declared family/type and codec, never cross-routed, no
//! retry): `DbRequest` frames — fixture vectors (`type == "DbRequest"`) and
//! encoder seeds — go through the production request entrypoint
//! `wire::preflight::request_decode::decode_db_request` (root admission + depth
//! walk + alias caps + strict numeric decode); numeric `DbResponse` frames go
//! through the numeric `wire_decode`; named response frames are explicit
//! refusal probes.
//!
//! Properties per case: (a) an OBSERVED outcome through [`DecoderRunner`] —
//! an accepted value (exhaustively recognized variant + canonical
//! re-encoding + best-effort JSON snapshot) or a typed decode failure; a
//! `Result` is never discarded; (b) no panic escapes and no hang (2 s
//! watchdog; every cap/depth/reject assertion runs through the runner);
//! (c) allocation EVENTS and PEAK LIVE BYTES observed per case through the
//! thread-local test allocator — NO total byte-size cap is asserted (none
//! is documented; see the runner module note).
//!
//! ROUND-TRIP ORACLE: the roots carry no `PartialEq`, so encoder-seed
//! round-trips prove value identity via serde_json snapshots of the
//! ORIGINAL typed value vs the decoded value, plus canonical-byte checks;
//! shared byte-only vectors are checked against the vector-declared variant
//! and canonical bytes only (no independently constructed typed value
//! exists for them).
use crate::batch::BatchLimits;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::preflight::numeric_caps::{AliasCollection, NumericPreflightError};
use crate::wire::preflight::request_decode::{decode_db_request, RequestDecodeError};
use crate::wire::{DbRequest, DbResponse};

use super::cases::{
    deep_nesting_cases, diagnostic_cases, inflated_length_cases, prefix_cases, queries_map_frame,
    random_cases, replacement_cases, trailing_cases,
};
use super::runner::{sweep_summary, Case, Decode, DecoderRunner, Outcome};
use super::seeds::{
    accept_seeds, deep_response_frames, encoder_seeds_named, encoder_seeds_numeric,
    execute_variant_byte, reject_vectors, root_vectors, valid_execute_frame, Codec, RootTy, Seed,
};

// --- decoder entrypoints: each returns an OBSERVED outcome -----------------

fn request_variant_name(request: &DbRequest) -> &'static str {
    match request {
        DbRequest::Ping => "ping",
        DbRequest::WaitForVisibility { .. } => "wait_for_visibility",
        DbRequest::Execute { .. } => "execute",
        DbRequest::CreateScramUser { .. } => "create_scram_user",
        DbRequest::TxBegin { .. } => "tx_begin",
        DbRequest::TxExecute { .. } => "tx_execute",
        DbRequest::TxCommit { .. } => "tx_commit",
        DbRequest::TxRollback { .. } => "tx_rollback",
        DbRequest::Repl(_) => "repl",
        DbRequest::ChangePasswordChallenge { .. } => "change_password_challenge",
        DbRequest::ChangePasswordVerify { .. } => "change_password_verify",
        DbRequest::SetSuperuser { .. } => "set_superuser",
        DbRequest::SetReplicator { .. } => "set_replicator",
        DbRequest::CreateCursor { .. } => "create_cursor",
        DbRequest::FetchNext { .. } => "fetch_next",
        DbRequest::CancelCursor { .. } => "cancel_cursor",
        DbRequest::GetDdlOpStatus { .. } => "get_ddl_op_status",
        DbRequest::Status => "status",
        DbRequest::GetRecord { .. } => "get_record",
        DbRequest::ListAuthKeys { .. } => "list_auth_keys",
        DbRequest::BeginAuthKeyEnrollment { .. } => "begin_auth_key_enrollment",
        DbRequest::AddAuthKey { .. } => "add_auth_key",
        DbRequest::RevokeAuthKey { .. } => "revoke_auth_key",
        DbRequest::Logout { .. } => "logout",
        DbRequest::KickSessions { .. } => "kick_sessions",
        DbRequest::OpenRestSession { .. } => "open_rest_session",
        DbRequest::IssueRestNonces { .. } => "issue_rest_nonces",
    }
}

fn response_variant_name(response: &DbResponse) -> &'static str {
    match response {
        DbResponse::Pong => "pong",
        DbResponse::VisibilityObserved { .. } => "visibility_observed",
        DbResponse::AsOfVisibilityTimeout { .. } => "as_of_visibility_timeout",
        DbResponse::Batch { .. } => "batch",
        DbResponse::UserCreated { .. } => "user_created",
        DbResponse::SuperuserSet { .. } => "superuser_set",
        DbResponse::ReplicatorSet { .. } => "replicator_set",
        DbResponse::ActivityPage { .. } => "activity_page",
        DbResponse::ReadLog { .. } => "read_log",
        DbResponse::ReadAudit { .. } => "read_audit",
        DbResponse::ServerMetrics { .. } => "server_metrics",
        DbResponse::ShapeStatsPage { .. } => "shape_stats_page",
        DbResponse::ShapeStatsReset => "shape_stats_reset",
        DbResponse::Error { .. } => "error",
        DbResponse::TxOpened { .. } => "tx_opened",
        DbResponse::TxBatch { .. } => "tx_batch",
        DbResponse::TxCommitted { .. } => "tx_committed",
        DbResponse::TxRolledBack { .. } => "tx_rolled_back",
        DbResponse::Repl(_) => "repl",
        DbResponse::ChangePasswordChallenge { .. } => "change_password_challenge",
        DbResponse::ChangePasswordOk => "change_password_ok",
        DbResponse::CursorPage { .. } => "cursor_page",
        DbResponse::CursorClosed { .. } => "cursor_closed",
        DbResponse::DdlOpStatus { .. } => "ddl_op_status",
        DbResponse::CancelOutcome { .. } => "cancel_outcome",
        DbResponse::Status { .. } => "status",
        DbResponse::Record { .. } => "record",
        DbResponse::AuthKeysListed { .. } => "auth_keys_listed",
        DbResponse::AuthKeyEnrollmentChallenge { .. } => "auth_key_enrollment_challenge",
        DbResponse::AuthKeyAdded { .. } => "auth_key_added",
        DbResponse::AuthKeyRevoked { .. } => "auth_key_revoked",
        DbResponse::SessionsEnded(_) => "sessions_ended",
        DbResponse::RestSessionOpened { .. } => "rest_session_opened",
        DbResponse::RestNoncesIssued { .. } => "rest_nonces_issued",
        DbResponse::ReadLog { .. } => "read_log",
        DbResponse::ReadAudit { .. } => "read_audit",
        DbResponse::ServerMetrics { .. } => "server_metrics",
    }
}

fn accept(request: &DbRequest) -> Outcome {
    Outcome::Accepted {
        variant: request_variant_name(request),
        canonical: wire_encode(request).expect("accepted request re-encodes"),
        json: serde_json::to_value(request).ok(),
    }
}

/// The production request entrypoint: root admission + depth + caps + strict
/// decode. The exact typed
/// failure taxonomy is preserved in the detail prefix (an exact-variant
/// match maps to a dedicated kind string).
fn decode_request(bytes: &[u8]) -> Outcome {
    match decode_db_request(bytes) {
        Ok(request) => accept(&request),
        Err(error) => Outcome::Rejected {
            detail: format!("{}: {error}", request_error_kind(&error)),
        },
    }
}

/// Exact, exhaustive kind string for a typed [`RequestDecodeError`]; the
/// exact `NumericCaps(AliasCapExceeded(Queries))` variant gets its own kind
/// so tests can match it without a substring heuristic.
fn request_error_kind(error: &RequestDecodeError) -> &'static str {
    match error {
        RequestDecodeError::Root(_) => "root",
        RequestDecodeError::NumericDepth(_) => "numeric_depth",
        RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(
            AliasCollection::Queries,
        )) => "numeric_caps/alias_cap_queries",
        RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(_)) => {
            "numeric_caps/alias_cap_other"
        }
        RequestDecodeError::NumericCaps(_) => "numeric_caps",
        RequestDecodeError::NumericDecode(_) => "numeric_decode",
        RequestDecodeError::TooManyValues => "too_many_values",
    }
}

fn decode_numeric_request(bytes: &[u8]) -> Outcome {
    match wire_decode::<DbRequest>(bytes) {
        Ok(request) => Outcome::Accepted {
            variant: request_variant_name(&request),
            canonical: wire_encode(&request).expect("accepted request re-encodes"),
            json: serde_json::to_value(&request).ok(),
        },
        Err(error) => Outcome::Rejected {
            detail: format!("numeric_wire_decode: {error:?}"),
        },
    }
}

/// Numeric `DbResponse` frames: the numeric root deserializer only.
fn decode_numeric_response(bytes: &[u8]) -> Outcome {
    match wire_decode::<DbResponse>(bytes) {
        Ok(response) => Outcome::Accepted {
            variant: response_variant_name(&response),
            canonical: wire_encode(&response).expect("accepted response re-encodes"),
            json: serde_json::to_value(&response).ok(),
        },
        Err(error) => Outcome::Rejected {
            detail: format!("numeric_wire_decode: {error:?}"),
        },
    }
}

/// Named response frames: the named root deserializer only.
fn decode_named_response(bytes: &[u8]) -> Outcome {
    decode_numeric_response(bytes)
}

/// Route one seed to the decoder declared by its family/type and codec.
fn route_decode(seed: &Seed) -> Decode {
    match (seed.root, seed.codec) {
        (RootTy::Request, Codec::Named) => decode_numeric_request,
        (RootTy::Request, Codec::Numeric) => decode_request,
        (RootTy::Response, Codec::Numeric) => decode_numeric_response,
        (RootTy::Response, Codec::Named) => decode_named_response,
    }
}

// --- case families and sweep bookkeeping -----------------------------------

/// All mutation families for one seed (prefixes incl. the empty prefix,
/// byte replacements, header-aware length inflation, trailing garbage).
fn mutation_families(seed: &Seed) -> Vec<Case> {
    let mut out = prefix_cases(&seed.name, &seed.bytes);
    out.extend(replacement_cases(&seed.name, &seed.bytes));
    out.extend(inflated_length_cases(&seed.name, &seed.bytes));
    out.extend(trailing_cases(&seed.name, &seed.bytes));
    out
}

#[derive(Default)]
struct SweepTotals {
    calls: usize,
    max_events: usize,
    peak_bytes: usize,
    dropped: usize,
    accepted: usize,
    rejected: usize,
}

/// Sweep cases through one decoder entrypoint on the persistent worker;
/// every accepted outcome must be ROUND-TRIP STABLE (re-decoding the
/// canonical re-encoding yields the same variant) — checked on the same
/// watchdog worker.
fn sweep(runner: &DecoderRunner, cases: &[Case], decode: Decode) -> SweepTotals {
    let mut totals = SweepTotals::default();
    for case in cases {
        let (outcome, stats) = runner.run_case(case, decode);
        totals.calls += 1;
        totals.max_events = totals.max_events.max(stats.events);
        totals.peak_bytes = totals.peak_bytes.max(stats.peak_live_bytes);
        totals.dropped += stats.dropped;
        if let Some((variant, canonical, _)) = outcome.as_accepted() {
            totals.accepted += 1;
            let echo = Case {
                name: format!("{}/echo", case.name),
                bytes: canonical.to_vec(),
                offset: None,
                byte: None,
            };
            let (echo_outcome, _) = runner.run_case(&echo, decode);
            match echo_outcome.as_accepted() {
                Some((echo_variant, _, _)) if echo_variant == variant => {}
                other => panic!(
                    "`{}`: re-decoding the canonical re-encoding is not variant-stable \
                     (expected {variant}, got {other:?})",
                    case.name
                ),
            }
        } else {
            totals.rejected += 1;
        }
    }
    totals
}

fn combine(totals: &[SweepTotals]) -> SweepTotals {
    totals.iter().fold(SweepTotals::default(), |mut acc, t| {
        acc.calls += t.calls;
        acc.max_events = acc.max_events.max(t.max_events);
        acc.peak_bytes = acc.peak_bytes.max(t.peak_bytes);
        acc.dropped += t.dropped;
        acc.accepted += t.accepted;
        acc.rejected += t.rejected;
        acc
    })
}

fn assert_volume(totals: SweepTotals, minimum: usize) {
    assert!(
        totals.calls > minimum,
        "case volume collapsed: {}",
        totals.calls
    );
    eprintln!(
        "{}",
        sweep_summary(
            totals.calls,
            totals.max_events,
            totals.peak_bytes,
            totals.dropped
        )
    );
}

fn named_case(name: impl Into<String>, bytes: Vec<u8>) -> Case {
    Case {
        name: name.into(),
        bytes,
        offset: None,
        byte: None,
    }
}

/// Root-only response bytes — numeric and named — always run through the
/// numeric `wire_decode`; named frames are expected to fail, not fabricated
/// refusals.
#[test]
fn root_decoders_survive_hostile_input() {
    let runner = DecoderRunner::new();
    let mut seeds = accept_seeds();
    seeds.extend(encoder_seeds_numeric().into_iter().map(|t| t.seed));
    seeds.extend(encoder_seeds_named().into_iter().map(|t| t.seed));
    let mut routed = Vec::new();
    for seed in &seeds {
        routed.push(sweep(&runner, &mutation_families(seed), route_decode(seed)));
    }
    let free_cases: Vec<Case> = random_cases()
        .into_iter()
        .chain(diagnostic_cases())
        .chain(deep_nesting_cases(execute_variant_byte()))
        .collect();
    routed.push(sweep(&runner, &free_cases, decode_request));
    routed.push(sweep(&runner, &free_cases, decode_numeric_response));
    routed.push(sweep(&runner, &free_cases, decode_named_response));
    assert_volume(combine(&routed), 8_000);
}

/// Shared accept vectors routed by their declared `type`: `DbRequest`
/// vectors through the production entrypoint, `DbResponse` vectors through
/// the numeric decoder. Accept outcomes must match the fixture-declared
/// variant, and every non-nil-form vector must be byte-canonical; nil-form
/// vectors re-encode to their bare-id twin. Shared vectors are byte-only
/// (no independently constructed typed value exists), so identity is
/// variant + canonical bytes — no semantic JSON claim.
#[test]
fn shared_accept_vectors_route_and_round_trip() {
    let vectors = root_vectors();
    let runner = DecoderRunner::new();
    let bare_twin = |v: &super::seeds::RootVector| {
        vectors
            .iter()
            .find(|w| w.kind == "accept" && !w.nil_form && w.ty == v.ty && w.variant == v.variant)
            .unwrap_or_else(|| panic!("`{}`: no bare-id twin", v.name))
    };
    for v in vectors.iter().filter(|v| v.kind == "accept") {
        let decode: Decode = match v.ty.as_str() {
            "DbRequest" => decode_request,
            "DbResponse" => decode_numeric_response,
            other => panic!("unexpected root vector type `{other}`"),
        };
        let (outcome, _) = runner.run_case(&named_case(&v.name, v.bytes.clone()), decode);
        let (variant, canonical, _) = outcome
            .as_accepted()
            .unwrap_or_else(|| panic!("`{}`: accept vector did not decode", v.name));
        let expected = v
            .variant
            .as_deref()
            .unwrap_or_else(|| panic!("`{}`: fixture declares no variant", v.name));
        assert_eq!(variant, expected, "`{}`: decoded variant mismatch", v.name);
        if v.nil_form {
            assert_eq!(
                canonical,
                bare_twin(v).bytes,
                "`{}`: nil-form re-encode must be the bare-id twin `{}`",
                v.name,
                bare_twin(v).name
            );
        } else {
            assert_eq!(canonical, v.canonical, "`{}`: not byte-canonical", v.name);
        }
    }
}

/// Encoder-built seeds round-trip through their OWN codec with BOTH oracles:
/// the decoded value's serde_json snapshot must equal the snapshot of the
/// ORIGINAL typed sample (full-value identity, possible without production
/// changes because every nested payload in these seeds avoids `BatchOp`),
/// and the re-encoding must be byte-identical (canonical stability).
#[test]
fn encoder_seeds_round_trip_value_and_bytes() {
    let runner = DecoderRunner::new();
    let seeds = encoder_seeds_numeric();
    for typed in &seeds {
        let decode = route_decode(&typed.seed);
        let (outcome, _) = runner.run_case(
            &named_case(&typed.seed.name, typed.seed.bytes.clone()),
            decode,
        );
        let (variant, canonical, json) = outcome.as_accepted().unwrap_or_else(|| {
            panic!("`{}`: numeric encoder seed did not decode", typed.seed.name)
        });
        assert_eq!(
            canonical, typed.seed.bytes,
            "`{}`: noncanonical numeric seed",
            typed.seed.name
        );
        let json = json
            .unwrap_or_else(|| panic!("`{}`: JSON snapshot oracle unavailable", typed.seed.name));
        assert_eq!(
            json, &typed.json,
            "`{}`: decoded value differs from original",
            typed.seed.name
        );
        assert!(matches!(
            variant,
            "ping" | "status" | "pong" | "wait_for_visibility" | "batch"
        ));
    }
    for typed in encoder_seeds_named() {
        if typed.seed.root == RootTy::Request && typed.seed.name == "encoder/named/DbRequest::Ping"
        {
            // Hand-built legacy named map for the unit variant, derived from
            // `#[serde(tag = "op", rename_all = "snake_case")]` on
            // `DbRequest`: a one-entry fixmap {"op": "ping"} =
            // 81 a2 6f 70 a4 70 69 6e 67. This is the REAL named shape —
            // distinct from the bare numeric Ping body (0x00) — so the
            // refusal probe actually exercises the named-form refusal
            // boundary rather than re-feeding a numeric frame.
            assert_eq!(
                typed.seed.bytes,
                [0x81, 0xa2, b'o', b'p', 0xa4, b'p', b'i', b'n', b'g'],
                "named unit Ping serializes as the internally-tagged {{\"op\":\"ping\"}} fixmap"
            );
            let (outcome, _) = runner.run_case(
                &named_case(
                    "encoder/named/DbRequest::Ping/refusal-boundary",
                    typed.seed.bytes.clone(),
                ),
                decode_request,
            );
            assert!(
                outcome.is_rejected(),
                "`{}`: named Ping bytes accepted by the production request entrypoint; \
                 design §3 requires no named request acceptor",
                typed.seed.name
            );
            continue;
        }
        let decode: Decode = match typed.seed.root {
            RootTy::Request => decode_numeric_request,
            RootTy::Response => decode_numeric_response,
        };
        let (outcome, _) = runner.run_case(
            &named_case(&typed.seed.name, typed.seed.bytes.clone()),
            decode,
        );
        assert!(
            outcome.is_rejected(),
            "`{}`: named {:?} bytes accepted by its numeric root decoder",
            typed.seed.name,
            typed.seed.root
        );
    }
}

/// Shared reject vectors routed by their declared `type`: every one stays a
/// typed rejection through its own root's decoder — never a success.
#[test]
fn reject_vectors_stay_rejections_through_their_own_root() {
    let runner = DecoderRunner::new();
    let mut calls = 0usize;
    for v in reject_vectors() {
        let decode: Decode = match v.ty.as_str() {
            "DbRequest" => decode_request,
            "DbResponse" => decode_numeric_response,
            other => panic!("unexpected root vector type `{other}`"),
        };
        let (outcome, _) = runner.run_case(&named_case(&v.name, v.bytes.clone()), decode);
        calls += 1;
        assert!(
            outcome.is_rejected(),
            "`{}`: reject vector ACCEPTED by its own root decoder",
            v.name
        );
    }
    assert_eq!(calls, reject_vectors().len(), "reject sweep incomplete");
}

/// REQUEST-SIDE TOMBSTONE COLLISION (fixture-report, not a fixture defect):
/// `dbresponse-reject-error-missing-member` is CORRECTLY labeled a numeric
/// `DbResponse` reject — its `Error` payload (response variant id 14) omits
/// the required `message` member. Its root id 14 is now ALSO a permanently
/// tombstoned DbRequest id, so the production request decoder refuses the
/// same bytes as an invalid identifier instead of decoding a request variant.
/// Both facts are asserted: rejected through the numeric DbResponse decoder
/// AND rejected through the production request entrypoint.
#[test]
fn dbresponse_error_missing_member_is_rejected_by_both_roots() {
    let name = "dbresponse-reject-error-missing-member";
    let vector = reject_vectors()
        .into_iter()
        .find(|v| v.name == name)
        .expect("collision vector present in the shared fixture");
    let runner = DecoderRunner::new();
    let (response_outcome, _) = runner.run_case(
        &named_case(name, vector.bytes.clone()),
        decode_numeric_response,
    );
    assert!(
        response_outcome.is_rejected(),
        "`{name}`: must stay a DbResponse reject (Error payload omits `message`)"
    );
    let (request_outcome, _) =
        runner.run_case(&named_case(name, vector.bytes.clone()), decode_request);
    assert!(
        request_outcome.is_rejected(),
        "`{name}`: the tombstoned request id 14 must be refused by the request decoder"
    );
}

/// The alias-entry ceiling is the documented allocation/count cap
/// (`wire/preflight/numeric_caps.rs`, `MAX_ALIAS_ENTRIES` =
/// `BatchLimits::CEILING.max_queries`), exercised with spec-valid numeric
/// `DbRequest::Execute` frames containing real `QueryEntry` values and no
/// tombstoned BatchRequest member 12. At the cap the frame decodes as Execute
/// with every query retained; one entry above it the verdict is EXACTLY
/// `RequestDecodeError::NumericCaps(NumericPreflightError::AliasCapExceeded(
/// AliasCollection::Queries))` (matched by the dedicated kind string, not a
/// substring). Both verdicts are observed through the watchdog runner.
#[test]
fn alias_cap_on_valid_execute_frames() {
    let cap = BatchLimits::CEILING.max_queries;
    let at_cap = valid_execute_frame(cap);
    let above_cap = valid_execute_frame(cap + 1);
    let runner = DecoderRunner::new();
    let (outcome, _) = runner.run_case(
        &named_case("alias-cap/at-cap", at_cap.clone()),
        decode_request,
    );
    // The design-valid at-cap frame MUST be accepted; a rejection here is a
    // production defect (known: `BatchRequest.name`'s numeric slot and the
    // `result_encoding` member-12 mismatch tombstone the frame). No
    // conditional fallback — the oracle stays strict.
    let (variant, canonical, _) = outcome
        .as_accepted()
        .expect("the cap-sized valid queries map must decode Ok");
    assert_eq!(variant, "execute", "cap-sized frame must decode as Execute");
    assert_eq!(
        canonical, at_cap,
        "at-cap numeric frame must remain byte-canonical; \
         production BatchRequest encoding currently disagrees with its own decode (member 12 / result_encoding)"
    );
    let (outcome, _) = runner.run_case(
        &named_case("alias-cap/above-cap", above_cap),
        decode_request,
    );
    let Outcome::Rejected { detail } = outcome else {
        panic!("the (cap+1) valid queries map must be rejected");
    };
    assert!(
        detail.starts_with("numeric_caps/alias_cap_queries:"),
        "expected EXACTLY NumericCaps(AliasCapExceeded(Queries)), got: {detail}"
    );
    // Declared-count floods (map16/map32 headers declaring far more entries
    // than the frame carries) stay typed rejections under the watchdog.
    for &declared in &[u16::MAX as u32, u32::MAX] {
        let case = named_case(
            format!("alias-flood/declared-{declared:#x}"),
            queries_map_frame(2, declared),
        );
        let (outcome, _) = runner.run_case(&case, decode_request);
        assert!(
            outcome.is_rejected(),
            "declared-{declared:#x} flood must reject"
        );
    }
}

/// Deep nesting is bounded by the documented depth cap
/// (`wire/preflight/raw_cursor.rs`, `MAX_RAW_WIRE_DEPTH`): through the
/// production request entrypoint, above the bound the verdict is exactly a
/// `NumericDepth` rejection; below the bound a bare nesting chain never hits
/// the depth cap. Every verdict is observed through the watchdog runner.
#[test]
fn deep_nesting_is_bounded_by_documented_depth_cap() {
    let cap = crate::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
    let runner = DecoderRunner::new();
    let cases = deep_nesting_cases(execute_variant_byte());
    // ONE watchdog-backed pass: each case is run exactly once and its
    // observed outcome is asserted in the same iteration (no duplicate
    // decode calls from a sweep + re-run).
    let mut calls = 0usize;
    let mut max_events = 0usize;
    let mut peak_bytes = 0usize;
    let mut dropped = 0usize;
    for case in &cases {
        let (outcome, stats) = runner.run_case(case, decode_request);
        calls += 1;
        max_events = max_events.max(stats.events);
        peak_bytes = peak_bytes.max(stats.peak_live_bytes);
        dropped += stats.dropped;
        let depth: usize = case
            .name
            .rsplit('/')
            .next()
            .expect("depth suffix")
            .parse()
            .expect("numeric depth");
        let detail = match &outcome {
            Outcome::Rejected { detail } => detail.as_str(),
            Outcome::Accepted { .. } => "",
        };
        if depth > cap {
            if case.name.starts_with("deep/bare/") {
                // A bare array is refused at the root before the depth walk.
                assert!(
                    matches!(outcome, Outcome::Rejected { .. }),
                    "`{}`: a bare array above the cap must be refused, got: {outcome:?}",
                    case.name
                );
            } else {
                assert!(
                    detail.starts_with("numeric_depth:"),
                    "`{}`: expected NumericDepth above the cap, got: {outcome:?}",
                    case.name
                );
            }
        } else if case.name.starts_with("deep/bare/") {
            assert!(
                !detail.starts_with("numeric_depth:"),
                "`{}`: depth cap fired below the documented bound",
                case.name
            );
        }
    }
    assert_eq!(calls, cases.len(), "deep-nesting sweep incomplete");
    eprintln!("{}", sweep_summary(calls, max_events, peak_bytes, dropped));
}

/// Deep-probe entrypoint for response frames through the numeric decoder.
/// The named legacy frame is deliberately passed to this same numeric decoder
/// and must be refused; the numeric frame retains the real hostile nesting
/// probe.
fn decode_numeric_response_deep_probe(bytes: &[u8]) -> Outcome {
    match wire_decode::<DbResponse>(bytes) {
        Ok(response) => Outcome::Accepted {
            variant: response_variant_name(&response),
            canonical: Vec::new(),
            json: None,
        },
        Err(error) => Outcome::Rejected {
            detail: format!("numeric_wire_decode: {error:?}"),
        },
    }
}

/// Nesting of the deep-response probes: far above the request cap, yet
/// bounded so the recursive `QueryValue` decode stays well inside the
/// runner's 32 MiB worker stack even in an unoptimized build (a stack
/// overflow cannot be caught and would abort the shared test process).
const DEEP_RESPONSE_DEPTH: usize = 4_096;

/// Dedicated deep-response probes: `DbResponse::Batch` frames whose null
/// `QueryResult.value` leaf in `results[OpSlot(0)]` is replaced by a
/// `DEEP_RESPONSE_DEPTH`-level `fixarray(1)` nesting chain. Numeric frames
/// exercise the decoder; named frames must be refused by that numeric decoder.
fn deep_response_probe(codec: Codec, decode: Decode) {
    for frame in deep_response_frames(codec, DEEP_RESPONSE_DEPTH) {
        let runner = DecoderRunner::new();
        let case = named_case(
            format!("deep-response/{codec:?}/{DEEP_RESPONSE_DEPTH}"),
            frame,
        );
        let (outcome, stats) = runner.run_case(&case, decode);
        match &outcome {
            Outcome::Accepted { variant, .. } => {
                assert_eq!(
                    *variant, "batch",
                    "`{}`: deep probe accepted a non-`batch` variant",
                    case.name
                );
            }
            Outcome::Rejected { detail } => {
                assert!(
                    !detail.is_empty(),
                    "`{}`: deep probe rejected without a typed error detail",
                    case.name
                );
            }
        }
        eprintln!(
            "`{}`: outcome {outcome:?}; {}",
            case.name,
            sweep_summary(1, stats.events, stats.peak_live_bytes, stats.dropped)
        );
    }
}

/// One test per codec so that a failure in one cannot mask the other.
#[test]
fn deep_numeric_response_frames_run_through_their_own_decoder() {
    deep_response_probe(Codec::Numeric, decode_numeric_response_deep_probe as Decode);
}

#[test]
fn deep_named_response_frames_run_through_their_own_decoder() {
    for frame in deep_response_frames(Codec::Named, DEEP_RESPONSE_DEPTH) {
        let runner = DecoderRunner::new();
        let case = named_case("deep-response/named/refusal", frame);
        let (outcome, _) = runner.run_case(&case, decode_numeric_response_deep_probe as Decode);
        assert!(
            outcome.is_rejected(),
            "`{}`: named legacy response frame must be refused by numeric decoder",
            case.name
        );
    }
}
