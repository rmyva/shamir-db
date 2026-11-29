# 187 — SCRAM-PIN-4b: the TypeScript client speaks handshake v2 (task #2044)

Strategy: one rush executor session on branch `scram-pin-4b`, forked from `scram-pin-4a` (TS fixtures already state their handshake version and use the 9-element challenge; CI green; the stack below it is `scram-pin-2`, the dual-version server, and `scram-pin-1`, the shared core). Scope siblings running in parallel in OTHER worktrees: SCRAM-PIN step 3b (the Rust client: `shamir-client`, `shamir-connect`, shell connect), the logical import publication sync, the wire dictionary codec and PORTABLE-DB-NAMES: do not touch any Rust crate. The Rust client moves to v2 in its own branch; landing order is 3b before 4b, so master keeps talking.

## Goal and why

Owner decision 2026-11-26 (task #1988, before the first release): a client verifies the server identity BEFORE it spends Argon2id work and BEFORE it sends a SCRAM proof, on every transport. The normative design is `docs/dev-artifacts/design/scram-pin-order.md`: this step is row 4b of its section 7 and the TS rows of its section 5. The server already speaks BOTH versions: a v1 hello gets the 6-element challenge, a v2 hello the 9-element one (identity key, signature over the challenge, rotation chain). Today `core/protocol/scram.ts` pins `SUPPORTED_VERSION = 0x01` and `runHandshake` (`core/protocol/protocol.ts`) trusts the challenge. After this step the TS client sends v2.

## What must be true afterwards (acceptance, observed in CI, never run locally)

1. v2 hello and transcripts: the version is ONE explicit value that feeds the hello AND every transcript builder (design 4.5); `SUPPORTED_VERSION` becomes 2. A challenge of the wrong length is refused BEFORE any index into it (`chArr.length === 9`).
2. A marker-aware layout validator of the challenge (design 4.1 items 1-8): root and KDF slots are validated by their MessagePack markers, u64 values use `bigint`, no slot is coerced by type. Every refusal is a typed error: `ChallengeLayoutError` and `HandshakeVersionMismatchError`, modelled on `ServerIdentityChangedError` in `core/support/errors.ts`.
3. `verifyChallengeIdentity` in `core/protocol/scram.ts` mirrors the Rust verification of design 3.1 (domain tag `CHALLENGE_ID_V1`, the signed input, Ed25519) and runs between the decode of the challenge and `computeClientProof`, so Argon2id and the proof never start for an unverified server. The TS client verifies the rotation chain carried in the challenge; `verify_rotation_recovery` in `auth_ok` stays unimplemented in TS and a key mismatch there is `ServerIdentityChanged`, as today (the documented limit).
4. Pin policy WITHOUT a callback before the proof: with a configured pin the key must match it; with no pin (TOFU) the challenge key stays private to the handshake, no callback runs before the proof, and the pin is published only after the whole identity check passed (`open.ts`: `openSession` passes `policy.trustedPin` INTO `runHandshake`; today's order "publish the pin after verification" stays).
5. Continuity: for EVERY v2 handshake the challenge key is compared with `auth_ok.server_pub_key` before the recovery parsing; a mismatch is a terminal continuity failure.
6. The receive path separates a clean close from other receive errors (`core/protocol/framing.ts`), so a server that closes after a refused hello is reported as that, not as a protocol error.
7. Oracles of design section 6 in TS: the N1-N8 negative challenge rows and P1 with exactly one expected outcome per row, the continuity oracle, the rogue-server fixture that must receive NO frame derived from the password after the challenge, TOFU capture bound to the challenge key (6.6), and the shared vectors of design 4.1 (the same bytes the Rust vectors use; read them from the shared test-vector files, do not retype them). The Ed25519 vector must be verified by an independent verification call, as 4a does.
8. Production v2 SUCCESS against the real step-2 server in the existing TS end-to-end tests (the ones that boot a server): at least the TLS, the plain-local and the resumption paths that 4a already parameterised. The v1 path of the SERVER stays covered by the Rust tests; the TS client no longer sends v1.

## Scope

In: `crates/client/shamir-client-ts/src/core/protocol/{protocol.ts,scram.ts,framing.ts}`, `core/protocol/session/open.ts` (and `resume.ts` only if the version value flows through it), `core/support/errors.ts` (and the error index that exports it), the TS tests and the test-vector fixtures under the same package.

Out: every Rust crate (including `shamir-client`, `shamir-connect`, the test-support crate), specifications and guides (step 5), the server, other TS areas, `package.json` dependencies (the Ed25519 primitive the package already uses must be reused; a new dependency needs a one-line reason in the report and is a stop item).

## Constraints

- No local `npm`, `tsc`, `vitest` or any build or test (policy below): type safety is checked by CI only, so read every changed file for the whole class of error (imports, `bigint` versus `number`, exported names, test fixtures) before you finish.
- Do not weaken a 4a fixture to make a new test pass; if a fixture contradicts the design, say so in the report.
- Layout: at most 1000 lines per file and 7 entries per folder; new logic goes into new files, one primary export per file.

## Rules (verbatim from the repository policy, binding)

**Compile / build / test policy.** Compilation, builds and tests run on GitHub CI, not on this machine. NEVER run `cargo test`, `cargo nextest`, `./scripts/test.sh`, `cargo t` / `cargo tl`, `cargo build`, `cargo run`, `cargo bench`, `cargo doc`, any `npm` / `tsc` / `vitest` build or test, WASM builds, e2e or integration harnesses. A worker that ran a build or a test had its result rejected. Allowed locally: `python -I scripts/ci/check_layout.py` (and, for a Rust crate you did not touch, nothing). Every command goes through the launch message's rules; every child you start carries this policy verbatim.

⛔ NEVER run `git reset` / `checkout` / `clean` / `stash` / `restore` / `rm`, or any git command that mutates the working tree or index. Only edit files; the orchestrator commits.

Use only ABSOLUTE paths (from the launch message) for anything outside the worktree and never create a relative directory. At most 1000 lines per file, at most 7 entries per folder, one primary export per file, no new lint suppressions.

## Gates after your LAST edit, each with its real exit code

`cd <WORKTREE> && python -I scripts/ci/check_layout.py`, `python -I <ORCH>/vis_widen_base.py <WORKTREE> origin/master`. An exit code from before the last edit is not a result. `<ORCH>` and `<WORKTREE>` are absolute paths given in the launch message, never written into the repository.

## Report (twelve lines at most)

What changed per acceptance item (file and line), the gate outputs, which test covers each item, what is NOT done and why. A claim you did not observe is not a result.
