# Background work registry

When the server reports an orderly stop, no job it started is still running, or
the report names the jobs that are.

## Jobs

"Before" is what shutdown did before the registry existed.

| Job | Owner | Ends when | Before | Now |
|---|---|---|---|---|
| Gated SCRAM derivation (`CreateScramUser`, `UserAdminPort::create_user`) | blocking pool; dropping the request detaches it | the KDF job returns | not waited for | `password derivation` |
| Bootstrap credential rotation derivation | blocking pool, started by a login | the KDF job returns | not waited for | `password derivation`, admitted after close (it retires a consumed token) |
| Manual online backup | `online-backup` thread, handle dropped | the thread body returns | cancelled by the root token, not waited for | `online backup` |
| Scheduled online backup | same thread | same | joined through `ScheduledRunSignals` | unchanged join; also counted as `online backup` |
| Directory writes: `set_superuser`, `set_replicator`, password change (`handlers/admin.rs`), key enrolment and revocation (`handlers/guards/auth_keys.rs`), `DirectoryPorts::write`, the key-login usage stamp | blocking pool | the write and its fsync return | not waited for | `user directory write` |
| Record-lock release from `commit_cleanup.rs` (awaited, or detached by a dropped commit) | tokio task | the release returns | not waited for | `record lock release` |
| Record-lock release from the registry `Drop` and operator cancel (`cancel.rs`) | `ReleaseTails`; inline or detached once tail admission is closed | the release returns | tails drained; the two post-close detached arms not waited for | tails unchanged; every release is also counted as `record lock release` |
| Cursor terminal cleanup (`cursor_handlers/fetch.rs`) | tokio task, detached by a dropped request | the cursor is removed | not waited for | `cursor cleanup` |
| Mutation workers (`MutationTasks`): every batch that writes | tracker | task returns | joined only with a logical-export root; otherwise the write ran on its connection task | joined |
| Refusal and operator-cancel audit appends | audit queue | append returns | drained by `teardown_audit` | unchanged |
| Online logical export | export worker | worker idle | drained | unchanged |
| Connections, listeners, HTTP login workers and audit consumer | their trackers | tasks return | joined or typed unsettled | unchanged |
| Replication followers and reconcile tick | supervisor | tasks return | `stop_all` and join | unchanged |
| Scheduler ticks, meta snapshot writes, audit flusher, reapers, observability | their handles | tasks return | joined | unchanged |

Not counted, on purpose:

* Subscription bridges: aborted when the connection's subscription registry
  drops; they only read and push.
* Engine-internal blocking jobs (storage I/O, vector search, WASM compile and
  builtins): the request awaits them. A storage job left by an aborted request
  holds its store handle, which the store-release probe observes; the others
  write nothing.
* The lockout occupancy ticker and the follower startup-lease cleanup: in-memory
  only, and the store-release probe observes the handles they hold.

### REST listener

`shamir_transport_http::serve` aborts connection tasks after its drain deadline
and then joins them. If `serve` itself outlives the listener bound, it is aborted
and the listener is already reported unsettled. REST refuses transactions,
cursors, subscriptions, replication and credential administration, so none of
the directory writes or derivations above is reachable through it. Writes run on
mutation workers. No blocking work survives the abort unseen, so the transport is
unchanged.

## Mechanism

`shamir_server_security::background::BackgroundJobs`, one per server, owned by
the user directory (the object every producer already holds or is built from).

* One atomic word holds the admission latch and the live count, plus one counter
  per kind and a `Notify`. No lock anywhere.
* A `JobGuard` moves into the job (`cover_blocking` / `cover`) and is released
  only after the job and everything it captured are gone, also on panic.
* `try_start` refuses new jobs after `close`. `start_cleanup` is for work that
  finishes something already accepted; refusing it would drop that work.
* `settle(deadline)` returns `Ok` or the kinds and counts still running. No job
  description carries a user name or a secret.

## Shutdown

1. The root token cancels (a running backup sees it), then the registry closes.
2. After the release sources stopped and before the repository flush, shutdown
   waits for the registry inside the shared early cutoff, at most 15 s.
3. `ShutdownOwner::drain` waits again after the deadline, with the same bound as
   the scheduled backup (120 s), because a lock release can still start there.
4. An expiry records `ShutdownWaitStage::BackgroundJobsDrain` and the kinds: the
   report is unclean, the data-directory lock is kept. The repository flush is
   not skipped: these jobs write to no repository, and skipping it would lose
   buffered commits.

A failed launch closes the registry and waits for it before it may release the
lock.

## Refusals seen by a client

Once shutdown began: `server_busy` for user creation and the directory writes,
a refused `StartBackup`, and no usage stamp for a key login. No wire change.

## Writes

The task of a request is aborted as soon as shutdown is signalled, and when its
connection ends. A batch that writes, stateless or inside an interactive
transaction, therefore runs on a mutation worker, with or without a
logical-export root: a drop of the request asks the batch to cancel, it stops at
its next safe point, and shutdown joins the worker before the repository flush.
Cut there, a change of several catalogue rows would stay half done, which the WAL
does not repair.

`TxCommit` stays on the request task: a dropped commit goes on in the engine's
commit driver, and the repository shutdown waits for it.
