# 417 - RESEARCH open questions of the release program that do not need a dependency or version change

Strategy: one research run, own worktree and branch `rs-openq-2210`, based on `origin/master`. READ-ONLY except the report `docs/dev-artifacts/reports/2026-12-10-open-questions.md`.

## Situation

The owner's standing rule: open questions go to the research lane, not to the owner; only a dependency or version change needs the owner. The questions below were parked as "owner decision". For each one give ONE decision, the reason in at most five lines, file:line evidence, and, when the decision is "do it", the exact scope of the execution lane (paths, test oracle observable in CI, files it must not touch). Where the repository already records an owner ruling (search `docs/dev-artifacts/design/` for `owner-rulings`), follow it and cite it.

## Questions

1. #2212 WIRE-DEPTH-CAP-UNIFY: the REST/shared request decoder cuts named requests at `MAX_RAW_WIRE_DEPTH` (256) while the native path `decode_request_gated` accepts up to `DEFAULT_MAX_DEPTH` (448). One cap everywhere, or two on purpose? Which value, and where does the constant live?
2. #2216 RESPONSE-DEPTH-GATE: request bytes pass a raw-cursor depth preflight, response bytes do not: `Value` deserialization (`crates/foundation/shamir-types/src/types/value.rs`) recurses without a bound, so a hostile server reply nested around 100,000 levels exhausts a client's stack. Where must the gate go (client decode points, shared decoder), what cap, and how can a test prove it without aborting the shared test process (the unbounded probe was cut back to 4,096 levels for that reason)?
3. #2213 REPL-PULL-HEAD-BOUND: the Pull head is advisory and a follower trusts the events' `commit_version`, moving its bookmark above the leader's head. Decide: remove the leader fallback and add a typed follower bound before 0.1.0 (recommended earlier), or accept and document. Give the precise code change.
4. Findings of the fuzz lanes recorded as characterizations (each: change it now, document it, or leave): (a) the shell connect profile decoder accepts a proper prefix of a record (optional trailing LF); (b) `make_server_config_from_pem` in `shamir-transport-tcp`: `rustls` `pem_slice_iter` is lenient about PEM completeness; (c) strict header case / canonical MessagePack forms would break RFC 9110/6455 and the MessagePack spec, so characterization was chosen; (d) vector snapshot load accepts NaN/Inf vector bodies (no `is_finite` guard on the load path); (e) the legacy-record ambiguity of the checksum-free bincode layouts (a truncated `IndexInfo` equals a legacy record and is served as Ready).
5. #2208 BINCODE-TO-POSTCARD, old bincode files: refuse (recommended) or read? Decide the BEHAVIOR question and its compatibility rule. The postcard dependency itself is an owner matter: mark that part "OWNER (dependency/version)" and give nothing beyond the risk list.
6. #2131 REL-CLIENT-DISTRIBUTION: how does a user get the Rust, TypeScript and Node clients in 0.1.0 (registry publication, release archives, source only)? Give the recommendation with the cost of each option; mark every step that publishes or sets a version "OWNER (dependency/version)".
7. Anything else in `docs/checkpoints/` or the task texts that is parked as "owner decision" but is not a dependency or version change: list it with your decision.

## Answer

Verdict per question (DO / DOCUMENT / LEAVE / OWNER), then the numbered sections; the report file holds the full text.


## Rules (binding)

You are a READ-ONLY research lane. The only file you may create is the single report named in the brief, inside your own worktree; do not edit, move or delete any other file, here or anywhere else.

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo` of any kind, `npm`, `tsc`, `vitest`, test binaries, benches, WASM builds, e2e harnesses, or python unit tests of the CI helpers. Reading source, `git` read commands (`status`, `log`, `diff`, `show`, `cherry`, `rev-parse`, `cat-file`, `worktree list`, `branch`), `grep`/`ripgrep`, `gh` read commands (at most 40 calls in total, never a `--watch` or a loop; the API budget is limited) and `python -I` scripts that only read files are fine.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm` / `commit` / `add` / `push`, or any git command that mutates the working tree, the index or a ref. NEVER run `rm`, `rmdir`, `del`, `mv` or any command that deletes or moves files. Never write anything outside your worktree.

No dependency or version recommendation: a change of a dependency or a version is the owner's alone; where an answer would need one, say "OWNER (dependency/version)" and stop there. Every other open question is settled by you with ONE decision, the reason in at most five lines, and file:line evidence; do not hand questions back to the owner.

No machine path, drive letter, user name or temp folder in the report: paths relative to the repository root only.

## Answer

Write the full report to the file named in the brief (relative path, new file). Your final message is the answer in at most 40 lines: verdict first, then the numbered findings with file references, then the exact report path.
