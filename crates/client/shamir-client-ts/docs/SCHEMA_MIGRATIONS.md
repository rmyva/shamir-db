# Application schema migrations

Schema changes ship as an **ordered, checksummed migration set compiled into
your application**, applied through `@shamir/client`'s typed migration API.
This mirrors the Rust client (`shamir_client::schema_migration`): the same
canonical body format, the same SHA-256 checksums, the same journaling,
fencing and reconciliation on the server. There is **no down or rollback
API** and **no automatic retry**. Version 1 admits **DDL only — no DML**.

```ts
import {
  ApplicationMigrationClient,
  ApplicationMigrationSet,
  MigrationError,
  migrationDdl,
  schemaMigration,
} from '@shamir/client';
```

## Author a set

Bodies are composed **only** with the typed migration builders
(`migrationDdl.*`), which reuse the package's existing DDL builders
internally. Hand-built wire objects have no canonical form and no checksum
the server can verify — they are refused locally.

```ts
const set = new ApplicationMigrationSet([
  schemaMigration('add-audit-table', 1, 'add audit table', [
    migrationDdl.createTable('audit'),
  ]),
  schemaMigration('add-audit-archive', 2, 'add audit archive', [
    migrationDdl.createTable('audit_archive'),
    migrationDdl.createIndex('by_audit_at', 'audit', [['at']]),
  ]),
]);
```

`new ApplicationMigrationSet` validates **before anything can be sent**:
ordinals contiguous from exactly 1, unique ids, only the admitted operation
kinds, the same body rules as the Rust model. A gap or malformed body is a
**local** typed error — zero requests. Each body's canonical bytes and
SHA-256 checksum are computed exactly as the Rust client computes them (the
shared golden-vector file is the cross-client contract; the server
**recomputes** the checksum from the submitted typed body, so a client-
reported checksum is never proof). A body is immutable once applied: changing
it changes its checksum — drift, refused before any apply. Correct a released
migration with a new **forward** migration, never by editing the old body.

### Migrations applied before field ids

A journal written before the numeric field ids keeps checksums of an older
canonical form (other tags for string, binary and list `default`s). Keep the
migration files unchanged: the server verifies the stored checksum and reports
the one your set computes. A migration with `foreign_key`, `unique` or `one_of`
rules has no current form: the set accepts it as applied history, and `plan` /
`applyNext` refuse it as a new migration before any send.

### Functional indexes in migrations

`migrationDdl.createIndex` admits functional indexes only with
`index_type: 'functional'` and a `functional_op` of exactly
`lower | upper | trim | length` — the built-ins the server's index backend
constructs directly. Any other name is refused locally with a typed
`MigrationError('invalid_set')` ("outside the built-in functional-index
allowlist"), as is `functional_op`/`functional_args` on any other (or
omitted) index type, a functional index without an explicit op, and ANY
supplied `functional_args` — including `[]` — because the server builds the
index expression from the indexed field and the op alone and never reads the
arguments. `length` counts UTF-8 bytes of a string (element count of a
list), not Unicode characters.

## Status, plan, applyNext

The migration client is composed over a connected client and a **target**:
the target carries the **known stable database identity**, supplied
separately from the connection name.

```ts
const migrations = new ApplicationMigrationClient(
  client,
  { database_identity: stableIdentity }, // provision/discovery: your stored identity
  set,
);

const st = await migrations.status('my_app');   // pure read — no journal or DDL writes
const plan = await migrations.plan('my_app');   // server plan for the next ordinal — never writes
await migrations.applyNext('my_app');           // one apply: next body or pending head retry
```

* `status` compares the journal with the local set: the **whole applied
  prefix** (every applied entry's id, ordinal and checksum verified against
  the local set), the next local ordinal, drift, gap, a local set shorter
  than the journal, and the unresolved `in_flight` entry when one exists.
  The unresolved entry is exposed **raw**: its journal kind and current
  `.in_flight.status` plus `.server_error` are surfaced as-is. The server
  reports live/reserved fence ownership as `schema_migration_in_progress`
  (numeric `WireFaultCode` 60; `SchemaMigrationErrorCode` declaration index
  0), including a foreign database-lifecycle reservation. A retained
  unresolved journal after restart or a pending applied-head release reports
  `schema_migration_in_doubt` (`WireFaultCode` 61; declaration index 1).
  These server state codes take priority over the journal event kind; only a
  legacy reply without either code falls back to `in_flight.status`. `status`
  itself exposes that raw state and proves nothing about a live owner; the
  runner classifies the refusal state-code-first in `plan` / `applyNext` or
  when `resolveUnknownApply` resolves an unknown result. These are status
  observations, distinct from the lost-response `unknown_outcome` attempt
  token and from the explicit identical-body resume described below.
  `status` and `plan` perform **no** migration journal or DDL changes.
* `applyNext` runs **one** `status` read first and refuses **before the
  APPLY send** on drift, a gap, a changed checksum of an applied body,
  contradictory applied-flight fields, or an unresolved flight that is not
  the matching next body. An `applied` flight matching the nonempty reported
  head is retried once with its reported generation and actual predecessor
  (the previous applied entry, or the empty predecessor for ordinal 1), so
  the server can finish durable fence release. The ordinary matching-body
  resume remains available for other resumable event statuses. If no retry
  or resume applies, nothing left to apply is refused. The `applied` list
  and top-level `fence_generation` are additive R1c step 3a fields, and
  their absence is judged per case, never guessed around:

  * `applied` is **omitted on a journal with no applied entries — that is
    normal**; it is required only once a nonempty applied prefix is
    reported, and a nonempty prefix reported without the full entries is an
    **unsupported-server error**.
  * A **truly empty baseline** (ordinal 0, no head, no in-flight entry) may
    omit the top-level fence; the client treats it as `fence_generation: 0`.
  * An unresolved **first** migration (no applied entries) may omit the
    top-level fence when the `in_flight` entry itself explicitly reports a
    usable nonzero fence generation — the flight's own fence is used.
  * Any other nonempty journal reported without a durable
    `fence_generation` is an **unsupported-server error**.

  There is **no fallback** to individual DDL calls — an old server that does not know
  the typed operations surfaces a distinct unsupported-server error.
* Permissions: `status` needs `Read` on the database; `plan` and `apply`
  additionally need `Manage`, and apply still passes every underlying
  operation's normal DDL authorization. Server maintenance mode, follower
  read-only state or unavailable durable storage surface as typed errors —
  wait or restore, never retry blindly.

### Identity mismatch

`status` is a **result, not a throw** for a wrong identity: it echoes the
**serving** identity in `reported_target` and reports the mismatch as
`server_error === 'schema_migration_identity_mismatch'`. Update your stored
identity from `reported_target` and retry. Any other failure is a typed
throw — re-throw what you do not handle.

```ts
const st = await migrations.status('my_app');
if (st.server_error === 'schema_migration_identity_mismatch') {
  console.log('serving identity:', st.reported_target.database_identity);
} else if (st.server_error !== undefined) {
  throw new MigrationError(st.server_error, `status failed: ${st.server_error}`);
}
```

## Migration journal states

The status result's `error` is a typed `SchemaMigrationErrorCode`, not a
journal event label: `schema_migration_in_progress` means a live or reserved
runner holds the fence, and `schema_migration_in_doubt` means the journal is
unresolved without a live runner or an applied head still awaits durable
fence release. The corresponding numeric `WireFaultCode` values are 60 and
61; inside the typed `SchemaMigrationErrorCode` enum they are declaration
indices 0 and 1 (the enum's first two variants). A live/reserved classification
also includes a foreign database-lifecycle reservation. State code takes
priority over `in_flight.status`, which describes the last journal event and
can lag a restart. Only an older reply without either state code falls back
to event kind (`in_doubt` / `failed` versus other unresolved events). A
code-60 owner is not resumed; code 61 can use the identical-body resume path
through `applyNext` after restart.

## Never retry blindly

A transport error, timeout or close **after an apply was sent** throws a
typed error with `error.code === 'unknown_outcome'` and an `error.attempt`
token. The client does **not** resend — no reconnect, retry or
"retryable"-flag path can re-send an apply. Ask the server what happened:

```ts
try {
  await migrations.applyNext('my_app');
} catch (e) {
  if (e instanceof MigrationError && e.code === 'unknown_outcome' && e.attempt) {
    // The old client may be closed. Obtain a fresh, authenticated client
    // through the app's usual connect/reconnect path, build a new
    // ApplicationMigrationClient over the SAME target and SAME set, then
    // reconcile.
    const reconnectedClient = await app.connectOrResume();
    const resumed = new ApplicationMigrationClient(
      reconnectedClient,
      { database_identity: stableIdentity },
      set,
    );
    const outcome = await resumed.resolveUnknownApply(e.attempt);
    // outcome.kind: 'applied'        — proven applied; continue with the next ordinal
    //               'ready_to_apply' — proven absent; calling applyNext again is safe
    //               anything else    — evidence is UNPROVEN; reconcile out of band
    //               ('evidence_unavailable' and 'unmatched_unresolved' carry
    //               the journal ordinal)
  } else if (e instanceof MigrationError && e.code === 'schema_migration_in_doubt') {
    // an unresolved journal. The server may refuse an APPLY before it is
    // sent, but it may also send this refusal after the APPLY reached it —
    // the absence of an `unknown_outcome` attempt token is not evidence
    // that nothing was sent. If a refusal surfaces here, reconcile: ask
    // the server (via status) what the journal holds rather than assuming
    // the ordinal is untouched. State codes take priority over event kind;
    // only legacy replies fall back to the event. In-doubt/failed event
    // fallback carries evidence as e.reason / e.operationIndex; a
    // running/reserved state is in progress.
  } else {
    throw e; // unrelated failures are re-thrown, never swallowed
  }
}
```

`resolveUnknownApply(attempt)` first validates the token against the set
(exact id / ordinal / canonical checksum — a mismatch fails closed) and
then runs ONE read-only `status` for the attempt's database and target,
resolving `{ kind: 'applied' | 'ready_to_apply' | 'evidence_unavailable' |
'unmatched_unresolved' }`. Only `applied` and `ready_to_apply` are
**proven** verdicts; the other kinds mean the evidence is unproven —
reconcile out of band, do not resend. A matching unresolved flight is
classified state-code-first: code 60 is `schema_migration_in_progress`, code
61 is `schema_migration_in_doubt`, and only a legacy reply falls back to the
event kind (`in_doubt` / `failed` versus other events). An exact entry in the
verified applied prefix proves the attempt even when a later different flight
reports either lifecycle code; that proof is checked before validating the
later applied head. If the journal holds an unresolved flight for a
**different** migration and there is no server error, the existing
`unmatched_unresolved` verdict stands for event kinds not classified as
running or in doubt.

For a pending fence release, `plan` and `resolveUnknownApply` (when the
attempt matches the applied head) throw `schema_migration_in_doubt` after
one status read. The error's `reason` directs you to `applyNext`. Neither
method sends an apply. Only a later `applyNext` call that observes release
can advance to the successor.

The server-side resume of an in-doubt apply accepts the **identical stored
body**, reachable through `applyNext` again on the SAME set. This holds
only because the set is compiled into your application: the bytes are
identical only if you build against the **exact same set** — if your build
changed any body, its checksum changed and the resume is refused (drift).
This is the operator-approved path; it is not an automatic retry.

## Refusal codes

Each server refusal has its own wire code, and `MigrationError.code` is that
code: `schema_migration_in_progress`, `_in_doubt`, `_checksum_mismatch`,
`_gap`, `_predecessor_mismatch`, `_follower_read_only`,
`_durability_unavailable`, `_postcondition_failed` and `_identity_mismatch`.
`schema_migration_operation_deferred` surfaces as `deferred_operation`
(`serverCode` keeps the wire code). `message` is rendered locally; the server
sends no prose and no ordinal, so read positions from `status`.

## Refused before anything is journaled

`plan` and a fresh `apply` refuse what the catalogue already decides, with the
code of the same DDL outside a migration: renaming a table that is referenced by
a foreign key or carries a schema (`validation`), a taken or missing name (a
create over an existing table or index is taken with `if_not_exists` too, and so
is a function or validator name), contradicting index options, schema rules on a
missing table or with a stale `expected_version`. Nothing is journaled, so the
database is not fenced.

An `apply` while an online backup runs is refused the same way with
`tx_conflict`: repeat it when the backup ends. A backup started during a
migration waits for it. Codes outside the list above arrive as
`code: 'server'` with the wire code in `serverCode`.

## Forward-only

There is no down/rollback migration API, client- or server-side. To correct a
mistake, ship a new forward migration. Restoring an external backup is an
operator procedure outside this API.

## Known server limitation

An HMAC-gated migration entry (every drop) can be canonicalized, but the
server currently **refuses that step** (the engine cannot verify nested session
tags on migration bodies): `plan` and `apply` answer `hmac_required` before
anything is journaled. It is not a client-side format problem. Do not work
around it with hand-built bodies.

## Node binding note

`crates/client/shamir-client-node` is a **low-level transport binding**. Migration authoring uses the typed
TypeScript API above — never hand-built MessagePack, and the Node binding
defines **no third canonicalization**. The canonical bytes and checksums come
solely from `@shamir/client`.
