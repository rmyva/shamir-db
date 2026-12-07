# Which untrusted-input consumers have hostile-input tests? (#2186)

**Decision:** Keep the server handshake on the work list. `fuzz-synchandshake-2170` decodes the real wire types, but its test never calls the connection handler. Conversely, keep the follower Pull loop **off** that list: its test passes the changed bytes through the real loop, not just a reference decoder. The evidence for both decisions is below.

**CI results were not read.** Coverage here means committed test source that exercises the named consumer, **not** tests that compile, pass, run on every platform, or establish a security bound.

## OBSERVED — denominator and evidence rules

Source: `research-untrusted-inventory-2143` at `8d8a8fe39`, `docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md` (called **I** below). Its implementation baseline is `acab175a6`, except where the crate cell names a revision. There are **137** literal `| U |` cells, **18** other lane cells containing the word `U`, and **43** more rows under “U throughout” (I:246,250–292): **198 distinct consumers**. The ledger includes all three sets, in source order. I:96–100 and I:189–195 are `R?`/`S?`, not `U`; see the brief check after the ledger.

Of the **137 literal U rows, 85 have hostile-call evidence and 52 do not**. The broader ledger adds 6 cited and 12 uncited qualified rows, plus 25 cited and 18 uncited persisted subformats. Across all 198 rows, **116 have a qualifying call and 82 do not**. The six proposed lanes take 48 of those 82; the other 34 are explicitly deferred.

I compared each of the **47 local `fork/fuzz-*` tracking refs** listed in the assignment with its lane brief, searched the lane changes with `git grep` for inventory symbols, and read tests with `git show fork/<lane>:<path>`. For private callbacks, trait dispatch and file loaders I also followed the wrapper on the **same ref**. `none` means no qualifying call found in those lane suites, not “the repository has no test”. A decoder in the harness with the same implementation is not the production function. A valid setup/control, or an unchanged field passed while a different field is being tested, is identified separately rather than credited as a hostile case. No runtime call tracing was done.

**How to locate a citation:** The number in column 1 is the original inventory **line**. Paths in column 3 are reproduced as given there: `P/` = `src/security/perimeter/`, `S/` = `src/sync/replication_seed/`, `B/` = `src/sync/durability/backup/`, `D/` = `src/boot/config/diagnostics/`. A branch key `http` means `fork/fuzz-http-2145`, etc., at the pinned revision in the key below. Evidence paths start at the row's crate root unless a different crate is named before `:`. Crate roots are `crates/<group>/shamir-<crate>/` (including `shamir-client-ts`); groups are the inventory's `net`, `server`, `client`, `foundation`, `storage`, `query`, `engine`, `index`, `wasm`. `hnswio.rs` in evidence means `vendor/hnsw_rs/src/hnswio.rs`. An arrow gives the production call site **after** the test entry, not another test. Where the path is repeated only its filename is used after the arrow.

| Lane keys (each cell: key, branch suffix, tip) | | |
|---|---|---|
| ts 2132 `fb2c42031` | root 2132 `8545d418c` | seed 2132 `397f1a585` |
| conn 2132 `86cc3197d` | wal 2132 `3073690f8` | manifest 2132 `5a24efb52` |
| dump 2132 `fd8398f29` | wasm 2132 `a10b1853d` | index 2132 `b0bbf836e` |
| record 2132 `13c619c0a` | http 2145 `6a463d832` | login 2146 `d9569a945` |
| ws 2147 `a711febb9` | tsproto 2148 `927aa11fa` | wasmhost 2150 `5c485e063` |
| syncstamp 2151 `8942b165a` | restore 2152 `d3911031b` | replreceipt 2153 `b6c8b17a0` |
| vectorload 2154 `a40ef34e0` | secstores 2155 `1f4395672` | idxcore 2156 `729586f64` |
| idxstate 2157 `020b7cb2f` | follower 2158 `2d7905a96` | seedverify 2160 `b39d5e3d8` |
| clientdec 2161 `4724f9cd5` | wsupgrade 2162 `885a23bc3` | tokengrammar 2163 `7ab4da26d` |
| typesid 2164 `d2d939375` | funclib 2165 `93dea4c75` | preflight 2166 `2db11671c` |
| validatordec 2167 `4463001ae` | wsorigin 2168 `c35ee4ab4` | synchandshake 2170 `42d4f5fd3` |
| idxstate2 2171 `8937ee3c0` | hostresolve 2172 `5004901da` | proxyresolve 2173 `2866ea4fe` |
| clientresume 2174 `a10dbe592` | dertls 2176 `1fffaa3b9` | ktav 2177 `c54bfc2b4` |
| shellinput 2178 `008027cf9` | backupgate 2179 `27fc2764c` | pemserver 2180 `b53c04c1b` |
| pemclient 2181 `93d0caeb1` | tunables 2182 `dfe7a88a2` | tlsload 2183 `2a43bca4c` |
| bootstrapstdin 2184 `f079af60a` | ipcendpoint 2185 `4f957dcc1` | |

## OBSERVED — row ledger

| I | Crate | Original entry (path:line and function) | Hostile lane and source of the call, or none |
|---:|---|---|---|
| 52 | server | `src/engine/server/server_launcher/accept_loops.rs:35,128` `accept_loop_tcp` | none (TLS entrance) |
| 53 | transport-http | `src/server/accept.rs:202,269,319-326` `serve_inner` | none |
| 54 | transport-http | `src/framing/scanner.rs:48` `feed` | http `src/server/tests/hostile_input/matrix_tests.rs:62,68,70` |
| 55 | transport-http | `src/framing/guarded_io.rs:343` `body_envelope` | http `src/server/tests/hostile_input/continuation_tests.rs:394,403,413` guarded read → `src/framing/guarded_io.rs:654` |
| 56 | transport-http | `src/server/service.rs:33` `handle` | http `src/server/tests/hostile_input/support/parser_ref.rs:500` |
| 57 | transport-http | `src/server/service.rs:419` `auth_header` | none for hostile Authorization values; http calls it on the body-test path (see below) |
| 58 | server-security | `P/http_rest/gate.rs:110` `bearer` | wsupgrade `P/http_rest/tests/hostile_input/bearer.rs:162` |
| 59 | transport-http | `src/server/routes/login/route_handler.rs:16` `handle_login` | none |
| 60 | server-security | `src/security/observability/mod.rs:363,618-628` `spawn_with_byte_budget` | none |
| 61 | transport-ws | `src/server.rs:108` `accept_native_ws` | ws `tests/hostile/handshake_hostile.rs:137`; wsorigin `src/tests/origin_hostile/handshake_hostile.rs:94` |
| 62 | transport-ws | `src/server.rs:196` `accept_browser_ws` | ws `tests/hostile/handshake_hostile.rs:191,216`; wsorigin `src/tests/origin_hostile/handshake_hostile.rs:92` |
| 63 | transport-ws | `src/browser.rs:180` `validate_origin` | wsorigin `src/tests/origin_hostile/origin_validate.rs:221,501`; ws `tests/hostile/handshake_hostile.rs:216` → `src/server.rs:230` |
| 64 | transport-ws | `src/framing.rs:227` `ws_recv_into_stream_observing` | ws `tests/hostile/framing_hostile.rs:437` (control frames) |
| 65 | transport-ws | `src/framing.rs:244` `ws_recv_raw_into_stream_observing` | ws `tests/hostile/framing_hostile.rs:554` |
| 66 | server-security | `P/http_ws/upgrade.rs:17` `validate_head` | wsupgrade `P/http_ws/tests/hostile_input/upgrade_head.rs:84,494` |
| 67 | server-security | `P/http_ws/browser/first_frame.rs:15` `read_browser_token` | wsupgrade `P/http_ws/tests/hostile_input/first_frame.rs:208,393` |
| 68 | server-security | `P/http_ws/browser/first_frame.rs:92` `decode_token_map` | wsupgrade `P/http_ws/tests/hostile_input/first_frame.rs:208,256` → `P/http_ws/browser/first_frame.rs:71` (payload, not just frame length) |
| 69 | server-security | `P/http_login/admission/head.rs:91` `resolve` | hostresolve `P/http_login/admission/tests/hostile_input/harness.rs:103` (`policy.resolve`, not the test helper of the same name) |
| 70 | server | `src/engine/server/server_launcher/http/proxy.rs:41` `resolve_peer` | proxyresolve `src/engine/server/server_launcher/http/tests/hostile_peer_tests.rs:302-303` |
| 71 | server-security | `P/http_login/wire/begin_request.rs:18` `BeginRequest::parse` | login `P/http_login/wire/tests/hostile/begin_hostile.rs:130` |
| 72 | server-security | `P/http_login/wire/finish_request.rs:13` `FinishRequest::parse` | login `P/http_login/wire/tests/hostile/finish_hostile.rs:75` |
| 73 | server-security | `P/http_login/wire/scope.rs:56` `from_scope_bytes` | login `P/http_login/wire/tests/hostile/support.rs:685` |
| 74 | connect | `src/server/auth/token/format.rs:85` `parse_token` | tokengrammar `src/server/tests/hostile_input/token.rs:24` |
| 75 | connect | `src/server/auth/token/format.rs:28` `TokenId::from_b64` | tokengrammar `src/server/tests/hostile_input/token.rs:227,287` |
| 76 | connect | `src/common/user/username.rs:37` `from_raw` | tokengrammar `src/server/tests/hostile_input/username.rs:8`; login `server-security:P/http_login/wire/tests/hostile/begin_hostile.rs:130` → `P/http_login/wire/begin_request.rs:53` |
| 77 | sync | `src/sync/connection/handshake.rs:719` `handle_connection` | none |
| 78 | sync | `src/sync/connection/handshake.rs:154` `run_handshake` | none |
| 79 | sync | `src/sync/connection/session/scram/resume.rs:28` `run_resume` | none (outer exchange) |
| 92 | server | `src/engine/db_handler/handler/core.rs:556` `handle_with_request_id` | none |
| 93 | server-security | `P/http_rest/executor.rs:227` `execute` | none |
| 94 | sync | `src/sync/connection/token_ws/token_loop.rs:149` `run_token_halves` | none |
| 95 | query-types | `src/ops/batch/req/options/wire_preflight.rs:124` `validate_request_alias_caps` | preflight `src/ops/batch/core/tests/preflight_hostile_tests.rs:475`; root `src/wire/tests/hostile_input/root_decoder_hostile_tests.rs:127` → `src/wire/preflight/request_decode.rs:97` (named arm only) |
| 101 | types | `src/types/basic/base.rs:21` `decode` | typesid `src/types/basic/base/hostile_input/base_hostile_tests.rs:211` |
| 102 | types | `src/types/basic/base.rs:26` `decode16` | typesid `src/types/basic/base/hostile_input/base_hostile_tests.rs:224` |
| 103 | types | `src/types/ids/record_id.rs:170` `RecordId::from_str` | typesid `src/types/ids/record_id/hostile_input/from_str_hostile_tests.rs:216` |
| 104 | types | `src/types/ids/record_id.rs:139` `RecordId::try_from_bytes` | typesid `src/types/ids/record_id/hostile_input/try_from_bytes_tests.rs:84` |
| 105 | funclib | `src/functions/value/encode/core.rs:161-166` `parse_json` scalar | funclib `src/functions/value/encode/tests/hostile_input/mutation_lattice.rs:25` (registry call) |
| 106 | funclib | `src/functions/text/validate/core.rs:89` `is_text_encoded_str` | funclib `src/functions/text/validate/tests/hostile_input/differential.rs:24` → `src/functions/text/validate/core.rs:373-375` (`is_json`) |
| 108 | wasm-host | `src/wasm/wasm_function/function.rs:42` `from_wat_with_mode` | none for hostile WAT syntax |
| 109 | lang | `src/api/compile.rs:28` `compile` | none in the named lanes; existing compiler mutation suite, below |
| 110 | wasm-host | `src/compile.rs:705` `compile_rust_source_with_options` | none |
| 111 | wasm-host | `src/wasm/wasm_function/call_exec.rs:32` `call` | wasmhost `src/tests/hostile_guest/wasm_function/result_depth_tests.rs:95` |
| 112 | engine-validator | `src/validator/codecs/decode.rs:31` `decode_validation_result` | validatordec `src/validator/tests/codecs/hostile_input/mutation_tests.rs:264,282` |
| 113 | wasm-host | `src/wasm/bindings/call.rs:24` `decode_guest_params` | wasmhost `src/tests/hostile_guest/bindings/decode_params_tests.rs:23` |
| 114 | wasm-host | `src/wasm/bindings/db.rs:33` `host_db_get` | wasmhost `src/tests/hostile_guest/wasm_function/import_refusal_tests.rs:132,291-292` → `src/wasm/wasm_function/linker.rs:50` |
| 115 | wasm-host | `src/wasm/bindings/db.rs:89` `host_db_insert` | wasmhost `src/tests/hostile_guest/wasm_function/import_refusal_tests.rs:132,309-310` → `src/wasm/wasm_function/linker.rs:53` |
| 116 | wasm-host | `src/wasm/bindings/db.rs:135` `host_db_query` | wasmhost `src/tests/hostile_guest/wasm_function/import_refusal_tests.rs:132,329-330` → `src/wasm/wasm_function/linker.rs:56` |
| 117 | db | `src/shamir_db/shamir_db/db/db_gateway.rs:332` `execute` | none |
| 118 | wasm-host | `src/wasm/bindings/globals.rs:27` `host_global_set` | wasmhost `src/tests/hostile_guest/wasm_function/import_refusal_tests.rs:132,239-240` → `src/wasm/wasm_function/linker.rs:32` |
| 119 | wasm-host | `src/wasm/bindings/batch.rs:6` `host_batch_put` | wasmhost `src/tests/hostile_guest/wasm_function/import_refusal_tests.rs:132,201-202` → `src/wasm/wasm_function/linker.rs:26` |
| 120 | wasm-host | `src/wasm/bindings/http.rs:124` `host_http_fetch` | wasmhost `src/tests/hostile_guest/wasm_function/import_refusal_tests.rs:132,365` → `src/wasm/wasm_function/linker.rs:62` |
| 121 | wasm-host | `src/wasm/bindings/raise.rs:14` `decode_guest_error` | wasmhost `src/tests/hostile_guest/bindings/decode_error_tests.rs:36,116` |
| 122 | sdk | `src/runtime/__rt.rs:23` `decode_params` | none |
| 123 | sdk | `src/runtime/__rt.rs:233` `decode_value_bytes` | none |
| 124 | sdk | `src/api/db.rs:228` `decode_execute_response` | none |
| 125 | sdk | `src/runtime/host_imports.rs:297` `reply` | none |
| 133 | client | `src/client/handshake/scram.rs:43` `run_scram` | none |
| 134 | client | `src/interner_cache/resume/security.rs:81` `read_resume_frame` | clientresume `src/interner_cache/resume/hostile_input/frame_reader_hostile.rs:146`; clientdec `src/client/session/mux/hostile_input/tests.rs:62` |
| 135 | client | `src/client/handshake/resume.rs:35` `resume_wire_exchange` | clientresume `src/client/handshake/tests/resume_hostile/exchange_hostile.rs:394,408` (bound, changed proof) |
| 136 | client | `src/client/handshake/resume.rs:154` `resume_wire_exchange_unbound` | clientresume `src/client/handshake/tests/resume_hostile/exchange_hostile.rs:450,455` (changed OK) |
| 137 | client | `src/client/handshake/token/login_wire.rs:124` `decode_challenge` | clientdec `src/client/handshake/tests/hostile_input.rs:532` |
| 138 | client | `src/client/handshake/token/login_wire.rs:198` `decode_finish` | clientdec `src/client/handshake/tests/hostile_input.rs:551` |
| 139 | client | `src/client/handshake/token/bearer.rs:59` `decode_binding` | clientdec `src/client/handshake/tests/hostile_input.rs:570` |
| 140 | client | `src/client/session/mux/reader.rs:63` `decode_frame` | clientdec `src/client/session/mux/reader/hostile_tests.rs:65,29` (passes the production function as `check`) |
| 141 | client | `src/client/api/request.rs:484` `roundtrip` | none |
| 142 | client | `src/client/transport/token/http_conn.rs:308` `attempt` | none |
| 143 | client | `src/client/transport/token/status.rs:28` `map_reply` | clientdec `src/client/session/mux/hostile_input/status_tests.rs:277,323` |
| 144 | client | `src/client/transport/token/status.rs:63` `map_login_failure` | clientdec `src/client/session/mux/hostile_input/status_tests.rs:406` |
| 145 | client | `src/client/transport/token/status.rs:86` `decode_db_error` | clientdec `src/client/session/mux/hostile_input/status_tests.rs:323` (400) → `src/client/transport/token/status.rs:37,76` |
| 146 | client | `src/client/transport/token/status.rs:15` `parse_retry_after` | none in lane additions |
| 147 | client @ `8c236fc27` | `src/client/api/codec.rs:25` `decode_db_response` | none |
| 148 | client | `src/interner_cache/ops.rs:719` `try_deintern_map` | none |
| 149 | client | `src/client/session/mux/export.rs:166` `export_receipt` | none |
| 150 | client | `src/receipts/nested_receipt.rs:104` `decode_nested_transaction` | clientdec `src/client/session/mux/hostile_input/receipt_tests.rs:187` → `src/receipts/extract.rs:114` |
| 151 | client | `src/receipts/schema_migration/status.rs:213` `admin_record` | none |
| 152 | client-node | `src/client.rs:334` `execute` | none |
| 153 | client-node | `src/client.rs:366` `repl` | none |
| 154 | client-node | `src/token/http_client.rs:112` `execute` | none |
| 155 | client-ts | `src/core/protocol/protocol.ts:116` `runHandshake` | none |
| 156 | client-ts | `src/core/protocol/session/resume.ts:39` `verifyResumeIdentityProof` | none |
| 157 | client-ts | `src/core/protocol/session/resume.ts:91` `resumeOverLink` | none |
| 158 | client-ts | `src/core/client/client.ts:262` `readLoop` | none |
| 159 | client-ts | `src/core/protocol/framing.ts:218` `decode` | tsproto `src/core/support/__tests__/hostile/framing-hostile.test.ts:206,216` |
| 160 | client-ts | `src/core/protocol/framing.ts:256` `WsFramer.onBinary` | tsproto `src/core/support/__tests__/hostile/framing-hostile.test.ts:290,296` → `src/core/protocol/framing.ts:243-245` |
| 161 | client-ts | `src/platform/node.ts:193` `NodeIpcSocket.drainFrames` | tsproto `src/platform/__tests__/hostile/node-ipc-hostile.test.ts:54,147` → `src/platform/node.ts:175` |
| 162 | client-ts | `src/platform/session/tls-frame-socket.ts:41` `drain` | none |
| 163 | client-ts | `src/platform/plain/plain-frame-socket.ts:42` `drain` | none |
| 164 | client-ts | `src/core/support/interner-ops.ts:361` `decodeIdKeyedRecord` | tsproto `src/core/support/__tests__/hostile/interner-ops-hostile.test.ts:100` → `src/core/support/interner-ops.ts:329,346` |
| 165 | client-ts | `src/core/support/interner-ops.ts:464` `skipMsgpackValue` | tsproto `src/core/support/__tests__/hostile/interner-ops-hostile.test.ts:100` → `src/core/support/interner-ops.ts:346,368,424` |
| 166 | client-ts | `src/core/protocol/token/ws.ts:18` `decodeTokenBinding` | none |
| 167 | client-ts | `src/core/protocol/token/ws.ts:32` `decodeTokenFrame` | none |
| 168 | client-ts | `src/core/protocol/token/ws.ts:36` `decodeTokenPush` | none |
| 169 | client-ts | `src/core/protocol/token/ws.ts:43` `decodeTokenPayload` | none |
| 170 | client-ts | `src/core/protocol/token/http.ts:78` `request` | none |
| 171 | client-ts | `src/login/core.ts:243` `decodeId` | none |
| 172 | client-ts | `src/login/protocol.ts:329` `decodeMessage` | none |
| 175 | client-ts @ `fb2c42031` | `src/core/support/wire-dict/root/request.ts:41` `decodeDbRequest` | none in lane additions |
| 176 | client-ts @ `fb2c42031` | `src/core/support/wire-dict/root/response.ts:25` `decodeDbResponse` | none in lane additions |
| 182 | sync | `src/sync/replication/follower_loop/loop_body.rs:127` `run_follower_loop_internal` | follower `src/sync/replication/follower_loop/tests/hostile_input/pull_body_tests.rs:165-179` → `src/sync/replication/follower_loop/loop_body.rs:116` |
| 183 | sync | `src/sync/replication/transport/seed/terminal.rs:548` `decode_streams` | follower `src/sync/replication/follower_loop/tests/hostile_input/decode_streams_tests.rs:350` |
| 184 | sync | `src/sync/replication/transport/seed/fence.rs:119` `publications` | none for hostile stored scopes (controls only) |
| 185 | sync | `S/verify/verifier.rs:21` `verify` | seedverify `S/tests/hostile_input/verifier_cases.rs:72`; seed `S/install/tests/frame_corruption_tests.rs:302,307` |
| 186 | sync | `S/artifact/encoding/codec.rs:22` `decode<T>` | seedverify `S/tests/hostile_input/codec_cases.rs:34,46`; seed `S/install/tests/frame_corruption_tests.rs:302` → `S/verify/verifier.rs:203` for row frames |
| 187 | sync | `S/artifact/encoding/codec.rs:41` `referenced` | seedverify `S/tests/hostile_input/structure_cases.rs:117,125,165` |
| 188 | sync | `S/artifact/encoding/record_shape.rs:13` `RecordShape::deserialize` | seedverify `S/tests/hostile_input/structure_cases.rs:165` (duplicate ID) → `S/artifact/encoding/codec.rs:45,29` (`T::deserialize`) |
| 204 | server | `D/logical/logical_import/stage/receipt.rs:52` `Receipt::read` | none |
| 209 | sync | `B/restore/classify.rs:40` `classify_snapshot_kind` | restore `B/restore/tests/hostile_input/classify_hostile.rs:55` |
| 210 | sync | `B/restore/wire_registry.rs:55` `validate_staged_wire_tables` | restore `B/restore/tests/hostile_input/wire_registry_hostile.rs:49,128` |
| 211 | server | `src/engine/tables_registry.rs:115` `TablesRegistry::open` | none |
| 212 | server | `src/migrate/backup_gate.rs:23` `assess_backup` | backupgate `src/migrate/tests/input/backup_hostile/oracle.rs:57,74` |
| 213 | server | `D/backup_online/schedule/retention/ownership.rs:85` `read_sidecar` | none |
| 214 | server | `D/backup_online/schedule/retention/preflight.rs:31` `verified_time` | backupgate `D/backup_online/schedule/retention/tests/guards/preflight_hostile_tests.rs:110` |
| 215 | sync | `src/format_stamp/io/inspect.rs:27` `inspect` | syncstamp `src/format_stamp/tests/codec/hostile_input/inspect_cases.rs:109` |
| 216 | sync | `src/format_stamp/codec/decode.rs:13` `decode` | syncstamp `src/format_stamp/tests/codec/hostile_input/stamp_cases.rs:218` |
| 217 | sync | `src/format_stamp/migration/journal/reader.rs:17` `parse_records_with_prefix` | syncstamp `src/format_stamp/tests/codec/hostile_input/journal_cases.rs:130` → `src/format_stamp/migration/journal/reader.rs:14` |
| 221 | wal | `src/entry/segment_meta.rs:142` `decode` | none |
| 222 | tx | `src/changefeed/cold/journal.rs:33` `decode_event` | none |
| 223 | tx | `src/changefeed/feed/core.rs:423` `read_from_bounded` | none |
| 224 | engine-repo | `src/meta/repl/receipt.rs:202` `decode_receipt` | replreceipt `src/meta/repl/tests/hostile_input/receipt_hostile.rs:116,136` |
| 225 | engine-repo | `src/meta/repl/bookmark_v3.rs:93` `decode_bookmark_v3` | replreceipt `src/meta/repl/tests/hostile_input/bookmark_hostile.rs:92,124` |
| 232 | vector | `src/snapshot/load.rs:581` `decode_delta_chunk` | vectorload `src/snapshot/tests/streaming_acceptance/delta_reload_hostile/delta_mutation_tests.rs:237-246` → `src/snapshot/load.rs:602,639` (stored corrupt chunk; not the entire byte matrix) |
| 233 | hnsw_rs (vendor) | `vendor/hnsw_rs/src/hnswio.rs:430` `load_hnsw` | none (different top-level loader) |
| 234 | hnsw_rs (vendor) | `vendor/hnsw_rs/src/hnswio.rs:936` `load_description` | none for hostile description fields; reader entered with seed description, see below |
| 235 | hnsw_rs (vendor) | `vendor/hnsw_rs/src/hnswio.rs:1118` `load_point_data` | vectorload `vector:src/snapshot/tests/streaming_acceptance/delta_reload_hostile/snapshot_mutation_tests.rs:44,227` → `vector:src/snapshot/load.rs:290-292` → `hnswio.rs:592,692,815` |
| 236 | hnsw_rs (vendor) | `vendor/hnsw_rs/src/hnswio.rs:1223` `load_point_graph` | vectorload `vector:src/snapshot/tests/streaming_acceptance/delta_reload_hostile/snapshot_mutation_tests.rs:44,199,213` → `vector:src/snapshot/load.rs:292` → `hnswio.rs:592,692,806` |
| 240 | types | `src/types/value.rs:55` `Value<Key>::from_bytes` | wasmhost `wasm-host:src/tests/hostile_guest/bindings/decode_params_tests.rs:23` → `wasm-host:src/wasm/bindings/call.rs:25` (`QueryValue = Value<String>`, `src/types/value.rs:28`). Additional root beyond record's `InnerValue`, not all keys. |
| 241 | types | `src/codecs/basic/messagepack.rs:13` `MessagePackCodec::decode` | none |
| 242 | types | `src/codecs/basic/bincode.rs:46` `from_bytes<T>` | none |
| 250 | index-core | `src/model/meta/index_options.rs:16` `decode` | idxcore `src/model/meta/tests/hostile_input/index_options_hostile_tests.rs:5,16,106` |
| 251 | index-core | `src/model/meta/persistence.rs:192` `decode_persisted_indexes_with_version` | idxcore `src/tests/hostile_input/persistence_hostile_tests.rs:255` |
| 252 | index-core | `src/model/meta/persistence.rs:594` `decode_dropping_index2` | idxcore `src/tests/hostile_input/tombstone_hostile_tests.rs:63` → `src/model/meta/persistence.rs:637` |
| 253 | index-core | `src/model/meta/persistence.rs:743` `load_renaming_index2` | idxcore `src/tests/hostile_input/tombstone_hostile_tests.rs:66` |
| 254 | index | `src/base_index/meta/index_info.rs:197` `decode_bytes` | idxstate `src/base_index/meta/tests/decode_bytes_hostile_tests.rs:127,156` |
| 255 | index | `src/base_index/infra/ddl_op_log.rs:130` `decode_op_status` | idxstate2 `src/base_index/tests/hostile_input/decode_op_status_hostile_tests.rs:245` |
| 256 | index | `src/base_index/index_manager/flags.rs:106` `load_dropping_set_standalone` | idxstate2 `src/base_index/tests/hostile_input/flags_loaders_hostile_tests.rs:139` |
| 257 | index | `src/base_index/index_manager/flags.rs:390` `load_renaming_list` | idxstate2 `src/base_index/tests/hostile_input/flags_loaders_hostile_tests.rs:156` |
| 258 | index | `src/base_index/sorted_index_manager/inner.rs:646` `load` | idxstate2 `src/base_index/sorted_index_manager/tests/hostile_input/support.rs:125-127` → `src/base_index/sorted_index_manager/inner.rs:291` |
| 259 | index | `src/base_index/sorted_index_manager/ddl.rs:73` `load_dropping_sorted` | idxstate2 `src/base_index/sorted_index_manager/tests/hostile_input/support.rs:140` |
| 260 | index | `src/base_index/sorted_index_manager/ddl.rs:553` `load_renaming_sorted` | idxstate2 `src/base_index/sorted_index_manager/tests/hostile_input/support.rs:152` |
| 261 | index | `src/base_index/sorted_index_manager/covering.rs:127` `decode_covering_projection` | idxstate2 `src/base_index/tests/hostile_input/covering_projection_hostile_tests.rs:182` |
| 262 | index | `src/backends/fts_ranked_backend.rs:182` `scan_token_with_values` | idxstate2 `src/tests/backends/fts_ranked/fts_ranked_hostile_tests.rs:139` (`lookup`) → `src/backends/fts_ranked_backend.rs:433` |
| 263 | engine-table | `src/table_manager/migration/coordinator.rs:261` `load_state` | none |
| 264 | engine-table | `src/table_manager/migration/shadow_log.rs:64` `decode_entry` | none |
| 265 | engine | `src/tx/replication/follower_durability/receipt/publish.rs:89` `publication_from_receipt` | none |
| 266 | engine | `src/tx/drain/drainer/orphan_repair/repair.rs:41` `repair_event` | none |
| 267 | engine | `src/tx/recovery/clean_horizon/repair_pending_drain.rs:37` `drain_repair_pending` | none |
| 268 | db | `src/shamir_db/shamir_db/catalog/changelog.rs:28` `decode_record_value_query_value` | none |
| 269 | db | `src/shamir_db/shamir_db/catalog/changelog.rs:63` `decode_record_value_inner` | none |
| 270 | db | `src/shamir_db/shamir_db/seed/records_codec.rs:15` `decode_schema_records` | none |
| 271 | db | `src/shamir_db/shamir_db/seed/subscriptions.rs:9` `check_seed_subscriptions` | none |
| 272 | db | `src/shamir_db/execute/replication_seed/catalogue.rs:36` `streams` | none |
| 273 | db | `src/shamir_db/execute/replication_seed/control.rs:257` `validate_seed_resume` | none |
| 274 | server | `src/engine/server_meta.rs:374` `get` | none |
| 275 | server-security | `src/security/tokens/store.rs:89` `scan_blocking` | secstores `src/security/tokens/tests/hostile_input/store_hostile_tests.rs:179` |
| 276 | server-security | `src/security/tokens/store.rs:138` `get_blocking` | secstores `src/security/tokens/tests/hostile_input/store_hostile_tests.rs:204` |
| 277 | server-security | `src/security/tokens/store.rs:285` `scan_locked` | none |
| 278 | server-security | `src/security/user_directory/directory.rs:160` `migrate_roles_and_warm` | secstores `src/security/user_directory/tests/hostile_input/store_fail_closed_tests.rs:125` → sibling `seed.rs:103` → `src/security/user_directory/directory.rs:118` |
| 279 | server-security | `src/security/user_directory/directory.rs:255` `lookup_roles` | secstores `src/security/user_directory/tests/hostile_input/store_fail_closed_tests.rs:198` |
| 280 | server-security | `src/security/user_directory/directory.rs:294` `state_by_user_id` | secstores `src/security/user_directory/tests/hostile_input/store_fail_closed_tests.rs:238` |
| 281 | server-security | `src/security/user_directory/directory.rs:374` `read_modify_write` | none for hostile records |
| 282 | server-security | `src/security/user_directory/directory.rs:422` `resolve_by_principal64` | secstores `src/security/user_directory/tests/hostile_input/store_fail_closed_tests.rs:274` |
| 283 | server-security | `src/security/user_directory/directory.rs:444` `list_all` | secstores `src/security/user_directory/tests/hostile_input/store_fail_closed_tests.rs:309` |
| 284 | server-security | `src/security/user_directory/directory.rs:532` `invalidate_all_tickets` | secstores `src/security/user_directory/tests/hostile_input/store_fail_closed_tests.rs:371` |
| 285 | server-security | `src/security/user_directory/directory.rs:582` `lookup_by_name` | secstores `src/security/user_directory/tests/hostile_input/store_fail_closed_tests.rs:179` |
| 286 | server-security | `src/security/user_directory/directory.rs:703` `user_id` | secstores `src/security/user_directory/tests/hostile_input/store_fail_closed_tests.rs:228` |
| 287 | server-security | `src/security/user_directory/directory/directory_admin.rs:37` `remove` | none |
| 288 | server-security | `src/security/user_directory/directory/directory_admin.rs:105` `set_superuser` | none |
| 289 | server-security | `src/security/user_directory/directory/directory_admin.rs:159` `set_replicator` | none |
| 290 | server-security | `src/security/observability/logging/audit_appender/recovery.rs:242` `line_to_entry` | secstores `src/security/observability/logging/tests/audit_appender/hostile_recovery_tests.rs:142,145` → `src/security/observability/logging/audit_appender/recovery.rs:645,212` (recovery and verification paths) |
| 291 | server-security | `src/security/observability/logging/audit_appender/recovery.rs:347` `decode_checkpoint` | secstores `src/security/observability/logging/tests/audit_appender/hostile_recovery_tests.rs:355` → `src/security/observability/logging/audit_appender/recovery.rs:114,339` |
| 292 | connect | `src/server/infra/durable_counters.rs:127` `unpack_value` | none |
| 298 | server | `src/boot/config.rs:454` `Config::from_file` | ktav `src/boot/config/tests/ktav_hostile_tests.rs:138,175` |
| 299 | server | `shell/connect/profile.rs:274` `parse_profile` | ktav `shell/connect/profile/hostile_tests.rs:106` |
| 300 | transport-ipc | `src/endpoint.rs:4` `validate_endpoint` | ipcendpoint `src/tests/endpoint_hostile_tests.rs:212,253` |
| 301 | server | `src/boot/config.rs:663` `validate_listener` | ktav `src/boot/config/tests/ktav_hostile_tests.rs:244-253,280-289` → `src/boot/config.rs:635` on successfully parsed configs with listeners (`deploy/server.example.ktav:68`, repo root). Indirect config-mutation coverage, not an address-grammar matrix. |
| 302 | server | `src/engine/server/server_launcher/http/proxy.rs:110` `parse_cidr` | none for hostile CIDRs |
| 303 | server-security | `P/tls.rs:68` `load_or_generate` | tlsload `tests/tls_load_hostile_tests.rs:387` |
| 304 | transport-tcp | `src/tls.rs:87` `make_server_config_from_pem` | pemserver `src/tests/tls_pem_hostile_tests.rs:184,254`; tlsload `server-security:tests/tls_load_hostile_tests.rs:387` → `server-security:P/tls.rs:119` |
| 305 | server | `src/engine/server/server_launcher/http/tls_policy.rs:20` `validate_http_tls` | dertls `src/engine/server/server_launcher/http/tests/tls_policy_hostile_tests.rs:248` |
| 306 | client | `src/client/transport/token/tls.rs:27` `TokenTrust::pem` | pemclient `src/client/transport/token/tests/tls/pem_hostile_tests.rs:22,36` |
| 307 | client | `src/client/transport/token/tls.rs:72` `parse_server_name` | pemclient `src/client/transport/token/tests/tls/server_name_hostile_tests.rs:19,32` |
| 308 | server | `shell/connect/token.rs:449` `read_ca` | none |
| 309 | tunables | `src/lib.rs:173` `parse_interner_max_names` | tunables `src/tests/hostile_input_tests.rs:206,221` |
| 310 | tunables | `src/lib.rs:179` `parse_interner_max_name_bytes` | tunables `src/tests/hostile_input_tests.rs:208,221` |
| 311 | tunables | `src/lib.rs:198` `parse_vector_snapshot_delta_threshold` | tunables `src/tests/hostile_input_tests.rs:213,221,611` |
| 312 | engine-repo | `src/journal/backend/durability_policy/durability_policy/segment_bytes.rs:12` `effective_wal_segment_bytes` | none |
| 313 | wasm-host | `src/wasm/engine/wasm_engine.rs:22` `apply_bench_strategy` | none |
| 314 | server | `src/main.rs:76` `main` | none |
| 315 | server | `src/boot/policy/token_cli/commands/revoke.rs:11` `parse_id` | none |
| 316 | server | `shell/parser/run.rs:70` `run_scripted` | none for hostile argv (entered with fixed arguments) |
| 317 | server | `shell/parser/run.rs:205` `run_batch` | none |
| 318 | server | `shell/parser/input.rs:25` `read_line_bounded` | shellinput `shell/terminal/secret/hostile_input_tests.rs:74,217,233` → `shell/parser/run.rs:145,242` |
| 319 | server | `shell/parser/run.rs:230` `run_interactive` | shellinput `shell/terminal/secret/hostile_input_tests.rs:74,217` → `shell/parser/run.rs:145` |
| 320 | server | `shell/commands/rights/selector.rs:130` `parse_selector` | shellinput `shell/tests/commands/selector_hostile_input_tests.rs:62` |
| 321 | server | `shell/commands/rights/mutate.rs:148` `parse_mode` | shellinput `shell/tests/commands/access/activity_hostile_input_tests.rs:71,101` → `shell/commands/rights/access.rs:136` → `shell/commands/rights/mutate.rs:52` |
| 322 | server | `shell/commands/activity.rs:196` `parse_exec_id` | shellinput `shell/tests/commands/access/activity_hostile_input_tests.rs:80,156` → `shell/commands/activity.rs:145` |
| 323 | server | `shell/terminal/secret.rs:361` `read_line_bounded` | shellinput `shell/terminal/secret/hostile_input_tests.rs:93,118,123` (distinct from command input) |
| 324 | server-security | `src/security/service/bootstrap_stdin.rs:13` `read_password` | bootstrapstdin `src/security/service/bootstrap_stdin/hostile_input_tests.rs:117,264` |

## OBSERVED — near misses and briefs without matching row tests

This table uses the inventory line IDs above. “Missing” is row-specific: the branch can contain a substantial suite for other rows. **No whole branch among the 47 was brief-only at the inspected tip.** In particular, the old `R?` and `S?` assessments no longer describe the tips: root calls `query-types:src/wire/tests/hostile_input/root_decoder_hostile_tests.rs:127,157`; seed calls `sync:S/install/tests/frame_corruption_tests.rs:302,405` and `engine:src/repo/instance/seed/install/tests/hostile_input/metadata_tests.rs:84,218`. These witnesses do not turn a sibling client dispatcher or a live replication parser into a covered row.

| I (affected rows) | Lane and actual evidence | Why the distinction matters |
|---|---|---|
| 52,53,60 | http `transport-http:src/server/tests/hostile_input/support/parser_ref.rs:472,485,494-504`; pemserver `transport-tcp:src/tests/tls_pem_hostile_tests.rs:184`; dertls I:305 | Duplex Hyper and a PEM config constructor do not accept an incoming TLS connection; the observability listener is a separate service. |
| 57,59,93 | http `transport-http:src/server/tests/hostile_input/refusal_tests.rs:9-11`, `support/fixture.rs:35-43` and `support/parser_ref.rs:434,481-500` alongside it. `src/server/service.rs:53-55,92` selects the login route or consults `auth_header`. login `server-security:P/http_login/wire/tests/hostile/service_refusal_tests.rs:155,241` | The request/body harness enters `auth_header`, but uses the REST path, no hostile Authorization field, `AllowGate`, `EchoExecutor`, and `NoLogin`. The login lane calls service begin/finish, not the HTTP route. Bearer tests start *after* header selection. |
| 77–79,133 | synchandshake `sync:src/sync/connection/support/tests/hostile_input/handshake_wire_hostile_input_tests.rs:19-25,34,156-158`; conn `transport-tcp:tests/handshake_wire_hostile.rs:19-23,210-211` | First uses production DTOs; second uses fixture DTOs. Neither drives the SCRAM client or server. Real sync dispatch calls resume or handshake at `src/sync/connection/handshake.rs:838,873` on synchandshake. |
| 92–94,141,147 | root `query-types:src/wire/tests/hostile_input/root_decoder_hostile_tests.rs:127,157,171`; preflight I:95; conn `connect:tests/auth/fuzz_connect.rs:294-315` | Shared decoder, preflight and envelope are distinct from handing the body to a native server, token loop, REST executor, or client dispatch. The numeric root lane is on a different implementation stack. |
| 108,117,122–125 | wasm `wasm-admission:src/tests/hostile_input/runner.rs:78`; wasmhost `wasm-host:src/tests/hostile_guest/wasm_function/result_depth_tests.rs:69-71,84-95` and `import_refusal_tests.rs:351-355` alongside it | WAT is valid scaffolding (`from_wat` delegates at `src/wasm/wasm_function/function.rs:38`); changed payload is the guest result. The `db_execute` case explicitly expects **no gateway**. Host imports do not call guest SDK response readers. |
| 135–136 (partial),142,146 | clientresume `client:src/client/handshake/tests/resume_hostile/exchange_hostile.rs:78,96,287-295,408,455`; clientdec `client:src/client/session/mux/hostile_input/status_tests.rs:454-458` | Most resume matrix cases use standalone serde; separate changed-input exchange tests really enter both consumers. The reply tests supply a `TokenReply` and an already parsed `Duration`, not raw HTTP or a Retry-After field. Brief `docs/dev-artifacts/prompts/release/297-fuzz-client-decoders.md:7` names that parser; baseline unit cases do exist in `client:src/client/transport/token/tests/status_tests.rs:184-195`. |
| 148–149,151,162–163,166–172,175–176 | record `types:src/codecs/interned/tests/bytes/hostile_input/record_view_hostile_tests.rs:53,91`; clientdec I:140,150; tsproto I:159–165; ts `client-ts:src/core/support/wire-dict/__tests__/hostile/prng.ts:144,175` | Nested transaction receipt is not export or migration status. IPC socket deliveries are not the TCP/TLS drain callbacks. Ordinary MP, typed token/login validation, de-interning in Rust and typed dictionary roots have different entries. Existing root tests outside the lane delta are not credited as new lane calls. |
| 184 | follower `sync:src/sync/replication/follower_loop/tests/hostile_input/fence_publications_tests.rs:6-12,68,78` | Empty table and producer-created publication call the real function, but neither supplies a damaged `scopes` value. In contrast I:182 supplies the changed body to the real loop, in addition to classifying it with serde. |
| 204,211,213,221–223,265–273 | dump `server:D/logical/logical_dump/tests/hostile_tests.rs:118,394`; restore I:210; backupgate I:214; wal `wal:src/tests/wal_segment/hostile_decoder_tests.rs:567`; replreceipt I:224; seed I:185 | Different stored inputs or different owners: dump artifact vs retry receipt, staging vs boot registry, manifest vs ownership sidecar, WAL entry vs metadata/event journal, outer receipt/seed vs inner recovery or catalogue row. No damaged-input call into those sibling consumers established. |
| 232–236 | vectorload `vector:src/snapshot/tests/streaming_acceptance/delta_reload_hostile/seed.rs:43-44,279-301`, `delta_mutation_tests.rs:66,246`, `snapshot_mutation_tests.rs:44,174-177,223-228` alongside it. `vector:src/snapshot/load.rs:292`; `hnswio.rs:415,539,592,692,806,815`. index `vector:src/snapshot/tests/streaming_acceptance/hostile_input/chunk_and_sidecar.rs:31-38` | Delta matrix opens an envelope directly, but the stored-chunk replay case reaches the wrapper. Reload uses `load_hnsw_with_dist`, **not** `load_hnsw`; it reads the original description, then changed point data/graph behind recomputed checksums. Do not credit description-field mutations or the other top-level loader. |
| 241–242,250–253 | record `types:src/codecs/interned/tests/bytes/hostile_input/decoder_hostile_tests.rs:130`; index `index-core:src/tests/hostile_input/meta_envelope_hostile_tests.rs:124,171` | `Value::from_bytes` is not the generic codec trait method; an envelope instantiated with `PersistedIndexes` is not its version-specific reader, a tombstone loader, or the types crate's bincode wrapper. I:250–253 now have independent idxcore evidence. |
| 255–262 | idxstate `docs/dev-artifacts/prompts/release/293-fuzz-index-persisted-state.md:7` vs `index:src/base_index/meta/tests/decode_bytes_hostile_tests.rs:127`; idxstate2 I:255–262 | Assignment existed in round one, but its hostile calls were to `IndexInfo::decode_bytes`. Credit the **second** branch for the other eight, including the private loaders reached via construction/lookup. |
| 277,281,287–289 | secstores `docs/dev-artifacts/prompts/release/291-fuzz-security-stores.md:7`; `server-security:src/security/tokens/tests/hostile_input/store_hostile_tests.rs:179,204`; `src/security/user_directory/tests/hostile_input/seed.rs:58,107-108` and `store_fail_closed_tests.rs:309,371` alongside it | Blocking scan is not the locked scan. Re-decoding a blob with serde or setting roles on the **clean seed** is not a hostile call to the admin mutators. Ticket invalidation is a real write, specifically not proof for the other writes. |
| 302,308,315–317 | proxyresolve `server:src/engine/server/server_launcher/http/tests/hostile_peer_tests.rs:270-279,302`; pemclient I:306; tokengrammar I:75; shellinput `server:shell/terminal/secret/hostile_input_tests.rs:74-83` → `shell/parser/run.rs:123,145` | CIDRs are valid setup for changed forwarded headers. PEM slices do not exercise the shell's bounded file read. Token ID helper is not server CLI `parse_id`. Scripted calls use fixed argv and vary stdin; they select interactive, not batch. |

## INFERRED — next six lanes

These are proposed tests, not observed failures. Each scope names **only** the implementation paths of the assigned rows. Use a valid control produced in the consumer's own crate first, then change its encoded output; never use hand-written wire bytes. Where a producer is proposed rather than observed, that is stated explicitly. A positive or negative state assertion should distinguish an early transport rejection from entry into the decoder being tested.

| Order / inventory lines | Non-overlapping scope | Same-crate seeds | Primary oracle |
|---|---|---|---|
| **1. Sync connection dispatch** — 77–79,94 | `crates/server/shamir-sync/src/sync/connection/{handshake.rs,session/scram/resume.rs,token_ws/}` | Reuse synchandshake's typed encoders (`src/sync/connection/support/tests/hostile_input/handshake_wire_hostile_input_tests.rs:319-336`); for token WS add a sync-local fixture encoder that serializes a builder-produced typed request into the normal request envelope. | A refused frame at the actual dispatch point creates no authenticated session and executes no request. A valid challenge/resume or request on a fresh connection distinguishes that refusal from a broken harness. |
| **2. HTTP entrance and request dispatch** — 52,53,57,59,60,92,93 | `crates/net/shamir-transport-http/src/server/`; `crates/server/shamir-server/src/{engine/server/server_launcher/accept_loops.rs,engine/db_handler/handler/}`; `crates/server/shamir-server-security/src/security/{observability/mod.rs,perimeter/http_rest/executor.rs}` | http `transport-http:src/server/tests/hostile_input/support/fixture.rs:85` for listener and login routes; server's own named request encoder at `src/engine/db_handler/tests/misc/invalid_request_tests.rs:42` (`952368db3`). For TLS, observability and REST add local peer fixtures using the normal TLS/HTTP writer or typed request serializer **in the respective crate**. | An invalid request terminates at the intended stage without a grant or DB execution, and releases its budget. Check valid and refused controls separately for the TLS, login, observability and authenticated REST services. |
| **3. Rust client receiving from a peer** — 133,141,142,146–149,151 | `crates/client/shamir-client/src/{client/handshake/scram.rs,client/api/,client/transport/token/,client/session/mux/export.rs,interner_cache/ops.rs,receipts/schema_migration/status.rs}` | clientdec `src/client/session/mux/hostile_input/status_tests.rs:92,100,104` produces named replies. Extend the client-local peer fixture to encode the matching SCRAM challenge/OK, receipt and record DTOs, and emit Retry-After through an HTTP response writer. For I:147 use the matching codec-stack revision and both producer-selected root encodings. | Before peer verification, no successful session on a bad exchange. After verification, a refused reply cannot complete another request, publish a receipt, or update the interner; assert the exact response/error at the public caller. |
| **4. TS protocol dispatch** — 155–158,162–163,166–172,175–176 | `crates/client/shamir-client-ts/src/{core/client/,core/protocol/,platform/session/tls-frame-socket.ts,platform/plain/plain-frame-socket.ts,login/,core/support/wire-dict/root/}` | `src/core/protocol/framing.ts:173,288` and `src/login/protocol.ts:338` (`952368db3`); encode login IDs from local ID bytes as at `src/__tests__/connection/token/e2e-login.test.ts:172`. For dictionary-stack cases use ts `src/core/support/wire-dict/root/{request.ts:37,response.ts:21}`. No generic decode as the test entry. | A peer frame has the same typed outcome across splits, without installing an identity or delivering a partial message on failure. For each root, compare accepted typed results with its own encoder, not the other protocol's reader. |
| **5. Persistence at reopen/replay** — 204,211,213,221–223,263–264,274 | `crates/server/shamir-server/` limited to the four paths in I:204,211,213,274; `crates/storage/shamir-wal/src/entry/segment_meta.rs`; `crates/storage/shamir-tx/src/changefeed/`; `crates/engine/shamir-engine-table/src/table_manager/migration/` | At `952368db3`: server `D/logical/logical_import/stage/receipt.rs:36`, `src/engine/tables_registry.rs:159-160`, `D/backup_online/schedule/retention/ownership.rs:148`, `src/engine/server_meta.rs:368`; wal `src/entry/segment_meta.rs:79`; tx `src/changefeed/cold/journal.rs:27`, `src/changefeed/feed/core.rs:542`; engine-table `src/table_manager/migration/{coordinator.rs:246,shadow_log.rs:52}`. Capture the writer's stored bytes before changing one entry. | Reopening damaged metadata must not authorize pruning, advance replay, or replace the last good state. Preserve an untouched sibling and distinguish file-read limits from decoder refusal after the read. |
| **6. Security-store updates** — 277,281,287–289 | `crates/server/shamir-server-security/src/security/{tokens/store.rs,user_directory/directory.rs,user_directory/directory/directory_admin.rs}` | Production writers `src/security/tokens/store.rs:216-223`, `src/security/user_directory/directory.rs:625` (`952368db3`); secstores `src/security/user_directory/tests/hostile_input/seed.rs:53-65,88-103` captures, replaces and reopens a two-user fixture. | A locked scan must skip an invalid record without losing a valid sibling (`src/security/tokens/store.rs:292-305`, secstores). A refused admin operation must not change another principal's rights or the associated index. Verify by reopening, not just checking the immediate return value. |

**Not proposed in these six** (inventory IDs refer to the ledger; deferred does not mean safe):

- **108–110,117,122–125:** WAT and the Rust-source compiler need frontend-specific fixtures; the DB gateway needs a real installed gateway, not just host memory; SDK parsers run in the guest. For Shamir source there is already a direct mutation suite outside the named lanes (`952368db3`, `lang:src/api/tests/fuzz_tests.rs:174,176`). Do not duplicate it solely to earn a lane label.
- **152–154:** N-API callers pass local embedding buffers. Keep FFI copying and JS errors separate from the peer transports in lanes 3–4.
- **184,265–273:** Stored publication scopes, nested changelog, repair and seed catalogue fields need a writer-backed fixture that preserves the outer store and targets the inner row. No such shared fixture was established here; do not count the outer replication lanes. **233–234:** A separate vendor-reader test would need its own graph dump (`vectorload`, `hnswio.rs:1450`) and a description- or entry-specific oracle; don't repeat the point reload suite.
- **241–242,292:** Pick concrete production root types for the generic codecs before proposing a suite; the counter is a separate fixed-width record, lower priority than privilege-changing stores. **302,308,312–317:** Operator configuration, CA-file budget, environment and argv have different producers and refusal contracts. Defer rather than treating a working interactive session or PEM slice test as evidence for them.

**Not checked:** CI, merged status, uncommitted worker changes, transitive coverage not supported by a traced source path, dependency behavior at runtime, allocator peaks, or every pre-existing test in the repository. This is a branch-source ledger, not a vulnerability or release certification.
