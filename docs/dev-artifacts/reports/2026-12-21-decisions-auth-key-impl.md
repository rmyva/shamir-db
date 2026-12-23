# AUTH-KEY-IMPL — implementation decisions

**Verdict: all nine implementation lanes can proceed.** The binding owner record resolves the major product questions, including REST, browser compatibility and restart semantics. No question requires a new owner-only decision to begin implementation.

This report applies to the fork's numeric integration program, draft PR #335, at the inspected revision `09f966738`. It is based on repository and design review, not runtime verification. Two important corrections to the supplied context are that request IDs currently end at **22**, not 27, and the strict configuration changes in question 10 **already exist** in this checkout.

## Decision summary

| # | Decision | Implementation responsibility |
|---|---|---|
| 1 | **(a)** Rebuild minimal session-based HTTPS REST for 0.1.0 | Lanes 3, 4, 5, 6, 7, 9 |
| 2 | **(a)** Explicit wire IDs and permanent tombstones; allocate aligned key-admin IDs starting at 28 | Lane 1 |
| 3 | **(a)** Replace the envelope outright | Lanes 1, 2, 4, 6, 7 |
| 4 | **(a)** Authenticated database administration operations with fresh native/IPC approval | Lanes 1, 3, 5, 6 |
| 5 | **(a)** Separate key and credential-metadata keyspaces | Lanes 3, 5 |
| 6 | **(a)** Delete ticket resume, its counter infrastructure and feature | Lanes 2, 4, 5, 6, 7, 9 |
| 7 | **(b), with a mandatory release fence** Keep epoch 1 during implementation | Lanes 4, 5, 9; release integration |
| 8 | **(a)** WebCrypto Ed25519 with explicit password SCRAM alternative | Lanes 7, 9 |
| 9 | **(a)** Add server-only direct dependencies on `scc` and `shamir-collections` | Lane 2 |
| 10 | **(a), already implemented** Retain strict rejection and regression coverage | Lanes 5, 9 |

---

## 1. Database REST: rebuild now or drop from 0.1.0?

**Decision: (a) Rebuild minimal session-based HTTPS REST for 0.1.0 in a new `crates/net/shamir-transport-http` crate.**

**Reason:** The binding owner record explicitly chooses WS-obtained REST sessions and one-use nonces, with no independent HTTP login (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:50–54`). The authentication design explicitly identifies `ping` and stateless `request` as the 0.1.0 REST interface (`docs/dev-artifacts/design/auth-key-session.md:47–49`), and the current protocol README promises its return with AUTH-KEY-IMPL (`docs/guide-docs/client-server-protocol-spec/README.md:67`). The removal review confirms that the previous transport was deleted while the independent monitoring HTTP service survived (`docs/dev-artifacts/reports/review-token-removal.md:7,69–72`); the current listener module exports only `BootGuard` (`crates/server/shamir-server/src/engine/server/server_launcher/http/mod.rs:6`).

**Risk:** Reintroducing HTTP increases the network attack surface and implementation workload. Limit it through a deliberately narrow transport contract:

- **Lane 4:** HTTPS transport, bounded request parsing, listener lifecycle and exact transmitted-body handling.
- **Lane 3:** Session verification, audience enforcement, nonce consumption and authorization policy.
- **Lane 5:** Listener configuration, authority validation and server integration.
- **Lanes 6–7:** WS control connection and REST client lifecycle.
- **Lane 9:** Replay, concurrency, malformed-request and compatibility rejection coverage.

Require TLS, REST-only session audiences, at most 32 outstanding nonces per family, a maximum 30-second nonce lifetime and atomic consumption against the live generation. Deny transactions, cursors, subscriptions, credential administration and replication over REST. A lost write response remains an unknown outcome, never grounds for automatic retry.

Do not restore password HTTP login, bearer authentication or the former token WebSocket routes. Leave service and monitoring endpoints unchanged.

## 2. How should the wire reserve 13–16 / 7–10 and allocate new key-admin IDs?

**Decision: (a) Extend `WireCodec` with explicit numeric IDs and permanent reserved slots. Reject retired IDs during decoding, not at dispatch. Allocate matching key-admin request and response IDs beginning at 28.**

**Reason:** The derive currently obtains variant IDs through enumeration in both encoding and decoding (`crates/query/shamir-wire-derive/src/lib.rs:118,149`), whereas the response decoder contains handwritten numeric cases (`crates/query/shamir-query-types/src/wire/preflight/reply/db_response_codec.rs:480–484,570–576,658`). The frozen manifest places the last current request at 22 and the last response at 27, and independently identifies the token positions (`crates/query/shamir-query-types/src/wire/tests/wire_dictionary/ledger/wire_dictionary_ledger/removal_register/slot_manifest.txt:35–44,52–72`). The authentication design explicitly requires tombstones for the four request IDs, four response IDs and four administrative HMAC tags (`docs/dev-artifacts/design/auth-key-session.md:67`), while owner Q2 excludes authentication messages from OQL/DDL (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:27–28`).

Freeze this allocation:

| ID | `DbRequest` | `DbResponse` |
|---|---|---|
| 7–10 | Existing meanings unchanged | Permanent token tombstones |
| 13–16 | Permanent token tombstones | Existing meanings unchanged |
| 17–22 | Existing meanings unchanged | Existing meanings unchanged |
| 23–27 | Unassigned; reject on decode | Existing meanings unchanged |
| 28 | `ListAuthKeys` | `AuthKeysListed` |
| 29 | `BeginAuthKeyEnrollment` | `AuthKeyEnrollmentChallenge` |
| 30 | `AddAuthKey` | `AuthKeyAdded` |
| 31 | `RevokeAuthKey` | `AuthKeyRevoked` |

The enrollment challenge is an explicit administration operation so that the approval workflow has an unambiguous server-issued challenge. Login, activation, rotation and reconnection messages remain outside these roots.

Permanently retire administrative HMAC tags `0x0020–0x0023`, currently assigned in `crates/query/shamir-query-types/src/security/hmac.rs:88–91`. Any retained administrative confirmation mechanism must use newly allocated tags, never those historical values.

**Risk:** A derive change can inadvertently renumber unrelated protocols, and the handwritten response codec can drift from the generated request codec. Make explicit-ID mode opt-in for affected enums, reject duplicate or reserved assignments at compile time, and pin existing IDs through the ledger and cross-language vectors. Convert old token fixtures into mandatory decode-rejection fixtures, including both unit and payload-bearing response forms.

The choice of 28 is deliberate alignment between the two roots, not a claim that 23–27 are already occupied on the request side.

## 3. Should the proof-carrying session envelope replace the current envelope outright?

**Decision: (a) Replace it outright with one mandatory proof-carrying positional envelope. No old-shape acceptance and no separate proof pre-frame.**

**Reason:** The current request envelope carries SID bytes and already strictly checks the positional shape and role (`crates/net/shamir-connect/src/common/messages/envelope.rs:36–38,75–91,139–141`). The new design requires authenticated request identity, connection binding, generation, direction and sequence, with the sequence claimed before parallel dispatch (`docs/dev-artifacts/design/auth-key-session.md:37–40`). A mandatory replacement follows both the owner’s numeric-envelope decision and the design's prohibition on SID-only dispatch during cutover (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:27–28`; `docs/dev-artifacts/design/auth-key-session.md:64`).

The wire contract must distinguish:

- The **rotating external handle** from the stable internal session identity used by transactions and cursors.
- The **authenticated envelope bytes** from the proof field itself, avoiding a circular hash definition.
- The **connection nonce** from the **generation nonce**, with both bound to the proof.
- Sequence assignment in actual serialized write order from concurrent SDK request creation.

Keep the numeric database payload unchanged inside the new framing. Freeze the exact positional layout and authenticated-byte definition before implementing dependent SDKs.

**Risk:** Incorrect proof boundaries, independent frame pairing or out-of-order sequence allocation can cause either authorization defects or intermittent failures under multiplexing. Use a single atomic frame, strict decoding, write-order sequence assignment and common Rust/TS vectors. Require rejection coverage for legacy envelopes, altered payloads, duplicate or skipped sequences, stale generations and connection reuse.

Do not permit dispatch after SCRAM success until mandatory holder activation has completed.

## 4. Where do key enrollment operations live, and what is the approval channel?

**Decision: (a) Implement numeric `DbRequest`/`DbResponse` administration operations on authenticated sessions, with fresh primary authentication over a pinned native channel or secured local administration IPC. The shell wraps these operations.**

**Reason:** The existing database administration surface already contains `CreateScramUser`, `SetSuperuser` and `SetReplicator` as top-level database operations (`crates/query/shamir-query-types/src/wire/db_message.rs:105–129,228–256`). The authentication design explicitly requires target authorization, fresh primary authentication, a single-use signature by the new key, independent fingerprint confirmation for browser enrollment, audit and protection of the last recovery credential (`docs/dev-artifacts/design/auth-key-session.md:26–27`). It also explicitly distinguishes the existing administrative HMAC from genuine holder possession (`docs/dev-artifacts/design/auth-key-session.md:30–31`).

Set the following approval policy:

1. A management operation requires fresh primary authentication on the approved native or local IPC channel. Reconnection or ordinary session rotation is not fresh primary authentication.
2. The caller must be authorized for the immutable target user identity. Self-management is permitted for one's own credentials; management of another account requires the applicable privileged administration authorization.
3. Enrollment begins with a short-lived, single-use server challenge bound to the target account, proposed key fingerprint, server and approving authentication context.
4. The new private key signs that challenge. A browser-held key can sign locally without exporting the private key.
5. A native or local approver independently confirms the fingerprint before committing enrollment.
6. Revoke and enrollment must recheck authorization and credential state at commit, audit the outcome and prevent loss of the last usable recovery credential outside an explicit recovery procedure.

Do not expose credential administration through REST or ordinary browser-profile approval.

**Risk:** Possession of an existing authenticated session could otherwise become a permanent account takeover through unauthorized enrollment. Require fresh approval scoped to the operation and target, consume enrollment challenges once, serialize conflicting credential mutations per user and audit actor, target, credential fingerprint and result without recording secrets.

The shell is an interface to the same authorization policy, not a second implementation of it.

## 5. What is the directory record shape for keys, credential epoch, password-disabled accounts and restored-backup quarantine?

**Decision: (a) Add two versioned keyspaces to the existing user-directory database, with atomic cross-keyspace updates. Keep `PersistedUser.disabled` unchanged.**

**Reason:** The existing directory has an immutable 16-byte user ID and a reverse index, and the `disabled` field is explicitly reserved for imported identities that have not been provisioned (`crates/server/shamir-server-security/src/security/user_directory/record.rs:17–21,83–85,128–136`). Its directory implementation already uses atomic database batches across keyspaces (`crates/server/shamir-server-security/src/security/user_directory/mod.rs:17`; `crates/server/shamir-server-security/src/security/user_directory/directory.rs:545,639`). The authentication design requires independently indexed key records, password-disabled accounts and quarantine of restored credentials (`docs/dev-artifacts/design/auth-key-session.md:26,59`).

Approve the following logical persistent schema:

| Keyspace | Key | Record fields |
|---|---|---|
| `auth_keys_v1` | Immutable `(user_id, kid)` | Record version, algorithm, canonical public key, fingerprint, bounded label, creation time, revocation time, credential version |
| `auth_credential_meta_v1` | Immutable `user_id` | Record version, account credential epoch, password-login-enabled flag, recovery/quarantine state |

Operational rules:

- Maximum eight active keys per user.
- Preserve existing SCRAM verifiers without treating verifier presence as authorization for password login.
- A key-only account has password login explicitly disabled; it is **not** an imported-disabled user.
- Imported-disabled accounts remain unusable through both login methods until explicitly provisioned.
- Key revocation invalidates sessions associated with that key; account-wide security changes advance the account credential epoch and invalidate affected families.
- Never recycle a revoked `kid` as a new credential.
- Restore must establish quarantine before listeners open, independently of whatever trusted-looking credential state was present in the backup.
- Release quarantine only through audited reconciliation or trusted recovery.

For existing legacy directories, initialize missing metadata through a controlled, versioned adoption path. After adoption, missing or corrupt metadata must fail closed rather than silently enabling password login.

**Risk:** Separate records create consistency and restore hazards, including concurrent removal of the last recovery credential and resurrection of revoked credentials from old backups. Use atomic batches plus per-account mutation serialization or validated conditional commits; a batch alone does not prevent competing read-modify-write decisions. Persist a restore-level recovery barrier before making restored data available, and make recovery restart-safe.

## 6. Confirm deleting the encrypted ticket resume and durable counters entirely?

**Decision: (a) Delete the encrypted ticket protocol, ticket-specific replay counter infrastructure and `durable-fjall` feature. Replace them with process-local holder-proven reconnection.**

**Reason:** The owner explicitly requires restart to terminate all sessions (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:54`), and the design says to replace rather than wrap encrypted bearer tickets, with no legacy `ResumeInit` acceptance (`docs/dev-artifacts/design/auth-key-session.md:40`). The durable counter implementation describes ticket replay prevention as its purpose and keys records by ticket family (`crates/net/shamir-connect/src/server/infra/durable_counters.rs:8,113–120,229`). Repository inspection also shows that removal is cross-crate work: the server scheduler and sync connection context directly depend on `ConsumedCounterStore` (`crates/server/shamir-server/src/boot/scheduler.rs:20,75`; `crates/server/shamir-sync/src/sync/connection/session/connection_context.rs:22,42`).

Delete:

- Ticket encryption, decryption, issuance, key lifecycle and old resume messages.
- Ticket resume server/client implementations and compatibility branches.
- Durable and in-memory ticket consumption counters, their traits, garbage collection and startup/shutdown plumbing.
- The `durable-fjall` feature and its optional `fjall` dependency in `shamir-connect` (`crates/net/shamir-connect/Cargo.toml:19–20,67–68`).
- Feature requests from `shamir-server`, `shamir-server-security` and `shamir-sync` (`Cargo.toml:38`, `:20`, `:15` respectively).
- Ticket-only configuration, metrics, fixtures and documentation, replacing relevant security coverage rather than discarding it.

Retain unrelated uses of fjall, scheduler infrastructure, SCRAM authentication and server identity management.

New reconnection uses the current handle, a fresh server-signed challenge, existing holder proof over the new channel and an atomic generation replacement. Restart, restore, failover or loss of the successor requires primary login.

**Risk:** Removing ticket counters without replacing their relevant replay guarantees could create parallel successful reconnects or stale-connection admission. Require a single successful generation transition, immediate exclusion of the predecessor from new admissions, connection-owned work cancellation and tests for concurrent reconnects and restart rejection.

Existing counter files are obsolete data, not startup dependencies. Do not automatically delete them during normal boot; leave archival or purge to explicit offline maintenance.

## 7. When is the format stamp epoch bumped?

**Decision: (b) Keep both format constants at 1 during AUTH-KEY-IMPL. Require an explicit forward-writer fence at release integration, not merely a test that token data is ignored.**

**Reason:** The format-stamp design expressly states that before the release commit no change bumps the epoch and pre-release data is not protected (`docs/dev-artifacts/design/format-stamp.md:300,307,466`), which matches the current constants and their documented policy (`crates/server/shamir-sync/src/format_stamp/model/epochs.rs:1–8`). The authentication design nevertheless requires old-writer refusal, including restore, and preservation of the immutable epoch-1 fixture (`docs/dev-artifacts/design/auth-key-session.md:66`). These requirements govern different stages: implement and test the transition now, but do not prematurely assign the release format number.

Implementation and release responsibilities:

| Stage | Required behavior |
|---|---|
| AUTH-KEY-IMPL | Leave production format constants at 1. Ignore obsolete token material and prohibit every token authorization route. |
| Lane 4 | Exercise the forward-epoch refusal and migration machinery using explicit test epoch policies. |
| Lane 5 | Implement controlled directory adoption, backup/restore handling and restored-credential quarantine. |
| Lane 9 | Preserve the epoch-1 fixture; add boot, restore and simulated future-stamp refusal coverage. |
| Release integration | Assign a release format newer than any incompatible pre-cutover writer that must be fenced, under the maintenance lock, and demonstrate refusal by those writers. |

`EpochPolicy::new` supports explicit epoch pairs for this work (`crates/server/shamir-sync/src/format_stamp/model/epoch_policy.rs:22–24`), and the existing startup check compares persisted epochs against the reader's current epoch (`crates/server/shamir-sync/src/format_stamp/check/check_data_dir.rs:141`).

**Risk:** An epoch-1 authentication candidate cannot use the numeric stamp alone to prevent another epoch-1 binary from opening its directory. Until the release fence exists, prohibit mixed-version deployment, old-writer rollback and restoration into legacy binaries; conduct a drained, single-version cutover.

**Release gate:** Do not claim §7.4 old-writer protection merely because the new binary ignores token data. If incompatible historical writers recognize epoch 1, the release must use a genuinely newer protected format—normally 2 for this history—or an equivalently enforced incompatible format boundary. Retaining 1 indefinitely does not satisfy that requirement.

## 8. Browser Ed25519 policy and fallback UX — confirm?

**Decision: (a) Use non-extractable WebCrypto Ed25519 keys persisted in IndexedDB. Where unsupported, explicitly offer password SCRAM over WSS. No P-256 and no silent fallback.**

**Reason:** This is already a binding owner decision, including the rejection of P-256 as a new dependency (`docs/dev-artifacts/reports/2026-12-15-owner-decisions.md:50–51`). The design specifies feature-testing generation, signing and IndexedDB round-trip rather than simply checking browser identity or API availability (`docs/dev-artifacts/design/auth-key-session.md:24–25`). Password SCRAM can establish its own derived MAC holder without requiring an Ed25519 session signing key, so both methods can share the same proof-of-possession session lifecycle (`docs/dev-artifacts/design/auth-key-session.md:30–31`).

Required behavior:

| Browser/account condition | User-visible behavior |
|---|---|
| Ed25519 generation, signing and persistent non-extractable storage work | Offer key login and enrollment |
| Ed25519 unsupported or persistence unavailable | Explain the limitation and offer explicit password SCRAM |
| Password login disabled | Explain that another enrolled device or recovery is required; do not enable password login |
| Key missing, revoked or rejected | Report authentication failure; do not silently switch methods |
| Origin or server trust validation fails | Stop authentication; no alternative method bypasses trust failure |

Publish a capability-based browser support matrix and record actual real-browser CI results before claiming specific browser/version support.

**Risk:** Non-extractability prevents ordinary private-key export but does not prevent malicious same-origin code from requesting signatures. Maintain exact-origin restrictions, strong application-side XSS defenses, independent native enrollment confirmation and server-controlled revocation. Do not introduce extractable JavaScript signing seeds or private JWK storage as a compatibility workaround.

## 9. May `shamir-connect` gain direct `scc` and `shamir-collections` dependencies?

**Decision: (a) Yes. Add both as optional dependencies activated by the `server` feature. Reuse the existing `arc-swap` dependency.**

**Reason:** The authentication design specifically selects `scc` with the workspace hasher for handle lookup and immutable CAS-published family generations (`docs/dev-artifacts/design/auth-key-session.md:42`). `shamir-connect` already feature-gates server-side concurrent infrastructure, including `arc-swap` (`crates/net/shamir-connect/Cargo.toml:19,55–56,65–66`), while `shamir-sync` already depends directly on `shamir-collections` and `scc` 3.8 (`crates/server/shamir-sync/Cargo.toml:17,51`). The design explicitly distinguishes these existing workspace dependencies from new cryptographic packages (`docs/dev-artifacts/design/auth-key-session.md:74`), so this does not conflict with the owner's rejection of an additional crypto dependency.

Use:

- `scc::HashMap` with `shamir_collections::THasher` for session-family and handle lookup.
- `ArcSwap` and conditional CAS transitions for immutable generation snapshots.
- Atomic admission and capacity counters, not `scc::len()`.
- Bounded per-user indexes and bounded, cancellation-safe cleanup.
- The existing workspace dependency versions and feature conventions.

Do not perform a broad migration of unrelated DashMap users. Remove existing dependencies only when the authentication changes have actually eliminated their final consumer.

**Risk:** Mixing concurrent indexes and generation snapshots can introduce stale lookups, admission races and leaked capacity. Make the live family generation authoritative even when an index entry remains temporarily visible, revalidate it at admission, and require rollback of partially acquired permits on every cancellation and error path.

No global lock, per-request persistent write or unbounded session scan belongs in the authentication hot path.

## 10. Should obsolete configuration keys be hard startup errors?

**Decision: (a) Yes. This is already implemented in the inspected checkout; retain it rather than assigning a duplicate implementation task.**

**Reason:** The earlier removal review reported incomplete nested configuration rejection (`docs/dev-artifacts/reports/review-token-removal.md:52–54`), but the current source has `#[serde(deny_unknown_fields)]` on top-level `Config`, `SecurityConfig` and `ListenerConfig` (`crates/server/shamir-server/src/boot/config.rs:98,209–210,335–336`). The checkout also contains dedicated regression tests for obsolete listener keys, `login_enumeration_hardening`, and valid configuration controls (`crates/server/shamir-server/src/boot/config/tests/strict_keys_tests.rs:50,96,141–166`). Failing startup is the appropriate production behavior for obsolete security configuration because silently ignored settings create a false expectation of enforcement.

Lane 5 should preserve these existing guards while introducing the new listener configuration:

- Use a distinct session-HTTPS listener configuration, not resurrection of the old bearer HTTP configuration.
- Reject obsolete token, login and legacy listener settings with the offending key named.
- Preserve valid TCP, WS and local IPC configurations.
- Provide migration guidance without echoing secret values in diagnostics.

Lane 9 should retain the existing negative and positive configuration controls and extend them only for the newly introduced session-HTTPS configuration.

**Risk:** Strict parsing can reject deployments that previously started despite stale configuration. Mitigate through explicit migration notes and actionable errors, not by adding aliases that silently accept retired security settings.

The presence of these guards and tests is source-confirmed; their runtime results were not checked in this review.

---

## Cross-lane acceptance gates

The following are mandatory integration conditions derived from the decisions above:

1. **One authentication cutover.** No token, SID-only or encrypted-ticket acceptance path, including alternate transports and recovery branches.
2. **One wire allocation ledger.** Freeze tombstones, administration IDs and the proof envelope before dependent SDK implementation.
3. **One session authority.** Stream requests, REST, reconnection, rotation and revocation consult the same authoritative family state.
4. **No legacy credential resurrection.** Restart destroys sessions; restore additionally quarantines persistent credentials until trusted recovery.
5. **Equivalent or stronger coverage.** Replace legacy successful token and ticket vectors with rejection coverage, while preserving security tests for surviving transports and authentication behavior.
6. **Release-only format assignment.** Pre-release implementation must not silently become a promise of old-writer protection. The release fence remains a blocking acceptance condition.
7. **Protocol and security review before listener enablement.** Freeze activation transcripts, proof boundaries and cross-language vectors before enabling production listeners, consistent with `docs/dev-artifacts/design/auth-key-session.md:76`.

## Decisions against the supplied recommendations

**None of the ten recommended option selections is reversed.** Three require clarification before the briefs are finalized:

- **Q2:** Start key administration at 28 for aligned request/response IDs, not because 28 is the first available request ID. Request IDs 23–27 are currently unassigned.
- **Q7:** Accept the recommendation to defer the production epoch change, but reject the implication that ignoring legacy token data alone satisfies the old-writer fence. Release integration must demonstrate actual exclusion of incompatible writers.
- **Q10:** Accept strict rejection, but remove the proposed implementation work from lane 5 because the attributes and regression tests already exist. Preserve and extend them instead.

**Verification scope:** Read-only repository research. No files changed, created or deleted; no cargo, npm, build or test commands executed.
