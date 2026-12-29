//! HTTP binding wire format and catchable call deadlines.

use crate::gateway::net_gateway::{HttpRequest, HttpResponse, NetGateway, NetGatewayError};
use crate::wasm::bindings::http::{decode_http_request, encode_http_response};
use crate::{FnBatch, FnCtx, FunctionRegistry, Params, WasmEngine, WasmFunction, WasmLimits};
use async_trait::async_trait;
use shamir_types::types::value::QueryValue;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

#[derive(Default)]
struct PendingGateway(AtomicUsize);

#[async_trait]
impl NetGateway for PendingGateway {
    async fn fetch(&self, _request: HttpRequest) -> Result<HttpResponse, NetGatewayError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        std::future::pending().await
    }
}

// The bump allocator puts both returned MessagePack envelopes side by side.
// Prefix them with a two-element array so Rust can assert both actual replies.
const FETCH_WAT: &str = r#"
(module
  (import "shamir_host" "http_fetch" (func $fetch (param i32 i32) (result i64)))
  (memory (export "memory") 1)
  (data (i32.const 0) "\82\a6method\a3GET\a3url\a9http://x/")
  (global $bump (mut i32) (i32.const 1024))
  (func $alloc (export "shamir_alloc") (param $len i32) (result i32)
    (global.get $bump)
    (global.set $bump (i32.add (global.get $bump) (local.get $len))))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (local $start i32)
    (local.set $start (call $alloc (i32.const 1)))
    (i32.store8 (local.get $start) (i32.const 0x92))
    (drop (call $fetch (i32.const 0) (i32.const 26)))
    (drop (call $fetch (i32.const 0) (i32.const 26)))
    (i64.or (i64.shl (i64.extend_i32_u (local.get $start)) (i64.const 32))
            (i64.extend_i32_u (i32.sub (global.get $bump) (local.get $start))))))
"#;

const PARENT_WAT: &str = r#"
(module
  (import "shamir_host" "call" (func $call (param i32 i32 i32 i32) (result i64)))
  (memory (export "memory") 1)
  (data (i32.const 0) "child")
  (data (i32.const 16) "\80")
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (call $call (i32.const 0) (i32.const 5) (i32.const 16) (i32.const 1))))
"#;

async fn assert_fetch_cutoff(parent_limit: Option<Duration>) {
    let engine = Arc::new(WasmEngine::new().unwrap());
    let gateway = Arc::new(PendingGateway::default());
    let registry = Arc::new(FunctionRegistry::new());
    let limits = WasmLimits::default();
    assert_eq!(limits.wall_clock_deadline, Duration::from_secs(30));
    let deadline = parent_limit.unwrap_or(limits.wall_clock_deadline);
    let child = WasmFunction::from_wat(engine.clone(), FETCH_WAT, limits).unwrap();
    registry.register("child", Arc::new(child)).unwrap();
    let entry = if let Some(wall_clock_deadline) = parent_limit {
        let parent = WasmFunction::from_wat(
            engine,
            PARENT_WAT,
            WasmLimits {
                wall_clock_deadline,
                ..WasmLimits::default()
            },
        )
        .unwrap();
        registry.register("parent", Arc::new(parent)).unwrap();
        "parent"
    } else {
        "child"
    };
    let ctx = FnCtx::new()
        .with_registry(registry.clone())
        .with_depth_limit(8)
        .with_net(gateway.clone());
    let started = Instant::now();
    // Paused Tokio advances to the next timer while the gateway stays pending.
    let result = registry
        .invoke(entry, &ctx, &FnBatch::new(), &Params::new())
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= deadline - Duration::from_secs(2) && elapsed < deadline,
        "elapsed: {elapsed:?}"
    );
    let timeout = QueryValue::List(vec![
        QueryValue::Bool(false),
        QueryValue::Str("egress: request timed out: the function is near its time limit".into()),
    ]);
    assert_eq!(result, QueryValue::List(vec![timeout.clone(), timeout]));
    assert_eq!(gateway.0.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn direct_fetch_cutoff_prevents_second_dispatch() {
    assert_fetch_cutoff(None).await;
}

#[tokio::test(start_paused = true)]
async fn nested_fetch_inherits_shorter_parent_deadline() {
    assert_fetch_cutoff(Some(Duration::from_secs(10))).await;
}

#[test]
fn rv_wasm_host_4c69cfe0_response_duplicate_headers_survive_encode() {
    let resp = HttpResponse {
        status: 200,
        headers: vec![
            ("Set-Cookie".to_string(), "a=1".to_string()),
            ("Set-Cookie".to_string(), "b=2".to_string()),
        ],
        body: Vec::new(),
    };

    let val = encode_http_response(resp);
    let map = match &val {
        QueryValue::Map(map) => map,
        other => panic!("expected Map, got {other:?}"),
    };
    let pairs = match map.get("headers") {
        Some(QueryValue::List(items)) => items,
        other => panic!("headers must be a List, got {other:?}"),
    };
    let cookies: Vec<&str> = pairs
        .iter()
        .filter_map(|item| match item {
            QueryValue::List(pair) if pair.len() == 2 => match (&pair[0], &pair[1]) {
                (QueryValue::Str(k), QueryValue::Str(v)) if k == "Set-Cookie" => Some(v.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(cookies, vec!["a=1", "b=2"]);
}

#[test]
fn rv_wasm_host_4c69cfe0_request_duplicate_headers_round_trip() {
    // Note: this test pins DECODER support for the pair-list form only. It
    // passes even with the response ENCODER fix reverted; the discriminating
    // test for the encoder is
    // `rv_wasm_host_4c69cfe0_response_duplicate_headers_survive_encode`.
    // Pair-list form (host-supported) with duplicate names.
    let wire = QueryValue::Map(
        [
            ("method".to_string(), QueryValue::Str("GET".to_string())),
            ("url".to_string(), QueryValue::Str("https://x/".to_string())),
            (
                "headers".to_string(),
                QueryValue::List(vec![
                    QueryValue::List(vec![
                        QueryValue::Str("Set-Cookie".to_string()),
                        QueryValue::Str("a=1".to_string()),
                    ]),
                    QueryValue::List(vec![
                        QueryValue::Str("Set-Cookie".to_string()),
                        QueryValue::Str("b=2".to_string()),
                    ]),
                ]),
            ),
            ("body".to_string(), QueryValue::Bin(Vec::new())),
        ]
        .into_iter()
        .collect(),
    );

    let req = decode_http_request(&wire).expect("decode");
    let cookies: Vec<&(String, String)> = req
        .headers
        .iter()
        .filter(|(k, _)| k == "Set-Cookie")
        .collect();
    assert_eq!(
        cookies,
        vec![
            &("Set-Cookie".to_string(), "a=1".to_string()),
            &("Set-Cookie".to_string(), "b=2".to_string()),
        ]
    );
}
