# repl/seed_recovery test harnesses on the numeric wire — codec + dictionary test brief

Test-side follow-up to the numeric wire migration. No production code
changes.

## Context

- In-process reads now return `QueryRecord::Full(DVal::Map)` keyed by
  `FieldId`; `QueryRecord::as_value()` returns `Null` for those rows.
- `repl_pull_e2e.rs` drove its upserts against a local FNV stub
  dictionary whose ids are not registered in the server interner, so the
  transactional upserts rolled back (Batch response with a transaction
  error) and `current_version` stayed 0.

## Edits (all under `crates/server/shamir-server/tests/`)

1. `seed_recovery_e2e/harness/follower.rs`
   - `rows` resolves numeric rows through the follower home's repo
     interner: `dictionary_snapshot(0)` -> reverse `FieldNames`, then
     `named_row` + `SlotLabels::default()` -> `QueryValue::Map`.
   - New `reverse_dictionary` helper builds the reverse view from the
     home repo's `repo_interner()`.
2. `seed_recovery_e2e/harness/wire.rs`
   - `read_rows` asserts leader reads arrive as name-keyed
     `QueryRecord::Direct` rows after client de-interning and clones the
     value.
3. `seed_recovery_e2e/scenarios/b_second_crash.rs`
   - Empty continuation Pull bytes decode with the numeric
     `wire_decode` into `shamir_query_types::wire::replicated::ReplicatedEvent`
     instead of engine `ChangelogEvent` via `rmp_serde`.
4. `repl/repl_pull_e2e.rs`
   - New `repo_dictionary` helper builds the delivered `sku`/`qty`
     `RepoDictionaryScope` from the real numeric op-60 dump + op-61
     touch replies (server-issued incarnation and field ids).
   - Scenarios B and C write through `.scoped(dict)` and assert the
     write transaction committed (`tx.is_committed() && tx.error.is_none()`).
   - Pull events decode with `wire_decode` into `WireReplicatedEvent`.
   - Remove the `wire_stub_scope` / `stub_fid` FNV stub helpers.

## Gates

Not run here (no cargo per instructions); compile verification is
manual: imports checked against the repo definitions. Remaining risk is
behavioural (the real dictionary must contain `sku`/`qty` after touch and
the upsert transaction must commit).
