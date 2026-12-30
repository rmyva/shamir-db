בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Floor 2 — Durability and transactions

[Русский](ru/02-durability.md)

## Migration note

For the current query protocol version and required client/server upgrades, see [PR1c migration](./PR1C-MIGRATION.md).

On floors 0–1 we did not touch durability — everything worked out of the box.
By default `buffered` acknowledges a write after a local write to the WAL (the OS
page cache), not after a write to the MemBuffer alone. For a file WAL this
survives a process crash (`kill -9`), but it does not guarantee that the tail is
kept on a power loss. The background fsync has a nominal 250 ms timer — **not a
hard maximum**: scheduler or storage-device delays and storage errors can widen
the window. An ordinary stop tries to flush the data; check the shutdown result
and storage errors.

This floor is about controlling reliability explicitly: from "synced on every
commit" to transactional batches with isolation.

## 1. Durability: `buffered` (default) and `synced`

`durability.wal_commit` sets the server default for all repositories that are
opened or created. A client `buffered` cannot weaken `synced` on the server. A
batch can strengthen durability with `.durability('synced')`:

```ts
import { write } from '@shamir/client';

const db = client.db('default');

await db.batch()
  .add('p', write.upsert('orders', { id: 'ORD-1' }, { id: 'ORD-1', amount: 9990, status: 'new' }))
  .durability('synced')
  .run();
```

| Level | What happens on a file WAL | Survives |
|---|---|---|
| `buffered` (default) | ack after a local WAL write | a process crash; the tail before a successful fsync may vanish on a power loss |
| `synced` | ack after a coalesced WAL fsync | a process crash and a power loss, if the storage performs fsync honestly |

`synced` synchronizes the WAL with the write's bytes; it does not require all
projections to be materialized synchronously. Concurrent requests share fsync
(coalesced group commit); the latency depends on the storage device.

### When to use which

* **`buffered`** (default) — losing a tail that was not yet fsynced on a power
  loss is acceptable. The nominal 250 ms of the background timer do not set a
  maximum RPO; storage errors can delay a successful synchronization.
* **`synced`** — money, orders, critical keys. A deliberate opt-in: "must not lose
  even on a power loss".

### Server policy

```ktav
durability: {
    wal_commit: buffered
    wal_retention_max_bytes: 1073741824
    on_wal_retention_exceeded: refuse_writes
    replication_serve: durable
}
```

These are the defaults when the block or its fields are absent. Unknown keys
INSIDE the block and wrong enum values are rejected at parsing. There is no
general detector of typos in the name of a top-level block. `wal_commit`:
`buffered|synced`; `on_wal_retention_exceeded`: `refuse_writes|declare_gap`. The
retention budget (1 GiB default) must be at least **2 × effective WAL segment
size**, including `SHAMIR_WAL_SEGMENT_MAX_BYTES`. The check runs before init.
Over the cap, `refuse_writes` refuses new writes until the log has shrunk;
`declare_gap` records a gap in the history and deletes the old log segments, so a
replica that needed them must be seeded again. When a gap cannot be recorded
safely, writes are refused in this mode too. The mode `replication_serve: completed_reseed` is allowed (semantics
and cost are in [Floor 7](./07-operations.md)): `min(confirmed, W)` is served — a
completed prefix without the R clamp; an incorrect restart conservatively
increases `history_epoch` and requires a reseed.

An in-memory/hybrid WAL has no persistence: the commit tier is ignored, and a
warning is issued once when the WAL is opened. `synced` does not make such
repositories durable.

**Per-repository policy.** Besides the server default, a repository can set a sparse override at `CREATE REPO` or change it with `ALTER REPO`. Unspecified fields inherit the server policy; `ALTER` is a patch: the passed fields are replaced, the other overrides stay. This is a setting of the repository's WAL, not a per-batch setting.

Query-builder API (a builder example; this is not the wire protocol):

```ts
const create = ddl.createRepo('archive', { durability: { wal_commit: 'synced' } });
const alter = ddl.alterRepo('archive', { on_wal_retention_exceeded: 'refuse_writes' });
const described = ddl.describeRepo('archive');
```

A repository's durability policy inherits the server defaults; a sparse override is set when the repository is created and changed with `ALTER REPO`. The Rust request DTO always sends `wal_retention_max_bytes` as a decimal string. TypeScript accepts positive safe numbers, `bigint` and canonical decimal strings, and normalizes values above `i64::MAX` to decimal text. In the effective reply, values up to and including `i64::MAX` are sent as native MessagePack integers and decoded in TypeScript as `number` or `bigint` depending on the width of the wire integer; values above `i64::MAX` are sent as strings. Unknown fields and values are rejected. Retention must be at least 2 × effective WAL segment size. `completed_reseed` is a supported replication serving mode (the default is still `durable`; semantics and cost are in [Floor 7](./07-operations.md)). On an in-memory/hybrid WAL `wal_commit` is ignored (it adds no persistence); for replication such repositories are served only with an explicit `completed_reseed`. The policy of an open repository is applied live through a shared policy swap. `DESCRIBE REPO` shows both sections: the effective `durability` and the sparse `durability_override`; a missing override in an old catalogue record reads as `None`. At start a persisted override takes priority over the server default.

### Change log retention

The changefeed log (`__changelog__`) is trimmed from the beginning: events older
than 7 days and the oldest ones beyond 1 GiB per repository. Both limits are
fields of the same override: `changelog_retention_max_age_secs` and
`changelog_retention_max_bytes`.

```ts
const alter = ddl.alterRepo('archive', { changelog_retention_max_age_secs: 86400 });
```

A read from a trimmed version returns `gap_at`; a replica that has fallen behind
needs a new seed. More in [Floor 8](./08-interconnect.md).

### Durability and replication lag

`R` is the **contiguous prefix of recoverability**, not the highest version ever
fsynced. Durable Pull serves no higher than `min(confirmed, W, R)` (confirmed —
the journal confirmation, W — the settled bound of commits for reading). When R
is too low, pull creates a coalesced sync demand and waits a bounded time for
recoverability to advance; on an error or timeout the old safe bound stays. This
is not a mandatory wait for the next 250 ms tick, and not a wait for a follower
on the commit path. A local `buffered` ack can be above R: the tail cannot yet
be safely served to a follower with a durable bookmark.

`index_visibility` chooses index visibility: `sync` waits for a synchronous update, `async` allows delayed visibility. These options are separate from durability: a durability request accepts only `buffered` or `synced`. Old examples with the previous asynchronous index update parameter should be migrated to `index_visibility: async`; see the [PR1c note](./PR1C-MIGRATION.md).

## 2. Transactions

`.transactional()` wraps the whole batch in an MVCC transaction.
All operations see a consistent snapshot of the data; the commit is atomic.

### Snapshot Isolation (SI)

```ts
import { write } from '@shamir/client';

const db = client.db('default');

const resp = await db.batch()
  .add('ins', write.insert('items', [{ name: 'widget', qty: 10 }]))
  .transactional()
  .run();

resp.transaction?.status;          // 'committed'
resp.transaction?.tx_id;           // bigint
resp.transaction?.commit_version;  // bigint
```

`materialized: true` — the projections (data store, indexes) were built before
the reply. If `false`, the commit is durable, but some projections are deferred
until recovery (the data appears after a restart).

On an abort `resp.transaction?.status` is `'aborted'`. The field
`resp.transaction?.reason` is the label of the failed operation's fault, and
`resp.transaction?.abort_code` is the numeric code of the same fault. Plan-stage
abort labels are for example `call_in_tx_not_supported` or `skip_aborted`;
commit-stage ones are `tx_conflict`, `unique_violation`, `version_conflict`,
`table_rename_in_progress`, `wal_retention_exceeded`, `commit_admission_refused`,
`wal_requires_reopen`, `tx_expired`
(`crates/engine/shamir-engine-tx/src/commit/pipeline/phase/commit/entry.rs`).
For `committed` and `indeterminate` outcomes `reason` and `abort_code` are absent
(`crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs`).

A `for_each` body with its own `transactional: true` handles the commit outcome
explicitly by `status`
(`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms/read.rs`):

* `aborted` on the first iteration — the iteration fails with the code from
  `abort_code` (or `transaction_aborted` if there is no code): there was no
  commit, so an empty result is not passed off as a computed value. After an
  already committed prefix the query gets not the retryable `tx_conflict` but
  `transaction_aborted`: the cause code stays in the text
  (`abort code tx_conflict`) together with the number of committed iterations,
  because retrying the outer batch would repeat the committed prefix
  (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms/read.rs`);
* `indeterminate` — the iteration fails with the code `wal_requires_reopen`: the
  commit MAY have happened (the WAL frame may have been written), so the loop
  stops — otherwise the resulting list would have an unknown prefix. If the
  attempted commit version is known, the error is typed (`WalOutcomeUnknown`, the
  version in the text); without a version the text is taken from
  `reason`/`error`. The client must first reconcile the outcome (reopen and WAL
  replay), not retry blindly
  (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms/read.rs`);
* `committed` — the iteration's results are added to the list; if the mandatory
  synchronous flush after the commit fails, the loop stops with the code
  `wal_durability` (the commit took place; the code does not look like a
  cancellation)
  (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms/read.rs`).

The already committed prefix is NOT rolled back: each iteration commits its own
transaction, so an error on a late iteration means "stop here", not "undo what
was committed"
(`crates/engine/shamir-engine/src/query/batch/exec/batch_execute/transactional.rs`
returns the metadata as is, and the caller chooses the disposition).

### Cross-table atomicity

```ts
const resp = await db.batch()
  .add('ins_items', write.insert('items', [{ name: 'cross-item' }]))
  .add('ins_logs',  write.insert('logs',  [{ event: 'item_created' }]))
  .transactional()
  .run();

resp.transaction?.status; // 'committed'
```

Both tables are in one repository → one transaction. Either both inserts are
committed, or neither is.

### Serializable Snapshot Isolation (SSI)

```ts
const resp = await db.batch()
  .add('ins', write.insert('items', [{ name: 'ssi-item' }]))
  .transactional('serializable')
  .run();

resp.transaction?.status; // 'committed'
```

`transactional()` is the default (SI). `transactional('serializable')` adds
validation of the read set at commit: if a concurrent transaction has changed
data that you read, your commit aborts with the reason `"tx_conflict"`.
Limitation: phantom inserts by concurrent transactions into the range of a
streaming scan are not detected
(see [`KNOWN_LIMITATIONS.md`](../KNOWN_LIMITATIONS.md) §1).

## 3. Non-transactional batches still work

Without `.transactional()` each operation is auto-committed. The `transaction`
field is absent from the reply:

```ts
const resp = await db.batch()
  .add('ins', write.insert('items', [{ name: 'plain-item' }]))
  .run();

resp.transaction; // undefined
```

## 4. Destructive operations and the HMAC gate

`dropTable`, `dropDb`, `dropRepo`, `dropIndex`, `dropUser`, `dropGroup` are
destructive operations. They require an **HMAC tag** — not for authentication
(the transport is already TLS 1.3 + SCRAM) but as a confirmation of intent:
"are you sure?".

### How it works

1. Key = `SHA256("shamir-db hmac key v1\0" || session_id)` (unchanged).
2. Canonical input: `b"shamir-db hmac canonical v2\0" || op_tag:u16be || fields`; strings are a `u32be` UTF-8 length in bytes followed by the bytes (no normalization), `u64`/`u16` are big-endian, `bool` is `00`/`01`, `Option<T>` is `00` for None or `01 || T` for Some, lists are a `u32be` count and the elements in wire order, an enum is a `u8` variant index and the payload. Digest fields are SHA-256 of the exact wire-string bytes. The order and layout of the fields are defined for each op tag; v1 tags over null-separated bytes are not accepted.
3. HMAC-SHA256 → hex tag → the `"hmac"` field in the operation.

The change concerns only ephemeral HMAC tags: nothing changes on disk. In Batch ForEach the operation itself is signed with its unresolved template values; no new signature is created for each iteration after resolution. There is no separate template signing API.

The TS client hides the mechanics — pass the connected `client` as the `signer`:

```ts
import { ddl, Batch } from '@shamir/client';

// ddl.dropTable(signer, dbInUse, repo, table)
const resp = await Batch.create('drop')
  .add('d', ddl.dropTable(client, 'default', 'main', 'old_table'))
  .execute(client, 'default');

// Or through a bound handle:
const qr = await db.dropTable('main', 'old_table');
qr.records[0]; // { dropped_table: 'old_table', existed: true }

// Any operation with a tag (including one inside a nested batch) is signed by
// signOp(db, op); canonicalBatchOp is public for special cases.
client.signOp('default', { drop_function: 'old_fn', if_exists: true });
```

### Three states

| Request | Result |
|---|---|
| Without HMAC | error `hmac_required` |
| Wrong HMAC | error `hmac_mismatch` |
| Correct HMAC (through `ddl.*` / `db.dropTable(...)`) | success, `records: [{ dropped_table: "...", existed: true }]` |

**Without an hmac tag** these work: read operations, `create_table`, `create_db`,
`create_repo`, `create_index`. HMAC is required for `drop_db`/`drop_repo`/
`drop_table`/`drop_index`/`drop_user`/`drop_function`/`drop_validator`, for
removing publications, subscriptions and replication profiles, for
`set_retention` and `purge_history`, for access operations (`chmod`/`chown`/
`chgrp`, groups, `grantRole`/`revokeRole`, `createUser`, `createScramUser`,
`setSuperuser`, `setReplicator`, `kickSessions`), and for
`createFunction` and `createValidator` — with `replace`, `security: 'definer'`
or `secret_grants`.

A caller over mcp-jack writes `"hmac": "confirm"` instead of a tag: see
[mcp-jack in the operations guide](./07-operations.md#experimental-mcp-jack-configuration).

In the TS and Node builders the signer is the first argument `client`; for
`dropFunction`, `dropValidator`, `createFunction` and `createValidator` it is the
option `signer: client`; in Rust there are signing builders and
`Client::sign_op`.

### The tag is bound to its target

The HMAC is computed over a specific db + repo + table + index. Substituting the
tag of table A for table B → `hmac_mismatch`. Forging it without the
`session_id` is impossible.

## 5. Graceful shutdown

The server can stop in an orderly way:

1. Stop accepting new connections.
2. Wait for in-flight requests (within the deadline).
3. Flush all MemBuffers to disk → fsync.
4. Release file locks.

After a **successful clean shutdown** of a file repository, acknowledged writes
have been flushed; an unclean shutdown or storage errors do not give this
guarantee. In-memory/hybrid data is not kept across a restart.

Stop signal: `Ctrl+C` on all systems, `SIGTERM` on Unix, `systemctl stop` for a
systemd service, stopping the service on Windows. The deadline is 30 seconds and
is not configurable. Details are on [floor 7](./07-operations.md).

## What is worth knowing already (a small dose)

* **Durability ≠ materialization.** On a file WAL `synced` waits for a successful
  fsync. Secondary indexes and the HNSW graph are projections restored from the
  WAL during crash recovery. See the cross-cutting principle in the README.
* **A transaction is one repository.** Cross-repository 2PC is not supported: if
  a batch refers to tables of different repositories → the error
  `tx_cross_repo_not_supported`. Split such operations into separate batches.
* **`buffered`: the power-loss window has no hard maximum of 250 ms.** That is a
  nominal timer; storage errors and delays can stretch the window. For critical
  data choose a file store and `synced`.

## Where next

| You hit… | Go up to |
|---|---|
| "several stores, backups, migrations" | [Floor 3 — Stores](./03-storage.md) |
| "there are many users, I need rights" | [Floor 4 — Access](./04-access.md) |
