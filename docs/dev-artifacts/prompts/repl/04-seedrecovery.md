# seed_recovery_e2e on the numeric wire — diagnosis brief

Scenarios a–f (CI full tier, Linux, head 2766d9fbe; no production change
since — verified `git log 2766d9fbe..HEAD` is empty for crates/engine,
crates/server/shamir-sync, crates/query and tests/seed_recovery_e2e, so
NOT `already fixed`).

## Root cause (one class, all six failures)

The numeric wire carries admin/control replies as TYPED reply records
(`QueryRecord::TypedReply`). `QueryRecord::as_value()` returns `Null` for
typed replies **by design** ("Typed replies … have no generic named-field
view", crates/query/shamir-query-types/src/read/core/results/query_record.rs:751-765).

The seed_recovery harness still decoded two such replies through the
legacy generic value-map view:

1. **`harness/follower.rs::status_of`** (old :127-144) read
   `record.as_value().get("subscriptions")` — `Null.get(...)` → `None`, so
   `status_of` returned `None` FOREVER once the producer switched to the
   typed live envelope `TypedReplyDto::SeedRepositoryStatusLive`
   (reply id 8, `typed_reply_id.rs:27`, produced at
   crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_replication.rs:858).
   This explains:
   - c/d "status" failures: `.expect("status")` on `None`;
   - a/b/e timeouts: the `wait_until` conditions read
     `status_of(...).is_some_and(|e| str_field(&e,"state") == …)`
     (a_crash_reseed.rs:95, b_second_crash.rs:128, e_upstream_pin.rs:64)
     — the CI diagnostics even showed the typed
     `SeedRepositoryStatusLive` record sitting in the reply while the
     helper couldn't see it.
2. **`harness/wire.rs::effective_wal_commit`** (old :205-232) read
   `as_value().get("durability").get("wal_commit")` as a string — DESCRIBE
   REPO now arrives as `TypedReplyDto::RepoReceipt(
   RepoReceiptDto::DescribeRepo(DescribeRepoReceipt))` (reply id 15,
   `read/receipts/service/repo_receipt.rs:20-39`) whose durability is a
   typed `RepoDurability { wal_commit: Option<Option<RepoWalCommit>> }`.
   The old expect("describe reports durability.wal_commit") fired →
   scenario f "describe reply lacks durability.wal_commit".

Production repl/seed paths are correct: the wire ids and typed DTOs
(reply id 8 live envelope with externally-tagged rows 0 repository /
1 catalogue; id 15 repo receipts) are all in place in
crates/query/shamir-query-types and emitted by shamir-db. The bug was
test-side legacy decode.

## Fix (test scope only)

- `harness/follower.rs::status_of` now matches
  `QueryRecord::TypedReply(TypedReplyDto::SeedRepositoryStatusLive)`,
  finds the row by `name` (repository rows: `SeedRepositoryLiveStatus`;
  catalogue fallback rows: `SeedCatalogueLiveStatus::fields()`), and
  projects repository rows to the producer's named key spellings
  (all 23 keys, NIL for absent facts, u64 → Int, installation_state →
  snake_case string) so every downstream `str_field`/`u64_field` reader
  in the scenarios is unchanged and unchanged in strength.
- `harness/wire.rs::effective_wal_commit` now reads the tier from
  `DescribeRepoReceipt.durability.wal_commit`
  (`Some(Some(RepoWalCommit::Buffered|Synced))`), panicking on absent
  tier — no assertion weakened.

## Gates

clippy -p shamir-server -D warnings; fmt -p shamir-server --check;
scripts/ci/check_layout.py — all run locally after the edit.

## Remaining risks

Behavioural verification is CI-only. If scenario a/b still time out AFTER
the typed decode (i.e. the subscription state itself never reaches
resync_required/active), the next suspect would be the follower loop's
pull path — out of scope here; the wait_until diagnostics now print the
typed record verbatim so the state string will be visible.
