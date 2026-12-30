# Design #2835: the TypeScript client in its own repository

## 1. Owner page

**Decided.** The TypeScript client moves to `github.com/shamir-db/shamir-db-ts`. The server repository keeps it at the old place, `crates/client/shamir-client-ts`, as a *submodule*: a link to one exact commit of the other repository. Whoever fetches the server gets exactly that version of the client.

**What moves.** The client, its tests and its documentation, with their whole history. The Node client, the tests against a real server and the release stay in the server repository. The package name, all version numbers and "nothing is published on npm" stay as they are.

**In which order.**

1. The client is made self-contained while it is still here. Nothing moves yet.
2. Its history is copied into the new repository, and the checks there become green.
3. One pull request in the server replaces the folder by the link.
4. From then on the client is changed in the new repository.

**What gets slower.** A change that touches both sides needs two pull requests, merged in a fixed order. This will be the normal case: since 30 November 29 commits changed the client, and all 29 also changed other files. The checks of the new repository build the server once more. A fresh working copy needs one more command.

**What cannot be undone.** Every step can be taken back by a pull request. One duty stays forever: from the third step on, old versions of the server point to commits of the new repository, so that repository may never be deleted and its history never rewritten.

**What still needs the owner's word.** The creation of the repository and the start of the move.

Lines below refer to `master` at `ba052e10c`. "The folder" means `crates/client/shamir-client-ts`. `CI` in front of a line number means `.github/workflows/ci.yml`.

## 2. Which jobs need the submodule

A job that needs the folder gets `submodules: true` in its `actions/checkout` step. Without it the folder exists but is empty. "Condition" says when the job reads it; the input is `true` there as well, because one small fetch is cheaper than a condition that can be wrong. A case in `scripts/ci/tests/gates/merge/test_gate_inventory.py` holds this list, so that a new job cannot forget the input.

| Workflow, job | Needs it | Why |
|---|---|---|
| `ci.yml` `fast`, `fmt` | yes | `CI:245,363` run `packaging/clients/test_client_packages.py:100-103` (reads `package.json`); `CI:253,373` check that source files named in the pages exist (`docs/links/check.py:65-67`) |
| `ci.yml` `test` | condition: `shamir-query-types` is selected | the register is a lib test and opens TypeScript files (`register.rs:721,732`); the archive holds programs only (`CI:789`). `fast` runs the same tests (`CI:297`) |
| `ci.yml` `integration` | condition: Linux | `CI:942-945` runs the register in every full run |
| `ci.yml` `ts-unit` | yes | `CI:1024-1036`, with the page examples written into the folder (`docs/examples/action.yml:12,25`) |
| `ci.yml` `deny` | yes | audit (`CI:1138`, `dependency-audit/action.yml:26`) and licences (`CI:1140`) |
| `ci.yml` `node-binding` | yes | builds and packs the TypeScript package (`CI:1649,1713`) |
| `ci.yml` `ts-e2e` | yes | `live-ts/action.yml:50-110`. The account switch (`CI:1803-1804`) and the quick start page (`CI:1806`) hang on this lane, use only the server binary and stay |
| `ci.yml` `node-e2e` | yes | `live-node/action.yml:38-43` builds the client (`tests/e2e/package.json:10,18`). The Windows service check (`CI:1825-1826`) hangs on this lane, uses only the server binary and stays |
| `ci.yml` `matrix-self-check` | yes | `CI:1878` runs `checks.py`, see section 3 |
| `ci.yml` `plan`, `affected`, `clippy`, `wasm32-guest-check`, `rustdoc`, `engine-features`, `engine-features-fast`, `test-build`, `cooldown`, `loom-model`, `test-discovery`, `rust-guard-selftest`, `semver`, `recursion-release`, `merge-gate` | no | Rust, Git data or job results only; `affected` sees the pin as a changed path |
| `ci.yml` `source-integrity` | no | its layout check (`CI:1355-1356`) lists the parent's files; the link is one entry and does not end in `.ts` (`check_layout.py:82,129,144`). The client's own layout is checked in `shamir-db-ts` |
| `ci.yml` `packaging` | see `package-artifacts.yml` | calls it (`CI:1946`) |
| `package-artifacts.yml` `client-ts-package` | yes | `:315-329` |
| `package-artifacts.yml` `client-node-package` | yes | `npm ci` (`:415`) with the dependency `file:../shamir-client-ts` (`shamir-client-node/package.json:53`) |
| `package-artifacts.yml` `client-rust-bundle` | no | section 3, last row |
| `package-artifacts.yml` `build`, `linux-notice`, `docker`, `package-check`, `client-rust-consumer`, `client-ts-consumer`, `client-node-consumer` | no | the server, or finished archives (`:346-359`, `:442-470`) |
| `release.yml` `test` | yes | the whole lib suite on three systems (`:143`) |
| `release.yml` `ts-unit`, `ts-e2e`, `node-e2e` | yes | `:258-259`, `:272`, `:284` |
| `release.yml` `version-consistency` | yes | `:371-382` reads `package.json` and the lock file |
| `release.yml` `fmt`, `clippy`, `integration`, `sbom`, `sign`, `github-release` | no | `integration` runs `kind(test)` only (`:219`), the register is a lib test; `sign` has no checkout |
| `ts-e2e-nightly.yml`, both jobs | yes | the two live lanes (`:50,58`) |
| `supply-chain.yml` `audit` | yes | `:58,78`, the same audit action |
| `supply-chain.yml` `sbom`, `exceptions-expiry` | no | Rust only |
| `macos.yml` | condition: leg `lib tests` | `:39-40`; clippy, integration and recursion do not read it |
| `hnsw-recall-matrix.yml` | condition: `load_runs`, or an own `int_filter` | `:127-136` runs the whole lib suite; `:220` runs what the filter names |
| `flake-loop.yml` | condition: package `shamir-query-types` | `:37,63` |
| `website.yml` | no, after the two links of section 6 step 3 | a relative link to a missing file fails the build (`website/scripts/sync.mjs:136`) |
| `cache-warm.yml`, `fuzz-nightly.yml`, `hot-path-ab.yml`, `perf-gate.yml`, `power-loss.yml`, `reference-datadir.yml`, `stress-nightly.yml`, `wasm-bench.yml` | no | Rust builds and benches; `stress-nightly.yml:69-93` does not run `shamir-query-types` |
| `workspace-weekly.yml` | no | starts `ci.yml`, has no checkout |

Composite actions not named above (`build-test-archive`, `enable-sccache`, `docs/rust-examples`, `gates/alert-rules`) do not read the folder.

## 3. Which scripts change, and how

| Place | Today | Change |
|---|---|---|
| `CI:155` | `crates/client/shamir-client-(node\|ts)/` wants a slash; a moved pin is the bare path | `crates/client/shamir-client-node/`, `crates/client/shamir-client-ts(/\|$)` and `\.gitmodules$` |
| `scripts/ci/matrix/edges.toml` | `:173-178`, `:216-221`, `:257-262`, `:264-278` name files inside the folder, which no longer appear in a server diff | delete these four; `:84-93` loses the two Node paths, whose tests move (section 4) and which select `node` by their crate (`selection.py:580`); one new edge: paths `crates/client/shamir-client-ts` and `.gitmodules`, no crates, flags `ts`, `node`, `live`. The register needs no crate here: `CI:942-945` runs it whatever is selected |
| `scripts/ci/matrix/selection.py:450-451` | `deny` only for file names such as `package-lock.json` | `deny` also for the bare folder path and `.gitmodules`: a pin can bring a new lock file |
| `selection.py:376,521-524` | the bare path is unknown and would select the whole workspace (`:558-559`) | `:376` also accepts the bare path; `:521-524` stay (`ts`, `live`). The branch with a slash stays for the look back over 30 commits (`CI:1881`) |
| `checks.py:388-391` | `.gitmodules` is an unknown top-level entry | add it to `known` |
| `checks.py:200-264` | `os.walk` over the folder looks for reads that leave the package. After section 4 there are none (`:254-256` skips inner paths), and an empty folder passes | replaced: read the client's list of contract files (section 4); no list is a finding that names the folder; every listed file exists here and either has an edge with `ts` or lies in `shamir-query-types`, which sets `ts` by itself (`selection.py:579`) |
| `checks.py:111,356`; `affected_crates.py:198,244` | list `*.rs` and top-level names; already accept the bare path | none |
| `scripts/ci/tests/matrix/test_matrix_selection.py:397,402,537-554,561-611` | paths inside the folder | the pin alone selects exactly `ts`, `node`, `live`, `deny` and no crate |
| `scripts/ci/gates/npm_licenses_check.py:212-239` | finds lock files by `git ls-files` of the parent; the client's lock file would vanish without a word | `main` always adds `crates/client/shamir-client-ts/package-lock.json`; if it is missing, `:177-178` already reports an unreadable lock file. New test: without the file the check fails |
| `dependency-audit/action.yml:26` and its test `test_npm_licenses_check.py:918-949` | three folders by name; the test covers the audit, not the licence check | none |
| `packaging/licenses/collect.py:577-585,628-641,759` | lock file and installed packages at the old path | none; the collection stays in `CI:1026-1029` |
| `docs/links/check.py:22` | lists the client's pages by `git ls-files`; they would vanish without a word | delete the line; `shamir-db-ts` checks its own pages. `:65-67` stays |
| `register.rs:716` (`check`) | `surface_scan.rs:247-250` reads a missing file as empty: rows fail with misleading texts (`:330-335`, `:457-466`), and the probe rows `named_surface.txt:73,130-131` pass | first line of `check`: without `package.json` in the folder it fails and names the folder and the command of section 5 |
| `live-ts/action.yml:20-22,80,105` | compares with `GITHUB_SHA` | an input `expected-sha` with `GITHUB_SHA` as default, so that `shamir-db-ts` can use the same lane (section 5); `test_gate_inventory.py:308` follows |
| new: `.github/actions/gates/ts-pin` with its script | nothing | the pin check of section 5: job `ts-pin`, listed in `CI:1966` and `merge_gate_check.py:39-65`. It lies here because `scripts/ci`, `gates`, `compiled` and `matrix` are full (7 entries) |
| `package-artifacts.yml:326-329` | returns to the workspace before it reads the revision | none: tag and revision stay those of the server |
| `package-artifacts.yml:238` | `git archive` of `crates` brings the client along; afterwards it brings an empty folder | stated exclusion: the Rust bundle no longer has the TypeScript source. Its check wants three Rust files (`client_packages.py:23`), its consumer builds `shamir-client` only (`:289-293`), and the client ships as its own archive. One sentence in `deploy/VERIFY.md:85` and `COMPATIBILITY_POLICY.md:59` |

Not affected: the private path check skips what is not a file (`private_paths_check.py:59`). The gates that walk the disk for `*.rs` (`engine_handles_check.py:30`, `adapter_lint.rs:193-222`, `surface_scan.rs:139-161`) will enter the submodule: this is why copies of Rust files get another ending in section 4.

## 4. Contract files

**The mechanism.** The client's tests read contract files only inside their package, from `configs/contract/`:

- `sources.json`: a list of sources, each with repository, commit and files;
- `server/<original path>`: the copies; a file ending in `.rs` is stored as `.rs.txt`;
- `contract.py`: `check` compares the copies byte for byte with the recorded commit, `update` fetches them, `drift` compares with the newest `master`, as in `shamir-db-go` (`scripts/contract.py:278-323`, `.github/workflows/drift.yml`); and `overlay --from <server root>` writes the files of a server working tree over the copies.

**The server overlays before it tests.** Without that, a changed vector in a server pull request would be compared with the client's old copy and pass. `ts-unit` in `ci.yml` and `release.yml` and the lane `live-ts` run `overlay` first. So the edges with the flag `ts` (`edges.toml:17-152`) keep their meaning, and a listed file that was moved or deleted fails by name.

**What checks the copies afterwards.** In `shamir-db-ts`: `check`, and a scan that refuses any test path that leaves the package and any copy without a reader. In the server: `overlay` and the new part of `checks.py` (section 3).

All reads that leave the package today, 29 copied files of about 0.9 MB (paths of the readers below `src/`):

| File read | Made and checked by | Readers | What happens |
|---|---|---|---|
| `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json` | Rust; compared with the types in `shamir-query-types` | `__tests__/connection/numeric-dial.test.ts:450`, `root-terminal.test.ts:77`, `ids-drift.test.ts:65`, 7 more | copy |
| the same folder: `future-replies.txt` | by hand; read by the Rust and the Node client (`hostile_peer/codec.rs:94`, `wrapper.test.js:675`) | `bridge-reply.test.ts:502` | copy |
| the same folder: `CLIENT_BROWSER.md` | by hand | `platform/__tests__/browser-docs.test.ts:15` | copy |
| `shamir-query-types`: `numeric_vectors.json` | Rust writes and checks it | 25 test files, for example `root-terminal.test.ts:43` | copy |
| `shamir-query-types`: `slot_manifest.txt` | Rust; frozen by `removal_register_tests.rs:110` | `ids-drift.test.ts:68`, `slot-manifest-drift.test.ts:73`, `root-terminal.test.ts:79` | copy |
| `shamir-query-types`: `wire_fault.rs`, `db_message.rs`, `reply_family_drift_tests.rs`, `query_record_unit_tests.rs`, `seed_status_tests.rs` | Rust source | `fault-codes.test.ts:27`, `request.test.ts:17`, `schema-migration-replies.test.ts:60`, `typed-changes-since.test.ts:25`, `typed-reply-families.test.ts:40,44` | copy as `.rs.txt` |
| `shamir-query-types/test-vectors/`: `admin_hmac_v2.json`, `admin_reply_members.json` | Rust (`admin_hmac_v2_vectors.rs:297`, `admin_reply_tests.rs:17`) | `hmac.test.ts:10`, `numeric/__tests__/session.test.ts:102` | copy |
| `shamir-query-builder`: `wire_ops_matrix.json`, `create_index_matrix.json`, `vector_filter_msgpack.json`, `repl_ddl_msgpack.json`, `schema_migration_canonical_vectors.json`, `list_activity.json` | Rust builder tests | the parity tests under `core/builders/` | copy |
| `shamir-connect/test-vectors/`: `challenge_identity_v2`, `challenge_layout_v2`, `session_frames_v1`, `auth_key_session_v1`, `rest_request_proof_v1`, `auth_key_enrollment_v1`, `numeric_session_envelopes` (all `.json`) | Rust | `protocol.test.ts:50-55`, `session-wire/vectors.test.ts:108-127`, `rest.test.ts:57-67`, `enrollment.test.ts:28`, `legacy-envelope.test.ts:24`, `negative-helpers.ts:78` | copy |
| `shamir-client-node`: `transaction-integers.json` | Node client (`execute.test.js:559`) | `transaction-integers.test.ts:19` | copy |
| `shamir-client-node/js`: `wrapper.d.ts`, `facade/options.d.ts`, `facade/replies.d.ts` | Node client | `node-surface.test.ts:14`, `foreign-client.test.ts:10`, `reply-types.test.ts:13` | copy: declarations only |
| `shamir-client-node/js/wrapper.js`, `src/lib.rs` | Node client | `fault-codes.test.ts:45-87` | these three comparisons move to `shamir-client-node/src/tests/wrapper.test.js`: their subject is the Node tables |
| `shamir-client-node/js/facade/database.js` | Node client | `subscription-handle.test.ts:306` to the end | moves to the same file: it runs Node code. That file runs after the client is built (`shamir-client-node/package.json:36`) and may load `dist` as `execute.test.js:356` does |
| the server workspace: binary, `crates/`, `Cargo.toml`, `Cargo.lock` | - | `e2e-harness.ts:21,46,63-67`, `connect.test.ts:25-34,247` | variable `SHAMIR_SERVER_ROOT`, set by `live-ts`; `SHAMIR_SERVER_BIN` stays first (`e2e-harness.ts:38`). Without the variable there is no look outside the package and no freshness check; `connect.test.ts` uses the harness |

`named_surface.txt` is not copied: no TypeScript test reads it.

**`named_vectors.json` goes the other way.** The client makes it (#2833, not merged yet): a test under `core/support/dictionary/numeric/__tests__/named-vectors/` builds it from the public builders and compares it with the file; on a difference CI uploads the new one. The original lies in `configs/contract/named_vectors.json`. The server keeps a copy at `docs/guide-docs/client-server-protocol-spec/named_vectors.json`, where Rust tests and `shamir-db-go` read it. `checks.py` compares the two files byte for byte.

**When `shamir-db/common` becomes the source** (`repo-common.md`, section 8 step 4):

1. In `sources.json` 25 files change to the repository `common` and its commit; the four files of the Node client keep the server as their source. This is why the file holds a list of sources from the start.
2. The overlay in the server takes the 25 files from the checkout of `common` that the server builds with.
3. `named_vectors.json` is still made by the client. `common` holds the copy; the server compares it with the pinned client, because only the server has both.
4. The register stays whole in the server and reads the TypeScript rows (`named_surface.txt:166,211,223-224`) through the submodule, as `repo-common.md` section 7 gate 1 says. Nothing changes here.

## 5. Work with two repositories

**Checks in `shamir-db-ts`.** One required job, `merge gate (required)`, fails when a job failed or was skipped (model: `.github/workflows/ci.yml:98-116` of `shamir-db-go`). Behind it, on Node 22 and Linux as today: type check and unit tests; contract check and path scan; layout, private paths, links; licences of the lock file; `npm audit`; the live lane, with Chrome only, as today. `check_layout.py`, `private_paths_check.py` and `npm_licenses_check.py` are copied. `drift` runs weekly.

**The live lane there is the server's own.** The job checks out the server at the commit in `sources.json`, puts the candidate of the client into the folder, and calls `./.github/actions/live-ts` with `expected-sha` set to that server commit. One definition, two callers. It builds the server; how long that takes there has not been measured, the limit in the server is 60 minutes (`CI:1792`).

**What stays in the server.** All jobs of section 2. `ts-unit` stays because only it shows that a changed server file still fits the pinned client.

**The pin check (`ts-pin`)** runs on every pull request and every push to `master`:

1. `.gitmodules` has exactly one entry: this path and `https://github.com/shamir-db/shamir-db-ts.git`. The address is written in full: a relative one would point to the owner of a fork.
2. The pinned commit is an ancestor of `master`, fetched from that address, not from the owner of the running repository.

**A change that needs both sides:**

1. TypeScript: a branch in `shamir-db-ts`. If contract files change, the server branch is pushed first and has a pull request in the main repository, so that its commit can be fetched; the TypeScript branch takes the copies from it by `update`.
2. Server: the pull request pins the TypeScript branch commit. Everything runs; only `ts-pin` is red, and with it the merge gate.
3. Both are green apart from that: TypeScript is merged.
4. The pin moves to the merged commit. `ts-pin` is green, the full run repeats, the server is merged.
5. The next TypeScript change records the merged server commit in `sources.json`; until then `drift` reports the difference.

Between steps 3 and 4 the `master` of the client knows more than the server's. This is safe only for additions, so an incompatible change of the protocol is first made in a compatible form.

A change of the client alone needs step 1 and, when the server shall ship it, a pull request that moves the pin. A release needs the same: `release.yml:371-384` compares the client's version with the tag, so the version is raised in `shamir-db-ts` first.

**Forks used only for CI** need no secret: both repositories are public. The candidate commit must lie in `shamir-db-ts` itself, as a branch or as the head of a pull request there; a commit that exists only in someone's fork is not to be relied on.

**Local work.**

| Case | Command |
|---|---|
| fresh clone | `git clone --recurse-submodules <address>` |
| existing clone, and after every pull that moved the pin | `git submodule update --init` |
| new worktree: `git worktree add` leaves the folder empty | `git -C <worktree> submodule update --init` |
| change the client | make a branch inside the folder, commit and push there, then `git add crates/client/shamir-client-ts` in the server |

Most work needs no files: the pre-push hook runs formatting, clippy and layout (`.githooks/pre-push:29-36`), and none of them reads the folder. So the hook gets no new check. What an empty folder does elsewhere:

| Check | With an empty folder |
|---|---|
| hook, `cargo check`, `cargo clippy`, `cargo fmt`, `check_layout.py` | pass, rightly |
| `docs/links/check.py` | fails: `no such file: crates/client/shamir-client-ts/...` for every mention |
| `packaging/clients/test_client_packages.py` | fails: `package.json` not found |
| `test_matrix.py --check`, `npm_licenses_check.py`, the register | would pass silently, wholly or in part; after section 3 they fail |
| building the clients, `tests/e2e` | npm fails for want of `package.json` |

The checks changed in section 3 use one text: `crates/client/shamir-client-ts is empty: run git submodule update --init`.

`git add -A` in the server also takes a moved pin along. The diff shows it as one line; `ts-pin` catches it only if the commit is not on `master`.

## 6. The move, step by step

| Step | Server `master` | `shamir-db-ts` `master` | Way back |
|---|---|---|---|
| 0. Create the empty repository (owner's word) | unchanged, green | does not exist | delete the repository |
| 1. Make the client self-contained | green, folder still inline | does not exist | revert the pull request |
| 2. Fill the new repository | unchanged, green | filtered history plus its CI, green, then protected | overwrite or delete it; nothing depends on it |
| 3. Replace the folder by the link | green, pinned to `master` of the other | green, unchanged | revert the pull request: the inline folder returns |
| 4. Normal work | green | green | revert as in step 3, and first carry the client's new commits back as patches |

**Step 1, server pull request.** Section 4: `contract.py`, `sources.json`, the readers, the variable, the moved tests, the input of `live-ts`. In this step the copies are not committed: `overlay` makes them before each test run and `.gitignore` hides them, so the server never holds a contract file twice. `configs/` is the place because the package root already has seven entries. The links of the client's pages to the server (`docs/README.md:15,88`) become full addresses. The new part of `checks.py` comes with this step, because the old scan finds nothing from here on. The lane #2833 is merged before or in this step.

**Step 2, the history.** From a fresh clone of the server at the merged commit of step 1, called X:

| Old path | New path |
|---|---|
| `crates/shamir-client-ts/` (2026-06-08 to `b9d837e49`, 2026-11-07) | `/` |
| `crates/client/shamir-client-ts/` (since then) | `/` |

`git filter-repo` with both paths. The result is pushed as the first `master` of the empty repository, so no unrelated histories have to be joined. The proof that nothing was lost: the tree of the last filtered commit has the same id as `X:crates/client/shamir-client-ts`. One commit follows with the CI, the copies, both licence texts and `.gitattributes`: the server's rule `eol=lf` (`.gitattributes:7`) does not reach into a submodule, and the tests compare bytes. When the gate is green, `master` is protected and never rewritten again. Issue numbers in old commit messages mean `shamir-db/shamir-db`; the README says so.

**Freeze.** From X to the end of step 3 nobody changes the folder in the server. A change that cannot wait is carried over with `git format-patch --relative=crates/client/shamir-client-ts` and `git am`. The same commands move the client part of an open branch; its server part is rebased after step 3.

**Step 3, server pull request, all in one.** Delete the folder, add `.gitmodules` and the pin; sections 2 and 3; and the pages:

- full addresses, because GitHub cannot follow a file link into a submodule: `reference/DDL.md:390`, `guide/node-client.md:9`;
- the build from source needs a clone with submodules: `README.md:109-110`, `guide/00-quickstart.md:73-75`, `guide/ru/00-quickstart.md:73-75`, `tests/e2e/README.md:29-37`;
- where the client is developed: `CONTRIBUTING.md:134-141`, `AGENTS.md:32`, `CLAUDE.md:32,49`, `guide/client-matrix.md:106,174`.

`Cargo.toml:28` keeps the exclusion. The Node client keeps `file:../shamir-client-ts` and its lock file (`package-lock.json:16,31,1744-1747`). The pull request is merged when every job of section 2 was green with the pin on `master` of the client.

**After step 3**, in every clone: `git submodule update --init`. A branch from before the move is checked out in a worktree of its own: Git refuses to put the old files over a filled submodule.

## 7. Risks

| Risk | Answer |
|---|---|
| A job without `submodules: true` tests nothing and stays green | the list in `test_gate_inventory.py`; every reader fails on an empty folder |
| The client is tested against old contract files | overlay in the server, `check` and `drift` in `shamir-db-ts` |
| Two pull requests are merged in the wrong order | `ts-pin` holds the server back until the client is merged |
| The other repository cannot be reached | the jobs marked "yes" fail; Rust-only jobs run on |
| Source archives made by GitHub, and the Rust bundle, lack the client | the release carries the client as its own archive; said in the pages of section 3 |
| Several worktrees with a filled submodule: Git's support is incomplete, by its own manual | fill the folder only where it is needed; `git worktree remove` then asks for `--force` |

To be tried in the draft of step 3, because it could not be proved by reading: whether `npm ci` of the Node client accepts an empty target (we assume no); fetching a pin that is only the head of a pull request; a run in a fork; the time of the live lane in `shamir-db-ts`.
