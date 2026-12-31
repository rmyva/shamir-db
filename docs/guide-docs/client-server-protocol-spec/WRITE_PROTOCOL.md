# Write protocol and compatibility guide

This guide describes write-adjacent reply handling and repository history identity for clients implementing the database protocol. It complements [WIRE_BODY_CODEC.md](WIRE_BODY_CODEC.md) (wire compatibility), [TRANSACTION_OUTCOMES.md](TRANSACTION_OUTCOMES.md) (commit/retry decisions), and [guide 09](../guide/09-seed-recovery.md) (operator recovery). The wire is not a promise that an unknown reply means a write did not happen.

## 1. Acknowledgements and unknown outcomes

A client distinguishes a refusal that proves no change from a reply or transport failure that does not establish the result. For writes, if the client cannot interpret a server fault code, it must preserve the code as `unknown_fault(N)`, report it as non-retryable, and classify the outcome as unknown. The code can belong to newer server semantics; its presence is not proof that the write was rejected before applying.

The Rust client reports this through its database error with `LostOutcome::Unknown` / `is_outcome_unknown()`. TypeScript errors expose `unknownOutcome: true` and `retryable: false`; the Node wrapper preserves the readable `unknown_fault(N)` label and the same conservative flags. A newer server's named refusal must likewise be decoded conservatively when it carries an unknown outcome. A Go or other independent client should implement this same contract; this repository has no Go client package to cite as an existing implementation.

On an unknown write outcome, do not resend blindly. Reconnect if needed, read durable state or use the relevant operation's reconciliation/status API, and retry only after establishing that the original operation did not apply or after making the operation safely idempotent. Retryability is a property of a recognized fault's contract, not merely a transient-looking message.

## 2. Registered faults and payload-too-large replies

`WireFaultCode` is an extensible Rust enum (`#[non_exhaustive]`). Downstream Rust matches require a wildcard arm. A newer numeric code must remain readable as `unknown_fault(N)` rather than failing the whole error reply. The strict normal success-reply decoder remains strict about malformed structure; this forward-compatible unknown-code handling is specifically for top-level `DbResponse::Error` replies, not arbitrary nested faults.

`result_too_large` is a known, non-retryable fault: reduce the requested result, projection, or page size before trying again. On stream connections, replication `Hello` uses the same encoded reply-body room and `result_too_large` refusal as other replies when the complete repository listing will not fit. While collecting repositories, the handler keeps a bounded early cutoff using only the sum of independent encoded entries as a lower bound; the shared reply policy makes the final decision, with no Hello-specific envelope size calculation. This is a failed Hello, not a partial repository listing. The follower's Hello/reconnect loop can retry with backoff, but the payload condition needs an operational change (for example, fewer visible repositories); retrying the same Hello immediately does not make it fit. Do not confuse this response with a write acknowledgement.

## 3. Bounded login-key history

Each user can have at most **8 active login keys**. A key listing includes all active keys and up to **32 most recently revoked keys**, ordered by key id in the returned listing. The 32-history limit ranks revoked records by revocation time, not enrollment time; key id breaks equal-time ties. Thus an ordinary listing is bounded to at most 40 key records.

A listing of legacy data applies that same bound without deleting records merely because it was read. Enrollment, revocation, and account-wide credential changes trim revoked key records outside the retained 32 in the same durable batch as the credential change. Active keys are not removed by this history trim. The append-only authentication-key audit is separate: trimming a revoked key record does not erase its audit event. Use the key listing for current credentials and recent rotation history; use the audit trail for older revocation events.

A revoked key remains revoked; trimming its listing record does not make it usable again. Enrolling a new key creates a new key id. Do not treat the 32-entry history as a cap on the separate audit log.

## 4. Repository lineage and history epoch

Repository identity is a pair: a 16-byte `lineage_id` and a monotonically advancing `history_epoch`. Together they identify the history a cursor or replication bookmark belongs to; they are not a user credential or a table identity.

- A repository's initial identity uses a newly generated lineage and epoch 0. A durable repository keeps that identity across ordinary reopen. In-memory and hybrid repositories keep the identity metadata in memory, so a process restart creates a new lineage at epoch 0 rather than claiming continuity of lost history.
- A real repository recreation gets a new lineage. Reusing the same database/repository name does not make it the old history.
- Renaming a repository with `rename_repo` re-keys the same `RepoInstance`; it does not by itself replace its lineage or bump its epoch. A table rename is a table-store lifecycle change, not a repository identity change.
- A history-epoch bump keeps the lineage and advances the epoch. The source has an explicit bump operation and an idempotent restore-operation receipt. In completed-reseed serving, an armed speculative-serving lifecycle record without a later clean certificate causes an epoch bump on open, fencing old follower history after an unclean stop.
- Physical restore writes a new restore marker; consuming an operation bumps each repository it processes once, with a durable per-repository receipt so a repeated consume does not double-bump. A repository created after that marker has been consumed is not retroactively bumped by it.
- A logical import stages newly created repositories in a fresh destination; their identities are minted locally. Seeded replica images also mint destination identity locally and keep the source identity in the seed receipt. A source identity in a receipt is provenance, not the destination's identity.
- There is no implemented leader-promotion/failover operation in this tree. Do not infer a promotion-time epoch change or continuity guarantee from the replication fields; promotion is outside the supported replication/recovery workflow.

Replication `Hello` advertises the repository lineage and epoch as optional fields for backward compatibility. A missing identity from an older peer is not proof of identity continuity: the follower's identity fence fails closed where it requires those fields. Replication pull replies carry the same identity fence. Treat a changed lineage or epoch as a different history and follow the reseed/recovery instructions, not as a cursor to continue blindly.

The typed `changes_since` read also returns optional `lineage_id` (exactly 32 lowercase hexadecimal characters for the 16-byte lineage) and `history_epoch`. Older servers omit them; Rust decodes them as `None`, while TypeScript/Node named results omit absent members (including members normalized from `null`). Compare them when present before continuing a saved change cursor across a lifecycle boundary. A missing field on an older server cannot establish the repository's lineage. `visible_through` remains a settlement sample, not a journal-coverage certificate, and `gap_at` still requires resynchronization.

## 5. Interactive transaction timing metadata

A successful `tx_opened` reply may include `idle_timeout_secs` and `lifetime_secs`, both unsigned seconds. They describe the server's effective idle timeout and absolute transaction lifetime. The current server advertises 30 seconds idle and 300 seconds absolute lifetime. These are optional reply members: an older server omits them, and a client must preserve absence rather than inventing a value. They are informational; a client still must commit or roll back explicitly and must handle `tx_expired` or a missing handle if the server reaps the transaction.

Rust exposes the values as `Option<u64>` on `TxOpened` and transaction accessors. TypeScript and Node expose optional bigint values, preserving exact integer representation. A named decoder must keep the fields optional too. Do not treat these values as client-side guarantees that extend server policy or as input values to resend with `tx_begin`.

## 6. Implementation checklist

- Keep unknown fault code numbers and render them readably; never mark them retryable or `not_applied` by default.
- Preserve the unknown write outcome through Rust, TypeScript, Node, named-reply adapters, and any Go/other client implementation.
- Keep active-key admission (8) independent of revoked-history retention (32) and audit retention.
- Compare repository lineage and epoch before continuing saved change-feed or replication progress; absent fields mean unknown, not equal.
- Decode the two `tx_opened` timing fields as optional exact u64/bigint values.
- Do not edit the reply-number register or future-reply vectors as part of this prose guide; wire numbering and shared vectors remain maintained by their dedicated protocol task.
