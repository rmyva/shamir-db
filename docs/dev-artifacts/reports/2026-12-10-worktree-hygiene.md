# Branch and worktree hygiene — 2026-12-10

**Verdict: release only the detached `review-queue-waves` checkout. There is no local or fork branch to delete for it. Keep all 116 named worktrees in the audit.**

| A: safe | B: holds unlanded work | C: not proven safe | Audited | Excluded live |
|---:|---:|---:|---:|---:|
| 1 | 74 | 42 | 117 | 25 |

`origin/master` and local `master` were both `1172d8c8f644f33a56786399bcd5f37d4a9cb96b`. These are observations of local Git objects and cached remote-tracking refs, not a live remote query. The main checkout (`checkpoints`) is outside `worktrees/`. The audit cutoff is the 142-registration inventory including `lic-collect-2210`, six `oq*` lanes and six `wn*` lanes, created during the audit. None is excluded by the brief. Status is a per-worktree observation, not an atomic freeze of the active lanes. No ref, index or worktree was changed by the audit. Recheck the candidate's HEAD and status immediately before removal; another process is creating worktrees.

## Worktree decisions

`I/D/M/X` = identical blob / different at the same path / missing on master / deleted on branch and absent on master. D includes deletion on the branch while master retains the path. Renames are compared as two path endpoints. Only `.rs`, `.ts`, `.toml`, `.md`, `.yml`, `.json` count. Totals are **8,768 / 3,342 / 2,197 / 231** (14,538 path observations including shared branch history, not unique files). Dirty counts include staged, unstaged and ordinary untracked entries. Ahead is `fork/<name>..<name>`, not a count relative to upstream. Dates are committer dates; subjects are reproduced as recorded, not endorsements of historical test claims.

`C-W` = wire integration reached the identical-tree squash in #686 but individual blobs differ; `C-N` = equivalent evidence for the names batch in #685; `C-U` = upstream retains the user-removal guard with a newer decoder. None meets the literal A rule. B witnesses and C comparisons follow the table.

| Class | Worktree slug | Tip | Merge base | I/D/M/X | Dirty | Ahead | Last date | Last subject |
|---|---|---|---|---:|---:|---|---|---|
| B | bincode-design-2210 | b707d97d8 | 8c3aa9f0e | 0/0/2/0 | 0 | no fork ref | 2026-12-09 | docs(design): bincode to postcard migration design (inventory, format versioning, lanes) |
| B | engine-cut-tx | 431ca6866 | ffceb826a | 0/320/282/1 | 0 | 0 | 2026-11-28 | fix(tests): macOS cannot create a non-UTF-8 file name, so that test is not built there; the function-family crash windows lose the redundant 30 s outer bound that cut the 60 s reopen retry short (windows lib job of the full tier; clippy shamir-sync and shamir-db exit 0) |
| B | feat-onconflict-ts-2197 | 442d6f015 | ffceb826a | 0/10/1/0 | 0 | 0 | 2026-12-08 | feat(client-ts): insert onConflictSelect builder, token-client validation, protocol spec and guide (#2197) |
| B | fix-importowner-2194 | 939bd26cd | ffceb826a | 27/18/3/0 | 0 | 0 | 2026-12-08 | fix(server): bound the .owner marker read in import stage cleanup (task #2194) |
| C-U | fix-userremove-2193 | 0e6b4e2f2 | ffceb826a | 19/11/0/0 | 0 | 0 | 2026-12-08 | fix(server-security): remove refuses when the stored user id and the index disagree (task #2193) |
| B | fuzz-backupgate-2179 | 27fc2764c | ffceb826a | 0/4/10/0 | 0 | 0 | 2026-12-07 | test(server): repair the hostile-input backup gate fixtures and name the manifest cap oracle red (task #2179) |
| B | fuzz-bootstrapstdin-2184 | f079af60a | ffceb826a | 0/1/2/0 | 0 | 0 | 2026-12-07 | test(server-security): repair the bootstrap stdin tests so the shamir-server bin copy compiles and wire them by explicit path (task #2184) |
| B | fuzz-conn-2132 | 86cc3197d | ffceb826a | 0/1/4/0 | 0 | 0 | 2026-12-06 | test(connect,transport-tcp): fix the hostile tests' timeout context and decoder worker stack (task #2132) |
| B | fuzz-dump-2132 | fd8398f29 | ffceb826a | 28/18/4/0 | 0 | 0 | 2026-12-07 | test(server): skip the trailer frame in the canonical frame round trip (task #2132) |
| B | fuzz-funclib-2165 | 93dea4c75 | ffceb826a | 0/2/11/0 | 0 | 0 | 2026-12-07 | test(funclib): correct the f64 max boundary constant in the hostile-input differential (task #2165) |
| B | fuzz-hostresolve-2172 | 5004901da | ffceb826a | 0/1/7/0 | 0 | 0 | 2026-12-07 | test(server-security): repair the hostile-input host resolve expectations (task #2172) |
| B | fuzz-idxcore-2156 | 729586f64 | ffceb826a | 0/2/10/0 | 0 | 0 | 2026-12-07 | test(index-core): tolerate the known RENAME trailing-byte leniency in the tombstone matrix (task #2156) |
| B | fuzz-index-2132 | b0bbf836e | ffceb826a | 0/2/10/0 | 0 | 0 | 2026-12-06 | test(vector): the v1-claimed current-layout manifest is read as v1 without v2-only fields (task #2132) |
| B | fuzz-ipcendpoint-2185 | 4f957dcc1 | ffceb826a | 0/1/2/0 | 0 | 0 | 2026-12-07 | test(transport-ipc): hostile-input tests for validate_endpoint (task #2185) |
| B | fuzz-ktav-2177 | 6b1366160 | ffceb826a | 0/2/3/0 | 0 | 0 | 2026-12-07 | test(server): use the complete producer document as the KTAV prefix control (task #2177) |
| B | fuzz-login-2146 | d9569a945 | ffceb826a | 0/1/8/0 | 0 | 0 | 2026-12-07 | test(login): the wide protocol_version case encodes 256 as cd 01 00 (task #2146) |
| B | fuzz-manifest-2132 | 5a24efb52 | ffceb826a | 0/1/8/0 | 0 | 0 | 2026-12-07 | test(server): compare the snapshot directory with the captured inventory, not a Unix path literal (task #2132) |
| B | fuzz-pemclient-2181 | 93d0caeb1 | ffceb826a | 0/2/6/0 | 0 | 0 | 2026-12-07 | test(client): hostile-input tests for TokenTrust::pem and parse_server_name (task #2181) |
| B | fuzz-pemserver-2180 | b53c04c1b | ffceb826a | 0/1/2/0 | 0 | 0 | 2026-12-07 | test(transport-tcp): hostile-input tests for make_server_config_from_pem (task #2180) |
| B | fuzz-preflight-2166 | 2db11671c | ffceb826a | 0/2/5/0 | 0 | 0 | 2026-12-07 | test(query-types): fix the wire preflight hostile-input tests after the CI log (task #2166) |
| B | fuzz-proxyresolve-2173 | 2866ea4fe | ffceb826a | 0/1/2/0 | 0 | 0 | 2026-12-07 | test(server): move the v6 proxy controls outside the trusted prefix (task #2173) |
| B | fuzz-record-2132 | 13c619c0a | ffceb826a | 0/2/7/0 | 0 | 0 | 2026-12-06 | test(types): account for the visitor's constant pre-allocation in the allocation cap (task #2132) |
| B | fuzz-restore-2152 | d3911031b | ffceb826a | 0/2/8/0 | 0 | 0 | 2026-12-07 | test(sync): align the restore registry matrix oracle with the shape decode and keep the state check independent of the red oracles (task #2152) |
| B | fuzz-root-2132 | 8545d418c | ffceb826a | 381/75/9/5 | 0 | 0 | 2026-12-07 | test(query-types): decode on a 32 MiB worker stack so the decoders' own depth bound is what is tested (task #2132) |
| B | fuzz-seed-2132 | 397f1a585 | ffceb826a | 0/3/7/0 | 0 | 0 | 2026-12-07 | fix(engine): the seed writer refuses table names with path separators, NUL and dot-only names (task #2132) |
| B | fuzz-seedverify-2160 | b39d5e3d8 | ffceb826a | 0/1/6/0 | 0 | 0 | 2026-12-07 | test(sync): skip PRNG cases that changed no byte (task #2160) |
| B | fuzz-shellinput-2178 | 008027cf9 | ffceb826a | 0/3/4/0 | 0 | 0 | 2026-12-07 | test(server): hostile-input tests for shell lines, secrets and selector, mode and exec id parsers (task #2178) |
| B | fuzz-syncstamp-2151 | 8942b165a | ffceb826a | 0/3/8/0 | 0 | 0 | 2026-12-07 | test(sync): size the oversized-stamp probe file at 16 caps so the growth-realloc counter stays below it (task #2151) |
| B | fuzz-tlsload-2183 | 2a43bca4c | ffceb826a | 0/0/2/0 | 0 | 0 | 2026-12-07 | test(server-security): hostile-input tests for load_or_generate (task #2183) |
| B | fuzz-tokengrammar-2163 | 7ab4da26d | ffceb826a | 0/1/5/0 | 0 | 0 | 2026-12-07 | test(connect): accept the profile's refusal of vowel-marked Arabic usernames and check only the helper invariants (task #2163) |
| B | fuzz-ts-2132 | fb2c42031 | ffceb826a | 382/71/8/5 | 0 | 0 | 2026-12-06 | test(client-ts): the inflated-length tests treat a typed refusal as the pass, not as accepted (task #2132) |
| B | fuzz-tunables-2182 | dfe7a88a2 | ffceb826a | 0/1/2/0 | 0 | 0 | 2026-12-07 | test(tunables): hostile-input tests for the environment parameter parsers (task #2182) |
| B | fuzz-vectorload-2154 | a40ef34e0 | ffceb826a | 0/1/8/0 | 0 | 0 | 2026-12-07 | test(vector): derive the vector length offset from the op layout (task #2154) |
| B | fuzz-wal-2132 | 3073690f8 | ffceb826a | 0/1/3/0 | 0 | 0 | 2026-12-06 | test(wal): fix the interner-count layout pin and skip no-op byte flips (task #2132) |
| B | fuzz-wasm-2132 | a10b1853d | ffceb826a | 0/1/6/0 | 0 | 0 | 2026-12-06 | test(wasm-admission): deterministic hostile-input tests for module admission (task #2132) |
| B | fuzz-wasmhost-2150 | 5c485e063 | ffceb826a | 0/1/15/0 | 0 | 0 | 2026-12-07 | test(wasm-host): the malformed fixture leads with the reserved marker 0xc1 (task #2150) |
| B | fuzz-ws-2147 | a711febb9 | ffceb826a | 0/1/8/0 | 0 | 0 | 2026-12-07 | fix(ws): clear the caller buffer when the peer closes (task #2147) |
| B | fuzz-wsorigin-2168 | c35ee4ab4 | ffceb826a | 0/1/5/0 | 0 | 0 | 2026-12-07 | test(transport-ws): fix the origin fixtures and derive the verdict from the policy grammar (task #2168) |
| B | fuzz-wsupgrade-2162 | 885a23bc3 | ffceb826a | 0/2/6/0 | 0 | 0 | 2026-12-07 | test(server-security): fix first-frame offsets and mask indexing, split the interior-whitespace red oracles (task #2162) |
| B | landing-rehearsal | db0a1e04f | ffceb826a | 103/360/283/1 | 0 | no fork ref | 2026-12-02 | rehearsal: merge shape-stats-tracked |
| B | lic-collect-2210 | f50daeb13 | 1172d8c8f | 0/0/3/0 | 1 | no fork ref | 2026-12-10 | docs(prompts): brief 420-lic-collect |
| B | mz-seed-2199 | c27002056 | ffceb826a | 0/6/4/0 | 0 | 0 | 2026-12-08 | test(sync,engine): seed retention and resume oracles and report (task #2199) |
| B | overlay-gc-diag | 60880a86b | ffceb826a | 0/3/2/0 | 2 | no fork ref | 2026-12-06 | test(tx): the batch-3 tail of the interleaved order oracle is one batch of three, as the unchanged merge emits it (task #2141) |
| C-N | portable-db-names | f3c1ce54b | ffceb826a | 29/18/0/0 | 0 | 0 | 2026-11-29 | fix(db,server,sync): portable database names keep the reserved-name behaviour (task #2054) |
| B | research-decode-stack-2144 | e98081e06 | ffceb826a | 0/0/2/0 | 0 | 0 | 2026-12-06 | docs(reports): decode stack depth analysis for the 0.1.0 decision (task #2144) |
| B | research-fuzz-coverage-2186 | 1c1a84b02 | ffceb826a | 0/0/2/0 | 0 | 0 | 2026-12-07 | docs(reports): fuzz lane coverage reconcile against the untrusted-input inventory (task #2186) |
| B | research-macos-gate-2126 | 25bff4b2b | 342af8e12 | 0/0/2/0 | 0 | no fork ref | 2026-12-08 | docs(reports): research on macOS in the required PR gate (task #2126) |
| B | research-open-2204 | d6138cc84 | ffceb826a | 0/0/2/0 | 0 | 0 | 2026-12-08 | docs(reports): research decisions for the open owner questions (task #2204) |
| B | research-untrusted-inventory-2143 | 8d8a8fe39 | ffceb826a | 0/0/2/0 | 0 | 0 | 2026-12-06 | docs(reports): untrusted-input inventory for the 0.1.0 decision (task #2143) |
| C-N | reserved-db-names | 0337fad8c | ffceb826a | 18/24/0/0 | 0 | 0 | 2026-11-29 | wip(server,sync): reserved db names round 9 CI fixes (the case alias mutant rewrites the WAL segment paths so it really reaches route preparation, restore tests compare the canonical path the production error carries and skip only the OS lock marker of the held server_meta tree; fmt check and clippy shamir-server shamir-sync exit 0 reproduced by the orchestrator) |
| A | review-queue-waves | bcb1d8887 | bcb1d8887 | 0/0/0/0 | 0 | no fork ref | 2026-12-08 | fix: strict decoding, batch A (client peers, shared value decoder, security stores, DER) (#2203) (#679) |
| B | scram-pin-1 | 4ec550ef8 | ffceb826a | 0/14/13/0 | 0 | 0 | 2026-11-28 | wip(connect): scram pin round 3 (layout vectors with isolating roots, single-field exporter oracle, retry-hint assertions; executor review FAIL on the verification ledger only) |
| B | scram-pin-2 | cd4b4f3a3 | ffceb826a | 0/43/16/0 | 0 | 0 | 2026-11-29 | test(server): the explain no-effect proof compares audit.log as append-only (the live fixture server audits its own login in the background; empty before, one entry after on a slow Windows runner); every other file stays byte-identical; fmt check and clippy shamir-server exit 0 reproduced by the orchestrator |
| B | scram-pin-3a | 509ffc9a2 | ffceb826a | 0/50/20/0 | 0 | 0 | 2026-11-29 | test(connect,client,server,e2e): scram pin step 3a, Rust fixtures state their handshake version; shared v2 test client |
| B | scram-pin-3b | cb36258bc | ffceb826a | 0/63/24/0 | 0 | 0 | 2026-11-29 | fix(client): scram pin step 3b tests, the fake servers write the single-wrapped rotation value like the real server, the layout vector test also decodes the inner triple, the continuity assertion matches the typed context prefix |
| B | scram-pin-4a | f2df553dd | ffceb826a | 0/50/18/0 | 0 | 0 | 2026-11-29 | test(client-ts): scram pin step 4a, server fixtures state their handshake version explicitly |
| B | scram-pin-4b | cfd47dda7 | ffceb826a | 0/66/23/0 | 0 | 0 | 2026-11-30 | ci: the node binding wrapper test resolves the client package dependencies through NODE_PATH, the compiled client sources are required at run time from the binding node_modules |
| B | scram-pin-5 | a8f1b6f95 | ffceb826a | 0/119/31/0 | 0 | 0 | 2026-11-30 | wip(scram-pin-5): round 3, real TCP refusal oracle on the booted server, KDF parameters of the unknown-user challenge pinned again, client v1 defaults removed, operator pin mismatch text |
| B | scram-pin-design | cdc11ab0b | a3e6c156a | 0/0/4/0 | 0 | 0 | 2026-11-26 | docs(design): SCRAM pin order, orchestrator fixes after the independent review (wire decoder rules, snapshot owner and proof cache, one version per handshake, TOFU publication, rollout split 3a/3b/4a/4b, oracles) |
| C-W | token-ws-client-codec | 39c3f8acd | ffceb826a | 273/66/10/5 | 0 | 0 | 2026-12-02 | feat(client): TokenWsOptions::with_body_codec and public-client numeric legs over a recording relay (task #2098) |
| B | ts-readvalue-depth-2142 | 2a87fdc1a | ffceb826a | 384/71/9/5 | 0 | 0 | 2026-12-06 | fix(client-ts): bound the nesting depth of StrictReader.readValue by MAX_SKIP_DEPTH (task #2142) |
| C-W | ts-skip-depth | a1d488b2b | ffceb826a | 268/70/10/5 | 0 | 0 | 2026-12-02 | fix(client-ts): one bounded, iterative skip for unknown and unsupported wire members (task #2101) |
| B | wire-decode-bench | 48e21f112 | 08dcf89f8 | 0/1/2/0 | 0 | 0 | 2026-11-26 | perf(server): wire decode measurement bench - decode share of a request, named against positional encoding (WIRE-DECODE-MEASURE #2026) |
| C-W | wire-dict-1 | d2d087d05 | ffceb826a | 12/13/2/2 | 0 | 0 | 2026-11-29 | test(query-types): wire dictionary scanner reports the inline module in its refusal text |
| C-W | wire-dict-2 | 88ee0f06b | ffceb826a | 21/19/2/5 | 0 | 0 | 2026-11-29 | test(query-types): a one-field tuple variant is a newtype variant (fix the nested replay oracle) |
| C-W | wire-dict-2-admin | 5565bde42 | ffceb826a | 121/26/2/5 | 0 | 0 | 2026-11-30 | test(wire-dict): FieldRuleWire is an unvisited decode helper in the snapshot (CI 46507438291) |
| C-W | wire-dict-2-base | a04e5d7f0 | ffceb826a | 55/23/1/5 | 0 | 0 | 2026-11-30 | merge: wire-dict-2-gate (step 1 gate ratchet) into the derive line, base of the conversion steps |
| C-W | wire-dict-2-batch | 399be2c2b | ffceb826a | 88/20/0/5 | 0 | 0 | 2026-11-30 | test(wire-dict): BatchOp samples decode on the named path with their exact serialized form (task #2069, CI 46487933513) |
| B | wire-dict-2-clients | f878e3310 | ffceb826a | 127/23/2/5 | 0 | 0 | 2026-11-30 | docs(design): WIRE-DICT-3 Rust clients, shell and napi, the switch to the numeric form (task #2029) |
| C-W | wire-dict-2-codec | 0738ea070 | ffceb826a | 32/23/3/5 | 0 | 0 | 2026-11-30 | fix(query-types): codec toy decode oracles derived from the strict decoder and serde paths, exact errors for the ShapeWire, Adjacent, Recursive and RecursiveCapture controls |
| C-W | wire-dict-2-codec-thread | 898536176 | ffceb826a | 233/45/8/5 | 0 | 0 | 2026-12-01 | feat(server): carry the request body codec to every reply encode and stash site of the native handler path, all callers still Named (task #2063, reply round R1b) |
| C-W | wire-dict-2-decode-native | fbb412d72 | ffceb826a | 237/43/8/5 | 0 | 0 | 2026-12-01 | feat(server): native decode point through decode_db_request, reply in the sniffed codec (task #2064, round 5a) |
| C-W | wire-dict-2-decode-rest | c914e8b02 | ffceb826a | 237/43/9/5 | 0 | 0 | 2026-12-01 | test(server): the REST executor malformed-body test keeps a named failure and pins the numeric answer for raw text (task #2064, round 5c) |
| C-W | wire-dict-2-decode-token-ws | 6eda4cc31 | ffceb826a | 237/44/8/5 | 0 | 0 | 2026-12-01 | feat(sync): token WebSocket decode point through decode_db_request, sniffed codec to the scoped handler (task #2064, round 5b) |
| C-W | wire-dict-2-derive | dde5bf40e | ffceb826a | 49/19/3/5 | 0 | 0 | 2026-11-30 | fix(wire-derive): ContentOnly analyzer test expects the missing tag, drop the unreachable content branch (task #2077) |
| C-W | wire-dict-2-gate | 83c61b3e4 | ffceb826a | 66/13/0/5 | 0 | 0 | 2026-12-01 | test(wire-dict): gate round 15, the codec call evidence sees macro invocations (task #2080) |
| C-W | wire-dict-2-integ | 95550f7d1 | ffceb826a | 384/75/1/5 | 0 | 0 | 2026-12-06 | feat(client-ts): wire-dict C4k round 1 fixes: Select blocked on the depth budget, FieldRuleDto scalar rejects, seeds and mirror in new files (task #2030) |
| B | wire-dict-2-mode | 4653c62d8 | ffceb826a | 19/31/27/5 | 0 | 0 | 2026-11-29 | wip(query-types): codec mode spike, round 3 (oracles unverified, for CI evidence) |
| C-W | wire-dict-2-opbypass | c87011508 | ffceb826a | 171/18/0/5 | 0 | 0 | 2026-12-01 | fix(client): INSERT rows with any executable operand marker stay on values; marker tests fixed (task #2081) |
| C-W | wire-dict-2-plan | a157432e8 | ffceb826a | 24/18/2/5 | 0 | 0 | 2026-11-29 | docs(design): package 2 plan, section I: independent review of section H and its corrections (task #2065) |
| C-W | wire-dict-2-points | a255b2296 | ffceb826a | 129/23/0/5 | 0 | 0 | 2026-11-30 | docs(design): WIRE-DICT-2.5 decode points, selector, strict dispatch, tests and rounds |
| C-W | wire-dict-2-preflight | b7752aa8a | ffceb826a | 129/23/0/5 | 0 | 0 | 2026-11-30 | docs(design): WIRE-DICT-2.3 operands registry, numeric limit preprocessor, classification before an id-keyed insert (task #2062) |
| C-W | wire-dict-2-read | 3ec96836a | ffceb826a | 95/27/1/5 | 0 | 0 | 2026-11-30 | test(wire-dict): retire the step 3 shard, Filter and FilterValue are converted |
| C-W | wire-dict-2-reply | 88888d2b0 | ffceb826a | 60/23/1/5 | 0 | 0 | 2026-12-01 | docs(design): independent review record of the reply boundary design, with the orchestrator defaults for O2, O4, O5 and the rounds order |
| C-W | wire-dict-2-reply-r1 | 6f177a3ee | ffceb826a | 183/25/0/5 | 0 | 0 | 2026-12-01 | feat(wire): shared reply encoder and body-codec selector, named path only; DB reply sites use encode_reply (task #2082) |
| C-W | wire-dict-2-reply-r2 | ef9f060b0 | ffceb826a | 225/38/7/5 | 0 | 0 | 2026-12-01 | fix(server): the unparseable-key payload test used a valid msgpack byte (task #2063, reply round R2) |
| C-W | wire-dict-2-reqdecode | deb835e6a | ffceb826a | 211/33/7/5 | 0 | 0 | 2026-12-01 | fix(wire): drop the unused MultipleEntries test class after the decode row fix (task #2064, round 2a) |
| C-W | wire-dict-2-roots | fb8dbc828 | ffceb826a | 129/23/0/5 | 0 | 0 | 2026-11-30 | docs(design): WIRE-DICT-2 step 6 roots, DbRequest, DbResponse, pushes, Execute byte oracle, depth policy (task #2071) |
| C-W | wire-dict-2-roots-impl | 26b207e56 | ffceb826a | 172/19/0/5 | 0 | 0 | 2026-12-01 | fix(wire): roots oracle slice offset, snapshot records remote = Self for DbRequest and DbResponse (task #2071) |
| C-W | wire-dict-2-sniff | cde74c1ec | ffceb826a | 139/25/0/5 | 0 | 0 | 2026-11-30 | fix(wire-dict): big-endian placement in the raw cursor unsigned read (CI 46516480160) |
| C-W | wire-dict-2-step7-leaves | 61ed84fd4 | ffceb826a | 178/16/0/5 | 0 | 0 | 2026-12-01 | test(wire-dict): step 7 leaf types retired through the drift-proof lists, numeric and named oracles (task #2072, round 7.0) |
| C-W | wire-dict-2-ts | 4e7a7654e | ffceb826a | 129/23/0/5 | 0 | 0 | 2026-11-30 | docs(design): WIRE-DICT-4 TypeScript codec, generated dictionary module, shared vectors, plan (task #2030) |
| C-W | wire-dict-2-ts-a | a329ea2e4 | ffceb826a | 130/23/7/5 | 0 | 0 | 2026-11-30 | feat(client-ts): strict MessagePack reader, writer and canonical scalar writer for the wire dictionary (task #2030, round A) |
| C-W | wire-dict-2-ts-b | a1f1b4dce | ffceb826a | 171/19/7/5 | 0 | 0 | 2026-12-01 | fix(wire-dict): TS writeValue array/map order, vector test classifier without include, Cond vector hex (task #2030, round B1) |
| C-W | wire-dict-2-ts-b2 | 7aa93f97a | ffceb826a | 209/36/8/5 | 0 | 0 | 2026-12-01 | feat(wire-dict): generated id tables for the two roots, drift test in vitest, root vectors (task #2030, round B2) |
| C-W | wire-dict-3-client-codec | cd40cd702 | ffceb826a | 218/41/7/5 | 0 | 0 | 2026-12-01 | feat(client): explicit request body codec at one encode entry and one sniffing DbResponse decode entry, default Named (task #2029, round 1) |
| B | wire-dict-4-oracle-c4k2 | 12b19fcd4 | ffceb826a | 383/76/6/5 | 0 | 0 | 2026-12-07 | test(query-types): expect StrictIdsError::PositionalStruct for positional DDL op payloads (task #2159) |
| B | wire-dict-4-oracle-c4k2b | f1ec38025 | ffceb826a | 381/78/11/5 | 0 | 0 | 2026-12-07 | test(query-types): fix four C4k-2b oracle goldens found by the first dispatch (task #2169) |
| C-W | wire-dict-4-ts-c1 | 5ef700034 | ffceb826a | 210/41/8/5 | 0 | 0 | 2026-12-01 | feat(wire-dict): TS root codec slice, numeric request writer and reply reader for unit variants and tx_rolled_back, pinned to the Rust vectors (task #2030, round C1) |
| C-W | wire-dict-4-ts-c2 | 784a89aa3 | ffceb826a | 211/42/8/5 | 0 | 0 | 2026-12-01 | fix(wire-dict): double cast through unknown in the mixed-variant drift control (task #2030, round C2) |
| C-W | wire-dict-4-ts-c3 | 3409e8d6b | ffceb826a | 257/64/10/5 | 0 | 0 | 2026-12-02 | fix(wire-dict): double cast through unknown in the nested drift control (task #2094, round C3) |
| C-W | wire-dict-5-e2e-numeric | e056cb474 | ffceb826a | 260/61/9/5 | 0 | 0 | 2026-12-01 | test(e2e): numeric body-codec legs over native TCP/WS, token REST and token WS with named controls (task #2090) |
| C-W | wire-dict-5-spec-body-codec | 7c8d548a3 | ffceb826a | 255/60/9/5 | 0 | 0 | 2026-12-01 | docs(spec): WIRE_BODY_CODEC.md review fixes, claims scoped to what the code and tests prove (tasks #2029, #2063, #2064) |
| C-W | wire-dict-ledger-audit | aad1b19d6 | ffceb826a | 269/69/10/5 | 0 | 0 | 2026-12-02 | docs(wire-dict): programme status audit of #2027-#2031, #2061-#2063, #2072-#2073 against the code (task #2099) |
| B | wire-dict-spike | 13210df35 | ffceb826a | 10/8/8/2 | 0 | 0 | 2026-11-29 | wip(query-types): wire dictionary spike round 5 (macro model against the original derive, adapter-byte probe of the buffered chain, A against B in the report; UNMERGED evidence, the executor review is FAIL on minor gaps) |
| B | oq1-depth-cap-2210 | 0a35f06c1 | 1172d8c8f | 0/65/187/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 427-oq1-depth-cap |
| B | oq3-pull-head-2210 | a16c27699 | 1172d8c8f | 0/65/187/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 428-oq3-pull-head |
| B | oq4b-pem-tcp-2210 | 04bae312d | 1172d8c8f | 0/70/216/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 430-oq4b-pem-tcp |
| B | oq4d-vector-finite-2210 | 028e06867 | 1172d8c8f | 0/70/216/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 431-oq4d-vector-finite |
| B | oq4e-indexinfo-2210 | be1196aed | 1172d8c8f | 0/65/187/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 429-oq4e-indexinfo |
| B | oq7-docs-decisions-2210 | 901e0eb56 | 1172d8c8f | 0/0/3/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 432-oq7-docs-decisions |
| B | wn1-slot-reader-2210 | 435d77472 | 1172d8c8f | 0/0/3/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 421-wn1-slot-reader |
| B | wn2-ts-c4l-2210 | 711f0f30e | 1172d8c8f | 0/0/3/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 422-wn2-ts-c4l |
| B | wn3-o8-operands-2210 | 74fe69264 | 1172d8c8f | 0/0/3/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 423-wn3-o8-operands |
| B | wn4-subs-codec-2210 | 6810ce96c | 1172d8c8f | 0/0/3/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 424-wn4-subs-codec |
| B | wn5-c4k-oracles-2210 | f29a46fc0 | 1172d8c8f | 0/0/3/0 | 1 | no fork ref | 2026-12-10 | docs(prompts): brief 425-wn5-c4k-oracles |
| B | wn6-compat-matrix-2210 | 114a1cdde | 1172d8c8f | 0/0/3/0 | 0 | no fork ref | 2026-12-10 | docs(prompts): brief 426-wn6-compat-matrix |

## Class A — worktree removal only

```text
review-queue-waves
```

OBSERVED: the detached checkout's only HEAD reflog entry and its merge base are both `bcb1d8887`, which is on `origin/master`. The base-to-tip diff is empty **without** an extension filter. Both short status and short status including ignored entries were empty. There is no corresponding local or fork branch. Do not pass this slug to a branch-deletion command.

## Class B — what would be lost from master-based history

Each line gives a concrete branch-tip witness, not a recommendation to merge the branch wholesale. Unless marked **index**, locations refer to the row's tip, not to the reporting checkout. The cited file is absent or contains different content on master. A topic may already be partly implemented there. The path-ledger command below enumerates *all* changed paths and both sides' blob IDs for any row, including inherited changes and common test helpers.

| Preserve | Unlanded content | Branch-relative evidence |
|---|---|---|
| bincode-design-2210 | Migration inventory and format-compatibility design, plus its brief; no same-name fork ref. | `docs/dev-artifacts/design/bincode-to-postcard.md:1` |
| engine-cut-tx | R4c extracts transaction code into a separate engine crate: 277 paths under that crate are missing on master; some source bytes still exist under the original engine. | `crates/engine/shamir-engine-tx/Cargo.toml:2`; `.rust-guard/stages/engine-layering-R4c.toml:1` |
| feat-onconflict-ts-2197 | The TS fluent insert API, corresponding client validation, tests and guide are not the same as the upstream server feature. The branch declares `onConflictSelect`; master's builder does not. | `crates/client/shamir-client-ts/src/core/builders/write/write.ts:91` |
| fix-importowner-2194 | The branch bounds reads of the `.owner` sidecar and tests oversized markers; master still reads the whole file at the comparison site. | `crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_import/stage/dir.rs:269`; sibling `tests/cleanup_allocation_tests.rs:21` |
| fuzz-backupgate-2179 | Backup retention preflight and migration backup mutation cases with fixtures and a manifest-cap oracle. | `crates/server/shamir-server/src/boot/config/diagnostics/backup_online/schedule/retention/tests/guards/preflight_hostile_tests.rs:37` |
| fuzz-bootstrapstdin-2184 | Bootstrap stdin input-mutation tests and their module wiring. | `crates/server/shamir-server-security/src/security/service/bootstrap_stdin/hostile_input_tests.rs:99` |
| fuzz-conn-2132 | Connect handshake and TCP frame/handshake decoder test suites, including allocation measurement. | `crates/net/shamir-connect/tests/auth/fuzz_connect.rs:54`; `crates/net/shamir-transport-tcp/tests/framing_hostile.rs:48` |
| fuzz-dump-2132 | Logical dump frame corpus, allocation probes and round-trip tests, distinct from later dump work on master. | `crates/server/shamir-server/src/boot/config/diagnostics/logical/logical_dump/tests/hostile_tests.rs:83` |
| fuzz-funclib-2165 | Text validation differential cases and value-encoding mutation/allocation cases. | `crates/query/shamir-funclib/src/functions/text/validate/tests/hostile_input/differential.rs:42`; `crates/query/shamir-funclib/src/functions/value/encode/tests/hostile_input/mutation_lattice.rs:1` |
| fuzz-hostresolve-2172 | HTTP login admission tests for host, port and literal parsing, with accepted controls. | `crates/server/shamir-server-security/src/security/perimeter/http_login/admission/tests/hostile_input/edge_inputs.rs:19` |
| fuzz-idxcore-2156 | Index options, persisted state and tombstone decoding tests; master's module lists are still at the merge base. | `crates/index/shamir-index-core/src/tests/hostile_input/persistence_hostile_tests.rs:68`; `crates/index/shamir-index-core/src/model/meta/tests/hostile_input/index_options_hostile_tests.rs:21` |
| fuzz-index-2132 | Metadata envelope and vector snapshot acceptance tests for chunks, sidecars and format versions. | `crates/index/shamir-index-core/src/tests/hostile_input/meta_envelope_hostile_tests.rs:106`; `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/hostile_input/chunk_and_sidecar.rs:28` |
| fuzz-ipcendpoint-2185 | IPC endpoint validation cases and acceptance controls. | `crates/net/shamir-transport-ipc/src/tests/endpoint_hostile_tests.rs:134` |
| fuzz-ktav-2177 | KTAV server configuration and shell profile parser cases; their module wiring is absent on master. | `crates/server/shamir-server/src/boot/config/tests/ktav_hostile_tests.rs:108`; `crates/server/shamir-server/shell/connect/profile/hostile_tests.rs:150` |
| fuzz-login-2146 | HTTP login begin/finish/scope wire fixtures and service refusal tests. | `crates/server/shamir-server-security/src/security/perimeter/http_login/wire/tests/hostile/begin_hostile.rs:21`; sibling `finish_hostile.rs:26` |
| fuzz-manifest-2132 | Online backup manifest decoding and verification corpus, inventory fixtures and allocation checks. | `crates/server/shamir-server/src/boot/config/diagnostics/backup_online/adapter/tests/hostile_input/decode_hostile.rs:17` |
| fuzz-pemclient-2181 | Client token trust PEM and TLS server-name refusal tests. | `crates/client/shamir-client/src/client/transport/token/tests/tls/pem_hostile_tests.rs:21`; sibling `server_name_hostile_tests.rs:18` |
| fuzz-pemserver-2180 | Server TCP PEM configuration parser tests; upstream's test manifest did not take the change. | `crates/net/shamir-transport-tcp/src/tests/tls_pem_hostile_tests.rs:142` |
| fuzz-preflight-2166 | Query batch preflight depth and allocation test matrix and harness. | `crates/query/shamir-query-types/src/ops/batch/core/tests/preflight_hostile_tests.rs:84` |
| fuzz-proxyresolve-2173 | Trusted-proxy peer and IPv6 boundary tests; master retains the old module list. | `crates/server/shamir-server/src/engine/server/server_launcher/http/tests/hostile_peer_tests.rs:99` |
| fuzz-record-2132 | Interned-record decoder and record-view mutation corpus, with allocation controls. | `crates/foundation/shamir-types/src/codecs/interned/tests/bytes/hostile_input/decoder_hostile_tests.rs:23`; sibling `record_view_hostile_tests.rs:37` |
| fuzz-restore-2152 | Restore registry classification, wire decoding and v1/v2 parity tests. | `crates/server/shamir-sync/src/sync/durability/backup/restore/tests/hostile_input/classify_hostile.rs:50`; sibling `parity_v1_v2.rs:52` |
| fuzz-root-2132 | Root request/response decoder corpus and bounded worker harness, separate from the integrated wire codec. | `crates/query/shamir-query-types/src/wire/tests/hostile_input/root_decoder_hostile_tests.rs:49`; sibling `runner.rs:1` |
| fuzz-seed-2132 | Seed writer table-name checks plus metadata, row and frame-corruption tests. The two name predicates are absent on master despite newer changes to the writer. | `crates/engine/shamir-engine/src/repo/instance/seed/install/writer.rs:72`; sibling `tests/hostile_input/row_tests.rs:14` |
| fuzz-seedverify-2160 | Replication seed codec and verifier mutation matrices and structure cases. | `crates/server/shamir-sync/src/sync/replication_seed/tests/hostile_input/codec_cases.rs:24` |
| fuzz-shellinput-2178 | Shell secret input, activity command and selector parser boundary tests. | `crates/server/shamir-server/shell/terminal/secret/hostile_input_tests.rs:110`; `crates/server/shamir-server/shell/tests/commands/selector_hostile_input_tests.rs:1` |
| fuzz-syncstamp-2151 | Format-stamp inspection, journal frame and stamp mutation cases. | `crates/server/shamir-sync/src/format_stamp/tests/codec/hostile_input/inspect_cases.rs:21`; sibling `journal_cases.rs:22` |
| fuzz-tlsload-2183 | TLS load-or-generate file handling tests, including preservation of existing pairs. | `crates/server/shamir-server-security/tests/tls_load_hostile_tests.rs:195` |
| fuzz-tokengrammar-2163 | Token parser and username grammar cases with independent expectations. | `crates/net/shamir-connect/src/server/tests/hostile_input/token.rs:15`; sibling `username.rs:5` |
| fuzz-ts-2132 | TypeScript decoder corpus for depth, lengths, substitutions and random inputs. | `crates/client/shamir-client-ts/src/core/support/wire-dict/__tests__/hostile/hostile-depth.test.ts:54`; sibling `hostile-lengths.test.ts:170` |
| fuzz-tunables-2182 | Environment parameter parsing matrix and reference-policy checks. | `crates/foundation/shamir-tunables/src/tests/hostile_input_tests.rs:129` |
| fuzz-vectorload-2154 | Vector snapshot/delta reload mutation tests, fixtures and watchdog. | `crates/index/shamir-vector/src/snapshot/tests/streaming_acceptance/delta_reload_hostile/delta_mutation_tests.rs:30`; sibling `snapshot_mutation_tests.rs:49` |
| fuzz-wal-2132 | WAL segment decoder allocation probes and replay truncation cases; upstream still has the base test manifest. | `crates/storage/shamir-wal/src/tests/wal_segment/hostile_decoder_tests.rs:101`; sibling `hostile_replay_tests.rs:189` |
| fuzz-wasm-2132 | Deterministic module-admission mutation and malformed-input tests with their own seeds and runner. | `crates/wasm/shamir-wasm-admission/src/tests/hostile_input/mutation_tests.rs:58`; sibling `malformed_tests.rs:33` |
| fuzz-wasmhost-2150 | WASM host binding decode, guest result extent/depth and import refusal tests. | `crates/wasm/shamir-wasm-host/src/tests/hostile_guest/bindings/decode_error_tests.rs:21`; `crates/wasm/shamir-wasm-host/src/tests/hostile_guest/wasm_function/result_extent_tests.rs:1` |
| fuzz-ws-2147 | Branch clears the caller buffer on peer close and covers it with framing/handshake tests; master returns on close without those clears. | `crates/net/shamir-transport-ws/src/framing.rs:275`; `crates/net/shamir-transport-ws/tests/hostile/framing_hostile.rs:33` |
| fuzz-wsorigin-2168 | WebSocket origin validation and handshake fixtures, including accepted forms. | `crates/net/shamir-transport-ws/src/tests/origin_hostile/origin_validate.rs:110` |
| fuzz-wsupgrade-2162 | WebSocket upgrade/first-frame and REST bearer-gate parser tests. | `crates/server/shamir-server-security/src/security/perimeter/http_ws/tests/hostile_input/first_frame.rs:54`; `crates/server/shamir-server-security/src/security/perimeter/http_rest/tests/hostile_input/bearer.rs:207` |
| landing-rehearsal | The combined rehearsal retains the same unlanded engine-tx subtree as `engine-cut-tx` and an additional backup-alert flake brief; its tip has no fork ref. | `crates/engine/shamir-engine-tx/Cargo.toml:2`; `docs/dev-artifacts/prompts/perf/240-flake-win-backup-alert-slow.md:1` |
| lic-collect-2210 | Newly registered license-collection lane: two briefs and the third-party license report are absent from master; `packaging/` was also untracked. | `docs/dev-artifacts/prompts/release/418-rs-licenses.md:1`; `docs/dev-artifacts/prompts/release/420-lic-collect.md:1`; `docs/dev-artifacts/reports/2026-12-10-third-party-licenses.md:1` |
| mz-seed-2199 | Retention/resume and hold-floor tests, a test-support seam and findings; not a production retention fix. | `docs/dev-artifacts/reports/2026-12-08-seed-retention-resume.md:3`; `crates/server/shamir-sync/src/sync/replication_seed/tests/retention_resume_red_tests.rs:135` |
| overlay-gc-diag | Committed overlay merge-order tests, **plus staged-only** GC diagnostic (152 lines) and its one-line module declaration. A fork copy of a related tip cannot protect the index. | `crates/storage/shamir-tx/src/mvcc_store/tests/overlay_tests/overlay_merge_linear_tests.rs:43`; **index:** `crates/storage/shamir-tx/src/version/tests/overlay_gc_diag_tests.rs:1`, `crates/storage/shamir-tx/src/version/tests/mod.rs` |
| research-decode-stack-2144 | Decode stack-depth release assessment and brief. | `docs/dev-artifacts/reports/2026-12-06-decode-stack-depth.md:1` |
| research-fuzz-coverage-2186 | Inventory reconciliation identifying which consumers have hostile-input coverage. | `docs/dev-artifacts/reports/2026-12-08-fuzz-coverage-reconcile.md:1` |
| research-macos-gate-2126 | macOS merge-gate eligibility report and brief; no fork ref. | `docs/dev-artifacts/reports/2026-12-08-research-macos-gate.md:1` |
| research-open-2204 | Release decision record for open questions and its brief. | `docs/dev-artifacts/reports/2026-12-08-research-open-questions.md:1` |
| research-untrusted-inventory-2143 | Untrusted-input inventory for the release and its brief. | `docs/dev-artifacts/reports/2026-12-06-untrusted-input-inventory.md:1` |
| scram-pin-1 | SCRAM challenge identity/layout vectors and tests for the client and rotation message. | `crates/net/shamir-connect/src/client/tests/challenge_identity_tests.rs:58`; `crates/net/shamir-connect/src/common/tests/message_tests/challenge_rotation_tests.rs:17` |
| scram-pin-2 | Server handling and transcript/negotiation tests for the handshake version, on top of step 1. | `crates/net/shamir-connect/src/server/tests/security/handshake_version_tests.rs:1`; `crates/net/shamir-connect/tests/auth/integration_challenge_versions.rs:1` |
| scram-pin-3a | Shared Rust v2 test peer, test-support crate and end-to-end handshake fixture. | `crates/devtools/shamir-e2e/tests/internals/v2_scram.rs:68`; `crates/devtools/shamir-scram-test-support/Cargo.toml:1` |
| scram-pin-3b | Rust client signed-challenge/rotation layout and continuity tests. | `crates/client/shamir-client/src/client/handshake/tests/challenge_layout_tests.rs:21` |
| scram-pin-4a | TypeScript challenge fixtures with explicit handshake versions. | `crates/client/shamir-client-ts/src/core/support/__tests__/challenge-fixtures.ts:1` |
| scram-pin-4b | TypeScript challenge vector and raw-layout validation, including independent transcript checks. | `crates/client/shamir-client-ts/src/core/protocol/token/__tests__/challenge-vectors.test.ts:284`; sibling `raw-layout.test.ts:1` |
| scram-pin-5 | V2-only server rollout, refusal tests and support for decoding signed server challenges. | `crates/server/shamir-server/src/tests/engine/connection/handshake_wire_support.rs:1` |
| scram-pin-design | Design for checking pinned server identity before sending the client proof, with three brief revisions. | `docs/dev-artifacts/design/scram-pin-order.md:1` |
| ts-readvalue-depth-2142 | The reader and slice-depth helper match master, but the inherited TS decoder corpus and depth brief do not. Preserve the tests, not a duplicate production fix. | `crates/client/shamir-client-ts/src/core/support/wire-dict/__tests__/hostile/hostile-depth.test.ts:54`; `docs/dev-artifacts/prompts/release/279-ts-readvalue-depth.md:1` |
| wire-decode-bench | Registered request-decoding benchmark comparing named and positional encoding; both bench source and brief are absent. | `crates/server/shamir-server/benches/wire_decode_measure.rs:1`; `docs/dev-artifacts/prompts/perf/167-wire-decode-measure.md:1` |
| wire-dict-2-clients | Rust client, shell and napi numeric-codec design and brief; the later code integration does not preserve these documents. | `docs/dev-artifacts/design/wire-dict-3-rust-clients.md:1`; `docs/dev-artifacts/prompts/perf/211-wire-dict-2-rust-clients-design.md:1` |
| wire-dict-2-mode | Alternative codec-mode prototype and tests that restore the nested mode guard and encode filter variants. | `crates/query/shamir-query-types/src/wire/tests/filter/wire_mode_guard_tests.rs:10`; sibling `filter_wire_tests.rs:7` |
| wire-dict-4-oracle-c4k2 | Named/numeric byte vectors and positional-refusal cases for DDL operations. | `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/ddl_ops_side/add_schema_rule_op_tests.rs:55`; sibling `create_table_op_tests.rs:141` |
| wire-dict-4-oracle-c4k2b | Additional record, result and cursor-root wire fixtures and corrected expected bytes. | `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/read_side/core/query_record_tests.rs:1`; `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/roots_side/cursor_roots_tests.rs:1` |
| wire-dict-spike | Prototype ambiguity and strict-decoding experiments, with a separate measurement report. | `crates/query/shamir-query-types/src/wire/tests/value_types/wire_dict_ambiguity.rs:93`; `crates/query/shamir-query-types/test-vectors/wire-dict-2a-spike-report.md:1` |
| oq1-depth-cap-2210 | Unified request-depth-cap brief and inherited fuzz work, not a claim that the cap is implemented. | `docs/dev-artifacts/prompts/release/427-oq1-depth-cap.md:1` |
| oq3-pull-head-2210 | Pull head/follower page-bound brief and inherited corpus. | `docs/dev-artifacts/prompts/release/428-oq3-pull-head.md:1` |
| oq4b-pem-tcp-2210 | Complete PEM-section handling brief on the unlanded test stack. | `docs/dev-artifacts/prompts/release/430-oq4b-pem-tcp.md:1` |
| oq4d-vector-finite-2210 | Finite-vector load/upsert validation brief on the unlanded test stack. | `docs/dev-artifacts/prompts/release/431-oq4d-vector-finite.md:1` |
| oq4e-indexinfo-2210 | Stateless legacy IndexInfo refusal brief and inherited tests. | `docs/dev-artifacts/prompts/release/429-oq4e-indexinfo.md:1` |
| oq7-docs-decisions-2210 | Release decision documentation brief and open-questions report. | `docs/dev-artifacts/prompts/release/432-oq7-docs-decisions.md:1`; `docs/dev-artifacts/reports/2026-12-10-open-questions.md:1` |
| wn1-slot-reader-2210 | Expected-slot reader and changes-since reply brief, plus the wire-next report shared by all six WN lanes. | `docs/dev-artifacts/prompts/release/421-wn1-slot-reader.md:1`; `docs/dev-artifacts/reports/2026-12-10-wire-next.md:1` |
| wn2-ts-c4l-2210 | TS C4l and replication response-root brief. | `docs/dev-artifacts/prompts/release/422-wn2-ts-c4l.md:1` |
| wn3-o8-operands-2210 | Write-slot operand codec and SDK eligibility brief. | `docs/dev-artifacts/prompts/release/423-wn3-o8-operands.md:1` |
| wn4-subs-codec-2210 | Subscription codec provenance brief. | `docs/dev-artifacts/prompts/release/424-wn4-subs-codec.md:1` |
| wn5-c4k-oracles-2210 | C4k test restoration brief; an untracked DDL test directory is not protected by its tip. | `docs/dev-artifacts/prompts/release/425-wn5-c4k-oracles.md:1`; `crates/query/shamir-query-types/src/wire/codec/tests/derive/converted/ddl_ops_side/` |
| wn6-compat-matrix-2210 | Named-codec compatibility matrix brief. | `docs/dev-artifacts/prompts/release/426-wn6-compat-matrix.md:1` |

## Why 42 worktrees are C, not B or A

- **C-W (39):** Every marked tip is reachable from integration head `9ce56ac11`. Its *entire tree*, `6a7969c060507b229eb47f485d2753508e30d1e3`, is the tree of upstream squash `88e993b9d` (#686). For example, `wire-dict-2-integ`'s `crates/client/shamir-client-ts/src/core/support/wire-dict/adapters/impl/c4k/field-rule-dto.ts` is unchanged on master, but the branch's older REST dispatch test path is missing. For `wire-dict-2-gate`, the strict identifier error survives at `crates/query/shamir-query-types/src/wire/codec/strict_ids.rs:25`, but the old decode wrapper in that file does not. These are integrated intermediate states; the final squash does not prove every intermediate blob survived. No W row qualifies for automatic deletion.
- **C-N (2):** `reserved-db-names` and `portable-db-names` are both reachable from `17d34aee5`. Its complete tree `09e93ef3e5e3e49de0449bc6c04ad2d1e4c4bba0` equals `eed5643dc` (#685). Master's `crates/engine/shamir-db/src/shamir_db/shamir_db/catalog/reserved_db_names.rs:79` adds Windows device-name handling beyond the reserved-name branch. The two rows have 24 and 18 different blobs respectively; a landed batch is not exact equality of either tip.
- **C-U (1):** Master retains the indexed-identity mismatch refusal and the fallible reverse scan (`crates/server/shamir-server-security/src/security/user_directory/directory/directory_admin.rs:65` and `:122`). The diff from `fix-userremove-2193` changes the record decoder to `strict_decode_user`; it does not remove the guard. Upstream also changed token-store decoding and Windows test sampling. No missing path, but 11 differing blobs prevent A.

## Local and fork branch inventory

OBSERVED: 148 local names, 165 fork branch names, 107 shared. Of the shared names, 105 point at the same commit. Local `master` is **5 ahead, 0 behind** `fork/master` (`8c3aa9f0e`); local `checkpoints` (`015940dd2`) is **27 ahead, 0 behind** `fork/checkpoints` (`dcc3efa03`). Local `master` already mirrors `origin/master`. `fork/HEAD` is symbolic metadata, not a fork-only branch. No fetch or hosting API calls were made.

**Local branches without any registered checkout (6).** These are not worktree deletion candidates; in particular, retain `master`.

| Local name | Tip | Same-name fork |
|---|---|---|
| flake-win-rollback-relaunch | 7609f9b64 | same |
| master | 1172d8c8f | behind by 5 |
| overlay-gc-linear | e70835de8 | same |
| overlay-merge-linear | 60880a86b | same |
| rel-r2c-design | 21d9fac7b | same |
| wire-dict-2-mode-snap | a424de2e0 | same |

**Local-only names (41).** Seventeen audited B names: the six `oq*` and six `wn*` rows above, `bincode-design-2210`, `landing-rehearsal`, `lic-collect-2210`, `overlay-gc-diag`, `research-macos-gate-2126`. The other 24 are excluded live worktrees: all five specified `ft2-*`, `fuzz-tail2-2210`, the fourteen `fz-*-2210`, and the four `rs-*-2210`. The remaining excluded worktree, `fuzz-tail-2210`, has a matching fork branch.

**Fork-only branches (58).** Names below include the `fork/` prefix. This is a difference of name sets, **not** a deletion list or a verdict about their contents.

```text
fork/batch-g-2212
fork/batch-h-2210
fork/checkpoint/2026-10-26-p1-wave
fork/compat-limits-doc
fork/crash-kill-acked
fork/cursor-terminal-audit
fork/deny-chrono
fork/docs-ci-tail
fork/flake-win-backup-alert-slow
fork/flake-win-explain-audit-race
fork/flake-win-logical-import-locked
fork/flake-win-shutdown-hang
fork/flake-win-zero-budget-hang
fork/fuzz-batch-2210
fork/fuzz-clientdec-2161
fork/fuzz-clientpeer-2189
fork/fuzz-clientresume-2174
fork/fuzz-follower-2158
fork/fuzz-http-2145
fork/fuzz-idxstate-2157
fork/fuzz-idxstate2-2171
fork/fuzz-replreceipt-2153
fork/fuzz-secstores-2155
fork/fuzz-synchandshake-2170
fork/fuzz-typesid-2164
fork/index-samename-2205
fork/index-samename-2205b
fork/isolation-matrix
fork/longpoll-2210
fork/longpoll-notify
fork/macos-non-utf8-name
fork/mz-backfill-2202
fork/mz-dump-2210
fork/names-2208
fork/scale-envelope-1m
fork/scale-step2-2195
fork/scale-verify-2195
fork/shape-stats-tracked
fork/shutdown-owner
fork/small-oracles-decisions
fork/tx-execute-binding
fork/wire-dict-4-merge-c4f
fork/wire-dict-4-ts-c4
fork/wire-dict-4-ts-c4b
fork/wire-dict-4-ts-c4b-plan
fork/wire-dict-4-ts-c4c
fork/wire-dict-4-ts-c4c2
fork/wire-dict-4-ts-c4d
fork/wire-dict-4-ts-c4e
fork/wire-dict-4-ts-c4f
fork/wire-dict-4-ts-c4gh
fork/wire-dict-4-ts-c4hi
fork/wire-dict-4-ts-grammar
fork/wire-integ-2210
fork/wire-ro-1a
fork/wire-ro-1b
fork/wire-ro-1c
fork/wire-ro-1d
```

## Reproducible content census (read-only)

The lane's command guard refused the whole `git worktree` command family, including `list --porcelain`. Instead, the census read each registration's `gitdir` and `HEAD`, including the detached checkout, and cross-checked attached locations with `for-each-ref`'s `%(worktreepath)`. No missing registered directory or administrative lock was observed. The main checkout is not classified as an unoccupied branch. The registration source, exclusion predicates and raw, NUL-delimited path comparison are below.

The Python block below reads refs, worktree registration, commit objects and short status. It returns one record per eligible worktree; each path tuple contains its name-status letter (renames expanded), path, category, base blob, tip blob and master blob. No checkout, refresh, fetch, index write, test or remote API call is required.

```python
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
from fnmatch import fnmatchcase
import subprocess

MASTER = '1172d8c8f644f33a56786399bcd5f37d4a9cb96b'
SUFFIX = ('.rs', '.ts', '.toml', '.md', '.yml', '.json')
LIVE = {'fuzz-tail-2210', 'fuzz-tail2-2210', 'ft2-ts-2210', 'ft2-dump-2210',
        'ft2-index-2210', 'ft2-root-2210', 'ft2-restore-2210'}
ZERO = '0' * 40

def git(*args):
    return subprocess.check_output(['git', '--no-optional-locks', '-c', 'core.fsmonitor=false', *args]).decode('utf8')

def references():
    return dict(line.split(' ', 1) for line in git('for-each-ref', '--format=%(refname) %(objectname)', 'refs/heads', 'refs/remotes/fork').splitlines())

def registry():
    common = Path(git('rev-parse', '--path-format=absolute', '--git-common-dir').strip())
    root = common.parent / 'worktrees'
    for entry in (common / 'worktrees').iterdir():
        path = Path((entry / 'gitdir').read_text(encoding='utf8').strip()).parent
        if not path.is_relative_to(root):
            continue
        name = path.name
        if name in LIVE or fnmatchcase(name, 'fz-*-2210') or fnmatchcase(name, 'rs-*-2210'):
            continue
        head = (entry / 'HEAD').read_text(encoding='utf8').strip().removeprefix('ref: ')
        yield name, path, head

def collect():
    refs = references()
    master = dict((p, h) for h, p in (r.split('\t', 1) for r in git('ls-tree', '-rz', '--format=%(objectname)%x09%(path)', MASTER).split('\0') if r))
    def one(item):
        name, path, ref = item
        tip = refs.get(ref, ref)
        base = git('merge-base', MASTER, tip).strip()
        chunks = iter(git('diff', '--raw', '--no-abbrev', '--no-renames', '-z', base, tip).split('\0')[:-1])
        files = []
        for hdr, p in zip(chunks, chunks):
            oldmode, newmode, old, new, change = hdr.split()
            m = master.get(p, ZERO)
            kind = ('X' if new == ZERO else 'I') if new == m else ('M' if m == ZERO else 'D')
            files.append((change, p, kind, old, new, m))
        branch = ref.removeprefix('refs/heads/') if ref.startswith('refs/heads/') else None
        remote = refs.get('refs/remotes/fork/' + branch) if branch else None
        ahead = int(git('rev-list', '--count', remote + '..' + tip)) if remote else None
        dirty = git('-C', str(path), 'status', '--short').splitlines()
        date, subject = git('show', '-s', '--format=%cs%n%s', tip).strip().split('\n', 1)
        return name, branch, tip, base, files, dirty, ahead, date, subject
    with ThreadPoolExecutor(max_workers=4) as pool:
        return list(pool.map(one, sorted(registry())))
```

### Full path ledger for the recorded tips (TSV to stdout)

To inspect every one of the 14,538 observations independently of changing local branches, run the two Python blocks together with `python -I` from the repository root. The second block uses **only the table's pinned commits**, so it also works after a worktree is removed provided the objects remain available. Columns: worktree, base-to-tip change, classification, path, base blob, tip blob, master blob (`-` = absent). Filter by the first column for one worktree. Repeated paths are intentional: a change inherited by ten branches counts once in each of the ten rows.

```python
report = Path('docs/dev-artifacts/reports/2026-12-10-worktree-hygiene.md')
master_blobs = {p: h for h, p in (entry.split('\t', 1) for entry in
    git('ls-tree', '-rz', '--format=%(objectname)%x09%(path)', MASTER).split('\0') if entry)}
labels = {'I': 'IDENTICAL', 'D': 'DIFFERENT', 'M': 'ABSENT', 'X': 'DELETED-ON-BRANCH-AND-ABSENT'}
print('worktree', 'change', 'class', 'path', 'base_blob', 'tip_blob', 'master_blob', sep='\t')
for line in report.read_text(encoding='utf8').splitlines():
    if not line.startswith(('| A |', '| B |', '| C-W |', '| C-N |', '| C-U |')):
        continue
    _, slug, tip, base, expected, *_ = (val.strip() for val in line.strip('|').split('|'))
    fields = iter(git('diff', '--raw', '--no-abbrev', '--no-renames', '-z', base, tip).split('\0')[:-1])
    counts = dict.fromkeys('IDMX', 0)
    for header, path in zip(fields, fields):
        if not path.endswith(SUFFIX):
            continue
        _, _, old, new, status = header.split()
        m = master_blobs.get(path, ZERO)
        key = ('X' if new == ZERO else 'I') if new == m else ('M' if m == ZERO else 'D')
        counts[key] += 1
        print(slug, status, labels[key], path, *(x if x != ZERO else '-' for x in (old, new, m)), sep='\t')
    assert '/'.join(map(str, counts.values())) == expected, slug
```
