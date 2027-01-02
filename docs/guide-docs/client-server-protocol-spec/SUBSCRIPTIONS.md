# Live Subscriptions — Wire Format v1.1

> Status: v1.1 — normative. Document version is independent of `auth_init.version`.
>
> This document describes the **wire format** of ShamirDB live subscriptions: the
> `SubscribeOp` / `UnsubscribeOp` ops, the `PushEnvelope` push frames, the grant shape,
> and the semantics each side MUST observe. It is language-agnostic. For builder code
> that produces these shapes, see §14 References.

---

## 1. Overview

Subscriptions let a connected client receive server-initiated change notifications for
one or more tables in a single repository. They are issued as ordinary batch ops
(`SubscribeOp`) inside a `BatchRequest`, and the server answers with:

1. A normal `BatchResponse` carrying a **grant** (which assigns a `sub` id), and
2. An open-ended stream of **`PushEnvelope`** frames addressed by that `sub` id.

Push frames are distinguished from request/response traffic by their positional role tag:

| Frame              | Role tag | Carries                                                       |
|--------------------|----------|---------------------------------------------------------------|
| `RequestEnvelope`  | `0`      | session id, optional request id, request body bin             |
| `ResponseEnvelope` | `1`      | optional request id, response body bin                        |
| `ErrorEnvelope`    | `2`      | optional request id, error string                             |
| `PushEnvelope`     | `3`      | numeric `SubscriptionPush` (no request id)                    |

Subscriptions are scoped to one connection. They terminate on `UnsubscribeOp`,
connection close, slow-consumer breach, or any bridge-side fatal error. On a live
connection an end the client did not ask for is always announced: the reason, when
there is one, then `closed`.
While the writer queue or the byte budget has no room the server offers these two
frames again, after 5 ms at first and every 250 ms at last; only the end of the
connection or `UnsubscribeOp` stops it.

A subscription ends when something it delivers under goes away: one `Event`
carrying a `ReactiveError`, then `Closed`, in every delivery mode, `records` and
`keys` included. The server ends it at the change itself; nothing has to be
written afterwards. The reasons are:

| What happened | Reason |
|---------------|--------|
| A source table was dropped or renamed (another table taking the name is the same event) | `unknown_table` |
| A repository (a source, or the target of a reactive batch or call) or its database was dropped or renamed | `unknown_table` |
| Another repository instance took the name in place, or the repository's dictionary was replaced | `dictionary_mismatch` |

A live journal change larger than the repository journal page's 16 MiB byte
budget normally fails before push delivery: its subscription ends with `closed`
alone, without a version or reason. Resuming repeats it; a smaller event-count
limit does not help, and the repository-wide read limit can affect other tables
and both `records` and `keys`. If the read succeeds but a record is too large
for a push frame, only that subscription gets versioned `gap`, `result_too_large`,
then `closed`. A reactive batch/call result over its limit is replaced with
`ReactiveError(result_too_large)` and the subscription continues; writes may stay,
though transactional reactive work may refuse before commit.

A repository that is dropped and created again under the name is a drop: the
reason is `unknown_table`. A renamed table or repository is not followed under
its new name; subscribe to that name.

When a source table is dropped or renamed, the server drains every source
repository to the version it holds at that moment, and then the stream ends.
What the table that left its name wrote and the stream has not yet delivered
goes to a superuser only; any other subscriber is given nothing more of it. Such
a table has no record to check a read right against (a dropped one has none, a
renamed one is another registration under another name), an absent record reads
as open, and the last one read may predate a revocation. The other sources of
the stream are delivered as usual, under their own rights. A dropped or renamed
repository or database ends the stream at once: its journal is gone from that
name, and changes not yet delivered are lost.

So a subscriber that is not a superuser cannot rely on receiving the last
changes before a drop or a rename: after `unknown_table` its copy of that table
is not known to be complete.

A `Subscribe` declares the dictionary of every repository it uses; a missing or
stale scope is refused. See the fence in
[WIRE_BODY_CODEC.md](WIRE_BODY_CODEC.md#repository-dictionary-fence-normative).

A subscription follows the table its source named at activation, not the name.
A journal resume (`from_version`) that starts before that table took the name
from an earlier one reaches changes of the earlier table:

- a superuser gets them. Set `incarnations` to tell them apart: every record and
  key change then names the 16-byte incarnation of its table, and a consumer
  keeps the value it applied last and compares.
- any other subscriber gets `unknown_table` and `closed` at the first such
  change (the event mask selects it; the filter is not consulted): the rights to
  the earlier table's rows are unknown. The same happens at a change the journal
  records no incarnation for, which is what journals written before
  incarnations were recorded hold. Resynchronize with `initial: true` and no
  `from_version`, or resume from a version after that change.

The journal also keeps rows a `PurgeHistory` has already erased from the
table's history. A subscriber without full rights resuming from before a
table's purge cutoff does not receive those events: the server sends one
terminal `Gap` frame naming the cutoff version and no event of the purged
versions, whatever age the purge ran with and however long ago. A superuser
keeps the full journal view. The cutoff is durable; it survives a restart.
If the purge could not first drain the journal tail into history, it fails
with an error and records no reply that understates what is still retained.

### 1.1. Volatility contract (normative)

Subscriptions are **volatile by design**. They are an application-reactivity primitive,
not a durable replication channel. The following is the contract both sides MUST observe:

1. **Connection-bound lifetime.** Every subscription dies with the connection that
   carried its grant. On WS close — clean or abrupt — the server tears down every
   bridge on that connection. Clients MUST treat connection close as equivalent to
   a `closed` push for every active subscription on that connection. The Rust
   stream ends and names the cause in `termination()`; the TypeScript iteration
   rejects with the connection error, while a close by the caller ends it.

2. **No automatic resubscription.** Reference clients (TS / Rust) do **not** silently
   re-issue subscriptions on reconnect. A new connection starts with zero
   subscriptions. The grant's `sub` id from a previous connection is meaningless on
   any other.

3. **Gap recovery is the application's responsibility.** Events that occurred while a
   client was disconnected — or after a `slow_consumer` closure — are
   **not** retransmitted on reconnect. Applications that need to catch up MUST
   do so explicitly, for example via a one-shot `ChangesSince` query or via
   application-level checkpoints. The `from_version` field on `SubscribeOp` is
   intended for *initial* state alignment (e.g. "I have a checkpoint at v100, give
   me events from v101 on"), not for transparent reconnect-resumption.

4. **For durable change-data-capture, use replication, not subscriptions.** Subscriptions
   are push notifications for reactivity (UI updates, notifications, live queries).
   Workloads that require guaranteed gap-free delivery — leader/follower replication,
   audit pipelines, outbox patterns — should use the pull-based changefeed protocols,
   which own their own resume semantics. (See `REPLICATION.md` when that protocol
   is documented.)

This contract is deliberate: it keeps the subscription primitive small, composable, and
honest about its failure mode. An "always-on" abstraction that hides reconnect gaps
turns missed events into invisible application bugs.

---

## 2. Lifecycle

```
client                                            server
  │  Batch{ subscribe: SubscribeOp }                │
  │ ──────────────────────────────────────────────► │
  │                                                 │── activate bridge ─┐
  │                                                 │                    │
  │  BatchResponse{ results[alias].value.sub = N }  │                    │
  │ ◄────────────────────────────────────────────── │                    │
  │                                                 │                    │
  │  (any of the below MAY arrive before the        │                    │
  │   BatchResponse — see §11 Early-buffer rule)    │                    │
  │                                                 │                    │
  │  push=event   (×N, only if `initial: true`)     │                    │
  │ ◄─────────────────────────────────────────────  │ ◄── snapshot ──────┘
  │  push=ready   (only if `initial: true`)         │
  │ ◄─────────────────────────────────────────────  │
  │  push=event   (live changes, indefinitely)      │
  │ ◄─────────────────────────────────────────────  │
  │  push=gap         (only on a journal or purged-history gap)     │
  │  push=slow_consumer (optional, on backpressure) │
  │  push=closed      (terminal)                    │
```

Ordering rules:

1. If `from_version` is set, any `gap` from journal-backfill is emitted **before** any
   backfilled events.
2. If `initial: true`, all snapshot `event` frames precede the single `ready` frame.
3. Live `event` frames follow `ready` for initial snapshots. Journal delivery
   has nondecreasing commit versions per repo; several frames may share one
   transaction version. Initial snapshots use a consistent cut per repo and
   do not replay snapshot-covered versions in live delivery (see §13).
4. `seq` is monotonic per subscription. It is only advanced on **successful** push, so
   the client never observes a hole from transient push backpressure: the same frame
   is retried, or the subscription is terminated rather than silently skipping it.
5. `closed` is emitted on bridge exit for any reason of the server (slow consumer,
   stream end, internal error), after the reason (`slow_consumer` or an error event) if
   there is one. It is missed only when the connection ends first,
   and it does not follow an `UnsubscribeOp`, whose own reply is the end.

---

## 3. SubscribeOp

Operation: `BatchOp::Subscribe`; the batch op is the numeric variant map `{68: SubscribeOp}`
(variant and field ids from [wire-dictionary.json](wire-dictionary.json)). The payload is:

```text
{
  0: [
    { 0: "users", 2: 0 }
  ],
  1: 0,
  2: false
}
```

| Field (member id)   | Type                        | Required | Default     | Description                                                                                       |
|---------------------|-----------------------------|----------|-------------|---------------------------------------------------------------------------------------------------|
| `subscribe` (`0`)   | array of `SubscriptionSource` | yes    | —           | One or more sources to watch. All MUST resolve to the same repository (§7).                       |
| `deliver` (`1`)     | `DeliverMode`               | no       | `0` (records) | How events are projected before being pushed (§5).                                              |
| `initial` (`2`)     | `bool`                      | no       | `false`     | If `true`, server emits a snapshot of current matching records, followed by a single `ready`.     |
| `from_version` (`3`) | `u64`                      | no       | absent      | Resume cursor. The server replays journal events from this version on; the version itself is included. To go on after version `v`, send `v + 1`. See §13. |
| `incarnations` (`4`) | `bool`                     | no       | `false`     | Name the table incarnation on every record and key change (§1). Written only when `true`; a server that does not know the member refuses the request. |

`initial: true` and `from_version` are not mutually exclusive: journal backfill (if any)
runs first, then the snapshot, then the `ready` frame, then live events.

---

## 4. SubscriptionSource

```text
{ 0: "orders",            2: 1 }
{ 0: ["hot", "sessions"], 2: 2 }
```

On the wire the members are `0` `table`, `2` `events` and `4` `filter`; ids `1` and `3`
are forbidden.

| Field (member id) | Type           | Required | Default | Description                                                  |
|-------------------|----------------|----------|---------|--------------------------------------------------------------|
| `table` (`0`)     | `TableRef`     | yes      | —       | Either `"name"` (repo = `"main"`) or `["repo", "name"]`.     |
| `filter` (`4`)    | `Filter`       | no       | absent  | Server-side predicate. Evaluated only on `Put`; see §10.     |
| `events` (`2`)    | `EventMask`    | no       | `0` (all) | `0` all \| `1` put \| `2` delete.                          |

Multi-source rules:

- All sources MUST share the same repository. Mixed repos → the grant is rejected with
  `multi_repo_subscriptions_not_supported` (§7).
- The filter and event mask are evaluated **per source independently**. An event is
  delivered if *any* source matches.
- Duplicate `(table, mask)` entries are allowed; effective behavior is OR.

---

## 5. DeliverMode

Indexed enum; on the wire the variant id is `0` Records, `1` Keys, `{2: SubBatchOp}`
Batch, `{3: CallOp}` Call. Exactly one of:

| Wire form           | Variant | Pushed payload (`data` field of PushEnvelope)                                  |
|---------------------|---------|--------------------------------------------------------------------------------|
| `0`                 | Records | `SubscriptionData::Records` (variant `0`, §15): `{0: table, 1: op, 2: key, 3?: value, 4: commit_version, 5: source_ordinal, 6?: incarnation}`. `value` only on Put. |
| `1`                 | Keys    | `SubscriptionData::Keys` (variant `1`, §15): `{0: table, 1: op, 2: key, 3: commit_version, 4: source_ordinal, 5?: incarnation}`. No value, both ops. |
| `{2: SubBatchOp}`   | Batch   | `SubscriptionData::ReactiveSuccess` (variant `2`, §15) carrying the reactive sub-batch `BatchResponse`. |
| `{3: CallOp}`       | Call    | `SubscriptionData::ReactiveSuccess` (variant `2`, §15) carrying the `BatchResponse` with the call result. |

Examples (the `deliver` member, id `1`, of `SubscribeOp`):

```text
1: 0
```

```text
1: { 2: <SubBatchOp> }
```

```text
1: { 3: <CallOp> }
```

Exactly **one** `DeliverMode` per `SubscribeOp` — it applies to every source.

A `batch` delivery runs as the subscriber, outside the request. Admin ops in it
require a superuser, and the audited operator actions `alter_repo` and
`cancel_journal_hold` are refused for everyone (`unsupported_operation`), since
a delivery writes no audit entry. So are `read_log`, `read_audit` and
`server_metrics`: each of them is the only operation of a request of its own.

A `batch` or `call` delivery reads the change that caused it through the event
value, `FilterValue` member `16`: `{16: {0: member}}`.

| Member | Builder field | Type | Value |
|---|---|---|---|
| `0` | `table` | string | the changed table |
| `1` | `op` | string | `"put"` \| `"delete"` |
| `2` | `key` | string | the raw record key in lowercase hex |
| `3` | `commit_version` | i64 | the commit version of the change |

It stands wherever a value does, at any depth of the delivered batch or call:
filters and `when`, written values (also as a write operand, MessagePack
extension `1`), `bind`, loop lists, call parameters, and the bodies of nested
sub-batches and loops. The delivery replaces each reference with the value of
its own change before the batch runs, so nothing carries over from one delivery
to the next. A body that reads an event value through `$param` binds it in
`bind` (`{0: {16: {0: 2}}}`). Outside the `deliver` of a subscription the value
is refused before anything runs (`validation`), a source filter included.

Clients write it with one helper: Rust `val::event(ReactiveEventField::Key)`,
TypeScript and Node `filter.event('key')`.
The `initial` snapshot is not delivered through the batch or call.

---

A delivery batch or call runs as the subscriber, under the subscribe request's
limits clamped to the operator's, including the result size. A delivery batch
that writes into a table of its own `subscribe` list is refused with
`unsupported_operation`; a read-only node refuses a delivery that writes. A loop
through a called function, a validator, a foreign-key action or a second
subscription is not detected: each write raises the next event.

## 6. Grant

The server answers a `SubscribeOp` with a normal `BatchResponse`. On the wire, the
`value` slot of the subscribe result carries the numeric grant union
`SubscriptionResultValue` (defined by [wire-dictionary.json](wire-dictionary.json)):
`{9: SubscribeGrant}` for a subscribe and `{10: UnsubscribeGrant}` for an
unsubscribe.

`SubscribeGrant` is `{0: subscription_grant: true, 1: sources_count: u64,
2?: sub: u64, 3?: error: WireFault}`; `UnsubscribeGrant` is
`{0: unsubscribe_grant: true, 1: sub_id: u64}`. The TypeScript client returns the
typed grant `{subscriptionGrant, sourcesCount, sub?, error?}` for subscribe and
`{unsubscribeGrant, subId}` for unsubscribe.

| Member | Type | Description |
|---|---|---|
| `0` (`subscription_grant`) | bool | Always `true` on success. Discriminates from regular query results. |
| `1` (`sources_count`) | u64 | Number of sources in the original `SubscribeOp`. |
| `2` (`sub`) | u64, optional | **Server-assigned routing id.** All subsequent `PushEnvelope` frames carry this `sub`. Present exactly when the stream was activated. |
| `3` (`error`) | `WireFault`, optional | Per-alias cap refusal; mutually exclusive with `sub`. A whole-request refusal is a DB error, never a grant. |

The `sub` id is unique per connection. It is the only identifier the server uses to
address push frames; the client's alias is not echoed on the wire.

`UnsubscribeOp` returns the same `BatchResponse` shape with
`{10: {0: true, 1: sub_id}}`; the id is the ORIGINAL unsigned `u64` echoed back
(`u64::MAX` stays unsigned). The union tags 9/10 are refused in `records`, and
record-only ids 0–8 are refused in a grant slot; data lookalikes (`{sub: 7}`,
`{}`) are refused, never reinterpreted.

---

## 7. Grant rejections

Grant validation is awaited during batch preflight, before any batch operation executes, manager is opened, subscription ID is reserved, or bridge is started. Every source is classified there for availability and actor `Read` access. If any source is absent, closed, or unreadable, the entire request is refused with `unknown_table` and the fixed message `table is unavailable`; this PREFLIGHT refusal is a single top-level `DbResponse::Error`, before any subscription ID reservation or registration, with no per-alias detail or partial grant. No grant or push stream is produced. This takes precedence over multi-repository refusal.

After successful preflight and batch execution, activation rechecks source availability and actor `Read` access for EVERY top-level `Subscribe` source, including sources already refused per alias because the subscription cap was reached, before any gate opens. A `Subscribe` op nested inside a `Batch` or `ForEach` is refused earlier, during pre-validation, as a whole-request `DbResponse::Error` with the typed `unsupported_operation` refusal (`nested subscriptions are not supported`); it reserves no subscription ID and starts no bridge, so activation never rechecks a source nested under `Batch`/`ForEach`. Successful release requires every reserved bridge to report readiness and the source recheck to pass. If any recheck fails, the entire request returns one top-level `DbResponse::Error` with `unknown_table` and `table is unavailable`; every subscription ID already reserved by the request is removed, and no push from any alias is delivered. Cap exhaustion alone retains the existing per-alias error and partial-grant behavior; it does not turn the request into a whole-request `unknown_table`. Batch writes may already have committed. This specifies subscribe-time activation only, not periodic ACL checks.

| Code                                       | Condition                                                                                                |
|--------------------------------------------|----------------------------------------------------------------------------------------------------------|
| `unknown_table`                            | Any source is absent, closed, or unreadable to the actor.                                                |
| `multi_repo_subscriptions_not_supported`   | All sources are available, but distinct `table.repo` values across `subscribe[]` have cardinality > 1.  |
| `subscription_filter_unsupported_operator` | The filter on any source contains a variant not in the supported list below.                             |
| `unknown_field_id`                         | A source filter or the `deliver` body uses a reserved absent field id (2^63 and above).                  |

**A field no record has yet.** A subscription is compiled once and lives on, so
it needs the field's real id. An account that may write registers the name when
it subscribes. An account that may not is refused by the client (`unknown_field`,
naming the field): write one record with the field first, or subscribe as an
account that may write. A client that lowers names itself must not send a
placeholder id in a subscription; ids from 2^63 up are never issued and the
server refuses them.

**Supported filter variants** (others → rejected):

```
Eq, Ne, Gt, Gte, Lt, Lte,
In, NotIn,
IsNull, IsNotNull, Exists, NotExists,
And, Or, Not
```

Unsupported (currently rejected): `like`, `ilike`, `regex`, `contains`, `contains_any`,
`contains_all`, `between`, `field_eq`, `fts`, `vector_similarity`, `computed`.

`And` / `Or` / `Not` are walked recursively; an unsupported variant anywhere in the
tree produces the rejection with the offending variant name in the error message.

---

## 8. PushEnvelope

Server-initiated frame at role tag `3` of the positional session envelope (no
request id). On the wire it is the numeric `SubscriptionPush` root
(`{0: kind, 1: sub, 2: seq, 3?: data, 4?: gap_at}`, defined by
[wire-dictionary.json](wire-dictionary.json)); the SDK exposes the same members
as `{push, sub, seq, data?, gap_at?}`.

```text
{0: 0, 1: 7, 2: 12, 3: <msgpack-bytes>}
```

| Member | Type | Required | Description |
|---|---|---|---|
| `0` (`kind`) | `PushKind` | yes | Bare unsigned `PushKind` id in declaration order: Event `0`, Gap `1`, SlowConsumer `2`, Ready `3`, Closed `4` (§9). |
| `1` (`sub`) | u64 | yes | Subscription id from the grant. |
| `2` (`seq`) | u64 | yes | Per-sub monotonic sequence. Advanced only on successful push. |
| `3` (`data`) | bytes (opaque) | only on `Event` | Payload bytes — encoding depends on `DeliverMode` (§5). |
| `4` (`gap_at`) | u64 | only on `Gap` | Position of the gap; its meaning depends on the cause (§9, §13): the inclusive upper bound of a purged-history gap, or the position the journal supplies for an actual journal gap. |

`data` is a MessagePack bin and is opaque at this boundary; decoding is per-`DeliverMode`.

---

## 9. PushKind semantics

| Kind            | Meaning for the consumer                                                                                              |
|-----------------|-----------------------------------------------------------------------------------------------------------------------|
| `event`         | A change has been delivered. `data` carries the payload per the negotiated `DeliverMode`.                             |
| `ready`         | The initial snapshot is complete. Emitted **only** when the grant was issued with `initial: true`. Live events follow. |
| `gap`           | Events at or before `gap_at` (or an unknown range if absent) were missed. Consumer SHOULD reconcile out-of-band. |
| `slow_consumer` | A required Event, Ready, or Gap frame could not be delivered. Either the reply byte budget had no room for it under the session's share, or the writer queue refused it `SLOW_CONSUMER_THRESHOLD` times (default `100`), with 5 ms delays (495 ms total retry sleep, plus scheduling latency). The subscription closes; no event is silently dropped while it stays open. This notification and the following `closed` are offered until the sink takes them or the connection ends. See `crates/server/shamir-server/src/engine/subscriptions/flow/push.rs` and `crates/server/shamir-server/src/engine/subscriptions/core/bridge.rs`. |
| `closed`        | Terminal. The subscription is gone server-side; no further pushes will arrive. Consumer SHOULD release local state.   |

`gap` is emitted in three situations:

1. **Journal gap**: the journal itself reports a gap — versions it cannot
   account for. `gap_at` is the position the journal supplies for the gap;
   this is not a page-size limit — the journal serves older versions page
   by page. **Live lag is NOT a gap**: when the changefeed broadcast lags a
   consumer, the server only schedules another journal read (§13); no
   `gap` frame is sent for lag alone.
2. **Purged history**: the subscriber lacks the rights to see journal events of
   versions a `PurgeHistory` has covered on the source table, or the purge marker
   cannot be read (fail-closed). With a readable marker, `gap_at` is the table's
   persisted purge-through watermark; it is **inclusive** — the event at
   `gap_at` itself was purged or is withheld — and the client MUST reconcile
   the versions at and below `gap_at` out-of-band before resuming from
   `gap_at + 1`; resuming at `gap_at` or earlier ends the same way. With an unreadable marker, `gap_at` is the **rejected event's own
   commit version**, not a cutoff: no version bound is known, and the client
   must reconcile the whole range it subscribed to out-of-band.
3. **A record without room in one frame**: `gap_at` is the commit version of the
   change. An event `result_too_large` and `closed` follow. Read what this
   version changed, then resume from `gap_at + 1`; from `gap_at` or earlier the
   stream ends the same way, except with `keys`. A row of the initial snapshot
   that is too long has no version: the event and `closed` come without a `gap`.

   A record read from the journal page but too large for one push frame is this
   third gap case. The page-read failure described in §2 is not a fourth gap case;
   it ends with `closed` alone. `changes_since` gets the same uncoded error (#2855),
   and fewer requested events do not help.

The `gap` frame is required, delivered with the same push retry/backoff
guarantees as event frames; retry exhaustion ends with `slow_consumer`.
`slow_consumer` and `closed` are offered until the sink takes them or the
connection ends. A purged-history `gap` that was accepted is followed by `closed`
at the next sequence number. A closed delivery gate ends the loop at once: only the
end of the subscription follows.

---

## 10. Filter evaluation contract

| Op type   | Filter behavior                                                                                  |
|-----------|--------------------------------------------------------------------------------------------------|
| `Put`     | Filter is evaluated against the **de-interned, string-keyed** record value.                      |
| `Delete`  | Filter is ignored. Only `EventMask` gates the event.                                              |

> Internally the changefeed ships record values as MessagePack with `u64` interned map
> keys. The server resolves these to string keys via the table's interner before
> running the filter. The delivered push payload is the numeric `SubscriptionData`
> record (§15): its `key`/`value` are literal `DVal` of the event's source repo, so
> document maps in a pushed record carry the canonical `FieldId` BIN keys, not
> string keys, and are never re-interned or walked as operands.

Failure modes (all **fail-closed** — the event is dropped, not delivered):

- Decode failure of the changefeed value bytes (corrupt MessagePack, interner miss).
- A filter variant outside the supported list of §7 reaches the evaluator (should be
  impossible — grant validation rejects these — but the evaluator MUST return `false`
  defensively).

Filter semantics for the supported variants follow the standard `Filter` definitions
in `shamir-query-types`; numeric vs. string ordering uses `partial_cmp` on `f64` for
numbers and lexicographic on strings, with mismatched types yielding `None` (i.e. the
comparison fails).

---

## 11. Early-buffer rule

**Pushes MAY arrive before the `BatchResponse` carrying the grant.** The server
activates the bridge before the response is written to the wire, so under heavy
push activity the first `event` frames can race ahead of the `sub` assignment.

Clients MUST buffer push frames whose `sub` id is not yet registered locally, up to
**256 frames per unknown sub**. When the buffer is full, the **newest** frame is
dropped (the older buffered frames are retained — they represent the earliest state).
The end of the subscription is the exception: a `closed` MUST be kept beyond this limit,
or the stream never ends. The reference clients keep one per `sub`, and up to 1,024 of
subscriptions without other buffered frames; past that the Rust and Node clients close
the connection and the TypeScript client forgets the oldest.

| Reference client    | Cap   | Drop policy                    | Diagnostic on drop                                   |
|---------------------|-------|--------------------------------|------------------------------------------------------|
| `shamir-client` (Rust) | 256 | drop NEW                       | `tracing::debug!`                                    |
| `shamir-client-ts`  | 256   | drop NEW                       | `console.warn`                                       |

Once the client receives the grant and registers the `sub`, buffered frames MUST be
flushed in FIFO order before any subsequently-arriving frame is dispatched.

If the buffer is never claimed (the grant never arrives — e.g. the response was
errored out) the entries SHOULD be evicted on connection close.

---

## 12. UnsubscribeOp

Operation: `BatchOp::Unsubscribe`; the batch op is the numeric variant map `{69: UnsubscribeOp}`
(variant and field ids from [wire-dictionary.json](wire-dictionary.json)).

```text
{ 0: 7 }
```

| Field (member id)  | Type | Required | Description                          |
|--------------------|------|----------|--------------------------------------|
| `unsubscribe` (`0`) | u64 | yes      | The `sub` id assigned by the grant.  |

Semantics:

- **Idempotent.** Unsubscribing an unknown or already-removed `sub` returns the same
  `{10: {0: true, 1: sub_id}}` grant envelope; it is never an error.
- **Trailing frames.** Any frames already in-flight (or already in the early buffer)
  MAY still arrive at the client after `UnsubscribeOp` is sent. Clients MUST tolerate
  this.
- **Closed marks.** Once the application closes a subscription, the Rust,
  Node and TypeScript clients discard its late frames. A frame for a `sub`
  that is not registered yet is held: at most 256 per `sub`, 1,024 frames and
  32 MiB of data per connection; further ones are dropped, except `closed`
  (§11). The ids of the
  latest 1,024 closed subscriptions are remembered, until the connection ends
  or the id is registered again (the server gives each subscription of a
  connection a new id).
- **Terminal marker.** The reply to `UnsubscribeOp` is the end of the subscription; no
  `closed` follows it, so do not wait for one. The `closed` push ends a subscription
  that the server ends. Frames arriving *after* `closed` for the same `sub` are
  protocol violations.

---

## 13. `from_version`

`from_version` is a resume cursor expressed as a repository commit version.

- The server replays journal events with `commit_version >= from_version`
  (inclusive), in ascending pages of up to `JOURNAL_BACKFILL_LIMIT` events;
  this limit is a page size, not a total replay cap.
- Broadcasts are wake-up hints only. Resume and live delivery use the same
  completion-watermark-bounded journal drain, advancing the processed-through
  cursor only after all selected changes are accepted. Lag alone is not a Gap.
- A journal-reported `gap_at` emits `gap` then terminates the subscription;
  read errors also terminate. No ordinary suffix follows a known gap.
- Live-only activation excludes history through the completion cut sampled
  when receivers are attached. With `initial: true`, all targets of each repo
  read in one read-only Snapshot transaction at its completion cut S. Snapshot
  frames retain version zero and precede `ready`; live journal delivery starts
  strictly after S, without handoff duplicates. Snapshot/transaction failures
  terminate with `closed` and no `ready`.
- Journal-writer latency is added to delivery. There is no delivery
  acknowledgement or exactly-once guarantee across disconnects/client loss;
  a crash can still lose the journal tail (S5c).

> The combination `from_version + initial: true` is permitted but unusual: the client
> receives backfill events, then the present-state snapshot, then `ready`, then live.
> Most clients want one or the other.

---

## 14. References

Rust types (wire DTOs):

- `crates/query/shamir-query-types/src/ops/subscribe/subscribe_op.rs` — `SubscribeOp`
- `crates/query/shamir-query-types/src/ops/subscribe/source.rs` — `SubscriptionSource`
- `crates/query/shamir-query-types/src/ops/subscribe/deliver_mode.rs` — `DeliverMode`
- `crates/query/shamir-query-types/src/ops/subscribe/event_mask.rs` — `EventMask`
- `crates/query/shamir-query-types/src/ops/subscribe/unsubscribe_op.rs` — `UnsubscribeOp`
- `crates/query/shamir-query-types/src/ops/table_ref.rs` — `TableRef`
- `crates/net/shamir-connect/src/common/messages/push_envelope.rs` — `PushEnvelope`, `PushKind`

Server implementation:

- `crates/engine/shamir-engine/src/query/batch/runner/query_runner` — grant validation,
  `find_unsupported_subscription_filter`.
- `crates/server/shamir-server/src/engine/db_handler/handlers/subscribe_handler.rs` — `activate_subscriptions`,
  `sub` assignment.
- `crates/server/shamir-server/src/engine/subscriptions/core/bridge.rs` — `bridge_task`, filter
  evaluation, watermarking, slow-consumer detection.

Tunables:

- `crates/foundation/shamir-tunables/src/lib.rs` — `SLOW_CONSUMER_THRESHOLD` (default `100`),
  `JOURNAL_BACKFILL_LIMIT` (default `10_000`).

Reference client builders (produce the shapes above — see "Query construction —
builder only" in `CLAUDE.md`):

- Rust: `crates/query/shamir-query-builder` (Batch / subscribe builder).
- TypeScript: `crates/client/shamir-client-ts/src/core/client/subscription-router.ts` (push routing
  + early buffer) and the typed query builder in the same crate.
- Rust client early buffer: `crates/client/shamir-client/src/client/subscription`
  (`EARLY_BUFFER_CAP`).

---

## 15. Numeric subscription wire forms

The dictionary (`wire-dictionary.json`) registers three INDEPENDENT roots for the
numeric subscription path (report 451 §2). They are the wire contract: typed
readers and canonical writers emitted on the numeric-only database wire. The wire
does not convert SDK-facing named concepts into wire field names; ids are mapped
through the dictionary.

- **`SubscriptionResultValue`** — the slot-qualified grant union at
  `results[alias].value`: a one-entry unsigned map `{9: SubscribeGrant}` /
  `{10: UnsubscribeGrant}`. The tags deliberately skip the record-only ids
  0–8 (reserved by the typed reply boundary) and are NOT the declaration
  order of the union; 9/10 are refused in `records`, and 0–8 are refused in
  a grant slot. `SubscribeGrant` = `{0: subscription_grant:true,
  1: sources_count:u64, 2?: sub:u64, 3?: error:WireFault}` — a granted stream
  always carries `sub`, a per-alias cap refusal carries `error` and no id,
  and the two are mutually exclusive. `UnsubscribeGrant` =
  `{0: unsubscribe_grant:true, 1: sub_id:u64}` with the ORIGINAL unsigned
  id echoed (u64::MAX stays unsigned — never the legacy `as i64`
  cast). The union is reachable only at the executed subscribe/unsubscribe
  alias slot via the request-directed slot reader; `QueryResult.value` stays
  `Option<QueryResultValue>`, so a `Vec` of bytes or a generic value is never
  a graph edge into the grant interior, and data lookalikes (`{sub:7}`, `{}`)
  are refused, never reinterpreted.

- **`SubscriptionData`** — the explicit inner union inside an Event push's
  `data` bin: `{0: Records, 1: Keys, 2: ReactiveSuccess, 3:
  ReactiveError}` (tags ARE declaration order). `Records` =
  `{0: table:str, 1: op(0=put/1=delete), 2: key, 3?: value, 4:
  commit_version:u64, 5: source_ordinal:u64, 6?: incarnation}`; `Keys` =
  `{0, 1, 2, 3: commit_version:u64, 4: source_ordinal:u64, 5?: incarnation}`
  with NO value member. `incarnation` is an array of 16 unsigned bytes,
  present only when `SubscribeOp.incarnations` was set and the change names
  one (journal entries written by an earlier build do not). The op
  discriminants are the numeric `ChangeOpKind` values (0 = put, 1 = delete);
  the SDK representation uses `put`/`delete`. Absent vs PRESENT nil user value
  is preserved by member presence (a present nil is never dropped; `Delete`
  never carries a value). `key`/`value` are literal `DVal` of the event's
  source repo: recursive maps use canonical `FieldId` BIN keys, scalar values
  stay literal data, and there is no interning or operand walk; `Executable`
  and `ReflectiveKey` nodes are refused. Snapshot rows reuse variants 0/1 with
  `commit_version` 0. `ReactiveSuccess` is the bare numeric `BatchResponse`
  (no DB root); `ReactiveError` is `{0: error: WireFault}`. The empty bin is
  not a complete payload; trailing bytes are refused.

- **`SubscriptionPush`** — the outer push struct root, distinct from the
  ordinary response envelope: `{0: kind, 1: sub:u64, 2: seq:u64, 3?:
  data:bin, 4?: gap_at:u64}`. `kind` is the bare unsigned `PushKind` id in
  declaration order (Event 0, Gap 1, SlowConsumer 2, Ready 3, Closed 4 —
  declaration order, not chronology). Event requires exactly one data bin
  and no gap field; Gap carries no data and an optional position (absent =
  unknown); the other kinds carry neither. Optional members mean ABSENT,
  never present nil; the data bin's contents are opaque at this boundary
  and decoded separately as `SubscriptionData`. Strict unsigned keys (wider
  uint markers accepted), duplicates and unknown ids refused, whole frame
  consumed. No `rid` alias and no numeric SCRAM/binding/heartbeat frames.

Shared byte vectors for all three roots live in the wire-dictionary
`numeric_vectors.json` (`subresultvalue-*`, `subscribe-grant-*`,
`unsubscribe-grant-*`, `subdata-*`, `subpush-*` families) and are asserted
by both the Rust dispatch (`vector_tests.rs` +
`subscription_vectors.rs`) and the TypeScript harness (`vectors.test.ts`
through the `adapters/impl/c4k/subscription/` readers).
