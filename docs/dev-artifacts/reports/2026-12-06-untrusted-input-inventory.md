# Untrusted-input inventory for 0.1.0 — 2026-12-06 (#2143)

**Release decision:** Do not count ten passing lanes. At the revisions examined there are eight lane branches with hostile-input test source and two with briefs but no corresponding committed suite. None of that is a CI result. The largest coverage gap by exposure is the HTTP/WebSocket entrance *before* database request decoding. The most important distinction for restore is between testing a file's contents and bounding the read that brings the file into memory.

## Scope and how to read the evidence

**OBSERVED:** implementation baseline `acab175a6`. `Cargo.toml:4` selects `crates/*/*` and `vendor/hnsw_rs`; there are 41 tracked crate manifests under `crates/`. `Cargo.toml:12-14` excludes the TS package from Cargo, not from this inventory. The numeric codec on the wire-integration branches is not the named-only ingress in this checkout. File/line references without a revision refer to the baseline. All paths below are repository-relative.

The inventory follows a boundary through its frame, body, nested encodings and subsequent tree walks where identified. It counts a parser invoked by several wrappers once unless the wrapper has a different budget, grammar or trust boundary. It excludes encoders, generated output, test-only inputs, and scalar field access that doesn't interpret a new representation. Search included `from_slice`, `from_reader`, `deserialize`, `decode`, `from_str`, `parse`, file reads, transport adapters and explicit depth controls. This is a one-pass source review, **not a proof of exhaustiveness**; remaining blind spots are listed at the end.

**Notation:** The crate column is the package name without `shamir-`; paths are relative to that package's root, normally starting with `src/`. Groups: `net` = connect/transport-*, `server` = server/server-security/sync, `client` = client/client-node/client-ts, `foundation` = types/tunables, `storage` = wal/tx, `query` = query-types/funclib, `engine` = db/engine/engine-repo/engine-table/engine-validator, `index` = index/index-core/vector, `wasm` = lang/wasm-host/wasm-admission/sdk. `P/` = `src/security/perimeter/` in server-security; `B/` = `src/sync/durability/backup/`, `S/` = `src/sync/replication_seed/` in sync; `D/` = `src/boot/config/diagnostics/` in server. `MP` = MessagePack; `rmp` below means `rmp-serde` unless otherwise specified. **U = uncovered by the ten lanes in the inspected commits**, not “no tests”. Fixture-only / shared-primitive coverage is explicitly marked. `—` in a limits cell means no additional project limit found at that site, **not** “unbounded in production”.

### OBSERVED: coverage key (test source, not execution)

The short names used in the tables refer to these exact lane files. They are on the indicated refs, not additions to this checkout.

| Key | Inspected lane and evidence | What that evidence buys |
|---|---|---|
| C | `fuzz-conn` `86cc3197d`, `crates/net/shamir-connect/tests/auth/fuzz_connect.rs:294-315` | Actual ticket reader/decryptor and all four envelope decoders. The ticket is **not** a new-lane gap. Authenticated plaintext is a different surface from arbitrary outer bytes. |
| T | `fuzz-conn` same commit, `crates/net/shamir-transport-tcp/tests/framing_hostile.rs:289,322` | Calls both production TCP byte readers. Not an HTTP or WS frame test. |
| H | `fuzz-conn` same commit, `crates/net/shamir-transport-tcp/tests/handshake_wire_hostile.rs:19-24,210-211,330-333` | Four **fixture** DTOs (init/challenge/proof/OK) via `from_slice`; not the production state machine, resume variants, HTTP login or user canonicalization. |
| TS | `fuzz-ts` `fb2c42031`, `crates/client/shamir-client-ts/src/core/support/wire-dict/__tests__/hostile/prng.ts:140-144,174-175`, `hostile-depth.test.ts:54-60` in the same directory | Generic strict value reader and skip path on the dictionary branch. Feeding shared vectors to `decodeGeneric` is not dispatch through a typed root or the ordinary JS network decoder. |
| R? | `fuzz-root` `8c236fc27`, `docs/dev-artifacts/prompts/release/265-fuzz-root-decoder.md:3-13` | Named/numeric roots assigned; inspected local ref is a **brief**, not a hostile-suite commit. No test file to credit. |
| S? | `fuzz-seed` `584252b68`, `docs/dev-artifacts/prompts/release/276-fuzz-replication-seed.md:3-13` | Engine seed installer/stream assigned; inspected local ref is a **brief**. Don't infer live follower event coverage from this name. |
| W | `fuzz-wal` `3073690f8`, `crates/storage/shamir-wal/src/tests/wal_segment/hostile_decoder_tests.rs:407-432`, `hostile_replay_tests.rs:189` alongside it | Entry, frame reader and on-disk replay. Not everything persisted by the transaction system. |
| M | `fuzz-manifest` `a006abb42`, `crates/server/shamir-server/src/boot/config/diagnostics/backup_online/adapter/tests/hostile_input/decode_hostile.rs:112`, `verify_hostile.rs:275` alongside it | Online manifest decode/verification; not a general test of the file system, all version-specific consumers or staged metadata. |
| D | `fuzz-dump` `5d2e4610a`, `crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_dump/tests/hostile_tests.rs:186,237-244,298,380` | Canonical frame/value, streamed dump verification and logical-import refusal. Not equivalent to installation of a replication seed. |
| A | `fuzz-wasm` `a10b1853d`, `crates/wasm/shamir-wasm-admission/src/tests/hostile_input/runner.rs:78`, `mutation_tests.rs:74,137-150` alongside it | `admit_module`, including a Load sample; not the WAT frontend or guest-to-host values. |
| I | `fuzz-index` `24d0311db`, `crates/index/shamir-index-core/src/tests/hostile_input/meta_envelope_hostile_tests.rs:124-127,314`, `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/mutation_matrices.rs:70,93,114` | Envelope and vector manifest/sidecar/chunk. The envelope is generic; a test instantiated with `PersistedIndexes` is not a test for every payload type. |
| V | `fuzz-record` `ef8deadd3`, `crates/foundation/shamir-types/src/codecs/interned/tests/bytes/hostile_input/decoder_hostile_tests.rs:23,68,114-130`, `record_view_hostile_tests.rs:53,91` alongside it | Interned decoder, `InnerValue::from_bytes`, lazy record view. Does not establish client de-interning or every specialization of `Value<Key>`. |

### Shared limits (the stage at which they apply matters)

| Key | Declaration or literal and scope |
|---|---|
| F | `crates/net/shamir-connect/src/common/model/types.rs:109-113,137-145`: `MAX_PRE_AUTH_FRAME` 4 KiB, data 16 MiB, canonical username 255 B, fixed nonce/session widths. `crates/net/shamir-transport-tcp/src/framing.rs:16,80-107`: default 16 MiB; the actual argument controls the read. |
| WS | `crates/net/shamir-transport-ws/src/framing.rs:37,256-311,345-349`: 16 MiB logical default, per-call maximum, control budget 64 frames / 8 KiB. `src/server.rs:67-76` in that crate sets tungstenite **wire** frame and message maxima to logical max + 4. This is not a cap for the HTTP upgrade head. |
| HTTP | `crates/net/shamir-transport-http/src/config.rs:27-45,52-62`: defaults 8,192 head bytes, 64 headers, 5 s head / 30 s body; body cap/budget supplied by listener. `src/server/service.rs:188-200,225-242` checks declared and accumulated body sizes and reserves budget. |
| Q | `crates/query/shamir-query-types/src/ops/batch/req/options/wire_preflight.rs:11,124-127`: preflight caps selected collections using `BatchLimits::CEILING.max_queries` (1,000). `src/ops/batch/req/batch_limits.rs:132-142` also has execution-tree nesting 64, dependency depth 1,000 and total work 1,000,000; these are **not** raw MessagePack deserializer limits. |
| Seed | `crates/server/shamir-sync/src/sync/replication_seed/artifact/encoding/codec.rs:13-16,22-31`: 16 MiB frame, 64 MiB metadata, 64 MiB chunk, 1 TiB artifact; metadata reader also preflights lengths and sets serde depth 64. `validate_lengths.rs:38-40,70-85` alongside it: depth <64 and ≤65,536 elements/pairs, checked against remaining bytes. |
| Dump | Same outer ceilings as Seed. `crates/server/shamir-sync/src/sync/replication_seed/artifact/encoding/canonical.rs:15-17,43-46,62,88` and `canonical_lengths.rs:7-9,66-67,129`: 64 depth, 65,536 members, 64 MiB working budget; length scan before canonical tree/typed parse. |
| Rec | `crates/foundation/shamir-types/src/codecs/interned/messagepack/decode.rs:16,148-155,297-298,313-314`: depth 128, initial reserve limited to remaining bytes. Record view has its own `MAX_MSGPACK_DEPTH` in `src/record_view/lens/error.rs:6`. Generic serde `Value` caps **initial reservation**, not final length, at `SANE_PREALLOC_CAP` = 4,096 (`src/types/value.rs:120,236,259`). |
| Guest | `crates/wasm/shamir-wasm-host/src/wasm/wasm_function/guest_io.rs:13-28`: nonnegative offset/length, end within guest memory before copying. This checks memory extent, not decoded heap size, tree depth or wire-module admission. |

## OBSERVED: network and authentication entries

| Crate | Entry (file:line) | Parser and limits observed | Lane |
|---|---|---|---|
| transport-tcp | `src/framing.rs:80` `read_frame` | Hand-written BE length, F, grows only as bytes arrive | T |
| transport-tcp | `src/framing.rs:135` `read_frame_into` | Same length grammar, caller cap, reusable destination | T |
| server | `src/engine/server/server_launcher/accept_loops.rs:211,261` `accept_loop_ipc` | IPC stream uses `TcpFramer`; F. No separate IPC record format. Socket acceptance itself is not exercised by the TCP lane. | T (reader only) |
| server | `src/engine/server/server_launcher/accept_loops.rs:35,128` `accept_loop_tcp` | TLS then the TCP framer; TLS is parsed by rustls, **before** F | U for TLS; T for inner reader |
| transport-http | `src/server/accept.rs:202,269,319-326` `serve_inner` | TLS if configured, then Hyper HTTP/1; HTTP limits, library TLS limits not checked | U |
| transport-http | `src/framing/scanner.rs:48` `feed` | Incremental raw head, checks byte budget before final `validate_head` at line 114; HTTP | U |
| transport-http | `src/framing/guarded_io.rs:343` `body_envelope` | Fixed/chunked body and trailers; chunk-size line ≤128 B at line 373; trailer byte/count checks at 415,434 | U |
| transport-http | `src/server/service.rs:33` `handle` | Hyper header values, declared/streaming body; HTTP. Admission and body decoding are separate operations. | U |
| transport-http | `src/server/service.rs:419` `auth_header` | Distinguishes missing, single and multiple Authorization fields; HTTP | U |
| server-security | `P/http_rest/gate.rs:110` `bearer` | Splits header scheme/value, validates whitespace before slicing (`:114-126`); HTTP, then token format below | U |
| transport-http | `src/server/routes/login/route_handler.rs:16` `handle_login` | Login head/body; rejects conflicting/duplicate length or transfer headers at 85-112; per-route body limit | U |
| server-security | `src/security/observability/mod.rs:363,618-628` `spawn_with_byte_budget` | Separate Axum health/metrics/info listener; public bind opt-in (`:325-333`); **not** the guarded REST scanner. Library head cap not checked | U |
| transport-ws | `src/server.rs:108` `accept_native_ws` | Tungstenite upgrade, path and subprotocol; WS config for subsequent messages | U |
| transport-ws | `src/server.rs:196` `accept_browser_ws` | Browser upgrade/origin, distinct from token-first HTTP upgrade below; WS | U |
| transport-ws | `src/browser.rs:180` `validate_origin` | Origin header/policy; host ≤253 at `:121` | U |
| transport-ws | `src/framing.rs:227` `ws_recv_into_stream_observing` | Prefixed binary message; compares actual length and cap before copy at `:278-301`; WS | U |
| transport-ws | `src/framing.rs:244` `ws_recv_raw_into_stream_observing` | Raw binary, no inner prefix; same shared reader and controls at `:302-337`; WS | U |
| server-security | `P/http_ws/upgrade.rs:17` `validate_head` | Token WS upgrade headers; HTTP, base64 WebSocket key must decode to 16 B at `:106-109` | U |
| server-security | `P/http_ws/browser/first_frame.rs:15` `read_browser_token` | Hand-written masked WS framing before normal WS read; `FIRST_FRAME_MAX` 256 B, 5 s, ≤8 controls (`:9-12`); exact token size at `:72` | U |
| server-security | `P/http_ws/browser/first_frame.rs:92` `decode_token_map` | Single MP string pair, UTF-8, consumes all bytes; inherits first-frame cap | U |
| server-security | `P/http_login/admission/head.rs:91` `resolve` | Host/Origin/forwarded source; UTF-8, authority, IP/socket parser (`:173,180,234`); HTTP | U |
| server | `src/engine/server/server_launcher/http/proxy.rs:41` `resolve_peer` | Forwarded header/IP grammar; `MAX_FORWARD_HEADER_BYTES` 8 KiB at `:10`, checked addition at `:49` | U |
| server-security | `P/http_login/wire/begin_request.rs:18` `BeginRequest::parse` | Hand-written MP; ≤4,096 B, username ≤255 B at `:19,50`; reader depth 3 | U |
| server-security | `P/http_login/wire/finish_request.rs:13` `FinishRequest::parse` | Hand-written MP; ≤256 B at `:14`; same reader, fixed binary fields | U |
| server-security | `P/http_login/wire/scope.rs:56` `from_scope_bytes` | Canonical length-prefixed scope, ≤512 B, absent or 1–4 databases, re-encoding check at `:57,75-79,98` | U |
| connect | `src/server/auth/token/format.rs:85` `parse_token` | Hand grammar + base64url; exact `TOKEN_LEN` 71 **before** slicing; segment widths at `:10-14` | U |
| connect | `src/server/auth/token/format.rs:28` `TokenId::from_b64` | Exact 22 chars; decode into 16 bytes (`:29-35`) | U |
| connect | `src/common/user/username.rs:37` `from_raw` | PRECIS username; cap on mapped bytes at `:53`, F. Not a cap on all normalization work | U |
| sync | `src/sync/connection/handshake.rs:719` `handle_connection` | F on first read (`:773`); MP classification of resume proof-init/resume at `:797,827` | U |
| sync | `src/sync/connection/handshake.rs:154` `run_handshake` | Actual MP auth-init and client-proof at `:165,302`; F before read; e.g. nonce width checked **after** decode at `:180` | H (fixture only); production U |
| sync | `src/sync/connection/session/scram/resume.rs:28` `run_resume` | MP resume-init at `:37`, F upstream, then nested ticket | U outer; C inner |
| connect | `src/server/state/ticket.rs:130` `TicketWire::from_bytes` | Hand format, 12-byte nonce, u16 ciphertext length, exact total and 16-byte tag at `:131-144` | C |
| connect | `src/server/state/ticket.rs:212` `decrypt_ticket` | Delegates to keyed opener; ciphertext already length-delimited on wire | C |
| connect | `src/server/state/ticket.rs:230` `decrypt_ticket_with_ciphers` | AES-GCM open before typed MP plaintext at `:271`; not a free-form pre-auth plaintext parse | C via wrapper |
| connect | `src/common/messages/envelope.rs:55` `RequestEnvelope::from_msgpack` | Owned MP; no local byte cap, F on network | C |
| connect | `src/common/messages/envelope.rs:138` `RequestEnvelopeView::from_msgpack` | Borrowed MP; session ID checked separately at `:147`; F at native read (`sync/src/sync/connection/request_loop.rs:295,347`) | C |
| connect | `src/common/messages/envelope.rs:177` `ResponseEnvelope::from_msgpack` | Owned MP; — locally | C |
| connect | `src/common/messages/envelope.rs:208` `ErrorEnvelope::from_msgpack` | Owned MP, not the Rust client's typed demultiplexer; — locally | C |

## OBSERVED: database requests, embedded languages and guest ABI

| Crate | Entry (file:line) | Parser and limits observed | Lane |
|---|---|---|---|
| server | `src/engine/db_handler/handler/core.rs:556` `handle_with_request_id` | Native named MP, alias preflight then `DbRequest` serde at `:564-565`; F + Q | U; R? is a different revision |
| server-security | `P/http_rest/executor.rs:227` `execute` | Verified grant, alias preflight then MP at `:232-238`; HTTP + Q; **not JSON** | U |
| sync | `src/sync/connection/token_ws/token_loop.rs:149` `run_token_halves` | Raw WS (`:245`), borrowed envelope (`:278`), then Q and named MP (`:343-350`) | C envelope only; body U |
| query-types | `src/ops/batch/req/options/wire_preflight.rs:124` `validate_request_alias_caps` | rmp + custom serde seed, selected fields and `IgnoredAny` (`:32-45`); Q | U |
| query-types @ `8c236fc27` | `src/wire/preflight/root_sniff.rs:70` `sniff_root` | Hand root classifier; not full deserialization | R? |
| query-types @ `8c236fc27` | `src/wire/preflight/raw_cursor.rs:418` `walk_raw_body` | Raw MP structural walk; `MAX_RAW_WIRE_DEPTH` 256 at `:28` | R? |
| query-types @ `8c236fc27` | `src/wire/preflight/numeric_caps.rs:395` `validate_numeric_request_caps` | Numeric preflight before typed request; do not transfer its checks to named requests | R? |
| query-types @ `8c236fc27` | `src/wire/preflight/request_decode.rs:93` `decode_db_request` | Single sniff; named alias preflight vs numeric caps and strict decode at `:94-103` | R? |
| query-types @ `8c236fc27` | `src/wire/codec/entry.rs:47` `wire_decode<T>` | Strict typed rmp root (including response type); trailing-byte check, not itself the request preflight | R? |
| types | `src/types/basic/base.rs:21` `decode` | `base-x` base58btc to vector; no project input length check in helper | U |
| types | `src/types/basic/base.rs:26` `decode16` | Requires exactly 16 bytes **after** base58 decode (`:27-32`) | U |
| types | `src/types/ids/record_id.rs:170` `RecordId::from_str` | Delegates to `decode16`; application string ID, not raw record MP | U |
| types | `src/types/ids/record_id.rs:139` `RecordId::try_from_bytes` | Raw bytes must already have length 16; no base58 conversion | U |
| funclib | `src/functions/value/encode/core.rs:161-166` `parse_json` scalar | JSON **inside a query argument** → `QueryValue`; serde_json, no project parser limit here | U |
| funclib | `src/functions/text/validate/core.rs:89` `is_text_encoded_str` | Independent hand-written JSON recognizer, `MAX_JSON_DEPTH` 128 at `:106`, object/array guards `:134-145` | U |
| wasm-admission | `src/admit.rs:16` `admit_module` | wasmparser core binary parser + validator; Admission defaults 8 MiB module, 1 MiB function, 500,000 operators/function, block depth 256, further section/count caps at `src/types/limits.rs:62-81`. Load does **not** select these caps (`src/admit.rs:20-30`); components/nested modules rejected at `:43-55` | A |
| wasm-host | `src/wasm/wasm_function/function.rs:42` `from_wat_with_mode` | `wat::parse_str` before binary admission at `:49-51`; — for textual nesting at this entry | U |
| lang | `src/api/compile.rs:28` `compile` | Source lexer/parser, then typed compiler. Source ≤1 MiB, token/node caps 200,000, AST/type depths ≤128 (`src/api/options.rs:63-70`). Has a separate deterministic mutation test `src/api/tests/fuzz_tests.rs:168` | U **by #2132**, not untested |
| wasm-host | `src/compile.rs:705` `compile_rust_source_with_options` | Separate Rust source scan at `:710-718`, external compiler path, timeout argument; compiler internals not checked | U |
| wasm-host | `src/wasm/wasm_function/call_exec.rs:32` `call` | Guest return pair → validated memory slice → MP `QueryValue` at `:239-255`; Guest, Rec reservation only | U |
| engine-validator | `src/validator/codecs/decode.rs:31` `decode_validation_result` | Hand projection of a decoded guest result; allocates errors/path from actual list lengths (`:75-79,104-110`); no separate count cap found | U |
| wasm-host | `src/wasm/bindings/call.rs:24` `decode_guest_params` | MP → params; Guest on import, no local tree cap | U |
| wasm-host | `src/wasm/bindings/db.rs:33` `host_db_get` | Guest key MP at `:59`; Guest | U |
| wasm-host | `src/wasm/bindings/db.rs:89` `host_db_insert` | Guest document MP at `:114`; Guest | U |
| wasm-host | `src/wasm/bindings/db.rs:135` `host_db_query` | Optional MP filter at `:165`; Guest | U |
| db | `src/shamir_db/shamir_db/db/db_gateway.rs:332` `execute` | Guest batch body → rmp `BatchRequest`, then tree visitor at `:334-340`; no local preflight at decode | U |
| wasm-host | `src/wasm/bindings/globals.rs:27` `host_global_set` | Guest MP value at `:60`; Guest | U |
| wasm-host | `src/wasm/bindings/batch.rs:6` `host_batch_put` | Guest MP value at `:23`; Guest | U |
| wasm-host | `src/wasm/bindings/http.rs:124` `host_http_fetch` | MP → `QueryValue` → hand HTTP request projection (`:20,143-145`); Guest | U |
| wasm-host | `src/wasm/bindings/raise.rs:14` `decode_guest_error` | Guest diagnostic string; `MAX_GUEST_ERROR_MESSAGE_BYTES` 1,024 at `:4,18`; enforced on read at `:68` | U |
| sdk | `src/runtime/__rt.rs:23` `decode_params` | MP `Value` inside guest; — locally | U |
| sdk | `src/runtime/__rt.rs:233` `decode_value_bytes` | MP value inside guest; — locally | U |
| sdk | `src/api/db.rs:228` `decode_execute_response` | MP response inside guest; — locally | U |
| sdk | `src/runtime/host_imports.rs:297` `reply` | Typed MP reply variants at `:306,312`; — locally | U |

## OBSERVED: client-side peer and language boundaries

A client receiving an auth challenge is parsing **before verifying its peer**. This is distinct from an unauthenticated client reaching a server. A Node caller-supplied Buffer is a local FFI boundary, not a server listener.

| Crate | Entry (file:line) | Parser and limits observed | Lane |
|---|---|---|---|
| client | `src/client/handshake/scram.rs:43` `run_scram` | MP challenge/OK at `:79,137`; reads capped at F-pre at `:76,134`; KDF parameter limits distinct from decode (`connect/src/common/model/types.rs:123-127`) | H fixture only; production U |
| client | `src/interner_cache/resume/security.rs:81` `read_resume_frame` | Separate BE reader, F-pre before allocation (`:94-101`) | U |
| client | `src/client/handshake/resume.rs:35` `resume_wire_exchange` | MP proof-OK/OK at `:66,84`; preceding reader | U |
| client | `src/client/handshake/resume.rs:154` `resume_wire_exchange_unbound` | MP resume-OK at `:185`; preceding reader | U |
| client | `src/client/handshake/token/login_wire.rs:124` `decode_challenge` | Strict map via `decode_strict` (`:68-82`); 8,192 B HTTP reply upstream, `src/client/handshake/token/login.rs:24,133` | U |
| client | `src/client/handshake/token/login_wire.rs:198` `decode_finish` | Same strict rmp reader, fixed-width binary visitor; `login.rs:187` passes same reply cap | U |
| client | `src/client/handshake/token/bearer.rs:59` `decode_binding` | Strict MP map, exact consumption, SID 32 (`:14,63-69`); `read_binding` handles controls/close at `:80-98` | U |
| client | `src/client/session/mux/reader.rs:63` `decode_frame` | Typed MP demux, called from async reader task at `:156`; not `ResponseEnvelope::from_msgpack` | U |
| client | `src/client/api/request.rs:484` `roundtrip` | Native inner `DbResponse` rmp (`:670,683`), F outer | U |
| client | `src/client/transport/token/http_conn.rs:308` `attempt` | Hyper HTTP reply/body; `MAX_RESPONSE_BODY` 16 MiB, header buffer 64 KiB (`:28-30,449`); login supplies smaller body cap | U |
| client | `src/client/transport/token/status.rs:28` `map_reply` | Successful HTTP reply → MP `DbResponse` at `:35`; HTTP client cap above | U |
| client | `src/client/transport/token/status.rs:63` `map_login_failure` | MP login error; code string limit 64 (`:11`); reply cap above | U |
| client | `src/client/transport/token/status.rs:86` `decode_db_error` | MP error DTO; body cap above | U |
| client | `src/client/transport/token/status.rs:15` `parse_retry_after` | Numeric string, 1–3,600 s policy at `:9-10` | U |
| client @ `8c236fc27` | `src/client/api/codec.rs:25` `decode_db_response` | Sniff failure or named root routes to named rmp; numeric root uses strict `wire_decode`, not the request-only cap preflight | U for client dispatch; R? for shared codec |
| client | `src/interner_cache/ops.rs:719` `try_deintern_map` | Exact rmp decode, depth 128, then RecordView and recursive completion (`:724-735,738-755`) | V for view only; client U |
| client | `src/client/session/mux/export.rs:166` `export_receipt` | Result projected through rmp at `:195`; — | U |
| client | `src/receipts/nested_receipt.rs:104` `decode_nested_transaction` | Nested typed receipt via rmp at `:109`; — | U |
| client | `src/receipts/schema_migration/status.rs:213` `admin_record` | Typed projection via rmp at `:230`; — | U |
| client-node | `src/client.rs:334` `execute` | N-API Buffer snapshotted on JS thread then `spawn_future`, rmp batch at `:343-348`; no frame cap before snapshot here | U |
| client-node | `src/client.rs:366` `repl` | Same pattern, typed replication request at `:371-378` | U |
| client-node | `src/token/http_client.rs:112` `execute` | HTTP binding's own batch Buffer decode at `:122`; not JSON text | U |
| client-ts | `src/core/protocol/protocol.ts:116` `runHandshake` | Peer MP challenge and OK at `:147,188`; uses ordinary framer, not dictionary reader | U |
| client-ts | `src/core/protocol/session/resume.ts:39` `verifyResumeIdentityProof` | MP identity-proof response at `:47` before sending ticket | U |
| client-ts | `src/core/protocol/session/resume.ts:91` `resumeOverLink` | MP resume-OK/error at `:137`; distinct response grammar | U |
| client-ts | `src/core/client/client.ts:262` `readLoop` | MP outer envelope and inner response at `:277,316`; bounds depend on transport | U |
| client-ts | `src/core/protocol/framing.ts:218` `decode` | `@msgpack/msgpack` with `useBigInt64`, no size/depth options supplied (`:219`) | U, not TS |
| client-ts | `src/core/protocol/framing.ts:256` `WsFramer.onBinary` | Checks prefix and equality with actual body before copy/queue at `:260-274`; no local cap check there; constant at `:223` alone is not enforcement | U |
| client-ts | `src/platform/node.ts:193` `NodeIpcSocket.drainFrames` | BE record reassembly, buffer concatenation on data (`:171-175`); waits for declared body, no local maximum comparison at `:195-202` | U |
| client-ts | `src/platform/session/tls-frame-socket.ts:41` `drain` | TLS-chunk reader, rejects zero and >16 MiB (`:45-50`, `src/core/protocol/framing.ts:223`) | U |
| client-ts | `src/platform/plain/plain-frame-socket.ts:42` `drain` | Plain TCP counterpart, same checks (`:46-51`) | U |
| client-ts | `src/core/support/interner-ops.ts:361` `decodeIdKeyedRecord` | Hand bin-key MP map reader recurses at `:372,420`; hands non-map slices to library (`:424-426`); — depth locally | U |
| client-ts | `src/core/support/interner-ops.ts:464` `skipMsgpackValue` | Hand marker/length and nested-container skip for client record bodies; — depth locally | U |
| client-ts | `src/core/protocol/token/ws.ts:18` `decodeTokenBinding` | Ordinary MP then binding shape; token sockets have 16 MiB constants (`src/platform/token/socket-browser.ts:9`, `socket-node.ts:12`) | U |
| client-ts | `src/core/protocol/token/ws.ts:32` `decodeTokenFrame` | Ordinary MP and record check; token socket cap above | U |
| client-ts | `src/core/protocol/token/ws.ts:36` `decodeTokenPush` | Already decoded frame; finite push tags, safe nonnegative integers and optional binary payload; no new byte budget | U |
| client-ts | `src/core/protocol/token/ws.ts:43` `decodeTokenPayload` | Ordinary MP for nested payload, not dictionary `StrictReader` | U |
| client-ts | `src/core/protocol/token/http.ts:78` `request` | Ordinary MP response/error validation at `:134-142`; `MAX_TOKEN_RESPONSE_BYTES` at `:13` | U |
| client-ts | `src/login/core.ts:243` `decodeId` | Hand base64url; validates residual bits and exact decoded width (16) at `:252` | U |
| client-ts | `src/login/protocol.ts:329` `decodeMessage` | Separate bounded MP reader: 4,096 B, depth 32, arrays/maps ≤4,096 (`:268,302,309,330`) | U |
| client-ts @ `fb2c42031` | `src/core/support/wire-dict/primitives/reader.ts:251` `skipValue` | Explicit `MAX_SKIP_DEPTH` 256 (`:122,323`) | TS |
| client-ts @ `fb2c42031` | `src/core/support/wire-dict/primitives/reader.ts:714` `readValue` | Recursive generic value (`:732,821`); do not transfer the skip-only depth limit | TS |
| client-ts @ `fb2c42031` | `src/core/support/wire-dict/root/request.ts:41` `decodeDbRequest` | Typed root over strict primitives; not the generic suite entry | U at root; TS underneath |
| client-ts @ `fb2c42031` | `src/core/support/wire-dict/root/response.ts:25` `decodeDbResponse` | Typed response root; same distinction | U at root; TS underneath |

## OBSERVED: replication, restore, recovery and persistent codecs

| Crate | Entry (file:line) | Parser and limits observed | Lane |
|---|---|---|---|
| sync | `src/sync/replication/follower_loop/loop_body.rs:127` `run_follower_loop_internal` | Live upstream Pull body → `Vec<ReplicatedEvent>` at `:591`; gap handling precedes decode, `:571-585`. Request limit is not a local decoder count check | U |
| sync | `src/sync/replication/transport/seed/terminal.rs:548` `decode_streams` | Publication stream list projected via rmp at `:550`; — | U |
| sync | `src/sync/replication/transport/seed/fence.rs:119` `publications` | rmp scopes at `:150`; — | U |
| sync | `S/verify/verifier.rs:21` `verify` | Seed directory, MP manifest, schema, framed rows; Seed at `:30,88-118,190`; directory walk depth ≤2, ≤1,000,000 entries at `:318,342` | U for verifier; S? concerns installer |
| sync | `S/artifact/encoding/codec.rs:22` `decode<T>` | Seed length preflight, typed rmp, trailing bytes refused; Seed | U as general seed reader |
| sync | `S/artifact/encoding/codec.rs:41` `referenced` | Per-record shape then `InnerValue` decode, ≤16 MiB (`:42-46`); Seed | U |
| sync | `S/artifact/encoding/record_shape.rs:13` `RecordShape::deserialize` | Recursive rmp visitor; sequence/map ≤65,536, rejects duplicate IDs (`:49-71`); caller imposes Seed depth | U |
| sync | `S/install/stream.rs:15` `import` | Dictionary file read/MP decode on blocking pool (`:28-31`); each row frame read on blocking pool then submitted to async writer (`:43-55`); Seed | S?; no test credit |
| sync | `S/install/stream.rs:68` `read_frame` | BE length must be nonzero and ≤`FRAME_LIMIT` before allocation; read exactly that many bytes, MP key/payload pair (`:69-78`); Seed | S?; no test credit |
| engine-repo | `src/seed/install/row.rs:12` `translate_row` | ≤16 MiB, explicit depth 64 before exact-one-map check, remap follows at `:28-36` | S? |
| engine-repo | `src/seed/install/receipt.rs:59` `SeedInstallState::load` | ≤32 KiB before bincode envelope and receipt validation (`:62-70`) | S? |
| engine | `src/repo/instance/seed/install/inventory.rs:32` `load_configs` | Local-ID inventory, 64 MiB before bincode envelope (`:41-46`) | S? |
| engine | `src/repo/instance/seed/install/inventory.rs:61` `load_inventory` | Same byte limit; 65,536-table limit is **after** decode (`:63-70`) | S? |
| engine | `src/repo/instance/seed/install/writer.rs:232` `row` | Install-stream key/payload, then translate/commit; distinct from reading artifact header; see `engine-repo/src/seed/install/row.rs:12-22` | S? |
| sync | `S/artifact/encoding/canonical.rs:43` `decode_canonical_named` | MP structural preflight, canonical node and typed deserialize/re-encoding; Dump | D |
| sync | `S/artifact/logical_dump/codec.rs:31` `decode_header` | Canonical MP then supported-feature/header checks | D via stream |
| sync | `S/artifact/logical_dump/codec.rs:44` `decode_value` | Canonical MP `LogicalValue`; Dump | D |
| sync | `S/artifact/logical_dump/stream/frame.rs:47` `read_frame` | Sequence/checksum frame; declared length, chunk and total artifact checks at `:56-64` | D via stream |
| sync | `S/artifact/logical_dump/stream/reader.rs:28` `DumpReader::new` | Magic/version/prefix/header; Seed/Dump at `:53,83-86` | D via stream |
| sync | `S/artifact/logical_dump/stream/reader.rs:117` `next_item` | Stateful section/item parse and trailer/EOF (`:270`); Dump | D |
| sync | `S/artifact/logical_dump/stream/verify.rs:17` `verify_dump` | Drains streaming reader; lane calls verifier variant on its own revision | D |
| server | `D/logical/logical_import/load/preflight.rs:36` `Preflight::run` | Offline import validation on decoded stream, not authenticated server input; Dump | D |
| server | `D/logical/logical_import/stage/receipt.rs:52` `Receipt::read` | Import retry receipt; whole-file string then serde_json at `:54-59`; — | U |
| sync | `B/online/manifest.rs:138` `decode` | serde_json `Value`, version, typed v1/v2 at `:139-145`; no local byte/count limit | M |
| sync | `B/offline/v2_verify.rs:59` `decode_manifest_v2` | UTF-8, preceding decoder, required sections; no local byte cap | M via verify |
| sync | `B/offline/v2_verify.rs:673` `peek_manifest_format_version` | Separate serde_json `Value` version probe before verification; — | M on verifier path |
| sync | `B/offline.rs:768` `verify_manifest_raw` | v2 dispatch; **v1** fallback is its own `serde_json::from_slice` at `:779`; file wrapper reads to EOF at `:740-758` | M for v2; v1-specific coverage not established |
| sync | `B/restore/classify.rs:40` `classify_snapshot_kind` | Restore classifier independently reads file to string then JSON tree (`:56-59`); no read cap found here | U |
| sync | `B/restore/wire_registry.rs:55` `validate_staged_wire_tables` | Whole file read then rmp staged table-name map at `:57-73`; absent/empty accepted; — | U |
| server | `src/engine/tables_registry.rs:115` `TablesRegistry::open` | Boot reader for same file, rmp at `:122`; — | U |
| server | `src/migrate/backup_gate.rs:23` `assess_backup` | Independent migration backup-manifest JSON decode at `:45`; — | U |
| server | `D/backup_online/schedule/retention/ownership.rs:85` `read_sidecar` | JSON ownership sidecar, `MAX_SIDECAR` 64 KiB at `:15`, enforced by budgeted read at `:90` | U |
| server | `D/backup_online/schedule/retention/preflight.rs:31` `verified_time` | Manifest/retention, ≤16 MiB (`D/backup_online/schedule/retention_pass.rs:46`); subsequent three 100,000-count checks at `:49`. Not general restore caps | M decoder only; retention U |
| sync | `src/format_stamp/io/inspect.rs:27` `inspect` | Reads to EOF **before** calling capped stamp decoder (`:41-46`) | U |
| sync | `src/format_stamp/codec/decode.rs:13` `decode` | Binary header, JSON body, digest; `HEADER_LEN` 18, `TRAILER_LEN` 32, `MAX_BODY_LEN` 65,536 (`src/format_stamp/codec/header.rs:14-18`) | U |
| sync | `src/format_stamp/migration/journal/reader.rs:17` `parse_records_with_prefix` | LF splitting, UTF-8, serde_json per record; whole-file read at `:58-61`, no local line/count cap found | U |
| wal | `src/segment/frame_reader.rs:53` `next` | Frame length/payload/checksum; `MAX_FRAME_BYTES` 64 MiB (`:12`) | W |
| wal | `src/entry/wal_entry_v2.rs:313` `WalEntryV2::decode` | Header/version then legacy or bincode; five-byte minimum, version-specific trailing semantics at `:309-312,325-340`; 64 MiB belongs to file caller | W |
| wal | `src/segment/wal_segment.rs:730` `replay_inner` | File replay `spawn_blocking` at `:737`; 64 MiB per frame, not an aggregate-entry bound | W |
| wal | `src/entry/segment_meta.rs:142` `decode` | Separate WMT sidecar, fixed layout `META_BODY_LEN`/`META_TOTAL_LEN` at `:56-65`; not WAL entry decode | U |
| tx | `src/changefeed/cold/journal.rs:33` `decode_event` | rmp `ChangelogEvent`, not WAL decoder; — | U |
| tx | `src/changefeed/feed/core.rs:423` `read_from_bounded` | Stored event rmp at `:444`; result pagination isn't a recursive decoder guard | U |
| engine-repo | `src/meta/repl/receipt.rs:202` `decode_receipt` | Envelope magic then bincode (`:206-212`); receipt policy 4,096 events / 65,536 ops; `MAX_RECEIPT_BYTES` 8 MiB is explicitly **not enforced by this codec** (`:22-28`) | U |
| engine-repo | `src/meta/repl/bookmark_v3.rs:93` `decode_bookmark_v3` | Version probe + bincode; strict trailing length by re-encoding (`:98-112`) | U |
| index-core | `src/model/meta/meta_envelope.rs:82` `open_accepting` | bincode envelope, accepted versions; no generic depth/byte cap at call | I |
| index-core | `src/model/meta/meta_envelope.rs:99` `open` | bincode envelope, header/payload; no generic depth/byte cap at call | I |
| vector | `src/snapshot/legacy.rs:62` `decode_manifest` | Versioned envelope dispatch; caller checks integrity; no local generic byte limit | I |
| vector | `src/snapshot/legacy.rs:85` `decode_sidecar` | Versioned envelope dispatch; — | I |
| vector | `src/snapshot/load.rs:112` `load_snapshot_with_intent` | Manifest/sidecar, quantization metadata (bincode at `:180`), HNSW reload on blocking pool (`:272,335`) | I for outer snapshot |
| vector | `src/snapshot/load.rs:426` `stream_section_to_file` | bincode chunk, then index/CRC before write (`:452-474`); `src/snapshot/codec.rs:25` 1 MiB is a **writer** chunk size | I |
| vector | `src/snapshot/load.rs:581` `decode_delta_chunk` | bincode `MetaEnvelope<Vec<DeltaOp>>`; `REPLAY_BATCH_LIMIT` 128 (`:35`) is a replay batch, not payload depth/length | U for delta payload |
| hnsw_rs (vendor) | `vendor/hnsw_rs/src/hnswio.rs:430` `load_hnsw` | Vendor graph/data grammar on reload; not the outer chunk codec | U for independent inner parser |
| hnsw_rs (vendor) | `vendor/hnsw_rs/src/hnswio.rs:936` `load_description` | Hand description; two string length checks at `:1014,1029` (256); not a global graph limit | U |
| hnsw_rs (vendor) | `vendor/hnsw_rs/src/hnswio.rs:1118` `load_point_data` | Point data subreader, per-element/aggregate ceilings not checked | U |
| hnsw_rs (vendor) | `vendor/hnsw_rs/src/hnswio.rs:1223` `load_point_graph` | Graph/neighbor subreader; aggregate ceilings not checked | U |
| types | `src/codecs/interned/messagepack/decode.rs:22` `msgpack_to_inner` | Delegates to zero-copy reader; Rec | V |
| types | `src/codecs/interned/messagepack/decode.rs:43` `msgpack_to_inner_zerocopy` | Marker walk; Rec; legacy rmpv path at `:27-35` is test-only | V |
| types | `src/record_view/lens/view.rs:41` `RecordView::new` | Lazy map view; later read/skip at `src/record_view/lens/read_value.rs:13`, `skip.rs:17` enforce Rec. Construction alone is not full validation. | V |
| types | `src/types/value.rs:55` `Value<Key>::from_bytes` | Generic rmp; Rec reservation, not the hand decoder's depth cap | V for `InnerValue`; other roots U |
| types | `src/codecs/basic/messagepack.rs:13` `MessagePackCodec::decode` | Generic rmp; —; root type matters | U |
| types | `src/codecs/basic/bincode.rs:46` `from_bytes<T>` | Generic bincode; explicitly no recursion-depth protection at `:30-33`; actual recursive root/reachability must be shown separately | U |

### Additional persisted subformats

Each row below decodes a nested value or another stored record, not another network listener. **U throughout**: the named lanes don't establish coverage for these concrete payloads. Limits in the table are local; absent an explicit limit at the decode, the backing store size, resolved dependency limits and caller's prior validation are **not checked**, not zero.

| Crate | Entry (file:line) | Decoder; relevant distinction |
|---|---|---|
| index-core | `src/model/meta/index_options.rs:16` `decode` | rmp typed vector options, not envelope header |
| index-core | `src/model/meta/persistence.rs:192` `decode_persisted_indexes_with_version` | Index-specific interpretation of versioned metadata; I only for common envelope |
| index-core | `src/model/meta/persistence.rs:594` `decode_dropping_index2` | Versioned drop tombstones; separate from active-index list |
| index-core | `src/model/meta/persistence.rs:743` `load_renaming_index2` | Legacy bincode tuples at `:752` |
| index | `src/base_index/meta/index_info.rs:197` `decode_bytes` | bincode with legacy shape fallback |
| index | `src/base_index/infra/ddl_op_log.rs:130` `decode_op_status` | Version + bincode DDL status |
| index | `src/base_index/index_manager/flags.rs:106` `load_dropping_set_standalone` | bincode vector, legacy fallback at `:122` |
| index | `src/base_index/index_manager/flags.rs:390` `load_renaming_list` | bincode rename tombstones |
| index | `src/base_index/sorted_index_manager/inner.rs:646` `load` | bincode current/legacy sorted index definitions at `:673-693` |
| index | `src/base_index/sorted_index_manager/ddl.rs:73` `load_dropping_sorted` | bincode identifiers |
| index | `src/base_index/sorted_index_manager/ddl.rs:553` `load_renaming_sorted` | bincode identifier pairs |
| index | `src/base_index/sorted_index_manager/covering.rs:127` `decode_covering_projection` | Fixed prefix followed by rmp projection containing `InnerValue` |
| index | `src/backends/fts_ranked_backend.rs:182` `scan_token_with_values` | bincode posting payload at `:214` |
| engine-table | `src/table_manager/migration/coordinator.rs:261` `load_state` | bincode migration state |
| engine-table | `src/table_manager/migration/shadow_log.rs:64` `decode_entry` | Versioned bincode body; `READ_FROM_PAGE_CAP` at `:85` is not a byte cap |
| engine | `src/tx/replication/follower_durability/receipt/publish.rs:89` `publication_from_receipt` | Inner rmp changelog event |
| engine | `src/tx/drain/drainer/orphan_repair/repair.rs:41` `repair_event` | rmp persisted changelog event |
| engine | `src/tx/recovery/clean_horizon/repair_pending_drain.rs:37` `drain_repair_pending` | rmp persisted changelog event |
| db | `src/shamir_db/shamir_db/catalog/changelog.rs:28` `decode_record_value_query_value` | rmp value conversion at `:42` |
| db | `src/shamir_db/shamir_db/catalog/changelog.rs:63` `decode_record_value_inner` | rmp inner record at `:80`; V for shared type only |
| db | `src/shamir_db/shamir_db/seed/records_codec.rs:15` `decode_schema_records` | rmp schema payload |
| db | `src/shamir_db/shamir_db/seed/subscriptions.rs:9` `check_seed_subscriptions` | Nested rmp subscription and expected value at `:27,42` |
| db | `src/shamir_db/execute/replication_seed/catalogue.rs:36` `streams` | rmp stream descriptors |
| db | `src/shamir_db/execute/replication_seed/control.rs:257` `validate_seed_resume` | Nested rmp binding |
| server | `src/engine/server_meta.rs:374` `get` | rmp generic persistent metadata at `:382`; key-specific readers include secrets/ticket keys/identity at `:511,533,543,551`; audit key checked for exactly 32 B at `:522-529` |
| server-security | `src/security/tokens/store.rs:89` `scan_blocking` | Stored `TokenRecord`, rmp, different from bearer text |
| server-security | `src/security/tokens/store.rs:138` `get_blocking` | Stored `TokenRecord`, rmp |
| server-security | `src/security/tokens/store.rs:285` `scan_locked` | Stored `TokenRecord`, rmp |
| server-security | `src/security/user_directory/directory.rs:160` `migrate_roles_and_warm` | Stored `PersistedUser`, rmp at `:174` |
| server-security | `src/security/user_directory/directory.rs:255` `lookup_roles` | Same DTO at `:260` |
| server-security | `src/security/user_directory/directory.rs:294` `state_by_user_id` | Same DTO at `:297` |
| server-security | `src/security/user_directory/directory.rs:374` `read_modify_write` | Same DTO at `:388` |
| server-security | `src/security/user_directory/directory.rs:422` `resolve_by_principal64` | Same DTO at `:427` |
| server-security | `src/security/user_directory/directory.rs:444` `list_all` | Same DTO at `:451` |
| server-security | `src/security/user_directory/directory.rs:532` `invalidate_all_tickets` | Same DTO at `:548`; unrelated to `TicketWire` |
| server-security | `src/security/user_directory/directory.rs:582` `lookup_by_name` | Same DTO at `:584` |
| server-security | `src/security/user_directory/directory.rs:703` `user_id` | Same DTO at `:705` |
| server-security | `src/security/user_directory/directory/directory_admin.rs:37` `remove` | Same DTO at `:44` |
| server-security | `src/security/user_directory/directory/directory_admin.rs:105` `set_superuser` | Same DTO at `:112` |
| server-security | `src/security/user_directory/directory/directory_admin.rs:159` `set_replicator` | Same DTO at `:166` |
| server-security | `src/security/observability/logging/audit_appender/recovery.rs:242` `line_to_entry` | Delimited text, ints and base64 fields; file scanner limits record at `:600-606`, `connect/src/server/infra/audit_chain.rs:260` `MAX_RECORD_BYTES` |
| server-security | `src/security/observability/logging/audit_appender/recovery.rs:347` `decode_checkpoint` | Separate checkpoint, not audit line/chain decode |
| connect | `src/server/infra/durable_counters.rs:127` `unpack_value` | Two fixed-width integers from stored counter/timestamp, not a ticket |

## OBSERVED: configuration, credentials and interactive text

| Crate | Entry (file:line) | Parser and limits observed | Lane |
|---|---|---|---|
| server | `src/boot/config.rs:454` `Config::from_file` | **KTAV** serde (`:459`, `Cargo.toml:76` in this crate), validation is separate (`:468,483`); no project file-byte/depth cap found at load | U |
| server | `shell/connect/profile.rs:274` `parse_profile` | UTF-8 → KTAV → validated profile; `MAX_PROFILE_BYTES` 16 KiB, field lengths 64/255/1,024 at `:67-71`; enforced during read at `:324-336` | U |
| transport-ipc | `src/endpoint.rs:4` `validate_endpoint` | Configured socket path or pipe name; Unix <104 or <108 bytes, Windows ≤256 UTF-16 units (`:10-21,40,73`) | U |
| server | `src/boot/config.rs:663` `validate_listener` | Socket address `.parse()` at `:688`; after config decode | U |
| server | `src/engine/server/server_launcher/http/proxy.rs:110` `parse_cidr` | Numeric IP and prefix length; config, not network header | U |
| server-security | `P/tls.rs:68` `load_or_generate` | Existing certificate and key read to strings at `:78-79` then PEM helper at `:119`; no file size limit at these reads | U |
| transport-tcp | `src/tls.rs:87` `make_server_config_from_pem` | rustls PKI PEM cert iterator/PKCS#8 key and rustls pair validation; collects chain at `:91-96`, no local chain count | U |
| server | `src/engine/server/server_launcher/http/tls_policy.rs:20` `validate_http_tls` | Local PEM files, leaf fields via `certificate_fields` at `:52`, bounded arithmetic/slicing in DER TLV reader at `:90-115`. Fixed sequence, not an arbitrary recursive ASN.1 walk | U |
| client | `src/client/transport/token/tls.rs:27` `TokenTrust::pem` | PKI PEM slice iterator; no local byte/count cap found | U |
| client | `src/client/transport/token/tls.rs:72` `parse_server_name` | rustls `ServerName::try_from`; dependency limits not checked | U |
| server | `shell/connect/token.rs:449` `read_ca` | Shell file path into client PEM parser; **does** bound CA read at 1 MiB (`:32,461-464`) | U |
| tunables | `src/lib.rs:173` `parse_interner_max_names` | Trim, positive u64 else default `INTERNER_MAX_NAMES` at `:167`; default is not maximum | U |
| tunables | `src/lib.rs:179` `parse_interner_max_name_bytes` | Trim, positive u64 else default `INTERNER_MAX_NAME_BYTES` at `:169` | U |
| tunables | `src/lib.rs:198` `parse_vector_snapshot_delta_threshold` | Trim/parse u64 else default at `:155`; unlike preceding two does not filter zero | U |
| engine-repo | `src/journal/backend/durability_policy/durability_policy/segment_bytes.rs:12` `effective_wal_segment_bytes` | Environment u64 or default; not WAL frame-size check | U |
| wasm-host | `src/wasm/engine/wasm_engine.rs:22` `apply_bench_strategy` | Environment string selection at `:24`; feature/config exposure not established | U |
| server | `src/main.rs:76` `main` | CLI `clap` argv at `:116`; no application-wide argv byte cap identified | U |
| server | `src/boot/policy/token_cli/commands/revoke.rs:11` `parse_id` | Canonical base64url 22 chars →16 bytes and re-encode check at `:12-22` | U |
| server | `shell/parser/run.rs:70` `run_scripted` | Shell argv → clap at `:98`; not the interactive line reader | U |
| server | `shell/parser/run.rs:205` `run_batch` | Command argv → clap at `:211`; — | U |
| server | `shell/parser/input.rs:25` `read_line_bounded` | `LINE_MAX_BYTES` 8 KiB (`:8,76`); oversized line drained | U |
| server | `shell/parser/run.rs:230` `run_interactive` | Bounded line → whitespace tokens → clap (`:251,263`) | U |
| server | `shell/commands/rights/selector.rs:130` `parse_selector` | Resource path grammar; component count ≤`RESOURCE_KINDS.len()` after split, function/table name limits 1,024/244 (`:44,73,144-145`) | U |
| server | `shell/commands/rights/mutate.rs:148` `parse_mode` | One to four octal digits; rejects mode >07777 (`:150-158`) | U |
| server | `shell/commands/activity.rs:196` `parse_exec_id` | Decimal u64, `MAX_ID_DIGITS` 20 (`:52,197`) | U |
| server | `shell/terminal/secret.rs:361` `read_line_bounded` | Secret line distinct from command input; `SECRET_MAX_BYTES` 4,096 (`:44`); environment entry `:318` | U |
| server-security | `src/security/service/bootstrap_stdin.rs:13` `read_password` | Buffered stdin bytes; `MAX_PASSWORD_BYTES` 4,096 (`:9`) | U |

No production **TOML server-config** parse was found. `crates/net/shamir-connect/Cargo.toml:69-71` makes TOML a **dev** dependency; its test vectors are not untrusted requests. JSON *files* are real (manifest, format stamp, receipt, migration journal and ownership sidecar above). Neither this nor support for serde JSON in tests establishes a **JSON network query endpoint**. The three inspected database listeners consume MP. These distinctions matter when selecting seeds.

## Depth and execution context

**OBSERVED** below means a control or call site in source. “Inline in async” means no offload between the cited call and decode; it does not identify an OS thread or measure its stack. Serde is an interface, not a limit. A format reader, a derived visitor and a walk after materialization can have different limits. For default-configured dependencies, “none found locally” means no project-level override found, **not** infinite recursion. Dependency implementation/defaults, including skipped unknown values, were not independently verified. Single fixed-shape records are not inherently recursive merely because bincode reads them.

| Walk and evidence | Bound actually seen | Execution context in source |
|---|---|---|
| Raw login MP `server-security:P/http_login/wire/reader.rs:85,151,158,177` | `depth > 3` refused; maps ≤12, wide array count ≤4 (`:117,138,159`); known-key count before reserve (`:182-185`) | Synchronous reader in async HTTP login route (`transport-http:src/server/routes/login/route_handler.rs:16`) |
| SCRAM/resume/envelope derived MP and ignored fields (`sync:src/sync/connection/handshake.rs:165,302,797,827`; `connect:src/common/messages/envelope.rs:55`) | F limits bytes, not depth; none found locally for serde. Ticket plaintext behind successful AEAD | Connection or client reader task; `fuzz-conn` fixture worker is **not** its production stack |
| Named request serde and alias `Walk`/`IgnoredAny` (`query-types:src/ops/batch/req/options/wire_preflight.rs:22-45,124`); typed batch/query/value visitors (`types:src/types/value.rs:232,253`) | Q applies to selected counts; Rec caps initial reserve. No explicit global deserializer depth setting found at the three server call sites | Inline in async native/REST/token-WS dispatch (`server:src/engine/db_handler/handler/core.rs:556-565`; `server-security:P/http_rest/executor.rs:227-238`; `sync:src/sync/connection/token_ws/token_loop.rs:343-350`) |
| Numeric raw cursor / typed `wire_decode`, R? branch | Raw physical depth 256; no separate explicit depth in generic rmp reader `src/wire/codec/entry.rs:47-56`. Raw and typed guards are not interchangeable | Synchronous on caller; not the baseline server's decoder |
| Filter, FilterValue, SelectExpr (`query-types:src/read/filter/filter_enum.rs:235-251,268-274`); literal conversions (`src/read/filter/filter_value.rs:237-248,266-277`) | First walk uses an **explicit stack**, max 64 at `filter_enum.rs:10`; literal conversion recurses with no local depth argument. These operate on **already decoded** values | Synchronous caller in query processing; caller-specific prior admission not proved for all routes |
| Planner reference/dependency extraction (`query-types:src/ops/batch/plan/planner.rs:328,457,545,631`); schema migration (`src/admin/types/schema_migration/model/admission.rs:49,135`) | Planner `MAX_EXTRACT_DEPTH` 256 at `:74`; schema typed tree 64 depth / 65,536 nodes / 16 MiB (`admission.rs:7-9,146`) | Synchronous planner/validator, not an alternate raw-byte reader |
| JSON query scalar / validation (`funclib:src/functions/value/encode/core.rs:165`; `src/functions/text/validate/core.rs:134,158,191`) | serde_json project override none found; hand recognizer 128. A limit in the recognizer does not constrain serde_json | Synchronous scalar on its query caller |
| JS generic peer MP, strict dictionary `readValue` vs `skipValue`, client de-intern skip/map, login `BoundedReader.value` (client tables above) | Ordinary library default not checked. Dictionary skip 256, not evidence for typed/generic reads. ID-keyed map (`interner-ops.ts:420`) and skip: none found locally. Login 32, enforced during read | JS caller/event loop; e.g. socket callback `src/core/protocol/framing.ts:243-246`. Browser/Node protocol code, not Rust worker |
| Rust peer rmp responses/receipts, `try_deintern_map` then `complete_map` / `complete_value` (`client:src/interner_cache/ops.rs:719-755`) | General serde override none found; map path first enforces 128 and exact consumption. Completion walk has no separate depth counter; `RecordView` skip also guards 128 | Async client task / synchronous projection. Local N-API copies on JS thread, rmp decode in `env.spawn_future` (`client-node:src/client.rs:343-347,371-377`) |
| Interned `decode_value/decode_array/decode_map` (`types:src/codecs/interned/messagepack/decode.rs:148,289,305`); lazy `skip_value/seq/map` (`src/record_view/lens/skip.rs:17,206,214`) | Each checks its own 128 cap. The optional legacy-prefix serde visitor `src/types/value.rs:123-147,283` is recursive but described as for legacy fixtures; production ingress not established | Synchronous engine/client caller. Not a separate thread created by codecs |
| Follower event → record/remap (`sync:src/sync/replication/follower_loop/loop_body.rs:591`; `tx:src/tx/support/id_remap.rs:36,76-96,124-129`) | Outer serde depth override none found. Map/list/set key walks have no local depth cap. On **seed row** path the prior reader enforces 64 (`engine-repo:src/seed/install/row.rs:13-36`); don't transfer it to every follower caller | Follower async loop; installer inline in its caller |
| Seed length walk; generic canonical `Node`, typed payload, logical map/list/set visitor and conversions (`sync:S/artifact/encoding/validate_lengths.rs:38,85`; `canonical.rs:62,86-88,142` in same dir; `S/artifact/logical_dump/content/values/value.rs:109,123`; `conversion.rs:14,62` alongside it) | Seed / Dump; conversions reject depth ≥64. Directory inventory separately rejects depth >2. Envelope length is not the same as logical-value depth | Synchronous `Read`/filesystem caller. Offline async import calls `Preflight::run` directly (`server:D/logical/logical_import/driver.rs:51,63`); not automatically blocking-pool work |
| Manifest JSON tree, typed replay, stamp, JSONL journal, retention sidecar and import receipt (file table) | No project JSON recursion override found; retention budget and stamp header cap are path-specific. Directory walks have their **own** limits: retention `server:D/backup_online/schedule/retention/preflight.rs:16,58`, validation copy `D/backup_online/adapter/port.rs:205-206` (32/64 respectively) | File readers synchronous on caller; staged registry rmp after async file read (`sync:B/restore/wire_registry.rs:57,73`). Exact executor for each maintenance invocation not checked |
| WAL bincode record, meta envelopes and bincode store payloads (file tables); vendor graph records | No general project depth guard found for bincode. Need concrete type analysis before classifying a payload as recursive; vectors of flat records have a count/allocation concern instead | WAL file replay blocking pool (`wal:src/segment/wal_segment.rs:737`); vector chunk and graph on blocking pool (`vector:src/snapshot/load.rs:272,335,452`); generic helpers synchronous on caller |
| Binary WASM structure, source AST/type graph, guest MP → native `QueryValue` and `BatchRequest` | Admission block depth 256, not for Load; nested Wasm modules refused. Language AST/type 128; semantic type traversal separately 32 (`lang:src/sem/types.rs:49`). Guest MP no local depth override found at decode sites; Wasm call depth isn't a serde limit | Admission sync, async gate offloads (`wasm-host:src/wasm/admission/gate/compile_gate.rs:35`); Shamir source dedicated 8 MiB stack (`src/wasm/admission/gate/lang_compile.rs:53,124-133`); result decode inline after async guest call (`src/wasm/wasm_function/call_exec.rs:222,249-255`); SDK parsers inside guest |
| KTAV config/profile and shell output projection (`server:src/boot/config.rs:454-459`, `shell/connect/profile.rs:274-276`, `shell/output.rs:667-672`) | KTAV depth none found locally, profile byte cap only. Shell JSON projection separate hand walk: `MAX_PROJECTION_DEPTH` 32 (`shell/output.rs:16`); credential reflection walk `shell/connect/token.rs:301` has no local limit established | Boot/shell synchronous caller. TOML test-fixture parsing not a production thread |

## INFERRED: priority of uncovered work

Order is by **which peer or file must be trusted first**, then by the kind of invariant worth testing. These are test priorities, not demonstrated vulnerabilities. No input was sent and no allocation, timing, stack overflow or panic was measured.

| Priority | Uncovered rows | Risk to test; evidence that narrows the claim |
|---|---|---|
| 1 — before auth, server | HTTP guard/Hyper, WS upgrade, masked first frame, login map reader, actual SCRAM/resume dispatch | Declared length/count and cursor/index safety at partial reads. Different parsers consume adjacent layers. The HTTP scanner advances once per byte (`scanner.rs:52-65`); **not** evidence of quadratic scanning. Token lengths are checked before indexing and login recursion already has a cap. Exercise those guarantees rather than hypothesizing their absence. |
| 1 — before peer verification, client | Rust resume/binding/challenge; TS platform framing and ordinary MP | Bounded allocation and error handling before peer identity is known. For **local IPC peer** specifically, `client-ts:src/platform/node.ts:174,193-202` copies the buffered prefix on partial arrivals: potential superlinear total copying. Separate from remote TLS and plain TCP chunk queues; no timing result. |
| 2 — post-auth / peer reply | Named requests, typed roots, ordinary JS reply/de-interning, nested receipts, WASM guest inputs, live replication events | Recursion/stack first for hand map walks without a local counter, then count/byte allocation and typed refusal vs index/unwrap failure. A 16 MiB outer message is not an upper bound on decoded heap or visits. Follower Pull is not the seed-file reader. |
| 3 — restore/import/reopen | Restore classifier, v1 verifier, registry, format stamp/journal, install receipts and inventories, index delta/legacy records, HNSW, security stores | Allocation from whole-file reads vs allocation from **declared** counts are separate oracles. Stamp body cap protects decode, not file read. Prefer count/remaining-input consistency and depth checks for concrete recursive payloads; CRC/magic is not a size limit. |
| 4 — operator input / embedding | KTAV, PEM/DER, shell command/secret lines, env, N-API caller buffers | File/Buffer byte budgets and consistent rejection; lower priority for fixed-width numeric/env and canonical token IDs. DER traversal here is fixed-depth with checked slicing, not evidence of unlimited recursion. N-API moves earlier in priority only if the embedding application forwards outside inputs. |

### Recommended further lanes (six, disjoint by implementation path)

Use only output from a producer **in the lane's own crate**; keep inputs in memory or in disposable test fixtures. Start each suite with an accepted encode/decode control. Check typed refusal, bounded retained/peak allocation, completion and clean state after rejection. Do not substitute a passing lower-layer round trip for entering the named consumer.

| Order | Scope (only these paths) | Positive seed producer | Primary oracle |
|---|---|---|---|
| 1 | `crates/net/shamir-transport-http/src/{framing,server}` | Add a crate-local typed HTTP/1 request fixture encoder for fixed and chunked bodies; derive lengths, chunk sizes, headers and trailers from the model. Do **not** copy raw request literals from existing tests. | A split read has the same verdict as a contiguous read; scanner and Hyper agree; refusal releases body-budget reservations. |
| 2 | `crates/server/shamir-server-security/src/security/perimeter/http_login` | Use the crate's typed begin fixture and named-MP encoder (`service/tests/finish_tests.rs:173-185`); serialize a typed finish fixture the same way rather than copying the byte literals at `:94-99`. `wire/scope.rs:27` produces canonical scopes. | Exact field counts, depth, fixed widths and full consumption; rejected input cannot advance the login exchange. |
| 3 | `crates/net/shamir-transport-ws/src` | Capture real `ws_send_sink` and `ws_send_sink_raw` output (`framing.rs:153,97`) in an in-memory peer; emit upgrade requests with the same crate's tungstenite client encoder. | Correct distinction between prefixed and raw modes, frame vs message caps, control-frame termination and clean close. Excludes HTTP-login and token-first grammar. |
| 4 | `crates/client/shamir-client-ts/src/{core/protocol,core/support/interner-ops.ts,platform}` excluding `core/support/wire-dict` | Ordinary `core/protocol/framing.ts:173` `encode`, `WsFramer.send` at `:288`, `core/support/interner-ops.ts:36` `encodeRecordIdMsgpack`. | Peer frames agree across chunk boundaries; track buffered/copied bytes as well as completion. Record nesting and short fields yield protocol errors rather than unchecked JS exceptions. |
| 5 | `crates/wasm/shamir-wasm-host/src/wasm/{bindings,wasm_function}` | Use `wasm_function/guest_io.rs:118` `encode_params` and the host value encoder at `:37-46`; round-trip via an in-process test guest, not a new module-admission suite. | Guest memory extent and host decoded-value budgets remain distinct; typed refusal/trap, no retained host state after failure. |
| 6 | `crates/server/shamir-sync/src/format_stamp` | Stamp encoder `codec/encode.rs:12`; journal writer `migration/journal/writer.rs:84`. Test **both** the byte decoder and the file entry. | File-read budget vs declared body budget; journal must distinguish a damaged last record from corruption in the accepted prefix. |

**Not checked / release handoff:** Current remote refs, unpublished worker changes and CI results were not read; inspect the actual `fuzz-root`/`fuzz-seed` test commits and require CI on the integrated revision before counting them. No dependency sources outside the checkout, Fjall's internal file formats, exhaustive proc-macro/serde expansion, every vendored graph/mmap loader, every scalar grammar, or every recursive execution/formatting helper were traced. The tables identify concrete entry points and controls, not proof that all paths reaching each one carry the same limits. No build, service, test or hostile payload was run for this report.
