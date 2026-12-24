# #2522 Reading without the right, subscriptions, leaked names

Read `00-common.md` first. Report: `20261224-073401-security-group-2-audit.md`, items P1-1, P2-1…5, 15, P3-1…4, 8–11.

1. P1-1: `w` without `r` reads a table: `set` returns the old row, `update`/`delete` return rows by `select`, a condition answers yes or no. Decided: an operation that returns stored content or has a condition needs `read` as well, as `on_conflict` does today (`batch_op_classify.rs`). A `set` without `read` returns only what it was given.
2. P2-1…3 subscriptions: clamp `batch.limits` to the operator's limits and enforce the result size; refuse writes in `deliver` on a read-only node; stop or refuse a subscription that writes into the table it listens to.
3. P2-4: `CreateCursor` must not tell a closed table from a missing one. P2-5: `List Validators` shows only bindings the caller may see.
4. P2-15: a `definer` function runs in the database it was written for, not in the one the caller names.
5. P3-1…4, 8, 9 as in the report. P3-10, 11: write them down in `04-access.md`.

One test per item and side: without the right a refusal that reveals nothing, with the right the answer.
