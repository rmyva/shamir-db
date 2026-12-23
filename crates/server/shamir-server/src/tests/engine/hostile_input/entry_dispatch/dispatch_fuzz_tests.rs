//! Native-dispatch hostile-input properties: every mutated request ends
//! in a TYPED handler response — never a panic, hang, or untyped reply —
//! while the unmutated seed reaches the DB layer (`core.rs:556`).
//!
//! INACCESSIBLE COUNTER, disclosed: the decode gate's
//! `decoded_request_count` seam
//! (`engine/db_handler/handler/test_seams.rs:178`) is
//! `pub(in crate::engine::db_handler)` and is reachable only from tests
//! inside that module tree (`engine/db_handler/tests/...`), NOT from this
//! `crate::tests::engine::hostile_input::entry_dispatch` subtree. Production visibility
//! was deliberately NOT widened for these tests, so every assertion here
//! keys on publicly observable handler output (the typed response codes)
//! instead of the counter. Under the fixture (nonexistent database
//! `prod`), the observable mapping is: a body that fails MessagePack
//! decoding must
//! answer only the typed `invalid_request` refusal; a body that decodes
//! to a value whose canonical named re-encoding EQUALS the seed must
//! dispatch exactly like the seed, i.e. the DB layer's `unknown_db`
//! refusal, which maps onto the dedicated `WireFaultCode::UnknownDb`
//! (38) and
//! which is distinguishable from a decoder refusal only by shape (no
//! `grammar_member`), since FK1 §15 removed wire message text; a body that
//! decodes to a DIFFERENT value is a changed VALID request, which the
//! handler may legitimately refuse with any typed code — for example
//! `unsupported_query_version`
//! (`engine/db_handler/repo_admin/execute.rs:84-99`) or `invalid_request`
//! — or answer with another valid typed response (e.g. a changed op).
//! Acceptance of every differing valid request is NOT asserted: refusal
//! with a typed code is lawful handler behaviour.

use super::support::{
    deep_execute_request, deep_execute_request_spliced, dispatch, execute_request, fixture,
    hex_head, session, NESTING_DEPTH,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};

/// Asserts a typed `invalid_request` refusal, naming the case. The
/// decoded-request counter is NOT asserted: it is private to
/// `crate::engine::db_handler` (see module doc) and no lawful test path
/// exists from this subtree.
fn assert_refused(case: &str, req: &[u8], response: &DbResponse) {
    match response {
        DbResponse::Error { fault } => {
            let (code, _message) = crate::db_handler::db_fault_parts(fault);
            assert_eq!(
                code,
                "invalid_request",
                "case {case}: refusal code; hex {}",
                hex_head(req)
            );
        }
        other => panic!(
            "case {case}: expected typed invalid_request refusal, got {other:?}; hex {}",
            hex_head(req)
        ),
    }
}

/// Valid under-gate producer bytes reach the DB layer and stop at its
/// typed database lookup: the fixture database (`prod`) does not exist,
/// so `execute_with_admin_options` answers the DB-layer `unknown_db`
/// refusal (`get_db` refusal, typed `code`). It maps onto the dedicated
/// `WireFaultCode::UnknownDb` (38). Unlike a decoder refusal,
/// this DB-layer lookup refusal carries no `grammar_member`, and since
/// FK1 §15 removed wire message text, that shape is the only observable
/// distinction. No live dictionary incarnation is obtainable for a
/// nonexistent database, so a scope-fence (`AccessDenied`) ending is not
/// reachable through this fixture.
fn assert_db_layer_typed(case: &str, response: &DbResponse) {
    match response {
        DbResponse::Error { fault } => {
            assert_eq!(
                fault.code,
                shamir_query_types::wire::WireFaultCode::UnknownDb,
                "case {case}: valid bytes must reach the DB layer's typed \
                 `unknown_db` refusal (code 38), got {:?}",
                fault.code
            );
            assert!(
                fault.grammar_member.is_none(),
                "case {case}: the DB-layer lookup refusal carries no decoder \
                 grammar member, got {:?}",
                fault.grammar_member
            );
        }
        other => panic!(
            "case {case}: valid bytes must reach the DB layer's typed \
             `unknown_db` refusal, got {other:?}"
        ),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_seed_control_reaches_db_layer() {
    let (handler, session) = fixture().await;
    let seed = execute_request();
    let response = dispatch(&handler, &session, "seed_control", &seed).await;
    assert_db_layer_typed("seed_control", &response);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_every_prefix_and_every_replacement_refuse_typed() {
    let (handler, _session) = fixture().await;
    let seed = execute_request();
    let canonical_seed = seed.clone();
    let mut cases: Vec<(String, Vec<u8>)> = vec![(String::from("empty"), Vec::new())];
    for len in 1..seed.len() {
        cases.push((format!("prefix_{len}"), seed[..len].to_vec()));
    }
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    for byte in REPLACEMENTS {
        for (offset, slot) in seed.iter().enumerate() {
            if *slot == byte {
                continue; // no-op flip: the seed byte already matches
            }
            let mut body = seed.clone();
            body[offset] = byte;
            cases.push((format!("replace_{byte:02x}_{offset}"), body));
        }
    }

    for (case, body) in &cases {
        // The mutation oracle: parse the producer seed replacement first.
        // A MessagePack decode failure must be refused typed
        // (`invalid_request`). A successful decode is classified by its
        // canonical `rmp_serde` named re-encoding: EQUAL to the seed means
        // the body is the same request and must dispatch exactly like the
        // seed (the DB layer's `unknown_db` refusal, mapped onto the
        // dedicated `UnknownDb` code under the fixture, since `prod` is
        // missing);
        // DIFFERENT means a changed VALID request, which may lawfully be
        // refused with any typed code (e.g. `unsupported_query_version`,
        // `engine/db_handler/repo_admin/execute.rs:84-99`, or
        // `invalid_request`)
        // or answered with another valid typed response (e.g. a changed
        // op) — both accepted without further assertion. A panic, a hang,
        // or an untyped reply cannot reach this loop at all: `dispatch`
        // (`support.rs`) is bounded by a watchdog (a timeout panics the
        // test) and decodes every reply as `DbResponse`.
        enum DecodeClass {
            Undecodable,
            SeedEquivalent,
            Changed,
        }
        let class = match wire_decode::<DbRequest>(body) {
            Err(_) => DecodeClass::Undecodable,
            Ok(decoded) => {
                let canonical =
                    wire_encode(&decoded).expect("canonical numeric re-encode of decoded seed");
                if canonical == canonical_seed {
                    DecodeClass::SeedEquivalent
                } else {
                    DecodeClass::Changed
                }
            }
        };
        let response = dispatch(&handler, &session(), case, body).await;
        match (&class, &response) {
            (DecodeClass::Undecodable, DbResponse::Error { fault }) => {
                let code = crate::db_handler::db_fault_label(fault);
                assert_eq!(
                    code,
                    "invalid_request",
                    "case {case}: undecodable mutation must be refused typed; hex {}",
                    hex_head(body)
                );
            }
            (DecodeClass::Undecodable, other) => panic!(
                "case {case}: undecodable mutation must answer the typed invalid_request \
                 refusal, got {other:?}; hex {}",
                hex_head(body)
            ),
            (DecodeClass::SeedEquivalent, DbResponse::Error { fault }) => {
                assert_eq!(
                    fault.code,
                    shamir_query_types::wire::WireFaultCode::UnknownDb,
                    "case {case}: seed-equivalent decode must dispatch exactly like the \
                     seed (the DB layer's typed `unknown_db` refusal, code 38), got \
                     {:?}; hex {}",
                    fault.code,
                    hex_head(body)
                );
                assert!(
                    fault.grammar_member.is_none(),
                    "case {case}: the DB-layer lookup refusal carries no decoder \
                     grammar member, got {:?}; hex {}",
                    fault.grammar_member,
                    hex_head(body)
                );
            }
            (DecodeClass::SeedEquivalent, other) => panic!(
                "case {case}: seed-equivalent decode must dispatch exactly like the seed \
                 (the DB layer's typed `unknown_db` refusal), got {other:?}; \
                 hex {}",
                hex_head(body)
            ),
            // Changed valid request: any typed response is lawful — a
            // typed refusal (`unsupported_query_version`, `invalid_request`,
            // ...) or another valid typed result. Nothing to assert.
            (DecodeClass::Changed, _) => {}
        }
    }
    // Valid control on the SAME handler instance after every refusal.
    let control = dispatch(&handler, &session(), "control_after_refusals", &seed).await;
    assert_db_layer_typed("control_after_refusals", &control);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_bodies_refuse_typed() {
    let (handler, _session) = fixture().await;
    let mut state: u64 = 0x2188_badc0de_u64;
    for index in 0..12 {
        let len = 1 + (state % 128) as usize;
        let body: Vec<u8> = (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state & 0xff) as u8
            })
            .collect();
        let case = format!("random_{index}");
        let response = dispatch(&handler, &session(), &case, &body).await;
        assert_refused(&case, &body, &response);
    }
    // Valid control on the SAME handler instance after the random refusals.
    let seed = execute_request();
    let control = dispatch(&handler, &session(), "control_after_random", &seed).await;
    assert_db_layer_typed("control_after_random", &control);
}

/// An appended full producer-encoded request after a valid one must be
/// refused by the native decode path with the typed `invalid_request`
/// decode error, never silently ignored; the unmodified single request on
/// the same handler keeps its own typed answer (carried in the
/// diagnostics as the baseline code).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn appended_trailing_request_is_refused_as_invalid_request() {
    let (handler, _session) = fixture().await;
    let seed = execute_request();
    // Canonical single-request baseline on the SAME handler; its typed
    // code is carried into every diagnostic below.
    let baseline = dispatch(&handler, &session(), "trailing_baseline", &seed).await;
    let baseline_code = match &baseline {
        DbResponse::Error { fault } => {
            let (code, _message) = crate::db_handler::db_fault_parts(fault);
            code.clone()
        }
        other => panic!(
            "case trailing_baseline: expected a typed error response, got {other:?}; hex {}",
            hex_head(&seed)
        ),
    };
    // Trailing bytes: a full second producer-encoded request appended
    // after the seed — typed producer output, never hand-typed bytes.
    let mut trailing = seed.clone();
    trailing.extend_from_slice(&execute_request());
    let response = dispatch(&handler, &session(), "trailing_bytes", &trailing).await;
    // The appended producer request must be refused as a decode failure
    // (`invalid_request`), NOT silently ignored. The diagnostic reports
    // the observed code and the single-request baseline code so the
    // equality (or its absence) demonstrates whether the appended request
    // influenced the answer at all.
    match &response {
        DbResponse::Error { fault } => {
            let (code, _) = crate::db_handler::db_fault_parts(fault);
            assert_eq!(
                code,
                "invalid_request",
                "trailing_bytes: an appended producer-encoded request must be \
                 refused with invalid_request, but the decoder returned `{code}` while the \
                 unmodified single request answered `{baseline_code}` — the equality delta \
                 demonstrates the appended request was {} by the decoder \
                 (core.rs:564 has no full-consumption check); hex {}",
                if *code == baseline_code {
                    "ignored"
                } else {
                    "not ignored"
                },
                hex_head(&trailing)
            );
        }
        other => panic!(
            "trailing_bytes: expected the typed invalid_request refusal for the \
             appended producer request, got {other:?}; single-request baseline code \
             `{baseline_code}`; hex {}",
            hex_head(&trailing)
        ),
    }
}

/// Worker stack for the depth-10,000 case: the deep request bytes are
/// spliced iteratively from a producer-encoded depth-1 request, so no
/// deep Rust value is built, cloned, serialized or dropped; 64 MiB
/// bounds the shallow encode plus any gate-admitted decode recursion.
const WORKER_STACK_BYTES: usize = 64 * 1024 * 1024;

/// The typed path DOES carry deep nesting: a producer-derived
/// `DbRequest::Execute` whose WHERE filter nests `FilterValue::Array`
/// `NESTING_DEPTH` deep (spliced raw markers) is decoded level by level
/// by `FilterValue`'s `visit_seq` decoder (read/filter_value_decoder.rs:73),
/// with
/// `MAX_FILTER_DEPTH` still enforced AFTER decode, inside the engine's
/// `validate_executable_guards`.
///
/// Stage precision: the native entry (`handler/core.rs`) now runs the
/// iterative full-input/depth extent precheck FIRST — before the
/// alias-cap walk AND before the typed decode — so a body nested past
/// `msgpack_extent::DEFAULT_MAX_DEPTH` is deterministically
/// refused typed at the gate; the recursion never starts. The deep case
/// therefore ASSERTS the typed `nesting_too_deep` refusal (the DB-layer
/// `unknown_db` refusal is no longer reachable at this depth). The
/// decoded-request counter is inaccessible from this subtree (see module
/// doc) and is NOT asserted; the depth guard remains unreachable through
/// this fixture and is NOT asserted here.
///
/// Watchdog: the case runs on a dedicated 64 MiB worker thread (the
/// deep bytes are spliced iteratively, so only the shallow encode and
/// the gate-refused decode remain) and thread completion is awaited
/// through an EXTERNAL bounded channel: the spawner blocks in
/// `recv_timeout(DEEP_BOUND)`; an expiry is a typed test failure. Caveat,
/// disclosed: a Rust thread cannot be forcibly cancelled, so a hung
/// worker keeps running after the watchdog fires — the bound detects the
/// hang, it cannot reclaim the CPU.
#[test]
fn deep_nested_where_value_decodes_within_stack_budget() {
    const DEEP_BOUND: std::time::Duration = std::time::Duration::from_secs(20);
    let (done, worker_finished) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::Builder::new()
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            // Spliced INSIDE the 64 MiB thread: the synchronous shallow
            // encode cannot be preempted by any async watchdog, which is
            // why it runs here; no deep Rust value is ever built.
            let wire = deep_execute_request_spliced(NESTING_DEPTH);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("test runtime")
                    .block_on(async {
                        let (handler, _session) = fixture().await;
                        // Control: the shallow producer request decodes on
                        // the SAME handler and reaches the DB layer
                        // deterministically.
                        let shallow_wire = deep_execute_request(1);
                        let shallow =
                            dispatch(&handler, &session(), "shallow_control", &shallow_wire).await;
                        assert_db_layer_typed("shallow_control", &shallow);
                        // Deep case on the SAME handler: deterministically
                        // refused typed at the entry's extent precheck
                        // (before the recursive alias preflight and
                        // decode) — never an arbitrary error or an
                        // acceptance.
                        let deep = dispatch(&handler, &session(), "nesting_bomb", &wire).await;
                        assert_depth_gate_refusal("nesting_bomb", &wire, &deep);
                    })
            }));
            // Surface any inner panic with case + hex diagnostics intact,
            // then unblock the external watchdog either way.
            if let Err(inner) = result {
                let message = inner
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| inner.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| String::from("non-string nesting worker panic"));
                panic!("nesting worker panicked: {message}");
            }
            done.send(())
                .expect("nesting worker: completion handoff to the external watchdog failed");
        })
        .expect("spawn nesting worker");
    // External bounded watchdog: the spawner waits on the channel, not on
    // the JoinHandle. An expiry is a typed test failure. Caveat: the
    // worker thread cannot be cancelled and keeps running to completion.
    match worker_finished.recv_timeout(DEEP_BOUND) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
            "case nesting_bomb: nesting worker exceeded the {DEEP_BOUND:?} external \
             watchdog deadline; the 64 MiB worker thread cannot be forcibly cancelled \
             and continues to run"
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!(
            "case nesting_bomb: nesting worker thread dropped the completion channel \
             without sending (worker panicked before reporting)"
        ),
    }
    handle.join().expect("nesting worker join");
}

/// Scanner-measured boundary fixtures: the producer request is spliced at a
/// nested filter value and the encoded depth is measured from the body root.
fn cap_boundary_fixtures() -> (Vec<u8>, Vec<u8>) {
    // The probe is deep enough that the spliced branch is the deepest one
    // (a shallow probe is dominated by the default projection branch and
    // would overstate the overhead by one).
    const PROBE_LEVELS: usize = 16;
    let probe = super::support::deep_execute_request_spliced_numeric(PROBE_LEVELS);
    let overhead = shamir_connect::common::msgpack_extent::max_container_depth(&probe)
        .expect("producer probe fixture must scan")
        - PROBE_LEVELS; // the spliced filter arrays are PROBE_LEVELS of the levels
    let cap = shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
    let at_cap = super::support::deep_execute_request_spliced_numeric(cap - overhead);
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&at_cap),
        Some(cap),
        "at-cap fixture must measure EXACTLY the protocol depth"
    );
    let above_cap = super::support::deep_execute_request_spliced_numeric(cap - overhead + 1);
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&above_cap),
        Some(cap + 1),
        "cap+1 fixture must measure EXACTLY one past the protocol depth"
    );
    (at_cap, above_cap)
}

/// Depth refusal: `nesting_too_deep` naming the raw wire bound, so these
/// otherwise-valid producer bytes were refused for their depth alone.
fn assert_depth_gate_refusal(case: &str, req: &[u8], response: &DbResponse) {
    match response {
        DbResponse::Error { fault } => {
            let (code, _message) = crate::db_handler::db_fault_parts(fault);
            assert_eq!(
                (code.as_str(), fault.numeric_limit),
                ("nesting_too_deep", Some(256)),
                "case {case}: expected the typed depth refusal; hex {}",
                hex_head(req)
            );
        }
        other => panic!(
            "case {case}: expected typed nesting_too_deep refusal, got {other:?}; hex {}",
            hex_head(req)
        ),
    }
}

/// At-cap bytes must NOT be refused by the depth gate: if the entrance
/// refuses them at all it must be a LATER typed reason.
fn assert_not_depth_gate(case: &str, req: &[u8], response: &DbResponse) {
    if let DbResponse::Error { fault } = response {
        let (code, _message) = crate::db_handler::db_fault_parts(fault);
        assert_ne!(
            code,
            "nesting_too_deep",
            "case {case}: refused for depth at the bound; hex {}",
            hex_head(req)
        );
    }
}

/// At-cap boundary at the real native entrance: the builder-produced request
/// is measured at 256 containers from the inner body root and reaches DB lookup.
///
/// The 20 s external watchdog cannot preempt a CPU-only loop; a std
/// thread cannot be forcibly cancelled after an expiry (disclosed).
#[test]
fn request_at_encoded_depth_cap_traverses_gate_on_nominal_stack() {
    const DEEP_BOUND: std::time::Duration = std::time::Duration::from_secs(20);
    let (done, worker_finished) = std::sync::mpsc::channel::<()>();
    let handle = std::thread::Builder::new()
        // Matches the nominal production Tokio worker stack (2 MiB): the
        // at-cap decode must be survivable where production runs it.
        .stack_size(2 * 1024 * 1024)
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("case runtime")
                    .block_on(async {
                        let (handler, _session) = fixture().await;
                        let (at_cap, _above_cap) = cap_boundary_fixtures();
                        assert_eq!(
                            shamir_connect::common::msgpack_extent::max_container_depth(&at_cap),
                            Some(256),
                            "named at-cap body must contain 256 physical containers"
                        );
                        let response =
                            dispatch(&handler, &session(), "depth_cap_at", &at_cap).await;
                        assert_db_layer_typed("depth_cap_at", &response);
                        assert_not_depth_gate("depth_cap_at", &at_cap, &response);
                        let (numeric_at_cap, _numeric_above_cap) = numeric_cap_boundary_fixtures();
                        assert_eq!(
                            shamir_connect::common::msgpack_extent::max_container_depth(
                                &numeric_at_cap,
                            ),
                            Some(256),
                            "numeric request body must be exactly 256 containers deep"
                        );
                        let numeric_response = dispatch(
                            &handler,
                            &session(),
                            "numeric_depth_cap_at",
                            &numeric_at_cap,
                        )
                        .await;
                        assert_db_layer_typed("numeric_depth_cap_at", &numeric_response);
                        assert_not_depth_gate(
                            "numeric_depth_cap_at",
                            &numeric_at_cap,
                            &numeric_response,
                        );
                        // Valid control on the SAME handler instance: a
                        // shallow request still decodes and reaches the DB layer.
                        let shallow =
                            deep_execute_request(shamir_query_types::filter::MAX_FILTER_DEPTH);
                        let control =
                            dispatch(&handler, &session(), "control_after_at_cap", &shallow).await;
                        assert_db_layer_typed("control_after_at_cap", &control);
                        let numeric_shallow =
                            shamir_query_types::wire::codec::wire_encode(&DbRequest::Ping)
                                .expect("numeric Ping request");
                        let numeric_control = dispatch(
                            &handler,
                            &session(),
                            "numeric_control_after_at_cap",
                            &numeric_shallow,
                        )
                        .await;
                        assert!(
                            matches!(numeric_control, DbResponse::Pong),
                            "numeric shallow control must dispatch after at-cap request"
                        );
                    })
            }));
            if let Err(inner) = result {
                let message = inner
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| inner.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| String::from("non-string at-cap worker panic"));
                panic!("at-cap worker panicked: {message}");
            }
            done.send(())
                .expect("at-cap worker: completion handoff to the watchdog failed");
        })
        .expect("spawn at-cap worker");
    match worker_finished.recv_timeout(DEEP_BOUND) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
            "case depth_cap_at: worker exceeded the {DEEP_BOUND:?} external watchdog \
             deadline; the worker thread cannot be forcibly cancelled and continues to run"
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!(
            "case depth_cap_at: worker thread dropped the completion channel without \
             sending (worker panicked before reporting)"
        ),
    }
    handle.join().expect("at-cap worker join");
}

/// REAL native dispatch of an UNDER-CAP TRUNCATED request: the bytes are
/// a spliced legal request cut short, so the DEPTH-ONLY gate must NOT
/// refuse them (`depth_exceeds` is false: the cap is never crossed) and
/// the request must reach the LATER stages (alias preflight, strict
/// decoder), which refuse it as `invalid_request` — never as a depth refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn truncated_under_cap_request_reaches_later_decoder_not_the_gate() {
    let (handler, _session) = fixture().await;
    let full = deep_execute_request_spliced(64);
    let truncated = &full[..full.len() / 2];
    assert!(
        !shamir_connect::common::msgpack_extent::depth_exceeds(
            truncated,
            shamir_connect::common::msgpack_extent::DEFAULT_MAX_INPUT,
            shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH,
        ),
        "truncated under-cap bytes must not be a depth decision"
    );
    let response = dispatch(&handler, &session(), "truncated_under_cap", truncated).await;
    match &response {
        DbResponse::Error { fault } => {
            let (code, _message) = crate::db_handler::db_fault_parts(fault);
            assert_eq!(
                code,
                "invalid_request",
                "case truncated_under_cap: expected the typed decode refusal, got {code}; \
                 hex {}",
                hex_head(truncated)
            );
        }
        other => panic!(
            "case truncated_under_cap: expected typed invalid_request refusal, got \
             {other:?}; hex {}",
            hex_head(truncated)
        ),
    }
}

/// Cap+1 boundary: the named and numeric bodies are exactly 257 containers
/// deep; each refusal is typed and followed by a working shallow control.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_above_encoded_depth_cap_refuses_typed_before_recursion() {
    let (handler, _session) = fixture().await;
    let (_at_cap, above_cap) = cap_boundary_fixtures();
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&above_cap),
        Some(257),
        "named over-limit body must contain 257 physical containers"
    );
    let response = dispatch(&handler, &session(), "depth_cap_above", &above_cap).await;
    assert_depth_gate_refusal("depth_cap_above", &above_cap, &response);
    let (numeric_at_cap, numeric_above_cap) = numeric_cap_boundary_fixtures();
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&numeric_at_cap),
        Some(256),
        "numeric at-cap body must contain 256 physical containers"
    );
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&numeric_above_cap),
        Some(257),
        "numeric over-limit body must contain 257 physical containers"
    );
    let numeric_response = dispatch(
        &handler,
        &session(),
        "numeric_depth_cap_above",
        &numeric_above_cap,
    )
    .await;
    assert_depth_gate_refusal(
        "numeric_depth_cap_above",
        &numeric_above_cap,
        &numeric_response,
    );
    let numeric_response = dispatch(
        &handler,
        &session(),
        "numeric_depth_cap_at",
        &numeric_at_cap,
    )
    .await;
    assert_db_layer_typed("numeric_depth_cap_at", &numeric_response);
    let shallow = deep_execute_request(shamir_query_types::filter::MAX_FILTER_DEPTH);
    let control = dispatch(&handler, &session(), "control_after_depth_cap", &shallow).await;
    assert_db_layer_typed("control_after_depth_cap", &control);
    let numeric_depth = shamir_query_types::wire::codec::wire_encode(&DbRequest::Ping)
        .expect("numeric Ping request");
    let encoded_depth = shamir_connect::common::msgpack_extent::max_container_depth(&numeric_depth);
    assert_eq!(encoded_depth, Some(0), "numeric Ping is a scalar root body");
    let numeric_control = dispatch(
        &handler,
        &session(),
        "numeric_control_after_depth_cap",
        &numeric_depth,
    )
    .await;
    assert!(
        matches!(numeric_control, DbResponse::Pong),
        "numeric shallow control must dispatch after refusal"
    );
}

/// Scanner-measured numeric boundary fixtures for the real native entry.
fn numeric_cap_boundary_fixtures() -> (Vec<u8>, Vec<u8>) {
    const PROBE_LEVELS: usize = 16;
    let probe = super::support::deep_execute_request_spliced_numeric(PROBE_LEVELS);
    let overhead = shamir_connect::common::msgpack_extent::max_container_depth(&probe)
        .expect("numeric producer probe fixture must scan")
        - PROBE_LEVELS;
    let cap = shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
    let at_cap = super::support::deep_execute_request_spliced_numeric(cap - overhead);
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&at_cap),
        Some(cap),
        "numeric at-cap fixture must measure exactly 256 containers from the body root"
    );
    let above_cap = super::support::deep_execute_request_spliced_numeric(cap - overhead + 1);
    assert_eq!(
        shamir_connect::common::msgpack_extent::max_container_depth(&above_cap),
        Some(cap + 1),
        "numeric cap+1 fixture must measure exactly 257 containers from the body root"
    );
    (at_cap, above_cap)
}
