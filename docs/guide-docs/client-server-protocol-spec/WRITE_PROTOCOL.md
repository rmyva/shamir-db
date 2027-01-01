# Write protocol and compatibility guide

This guide describes write-adjacent reply handling and repository history identity for clients implementing the database protocol. It complements [WIRE_BODY_CODEC.md](WIRE_BODY_CODEC.md) (wire compatibility), [TRANSACTION_OUTCOMES.md](TRANSACTION_OUTCOMES.md) (commit/retry decisions), and [guide 09](../guide/09-seed-recovery.md) (operator recovery). The wire is not a promise that an unknown reply means a write did not happen.

## 1. Acknowledgements and unknown outcomes

A client distinguishes a refusal that proves no change from a reply or transport failure that does not establish the result. For writes, if the client cannot interpret a server fault code, it must preserve the code as `unknown_fault(N)`, report it as non-retryable, and determine the outcome from the request and enclosing reply. The unknown number alone is not evidence that a write was rejected: a write refusal may have an unknown outcome. A read-only request has `not_applied`, because it cannot leave a write behind. An aborted transaction likewise establishes `not_applied` even when its abort fault code is unknown. The fault's unrecognized meaning never makes it retryable.

The Rust client reports unknown numeric codes readably and derives `LostOutcome` / `is_outcome_unknown()` from the request and response. TypeScript errors expose `unknown_fault(N)` with `retryable: false`; `unknownOutcome` is set only when the request could have left a write behind. Named refusals use the same request-aware rule. This applies to top-level errors and to unknown fault codes nested in an aborted transaction, a subscription grant, or a subscription push: preserve the number, but let the enclosing transaction/request semantics determine the outcome.

On an unknown write outcome, do not resend blindly. Reconnect if needed, read durable state or use the relevant operation's reconciliation/status API, and retry only after establishing that the original operation did not apply or after making the operation safely idempotent. Retryability is a property of a recognized fault's contract, not merely a transient-looking message.

## 2. Registered faults and payload-too-large replies

`WireFaultCode` is an extensible Rust enum (`#[non_exhaustive]`). Downstream Rust matches require a wildcard arm. A newer numeric code remains readable as `unknown_fault(N)`; see §1 for request-aware outcome and retry handling.

`result_too_large` is a known, non-retryable fault: reduce the requested result, projection, or page size before trying again. On stream connections, replication `Hello` uses the same encoded reply-body room and `result_too_large` refusal as other replies when the complete repository listing will not fit. While collecting repositories, the handler keeps a bounded early cutoff using only the sum of independent encoded entries as a lower bound; the shared reply policy makes the final decision, with no Hello-specific envelope size calculation. This is a failed Hello, not a partial repository listing. The follower's Hello/reconnect loop can retry with backoff, but the payload condition needs an operational change (for example, fewer visible repositories); retrying the same Hello immediately does not make it fit. Do not confuse this response with a write acknowledgement.

## 3. Bounded login-key history

Each user can have at most **8 active login keys**. A key listing includes all active keys and up to **256 most recently revoked keys**, ordered by key id in the returned listing. The 256-history limit ranks revoked records by revocation time, not enrollment time; key id breaks equal-time ties. Thus an ordinary listing is bounded to at most 264 key records (about **85 KiB** on the wire at maximum field sizes).

A listing of legacy data applies that same bound without deleting records merely because it was read. Enrollment, revocation, and account-wide credential changes trim revoked key records outside the retained 256 in the same durable batch as the credential change. Active keys are not removed by this history trim. The append-only authentication-key audit is separate: trimming a revoked key record does not erase its audit event or its internal key id; there is no operator API for that internal key-id audit data.

A revoked key remains revoked; trimming its listing record does not make it usable again. Enrolling a new key creates a new key id. At one key revoked per day, the 256-entry history window retains more than half a year of revoked keys; a key that is not listed is not usable; `not_found` after a lost reply means done.

## 4. Repository lineage and history epoch

Repository identity is a pair: a 16-byte `lineage_id` and a `history_epoch` value. Together they identify the history a cursor or replication bookmark belongs to; they are not a user credential or a table identity. Do not assume the epoch always increases: restoring an older backup can lower it.

- A repository's initial identity uses a newly generated lineage and epoch 0. A durable repository keeps that identity across ordinary reopen. In-memory and hybrid repositories keep the identity metadata in memory, so a process restart creates a new lineage at epoch 0 rather than claiming continuity of lost history.
- A real repository recreation gets a new lineage. Reusing the same database/repository name does not make it the old history.
- Renaming a repository with `rename_repo` re-keys the same `RepoInstance`; it does not by itself replace its lineage or bump its epoch. A table rename is a table-store lifecycle change, not a repository identity change.
- A history-epoch bump without restore keeps the lineage and advances the epoch. A physical restore is different: consuming its durable restore marker advances the epoch and derives a new lineage from the previous lineage and that restore operation id. The per-repository receipt makes a retry of the same operation idempotent; a distinct restore, including restoring the same image again, gets a distinct lineage. An armed speculative-serving lifecycle record without a later clean certificate causes an epoch bump on open, fencing old follower history after an unclean stop; this obligation persists even if serving mode is later changed to `durable`. Under `completed_reseed`, a clean shutdown closes the armed period with a durable certificate; switching to `durable` writes no such certificate. The armed obligation therefore bumps the epoch at every reopen while in durable mode, even after a clean shutdown, until a clean `completed_reseed` period writes its certificate. That unclean-restart bump advances the epoch but preserves lineage.
- A logical import stages newly created repositories in a fresh destination; their identities are minted locally. Seeded replica images also mint destination identity locally and keep the source identity in the seed receipt. A source identity in a receipt is provenance, not the destination's identity. A manual rollback by replacing files with an older image can restore an older epoch without writing or consuming the restore marker, and is not recognized as a new lineage; use the supported restore path for identity fencing.

Replication has two `Hello` envelopes: the follower's request advertises protocol version, node id, and optional capabilities (including `identity_fence`); the leader's reply lists repositories, each with optional lineage and epoch. Missing identity from an older peer is not proof of continuity: the follower's identity fence fails closed where required. Replication pull replies carry the same identity fence. Treat a changed lineage or epoch as a different history and follow the reseed/recovery instructions, not as a cursor to continue blindly.

The typed `changes_since` read also returns optional `lineage_id` (exactly 32 lowercase hexadecimal characters for the 16-byte lineage) and `history_epoch`. Older servers omit them; Rust decodes them as `None`, while TypeScript/Node named results omit absent members (including members normalized from `null`). Compare the identity pair on every page before using or advancing a saved cursor. A changed pair means the history changed: discard the old cursor and reread/resynchronize the tables. Missing fields on an older server mean identity is unknown, not equal. `visible_through` is a settlement sample, not a journal-coverage certificate: a buffered commit may be included in that sample while the replication recoverability clamp still omits its event from the page. `gap_at` still requires resynchronization.

A successful `SubscribeGrant` also carries optional repository identity: member 4 is `lineage_id` (opaque text) and member 5 is `history_epoch` (u64). Compare that pair with the identity you have before trusting the stream; on a difference, reread the tables instead of continuing from the old history. A grant refusal carries no repository identity. Dropping a replication subscription can make a replica writable without changing its local identity: a reader still pointed at the old leader sees a different identity and starts over, while a reader of the replica sees the same local identity and can continue.

## 5. Interactive transaction timing metadata

`tx_opened` timing fields, when present, are effective whole-second values for idle timeout and absolute lifetime. Disabled/zero values are omitted. The timers start on actual transaction open—not while a request is waiting to start. In-flight execution suspends idle expiry until completion, but the absolute lifetime keeps running; a request never sent starts no server timer.

Rust exposes the values as `Option<u64>` on `TxOpened` and transaction accessors. TypeScript and Node expose optional bigint values, preserving exact integer representation. A named decoder must keep the fields optional too. Do not treat these values as client-side guarantees that extend server policy or as input values to resend with `tx_begin`.

## 6. Implementation checklist

- An unknown fault is request-aware: reads resolve to `not_applied`, writes may be `unknown`, and an unknown abort code does not change an aborted transaction's `not_applied` status. It is never retryable.
- Keep active-key admission (8) independent of revoked-history retention (256); old revoked ids may leave listings without becoming usable again.
- Compare repository lineage and epoch on every `changes_since` page and subscription grant before continuing progress; absent fields mean unknown, not equal.
- `tx_opened` reports the effective idle and absolute timing as optional exact u64/bigint values; older server absence is preserved.
