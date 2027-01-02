# Changelog

All notable changes to ShamirDB will be documented here.

The project is currently in alpha and has not published a stable release. Until the first tagged release, the `master` branch is the primary development line and compatibility is not guaranteed.

## Versioning scheme

During the alpha phase this project uses `MAJOR.MINOR.PATCH-alpha.N` (for example `0.1.0-alpha.1`). The `alpha.N` suffix is a SemVer pre-release identifier — incrementing `N` does **not** imply any compatibility guarantee between two alpha releases.

> **Workspace-version scope (F-52):** The Cargo release check covers the `shamir-client-node` Rust crate, but not the private `@shamir/client-node` npm manifest at `crates/client/shamir-client-node/package.json`. The npm package remains version `0.1.0` and is distributed as a release tarball, not published to npm.

> ⚠️ **Alpha-to-alpha compatibility: NOT guaranteed.** The on-disk storage format, the wire protocol, and the public API (Rust, TypeScript, and WASM) MAY change incompatibly between any two `0.1.0-alpha.N` releases. There is **no supported in-place upgrade path** between alpha versions yet — upgrading between alphas may require an **export/import cycle** (dump data with the old version, re-import with the new one). Treat each alpha as throwaway and keep independently verifiable backups. This is the single most important operational fact for an early adopter.

This file follows [Keep a Changelog](https://keepachangelog.com) conventions loosely and will adhere to [Semantic Versioning 2.0.0](https://semver.org) pre-release semantics once stable releases begin.

## [Unreleased]

The first release: one self-hosted node, on Linux (x86_64), macOS (Apple Silicon) and
Windows (x64).

### What is in it
- **Server.** One program with TCP, QUIC, WebSocket and WebTransport listeners, a local
  socket or named pipe, and a small HTTPS REST interface. TLS 1.3 with
  SCRAM-Argon2id or a key login, session resumption, rate limits and lockout. A shell
  client is built in.
- **Documents and transactions.** MVCC storage on Fjall with a write-ahead log and
  recovery after a crash; snapshot, serializable and pessimistic transactions in one
  request or interactive.
- **Queries as objects.** Filters, projections, aggregates, order, pages and cursors;
  several steps, conditions and loops in one batch; built in TypeScript or Rust.
- **Indexes.** Unique, sorted and covering, functional, full-text (BM25, stemming) and
  vector (HNSW, optionally quantized).
- **Live queries** and a change feed.
- **Your code beside the data.** WebAssembly functions, procedures and validators from
  uploaded modules or written in the built-in `shamir` language, with limits.
- **Access.** Owner, group and mode on databases, tables and functions.
- **Operation.** Online and offline backup with a checksum manifest, restore, logical
  export and import, `doctor`, metrics and alert rules.
- **Clients.** TypeScript (Node and browsers), Rust, and a native Node binding for
  Windows x64. For a program without a connection, `toNamedRequest` and
  `fromNamedReply` of the TypeScript and Node packages write requests and read replies
  as plain JSON with names, the form of the experimental mcp-jack listener.

### Know before you use it
- One write node: no failover and no sharding. Replication is experimental.
- No SQL and no encryption at rest.
- By default an acknowledged write survives a crash of the process but not a power loss;
  ask for `synced` to survive that.
- No point-in-time recovery, and a restore needs a stopped server.
- There is no upgrade in place from a build made before this release: move the data with
  logical export and import.
- The archives are attached to the release only; nothing is published to crates.io or npm.

What changed for those who built from source before is in
[CHANGELOG.md](https://github.com/shamir-db/shamir-db/blob/master/CHANGELOG.md), under
"Development log before the first release".

## Development log before the first release

- **Reply account names.** Key-administration replies append optional `user` with the stored account name; legacy replies remain accepted.

### Removed
- Session resumption tickets, the dead mechanism that let a client resume a session with a ticket instead of its holder key. The server no longer issues or accepts them. Removed from `shamir-connect`: `server::resume`: `AdvanceOutcome` (`Accepted`, `Replayed`, `StorageFailed`), `ConsumedCounterStore` (`try_advance`, `gc`), `InMemoryConsumedCounters` (`new`, `len`, `is_empty`, `peek`), `ResumeConfig` (fields `allow_browser_ticket_upgrade`, `disable_plain_ticket_upgrade`; `new`, `ticket_key`, `ticket_key_previous`, `ciphers`), `ResumeRequest` (fields `ticket_wire_bytes`, `client_nonce`, `binding_mode_now`, `channel_binding_now`), `ResumeOk` (fields `session_id`, `username`, `evicted`, `expires_at_ns`, `resumption_ticket`, `resumption_expires_at_ns`), `ResumeUserState` (fields `username`, `roles`, `superuser`, `replicator`, `tickets_invalid_before_ns`), `UserStateLookup` (`lookup`), `process_resume`, `issue_initial_ticket`, `InMemoryUserStateMap`, `new_user_state_map`; `server::ticket` and re-exports on `shamir_connect::server`: `TICKET_VERSION`, `TicketPlain` (fields `version`, `user_id`, `username_nfc`, `transport_kind_at_auth`, `binding_mode_at_auth`, `channel_binding_at_auth`, `ticket_family_id`, `original_auth_at_ns`, `expires_at_ns`, `family_counter`, `identity_key_version`), `TicketWire` (fields `version`, `nonce`, `ciphertext`, `tag`; `from_bytes`, `to_bytes`), `encrypt_ticket`, `encrypt_ticket_with_cipher`, `decrypt_ticket`, `decrypt_ticket_with_ciphers`, `validate_ticket_enums`, `check_anti_downgrade`, `ticket_limits` (`RESUMPTION_TTL_NS`, `RESUMPTION_MAX_CHAIN_AGE_NS`, `TICKET_KEY_ROTATION_NS`); `server::rotation::ServerIdentityState::is_ticket_version_acceptable`; and `server::durable_counters`: `FjallConsumedCounters` (`open`, `peek`, and `ConsumedCounterStore` impl); and from `shamir-server`: `server_meta::ServerMetaStore`: `ticket_keys`, `rotate_ticket_key`. On the wire, `auth_ok.resumption_ticket` stays always empty and `tickets_invalid_before_ns` stays as the session revocation boundary (#2920).

### Grouped-read output labels
- TypeScript and Node now reject duplicate grouping labels, as Rust already did. Select the keys with distinct aliases instead. (#2865)
- mcp-jack: a read beside a write in one request no longer registers the field names it only reads, and
  needs no right to write for them; a name nobody has written matches nothing there, as in a request that
  only reads and as in the TypeScript client (#2865).

### mcp-jack: guide, specification and live tests
- The guide [mcp-jack.md](docs/guide-docs/guide/mcp-jack.md) takes an operator from switching the
  experimental listener on to the first request of an agent with the least rights, and tells what
  to look at when it fails. The protocol is in
  [TRANSPORT_JACK.md](docs/guide-docs/client-server-protocol-spec/TRANSPORT_JACK.md).
- The server program is tested over real sockets with the Rust client of mcp-jack, on Linux and
  Windows.
- Limits of the listener: the body of a request that is refused anyway takes part of a small budget of
  its own; a key opens at most 2 sessions a second, a subnet 50. An unknown and a revoked key take
  the same work and get the same answer. The metrics of the logins exist before the first
  request, and the alert does not count outcomes that are no attack (#2802).
- After a write whose outcome is unknown the wait before reading again is 150 seconds with the
  default limits, not 120: the clocks may differ by 30 (#2802).
- The log line `mcp-jack listener bound` names the key that callers pin, as `answer_key` with
  `answer_key_id`. No stop of the server is needed any more to learn it; `jack-public-key` stays.
- One address may have as many connections at once as a key requests (`max_requests_per_key`), at
  least 16. Before, a higher setting had no effect for callers on one host.
- Shell: `key enroll --key-file` works together with `--secret-prompt`, which asks for the login
  password only. Before, it was refused with `secret_source_conflict`.
- Server log: a text of a request that a line about a refusal repeats is one quoted text, and no
  value of any line can hold a line break or another control character: they are escaped. Before,
  the name of a database that is not there could write a whole line that looked like one of the
  server.
- QUIC: a server that stops while a handshake ends closes the connection with code 1, no longer
  with the code 0 of an ordinary end.

### Log, audit log and metrics by request
- A superuser reads the server log, the audit log and the metrics with ordinary requests:
  `read_log`, `read_audit` and `server_metrics`, in the Rust client under the same names
  and in the shell as `log` (with `--follow`), `audit` and `metrics`. No access to the disk
  or to the HTTP port of the node is needed. Anybody else is refused before anything is read.
- The log comes from the last 1024 lines in memory or from `logging.file`. A client that
  follows it learns how many lines it has missed and whether the server was restarted.
- Every read of the audit log is itself recorded in it (`read_audit`: who, which filter, how
  many records). That record is on the disk before the others are given out; without it the
  read is refused.
- `log --follow` shows what it has collected also when a request fails or Ctrl+C is pressed;
  `ended` says why it stopped.
- A refused `GetRecord`, cursor or page keeps at most 255 bytes of each name of the request
  in its audit event; a longer name is cut and says so. Before, an ordinary user could write
  lines of 20 MB into the audit log. The reader passes such lines of older servers in one page
  and shows them without their details.
- The line of the server log about a refused or slow request keeps at most 2 KiB of each text
  of the request; a longer one is cut and says so. Before, one request could write megabytes.
- The metrics are collected also with `observability.addr: ""`. Before, a server without the
  HTTP endpoint had none.
- `toNamedRequest` and `fromNamedReply` take the three operations and their replies, too. The
  details of an audit record are plain JSON there.

### Breaking
- In the TypeScript client, a read of a missing dictionary name treats it as absent and never registers it, even when the same batch also writes.
- In the TypeScript client, server `closed` and `slow_consumer` subscription endings now reject with `SubscriptionEndedError` after queued events drain, while local iterator stops remain quiet.
- TypeScript live subscriptions reject with `SubscriptionOverflowError` after a bounded queue overflows.
- The `@shamir/client` builder transmits `returnAll(true)` explicitly, while an unset option is still encoded as `false` on the numeric wire.
- In the TypeScript client, an unanswered quiet keepalive ping closes the channel after 30 seconds and rejects pending calls; sent writes have an unknown outcome.
- In the TypeScript client, normal batch deadlines use the effective `max_execution_time_secs` plus five seconds, with the server clamping that limit to 1–3,600 seconds; caller timeouts override the default, and long operations remain unchanged.
- In the TypeScript client, `gt`, `gte`, `lt`, `lte`, `between`, and ordered `value_compare` and `computed` filters reject a `bigint` above `i64::MAX` because decimal-string literals cannot be ordered against `Int` values.

- A cursor over a query with `limit`, `offset`, `page` or `after` is refused with
  `validation`. The server dropped them in silence and gave all rows. The clients refuse
  such a query before anything is sent, and `data query --page-size` of the shell refuses
  a document with `limit` or `offset` (#2839). Rust: `cursor::try_create_cursor` and
  `check_cursor_query` are new, and `QueryBuildError` has a new variant `PageOnCursor`.
- `create_publication` and `create_replication_profile` no longer replace one of the same
  name. The same content again is a success; other content is refused with `exists`. To
  change a publication, drop it and create it again (#2842).
- The names `superuser` and `replicator` are refused in every list of roles, in
  `grant_role` and in `revoke_role`. Granting `replicator` and revoking either of them was
  answered with a success and changed no right. Use `set_superuser` and `set_replicator`
  (#2840).
- `create_user` in a batch stores the name as `create_scram_user` and the login do: in
  lower case and in its common Unicode form. Its reply has the stored name. Before,
  `Alice` was stored as it was sent, and nobody could log in to it. A taken name is
  refused with `user_exists` (before: `invalid_request`), a name no login can have with
  `invalid_username`. The name of `--bootstrap-user` is stored in the same form. Rust:
  `CreateUserInput` of `shamir-connect` has no `roles` any more; they were dropped (#2854).
- Rust query builder: `Batch` has a type parameter, `Batch<K: BatchKind = Numeric>`; code
  that names `Batch` alone compiles as before. `BuildError` gained `ForeignNames`, so an
  exhaustive `match` must follow. The numeric codec refuses the field ids from 2^63 + 2^40
  up to 2^63 + 2^41, which no dictionary issues and no client uses (#2811).
- TypeScript and Node clients: `undefined` in the key of an `upsert`, and as a record of an
  `insert`, is refused before anything is sent. It was sent as `null`, and such a key finds
  the record another program has stored with `null` there. A field of a record left
  `undefined` is still stored as `null` (#2807).
- TypeScript and Node clients: `default(null)` of a schema rule stores `null`. The client
  dropped it, so the rule had no default and an insert without a required field failed. A
  rule object that has no default leaves the member out instead of `default: null`; the
  rules `getTableSchema` gives do so (#2811).
- Refusal outcomes and retries depend on the request path, not one blanket
  cross-client rule. For a batch containing a `call`, an unmarked
  `dictionary_mismatch` is outcome-unknown and is not retried. A marked outer
  repository-scope fence proves the batch did not start and permits one retry
  even with a `call`; the marker is not required for every safe retry of batches
  without a `call`, which follow each client's normal refusal rules. Rust
  `execute_named` still does not retry batches carrying typed schema field ids.
  Raw `tx_commit` and named-form commit requests treat `tx_not_found`,
  `tx_wrong_db` and `access_denied` as outcome-unknown, as they do a commit
  `timeout`. Managed single-transaction commits (`Transaction::commit` in Rust
  and `db.tx()` in TypeScript/Node) classify those three refusals from that
  commit attempt as nothing applied, but do not make a commit timeout known.
  `wal_requires_reopen`; `unknown_table` and `server_busy` beside a write and
  `subscribe`; and administrative operations refused after their first step
  remain outcome-unknown. A refused read-only request is known not to have
  written. For an aborted transactional batch containing administrative
  operations, Rust `execute_transactional` converts
  `ClientError::TransactionOutcome` to `ClientError::Db` with an unknown
  outcome; TypeScript and Node keep the aborted reply, while named form reports
  unknown outcome when administrative effects may survive. The shell prints
  unknown outcomes as `outcome_unknown` and exits 7 (#2838).
- A request with a one-time proof or challenge (`ChangePasswordVerify`, `AddAuthKey`) is
  never retryable as it is. Rust gives a passing refusal of it as
  `ClientError::ProofSpent`, whose source is the server's refusal; TypeScript also takes
  `retry_with_backoff` and `refresh_or_backoff` away (#2838).
- TypeScript client: a request is copied when it is sent. Changing the caller's object
  afterwards changes neither what is retried nor how a refusal is judged (#2838).
- Rust client: the ordinary `execute` and `tx_execute` refuse, before sending, schema rules
  that were read under another dictionary, as `execute_named` does (#2852).
- Rust client: the client refusal before sending is now `ClientError::NotSent`,
  not `ClientError::Protocol`, whose `is_outcome_unknown()` is true (#2838).
- TypeScript and Node clients: schema reads preserve the shape accepted by
  `setTableSchema`, keeping field names and expressions intact. A literal document
  schema default has no named-form representation and is explicitly refused there.
  A whole-number float in a schema rule is returned as `float(n)`, including `min`
  and `max`, and from `fromNamedReply`; it coerces and prints like its numeric value,
  but is a wrapper, not strictly equal (`===`) to a primitive number. Defaults with
  no named representation contain `{ $unnamed: … }` (#2852).
- `ctx.http_fetch` uses a built-in HTTP/1.1 client; the system `curl` is no longer
  needed. A function sees response header names in lower case, and the headers of an
  interim response (103) no longer mix into those of the final one. A request body gets no
  implicit `Content-Type: application/x-www-form-urlencoded`; connection-level headers
  of the function (`Content-Length`, `Transfer-Encoding`, `Connection` and the like) are
  set by the client. The default `User-Agent` is `shamir-db`, trailers after a chunked
  body are dropped, and the texts of transport errors changed. A `Host` header that
  differs from the url is refused, as are more than 1024 request headers. On Windows
  revoked certificates are no longer detected, and a public root certificate that is
  not installed yet is not downloaded. `CurlNetGateway` is now `HttpNetGateway`.
- Administrative shell: an ambiguous refused write is reported as `outcome_unknown` (exit 7), with its allowlisted stable `server_code` shown beside it. A lost reply is described separately from a refusal that replied but may have partial effects; unknown server strings remain redacted (#2838).
- Configuration validation now rejects unsupported listener pairs such as `ws` + `plain` and `tcp` + `tls_no_export` instead of starting without those listeners.
- `TableManager::insert_many`, `insert_many_with_receipt` and the helpers behind
  them exist only under `cfg(test)` or the `test-util` feature: an index error or a
  cancelled writer could leave their rows visible without index entries, and no
  shipped code called them.
- Public growth surface fenced with `#[non_exhaustive]` ahead of 0.1.0:
  `shamir-query-types` (`BatchRequest`, `BatchResponse`, `QueryResult`,
  `DbRequest`, `DbResponse`, `BatchOp`, `TypedReplyDto`), `shamir-types`
  (`InternerError`, `InternerQuotaKind`, `InternerQuota`, `ProcessBudgetUsage`) and
  `shamir-sdk` (`ErrorKind`, `Value`, `ValidationError`, `Validation`).
  Struct literals on the non-exhaustive structs no longer compile outside
  their defining crate — use `Default` plus the new builders
  (`BatchRequest::default()…`, `BatchResponse::default()…`,
  `QueryResult::default()…`), `InternerQuota::new` or
  `ProcessBudgetUsage::new`. Exhaustive `match`es on the non-exhaustive
  enums no longer compile outside their defining crates. Downstream matches
  must handle unknown variants explicitly. `QueryResult::with_value`,
  `with_explain` and `with_stats` retain their original signatures; the
  fluent setters are `set_value`, `set_explain` and `set_stats`.
  Foundation `shamir_types::Value` (including `InnerValue` and `QueryValue`)
  stays exhaustive so new variants require explicit handling in infallible
  paths such as hashing, ordering and byte accounting.
  `RestUnsupportedOperation` gained an `Unknown` variant so REST dispatch
  can refuse unknown `DbRequest` kinds. `ResourceMeta` is deliberately left
  exhaustively constructible (≈190 in-tree literals). In `shamir-sdk` build the
  validation types with `ValidationError::new`, `Validation::accept`, `reject` and
  `record_error`; a pattern on `ValidationError` needs `..`.
- `WireFaultCode` lost `MigrationFrozen`, `MigrationRestartRequired`,
  `MigrationStateChanged` and `MigrationResidualLag` and gained
  `TableRenameInProgress`; an exhaustive `match` must follow.
- Query builder: `start_migration`, `commit_migration`, `rollback_migration` and
  `migration_status` and their `BatchOp` variants are removed together with the
  table move operation.
- `.source` of the create-function, check-function and create-validator builders
  takes the language first: `.source("shamir", source)`.
- Rust client: `MigrationError::UnknownOutcome` has a new field `server_code`, and
  `DescribeFunctionReceipt` a new field `lang_version`.

### Fixed
- An insert whose record had very many fields kept a server thread busy for a long time
  before any right was checked: each field was compared with every field before it.
  A record with more than 32 fields now looks up its repeated field ids in a hash set,
  so the check grows with the number of fields (#2889).
- Index operations: after a crash every `DROP INDEX` and `RENAME INDEX` gets a final status when the
  repository is opened, `succeeded_via_crash_recovery` or `failed`, as the indexes show; some stayed
  `in_progress` for ever. A `RENAME INDEX` that was refused with `server_busy` after it had begun leaves
  nothing behind and can be sent again; before, the next open carried it out (#2846).
- Replication: the status of a replica names a version of the leader only when its rows can be read.
  It was a moment ahead, so a program that waited for a version could then read old rows (#2878).
- `create_scram_user` and `create_user` store a user together with its roles, in one write.
  With the role `replicator`, or after a failed second write, a user without roles stayed
  behind an answer that said the request had failed (#2840).
- A user operation whose write fails in the storage is answered with `internal`, because
  the user may be stored all the same. Before, it was `invalid_request`, which says that
  nothing was changed (#2840).
- Random-token bootstrap commits the token's path and digest record before account insertion. If an account flush is uncertain, the file and record are kept because the account may already exist with that token as its password. A later boot can replace an orphan record only when its tracked file is absent, or is the default one and still matches the recorded digest; changed or unrelated token material is refused and left untouched.
- User administration resolves accounts by exact stored spelling first, then by the normalized login form; replies use the stored spelling. `DROP USER` is the exception: it requires the exact stored spelling. Another spelling returns `not_found`, or `existed: false` with `if_exists`. In the interactive shell without `--yes`, `user drop` first resolves and displays the actual stored name and requires that exact name as confirmation; scripted `user drop ... --yes` sends only the supplied spelling and does not resolve an alias locally. Use the spelling from `user list` or the startup warning for a legacy account.
- A legacy `Admin` stored with uppercase letters cannot log in and cannot be renamed. `recover-superuser` refuses non-login-form accounts and does not promote ordinary ones. It refuses a changed or mismatching tracked token file; if its file record is missing or the tracked file is already absent, no old file is deleted. An orphan token record whose account no longer exists can be retired during recovery, and a present file is removed only when its digest matches. A free bootstrap name can create a separate superuser only when none exists; it does not repair an old account. Keep a verified offline backup and do not reinitialize data. Before promoting a bootstrap account that may still use its one-time token as password, set a known password in the token-authenticated session or drop and recreate it.

- A subscription start failure or deferral is persisted in `status_message` with its reason; a stale binding generation cannot replace or clear the current subscription's note. A successful start clears the current note.
- Cursor page metadata now reports the requested `page_size`, accurate `has_next`, and the total number of rows in the entire query on every page when `count_total` is set (#2854).
- Embedded API: a request of an interactive transaction uses the repository it was checked
  against, also when a rename gives the name to another one in between; before, it could leave
  a record lock in the other repository for ever. A COMMIT whose future is dropped before its
  first poll releases the locks of the transaction (#2868).
- Filters: a decimal stored in a record is compared with a whole column of an earlier result as with
  one value of it. `IN` did not find `1.50` in a column with `1.5`, and `NOT IN` gave the row (#2864).
  The same for `contains_any`, `contains_all` and lists. In both `contains` filters a column
  (`[].field`) now stands for its values, not for one list; `contains_all` is not met when a row of the
  column lacks the field.
- Plain `CREATE TABLE` and `CREATE REPO … TABLES (…)` open their table stores before answering, under repository write admission, so the first read does not incur the cold open. A store-open failure after catalog persistence is logged and leaves the normal lazy retry path available (#2859).
- A `dictionary_mismatch` retry follows each client's refusal rules; a marker
  is not needed for every safe retry. For a batch containing a `call`, only the
  server's `repo` marker on an outer repository-scope fence proves no operation
  ran and allows retry. Without it, the mismatch may come from the function
  after it wrote. Rust `execute_named` also stops instead of retrying batches
  with typed schema field ids from an earlier read (#2838).
- Clients: field names of a repository that takes over a name in the same batch (`rename_repo` to
  it; in TypeScript and Node also `create_repo` after `drop_repo`) are refused before anything is
  sent. They were lowered with the dictionary of the repository that is gone; the server did
  everything and refused at the end (#2838).
- TypeScript and Node clients: a write without field names, such as `insert('items', {})` or a
  record that is one expression, no longer fails in a client that has not read the dictionary yet
  (#2838).
- Rust client: `execute_named` takes the typed rules of a schema that was read
  (`set_table_schema_scoped`). They name no field, so they were refused as sent without their
  dictionary (#2852).
- TypeScript: the types of `aggregate` and `aggregate_fn` have `input`, a value per row (#2852).
- TypeScript and Node clients: a table whose schema has a default with a deeply nested condition
  can be read; `getTableSchema` failed with `nested slice depth budget exceeded` (#2852).
- A replica could not be seeded from a repository in which one commit had written two or more
  rows of a table: the leader refused with `corrupt history timestamp` (#2861).
- TypeScript client: `ws` 8.23.4. A hostile server could keep a program in Node busy with crafted
  WebSocket frames (GHSA-25qv-j4h4-x525). GHSA-8862-65x6-997w does not concern the client, which
  does not use compression.
- A reply over 16 MiB no longer closes its connection. Over TCP, WebSocket, QUIC and local
  sockets a reply is one frame, and a request that raised `max_result_size` over that, or a
  page of a cursor of large rows, lost the connection with the outcome of every other
  request on it. Now that request alone is refused: with `result_too_large`, or
  `cursor_page_too_large` for a page, and the cursor stays where it was. A transactional
  batch is refused before its commit, an interactive transaction is rolled back; a plain
  batch has run, and the clients call its outcome unknown, as before (#2851).
- Subscriptions: a change whose whole journal event exceeds the repository journal page's
  16 MiB byte budget normally fails before push-frame delivery, ending with `closed` alone
  (no version or reason); resuming repeats the failure, and a smaller event-count limit does
  not help. This differs from a record that reaches the push-frame check but is too large:
  only that subscription ends with a versioned `gap`, `result_too_large`, then `closed`.
  An oversized reactive result becomes `result_too_large`; a transactional reactive batch
  may refuse before commit, while non-transactional effects may already have happened.
- An operation that has to stand alone in its batch (`list_activity`, `cancel_request`,
  `cancel_tx`, `cancel_cursor_admin`, `list_shape_stats`, `reset_shape_stats`) is refused
  with `invalid_request` in a nested batch or a loop, over every transport. Before, it ran
  instead of the whole batch: a write beside it was dropped, and the reply was a success.
- Grouped built-in `AVG` now charges 288 bytes for its bounded exact accumulator, rather than 64; it may reach the byte limit sooner.
- Function HTTP requests try the next address immediately when a connection fails, or after 250 ms if it is still pending.
- TypeScript and Node clients: when a `create_cursor` reply is lost, the create outcome is unknown; `next()` does not automatically reopen the cursor.
- After a server restart, clients now report an interrupted schema migration as in doubt instead of saying it is still running.
- Embedded API: `ShamirDb::tx_execute*` refuses a batch for a repository other than the
  one its transaction began in (`tx_wrong_repo`), also one re-created under the same
  name. Before, such a write could land in the wrong repository or leave record locks
  behind. The server always refused it.
- `min` and `max` over a binary field give the smallest and the largest value; they gave
  the value of the first row.
- Library aggregates over a field (`avg`, `sum`, `range`, `variance`, `stddev` and the
  others) end with an error such as `out_of_range` when a value or the result does not
  fit; before, they silently answered from a part of the rows or with null. A value of
  a wrong type is still skipped. Integers above 2^63 are taken exactly.
- `contains_any` finds an integer above 2^63 given as text, as `contains` and
  `contains_all` did; a write whose condition negates it no longer selects such rows.
  `in` and `not in` over a column of another query match a stored text integer with a
  large integer of that column. A row without a match no longer costs a walk over the
  whole column, except with an integer above 2^63 or a decimal: in the row itself, or in
  the column when the row holds a number.
- Rust and Node clients: a subscription whose `closed` frame arrived before its
  registration, with the buffer of early events full, waited for ever; it now ends. A
  connection with more than 1024 such frames without a subscription is closed.
- `ctx.http_fetch`: a function can catch the timeout of its request. Both limits were
  30 seconds and the one of the function came first, so the whole call ended. A request
  now ends up to one second before the time limit of the call; an answer that arrives
  within that last second is a timeout. A refusal or a failed name lookup no longer
  repeats the host of the url, which could hold a piece of a password, and the log
  counts the system certificates that could not be used.
- Subscriptions: the server offers the reason of an end (`slow_consumer`, an error) and
  `closed` until the client's queue takes them. With a full queue both were lost, and the
  client waited for ever on a live connection.
- TypeScript and Node clients: a `closed` that arrives early is kept with full buffers,
  `slow_consumer` ends the subscription, and after a local stop no waiting event reaches
  the application. The TypeScript client delivers `slow_consumer` past a full queue; in
  the Rust and Node clients a full queue can still lose this reason, not the end. `close()` of a cursor waits for
  the calls before it, so a `next()` after it opens nothing.
- Write-ahead log: a damaged frame length no longer costs the valid entries behind it
  when the last of them is whole. The start refuses with the file and the offset and
  leaves the file as it is; a really torn tail is still cut, and with it the entries
  behind a damaged length if the file has both. After a failed write that could not be
  undone the repository asks for a restart instead of going on in a new segment, after
  which it could not be opened. The metric of the number of segments counts rotations.
- Release archives: the server archives contain the README written for them, all resource
  profiles and, on Linux, the systemd unit. The client attachments have their
  `.release-meta` files, and `VERIFY.md` covers all six archives. A release is created
  only with exactly these archives and with matching checksums and signatures.
- Release archives: the Windows server and the Node binding no longer need the Visual C++
  runtime. Unpacking a server archive or the Rust bundle no longer changes the owner of
  the directory it is unpacked into. The TypeScript package contains its licence texts.
  The README of the archive says what each system needs: glibc 2.39 on Linux, the removal
  of the quarantine mark on macOS.
- Vector index: records inserted at the same time into an empty graph (the first batch,
  the rebuild at start, the switch to SQ8, compaction) could stay without links, and a search did
  not find them. A saved snapshot keeps such a graph over a restart; dropping and
  creating the index again repairs it.
- Vector index with SQ8: a snapshot taken while the quantizer was being trained could
  leave the index without some or all records after a restart. No snapshot is taken
  during the training any more. At the start every record must have its vector;
  otherwise the index is rebuilt from the table, which also repairs snapshots that are
  already damaged. The number of records no longer counts ids that no record has.
- Backup: an offline backup refuses a file or directory name that is not UTF-8, with its
  path. Before, the backup was reported as ready and no restore accepted it.
- Logical import: a table with a schema version or a validator reference is refused, as
  the import cannot restore them. The import holds at most four transactions open,
  however many repositories the dump has. Repeating an import ignores the other databases
  of the target, reports a cancellation as one, and always releases the target.
- The `restore` audit entry gives the number of accounts put into quarantine; it gave
  the number of accounts whose sessions the restore ended, which can be smaller. The
  command prints both.
- A directory with an unfinished migration to a newer format is refused by an older
  binary, on start, by the offline commands and by restore; before, its migration
  journal was deleted and the half-converted data was opened. `release-quarantine`
  and the repeat of a finished logical import check the format too, and `doctor`,
  `access-tree` and that repeat hold the maintenance lock while they work.
- Rust, Node, and TypeScript migration clients classify unsupported operations and deferred migrations from typed wire fault codes, not locally rendered message text; uncertain post-send failures remain conservative. TypeScript repository durability builders now preserve all three u64 limits as `bigint` through wire encoding and decoding.
- Backup: a file that does not settle in the sealed pass is refused there, by name in a
  manual run and as `copy-source-changed` in a scheduled one, not later by the
  self-check; a growing audit log is captured again. `shamir_backup_schedule_enabled` returns to 0 when the scheduler ends. A
  failed last read of the catalogue is logged (`catalogue-read-failed`), and a manual
  failure also says that the partial snapshot could not be removed.
- Backup on Windows: the snapshot and the destination directories the server creates
  admit only their owner, as on Unix; directories that already exist keep their rights.
- `apply_next` (Rust, TypeScript) releases the fence of a migration that is applied but
  still in flight after a server stop: it repeats that migration, which only releases
  the fence, before anything else. A finished set whose fence is still held is reported
  as in doubt, no longer as nothing to apply. `plan` and `resolve_unknown_apply` stay
  read-only and point to `apply_next`. `MigrationError::UnknownOutcome` carries the
  fault code when the server did answer, and the shell then keeps its session.
- Replies of requests inside an interactive transaction count towards
  `max_inflight_response_bytes` and the caller's `max_result_size`, as those of
  `Execute` do. A request whose session ended before it started no longer runs.
- Node binding: a batch reply with a skipped result carrying the
  `visibility_dependency_pending` marker on an unplanned slot failed with an
  encoding error instead of reaching the caller.
- HTTP server: after an early response the linger phase could discard up to
  1 023 bytes more than the promised 64 KiB limit, because the last read
  before the limit check was not clamped to the remaining budget. The drain
  now reads at most `limit - discarded` bytes per call and stops exactly at
  64 KiB (#2689).
- TCP session end: after an `Ended` detach cancelled a frame read mid-frame,
  the close-linger re-entered frame parsing on the leftover bytes, so a body
  fragment starting with four zero octets was accepted as the graceful-close
  sentinel and ended the wait before the client actually closed. The linger
  now drains raw bytes without parsing frames; WebSocket transports keep the
  frame-based fallback (#2690).

- Imported ACL entries must resolve to one exported database, repository, table or setting and match its owner and mode.
- Logical import retry validation rejects extra index descriptors, validator/FK/transform bindings, schema state and durability changes.
- Online backup self-verification compares the encoded manifest digest with the exact bytes verified.

### Breaking
- The delayed-write repository wrappers `BoxRepoFactory::membuffer` and
  `BoxRepoFactory::cached` (and the matching `BoxRepo::MemBuffer` /
  `BoxRepo::Cached` variants) are removed: no product code path constructed
  them — only tests and benchmarks. A repository created with them lost any
  write other than `transact` if the process died before the background
  flush. Every write now reaches the backing store when the call returns.
  The store-level full-mirror cache `CachedStore` (`storage_cached`,
  with its `Sync`/`Async` `WriteMode` write-behind worker) is removed
  with them. The read cache (`BoxRepoFactory::read_cached` over
  `ReadCacheStore`, the default of every disk repository) is unchanged:
  it never delayed a write

- `shamir-tx`: `MvccStore` no longer implements `Deref`; its internal
  `MvccState` is private to the `mvcc_store` module. Code using
  `<MvccStore as Deref>::Target` or `&*store` must call `MvccStore`'s methods
  instead (#2745).
- The server no longer builds Rust source into WASM functions or validators: a
  production server no longer starts a `cargo` process, so it works unchanged
  in release archives and images where that build never worked. A request
  carrying `source` must now say `lang: "shamir"` — the in-process compiler of
  the `shamir` language (`compiler://` right, unchanged); a missing `lang` is
  refused with a message naming the accepted value, and `lang: "rust"` with a
  message telling you to build the module yourself
  (`cargo build --target wasm32-unknown-unknown --release`) and upload the
  `wasm` bytes. Uploading `wasm` and its permissions are unchanged. Functions
  and validators created earlier from Rust source keep their stored module and
  continue to work after an upgrade: calls, describe, export, rename, backup
  and restore, and logical dump are unaffected (#2657).

### Changed
- Stored functions and validators compiled from `shamir` language source now
  record the language version they were compiled with in their catalogue row,
  and `describe_function` returns it as `lang_version` (an optional reply
  member: it is ABSENT for rows written before the field existed and for
  non-shamir artifacts — `None` in the Rust receipt, an omitted `undefined`
  field in the TypeScript/Node clients; an explicit null only means a row
  that recorded a nil version). Previously a stored source did not say which
  compiler version produced it, so a future language change could not tell
  old stored programs from new ones. Every row written before this change
  stays readable and describes without `lang_version` (#2661).
- Removed the internal `shamir-numa` crate and its CI workflow. The index
  registries (`IndexInfo` and the sorted-index manager) now use a plain
  `ArcSwap` snapshot cell instead of its per-node snapshots, dropping the
  per-read topology routing. Behaviour, persistence format and APIs are
  unchanged. The crate was private (`publish = false`), not part of the
  public API (#2661).
- CI: the fmt and fast-tier lint jobs now run a pinned `cargo-machete`
  unused-dependency gate, and thirteen declared-but-never-used dependencies
  were removed from workspace crates (development-only in almost every case:
  `serial_test`, `tempfile`, `smallvec`, `indexmap`, `futures-util`,
  `unicode-normalization`, `metrics-process`, `wasmprinter`, and unused
  in-workspace path edges). No public API changes (#2661).

- Rust and TypeScript clients now skip an optional unknown member nested
  inside a typed success reply (schema and access receipts included).
- A duplicated member id and a body over the depth cap are still refused, and
  requests are unchanged.
  Wire-format only; no API changed.
- The same tolerance now covers every success reply root: inside a batch
  reply a member added inside `BatchResponse` (its tombstoned member 6 and
  duplicate ids stay refused), inside a visibility or transaction reply a
  member added inside `VisibilityState::Pending`, and inside the operator
  status reply a member added inside the per-repo `DurabilityOverride`. A
  schema receipt's `default` expression (`FilterValue` and its
  query-reference navigation) skips the added member the same way. Requests
  are unchanged.
  Wire-format only; no API changed.
- TypeScript follow-up: the same tolerance now really reaches every nested
  hand-written value — a member added inside `vector_similarity`, inside a
  nested `Filter`/`FilterValue` of a schema `default`, and inside the per-repo
  `DurabilityOverride` of the status reply is skipped instead of failing the
  whole reply; a repeated unknown member id still fails the decode
  (duplicate-field rule), and requests are unchanged.
  Wire-format only; no API changed.
- TypeScript follow-up: an unknown member whose wire id is a plain u64
  beyond the JavaScript safe-integer range is now skipped inside a success
  reply like any other unknown member of a `FilterValue` payload or a
  query-reference map — previously such a reply failed even though the same
  id below 2^53 skipped; the strict request read and the duplicate refusal
  are unchanged. A registered `FieldRuleDto` nested inside a reply now
  inherits the reply tolerance instead of always decoding strictly, and a
  `Filter` honors an explicit tolerance: strict inside a reply still
  refuses, tolerant outside a reply still skips.
  Wire-format only; no API changed.
- The shared numeric wire vector for a schema receipt's `default` expression
  recorded a malformed extra `{0: …}` wrapper around the `FilterValue` — a
  form no encoder produces and the decoder refuses. The vector now pins the
  bare canonical encoding (the Rust encoder's exact output), and its tolerant
  sample differs from it by exactly one skipped unknown member inside the
  query-reference map. The wire register no longer documents the fictional
  `$query`/`path` members of `FilterValue::QueryRef`: its retired member
  numbers are recorded in the register, and the variant now carries the
  typed newtype edge to the `RefStep` register row, so the reply-numbering
  gate covers the query-reference navigation too.
  Wire-format only; no API changed.

- The offline logical import's validate stage reuses the per-table record
  summary preflight already distilled instead of reading the input
  artifact again; the whole-file digest computed at preflight is compared
  again after validation, before the receipt is written and the target is
  published, on the first import and on the idempotent-retry path alike.
  The record loader moves the encoded record body into the WAL op as a
  `bytes::Bytes` handle instead of cloning the body. The record load runs
  on a fixed pool of workers, each fed through a bounded chunk queue:
  records carry a global ordinal, at most two blocks per repository are
  in flight, active names are unique, and the aggregate projected
  preflush is bounded by the unsent-bytes budget except for a single
  oversized row. On a worker failure the load stops, the `record_load`
  line reports the counters as unavailable, one global import error is
  surfaced, and nothing is published. A budget-timeout failure now names
  the import phase that was running, and the budget test's elapsed-time
  assertion names the slowest completed import phase.

- The test wrapper no longer kills Windows processes by executable name (#2711).

- `MemBufferStore::set_many`/`remove_many` resolve the existence of all unique
  keys with one batched backing read (`get_many_existence`) taken before the
  batch opens its write epochs, instead of one sequential `get` per key under
  the write lock. Flags, duplicate handling, dirty/cache revision checks and
  the failure behaviour (earlier keys stay published, the same error is
  returned) are unchanged (#2726).
- Write selection no longer re-reads rows that were not written since the
  transaction snapshot: the bytes the selection found are the newest in that
  case (#2721).
- Row-commit locks allocate each stripe on its first use instead of all 1024
  at once, and the transaction commit takes row stripes by borrow, cloning a
  stripe only when it actually takes the lock (#2728, #2729).
- Breaking: the native Node.js package is now `@shamir/client-node` instead of `shamir-client`. Update imports; release tarballs remain private artifacts (#2658). The compatibility promise made in 0.1.0 covers `@shamir/client` only, not the experimental `@shamir/client-node`.
- CI: dropped `shamir-connect` from the semver gate's public-API crate list.
  The crate is `publish = false`, the native Rust client consumes
  `server::rest_nonce` internally, and the shared-only API stays reachable
  through the existing `shamir-client` re-exports. No Rust API is removed;
  not a breaking change.
- Query-version negotiation now works both ways. Previously a session grant
  announced only the highest supported query-language major, so a client could
  not know the server's floor, and a server that announced nothing at all was
  accepted with unknown capabilities. Now every session grant (password login,
  key login, activation, reconnect) and the REST session reply carry both
  bounds of the supported major range. The Rust, TypeScript and Node clients
  negotiate the highest common major at the connection and stamp it on every
  request body that declares the query-version member, overriding any value the
  builder supplied; request bodies without the member carry none. An
  incompatible or unannounced peer fails at the connection with
  one typed error that names both ranges, before the first request
  (`ClientError::QueryVersionIncompatible` in Rust,
  `query_version_incompatible` in TypeScript and Node).
- Breaking: clients now refuse servers that do not announce a query-version
  range; such servers can no longer be connected to.
- Breaking: the REST `rest_session_opened` reply gained two members carrying
  the announced supported query-language range, `query_version_min` and
  `query_version_max`. A server conforming to this release always sends both;
  as additions to a success reply, a reply without them still decodes, and the
  Rust, TypeScript and Node clients refuse such a grant with the typed
  `query_version_incompatible` error before the first REST request.

### Fixed
- An embedded `insert`, `set` or `delete` outside a transaction reaches snapshots and `AS OF` reads only together with its index entries, also when its caller is cancelled, and a Serializable transaction no longer overlooks it.
- `CREATE INDEX` and `repair()` no longer leave out a row whose version waits for a write of another table, nor a row changed again during an online build, nor one that a transaction staged during the build and committed after it; a second embedded `delete` or `set` of such a row no longer counts it twice or keeps an old index entry.
- Two embedded writes of one row at the same time, or one beside the commit of a transaction, no longer leave a wrong `count`, an index entry of a value that is gone, or a write that is undone although it had succeeded.
- `CREATE INDEX`, `repair()` and `count` no longer miss the rows of a commit that broke off after its journal entry and is applied later.
- After an unclean stop `count` agrees with the rows a read shows, also when an embedded write was cut off in the middle.
- Embedded writes outside a transaction that were acknowledged are no longer hidden after an unclean stop. Before: the write was acknowledged under a version that only the log of its table named; the process stopped before the next drain pass stored that version; the open started below it, so reads and `count` left the row out, and later writes got the same version again. Now the open takes the newest version of every table into account, of a table nobody opens as well, and gives none of them again. A write that the stop cut off half way shows at once, too; the open names the tables with such writes in one warning and advises `repair` for them. A repository with a version log that cannot be read is not opened.
- Data directories of an earlier build: writes that it hid after an unclean stop show at the first open with this build, also one that it had refused with a storage error. Because it gave their versions again, such a write can stand in place of a value written later. The log names the tables where the times show it.
- An embedded write whose outcome is not known now says so. Before: the storage refused the row, for example on a full disk, and then its removal as well; the caller got the plain storage error, repeated the insert, and after the reopen both rows were there. Now the call returns `repo_requires_reopen` with the text that the outcome is unknown until the reopen: read before you repeat an insert. Every later embedded write is refused with the same code until then and leaves nothing behind. When the removal succeeded, the write is absent and refused with the storage error, as before.
- The new field names of an embedded write are on disk before its row. Before: the row went to disk with the id of a new field and the write was acknowledged, while the name was still in memory only; after an unclean stop the id had no name, or the next new field got it and the old row showed that field. Now the names are stored and flushed first, before the write takes any lock; if that fails, the write is refused and nothing of it is there. When all names are stored, a write pays nothing for it.
- A request that is given up while its field names are being stored no longer takes other names away. Before: its write went on in the storage, landed late on the names that the next writer had stored in the same place, and those were gone after a restart, although the rows with them had been acknowledged.
- A write of a row, embedded or of a transaction, waits for an earlier commit of the same row that broke off after its journal entry, so that commit no longer leaves an index entry of a value that is gone. Writes of other rows do not wait.
- A commit whose data or index entries fail keeps its rows and tables until it is registered for the replay; before, a write or an index build in between could miss it. This does not hold for the index entries of a commit with asynchronous indexes: it is published before they are written, so a later write does not wait for their repetition.
- `with_version` returns the version whose bytes the record shows, also when the row is replaced while the read runs. Before, the version of the newer value could stand beside the older one, and an update that expected it overwrote the newer value.
- `CREATE INDEX`, `RENAME INDEX` and commits that wait for the replay of a broken-off commit end with `cancelled` when the request is cancelled, its client is gone or the server stops. The log names such a wait after 5 seconds and then every minute.
- A `RENAME INDEX` that is refused is no longer carried out at the next open, and its `request_id` can be sent again. Before, the rename stored its intention and the status "in progress" first; a refusal after that, for example because the index is not found or the new name is taken, left both. A rename or a `DROP INDEX` that fails, and a drop that finds nothing left, now end with a final status.
- A Serializable transaction whose caller goes away during its commit still notices the embedded writes it has missed.
- `shamir_wal_effective_commit` now reports buffered for in-memory repositories even when configured as synced.
- An index scrape no longer opens tables, survives a table it cannot read and never repeats the old values of a table that is gone: `shamir_export_tables_skipped` counts the tables without samples, `shamir_export_tables_truncated` is 1 only when rows were folded into `(other)`.
- `auth_attempts_total{result="admission"}` now starts at zero before the first admission refusal.
- Exact HNSW prefilter and staged scoring run on the blocking pool (#2693).
- Dictionary snapshots copy only names above the requested cursor (#2694).
- Clarified that field resolution can allocate and return build-local ids. Repeated probes borrow the repository key (#2746, #2747).

### Guest builder dependency graph
- A consumer of `shamir-query-builder` with `default-features = false` no
  longer pulls `zeroize` through `shamir-types`; default builds are unchanged
  (#2741-44).

### Clients: closed subscriptions, early events, server text
- Events arriving for a closed subscription were held until the connection
  ended and used up the room for early events, so later subscriptions lost
  their first events. All clients now discard them. The room for early events
  is also limited to 32 MiB of data, and the TypeScript client no longer
  writes a console line for each dropped event; the Rust and Node clients log
  a slow consumer's drops ever more rarely. In the Rust and Node clients, a
  reused subscription id no longer lets late events consume the early budget
  on old mark expiry.
- Breaking: an envelope error with a code the client does not know now leaves a
  write's outcome unknown (it used to mean "not applied"). Only
  `session_expired`, `session_invalidated` and `rate_limited` mean that.
- The server's error word in client error messages is cut to 64 characters of
  letters, digits, `_`, `-` and `.`.
- A TCP frame arriving in very small pieces no longer costs the TypeScript
  client time quadratic in their number.
- A synchronous exception from `onUnroutedFrame` or a subscription push
  handler no longer stops the TypeScript client from reading subsequent
  replies; before, it ended the read loop and could end the Node process.
- In the TypeScript client, replacing a subscription id's handle no longer
  tears down the handle that now owns the route: a detached handle whose
  id was already taken over finishes its own stream only, and the
  replacement keeps receiving events (#2588).

### Clients: audit repairs (subscriptions, keepalive, deadlines, REST)
- The Rust and Node clients could wait for ever on a finished subscription:
  when its 256-event queue was full, the arriving `closed` frame was dropped
  like an ordinary event. Now the terminal frame is kept separately and
  delivered after the buffered events, exactly once, while the shared
  connection reader never waits for a slow subscriber.
- The Rust client (and the Node package on it) could wait for ever on a
  subscription whose `closed` frame arrived before the application
  registered it: the frame was buffered like an event, and after the flush
  the route stayed live, so the stream never ended. Now the registration
  flushes the buffered frames in order and then retires the route exactly
  like a `closed` frame on a live route; frames buffered behind the
  `closed` one are discarded at the flush and the early budget is fully
  released.
- Rust client: `CursorStream::close()` could report success while the server
  cursor was still open (closed before the first page arrived). An explicit
  close of an opening stream now finishes the opening request, cancels the
  created cursor, and reports an error when the outcome is unknown instead of
  confirming a release that did not happen.
- The TypeScript and Node clients sent nothing to the server when
  `unsubscribe()` was called after a local `close()` or the stop function of
  `on()`: the subscription stayed alive server-side. Now the explicit server
  unsubscribe is still sent then, concurrent calls share one request, and a
  failed request can be retried. After a server-side end (`closed` or
  `slow_consumer`) or a confirmed unsubscribe nothing more is sent; a lost
  connection is not treated as a server end — the request fails and stays
  retryable.
- The Rust client (and the Node package on it) could miss its keepalive
  deadline: the ping timer restarted on any request counter change and on
  re-applying an unchanged period, so silence longer than two periods was
  possible and the server could close the connection. The ping now counts
  from the last actual send.
- The TypeScript client (and the Node package on it) could miss its keepalive
  deadline the way the Rust one did: the ping timer restarted on any request
  counter change and on re-applying an unchanged period, so silence longer
  than two periods was possible and the server could close the connection.
  The ping is now anchored on the monotonic time of the last frame that
  actually left the channel — a request that was queued, dropped or failed
  to send is not activity — and re-applying the period already in force does
  nothing instead of restarting the interval (#2666).
- The Rust client's `request_timeout` did not cover queueing for the writer
  or the send itself, so a request could exceed its budget; a deadline that
  could not be represented (`Duration::MAX`) panicked at connect. One
  deadline now covers send and reply, and an unrepresentable deadline is
  refused with an error.
- The Rust client no longer keeps the keepalive task and the TCP write half
  alive after the connection ended by EOF while a background ping write was
  blocked; the task ends with the connection as documented.
- Rust client: `shamir_client::subscription::decode_subscription_data` and
  its four types were only importable in tests, not by a normal consumer of
  the crate. The re-export is public now.
- The size limit for a REST reply head in the Rust client no longer depends
  on how the TCP stream split the bytes: heads at the 16 KiB limit parse the
  same way at every split, and an over-limit head is always refused.

### TypeScript client: certificate check and WebSocket limits
- Breaking (Node): on the default transport `ws-browser`,
  `tls: { rejectUnauthorized: false }` is now refused unless the host is
  loopback. That profile is not bound to the TLS channel, so with the check off
  the server pin alone did not protect the session. Pass the CA certificate in
  `tls.ca` (now accepted on `ws-browser` in Node), or use `transport: 'tcp'` or
  `'ws-native'`.
- A WebSocket peer could make the client hold far more memory than the 16 MiB
  frame limit allows. Now a larger frame and too many unread frames (little
  before login) end the connection, a framing error closes the socket, and Node
  no longer offers compression. In a browser a message is checked only after the
  browser has received it whole.

### QUIC
- A QUIC listener whose endpoint stopped is bound again by itself, with an
  error line and `shamir_listener_failures_total`; after three failures in a
  row `/readyz` answers 503. Before, QUIC stayed off until a restart.
- Before login a QUIC connection holds at most 64 KiB of unread bytes (2 MiB
  after it), and one `auth_init_timeout_ms` covers everything up to the first
  frame. Only QUIC v1 is served.
- The per-address connection limit (every transport) counts an IPv6 `/64` as
  one host and `::ffff:a.b.c.d` as its IPv4 address. Breaking: clients in one
  `/64` now share `max_active_connections_per_ip`.
- New: a `kind: quic` listener (UDP) serves the same login, messages and limits
  as TCP+TLS over one QUIC stream. `profile: tls_exporter` is for native
  clients; `profile: tls_no_export` serves browsers over WebTransport at
  `/shamir/v1/browser`, with the same required `Origin` allowlist as the browser
  WebSocket. No 0-RTT, no address migration, no fallback to TCP. Every new
  connection costs one extra round trip (the server validates the address).
- New, Rust client: `connect_quic`, `connect_key_quic` and `reconnect_quic`.
  The shell takes `transport: quic` in a profile.
- New, Node package `shamir-client`: `connectQuic`, `connectKeyQuic` and
  `reconnectQuic` (also on an exported `ReconnectState`), with the options and
  errors of the TCP calls. A blocked UDP path ends in `ConnectTimeoutError`.
- New, TypeScript client: `transport: 'webtransport'` for password login, key
  login and reconnect, with optional `webTransport.serverCertificateHashes` and
  `webTransport.implementation`. Where the runtime has no `WebTransport` (Node),
  the call rejects with `WebTransportUnavailableError`.
- Breaking (TypeScript types only): `SessionTransport` has the new value
  `'webtransport'`, so a `switch` over all its values needs the case.
- Breaking: `TransportKind` in `shamir-connect` and `ListenerKind` in the server
  have a new variant.
- The text of the client's connect timeout now says that the server did not
  answer.

- Retired the experimental table move operation (#2656).
- Removed `flush_interval_ms` and `flush_batch_size` from per-table buffer DDL
  because they had no effect on the server's read cache. Existing five-field
  version-1 buffer-config rows remain readable and retain their stored flush
  settings. Embedded write-back buffers still honor both settings (#2656).

### Fixed
- Derive `WireCodec`: `Self` in a named field type is replaced with the enum's own name
  before the type is copied into the generated payload structs, so `Wrap { inner:
  Box<Self> }` compiles; newtype payloads are inferred instead of copied, so
  `Branch(Vec<Self>)` works. Direct self-recursion in an unnamed newtype payload is still
  refused (#2738).
- Derive `WireCodec`: a variant field named `serializer` no longer shadows the serializer
  parameter, and the decoder's numeric-key helper is renamed so a module-local `Id` no
  longer changes the payload type a variant decodes (#2739).
- Derive `WireCodec`: the recursion check only rejects a bare path naming the enum, so
  `enum Event { Imported(other::Event) }` with an unrelated same-named type is accepted,
  and the error is reported at the field type instead of the enum name (#2740).

### Added
- Rust: a program without a connection writes requests as JSON with names and reads the
  named replies, as a caller of the experimental mcp-jack listener does. The crate
  `shamir-query-named` takes the ordinary query builders for it: `OfflineNames`,
  `OfflineRequest`, `to_named_request` and `NamedReply` (#2811).
- TypeScript and Node clients: `float(5)` is sent as a float wherever a value stands: in
  records, conditions, calls, the key of a page, schema rules and constant columns. It
  keeps `-0` and `1e300`. A plain `5.0` stays the integer 5, as JavaScript has it (#2807).
- Optional top-level server-config key `backup_allowed_roots`: an allowlist
  of existing absolute root directories that operator-started online backup
  destinations must resolve under (fail closed: an empty list denies every
  manual backup, a destination outside every root is refused before any
  write). Nothing changes without the key — absent `backup_allowed_roots`
  keeps the previous manual-destination behaviour exactly; scheduled runs
  from the `backup` block are unaffected (#2630).

### Fixed
- A batched non-transactional insert (`insert_many`) could let a Serializable
  transaction miss a phantom conflict: the batch's MVCC versions became
  visible inside the storage layer before the write's predicate footprint was
  recorded, so a Serializable snapshot could open at the batch maximum (or
  between two versions of the batch) without the batch in its conflict
  window — the transaction then serialized as if the rows were written after
  it read them. The batch's versions are now published only after its index
  postings and its serializability footprint have landed, and the footprint
  is visible no later than the versions (#2665).

- A panic in a dispatched request now closes the affected connection at once.
  Before, the panic released its in-flight slot without waking the
  connection's request loop, so a client waiting for that one answer could
  hang until the idle timeout closed the connection, and the recorded panic
  reason was discarded. The loop now watches its in-flight tasks while
  waiting for a slot and while reading the next frame (a task that ends
  normally never interrupts a partly read frame), and teardown no longer
  mistakes a panic for a quiet cancellation (#2667).
- `AVG(field)` no longer loses a representable answer before dividing.
  Previously two integers whose exact sum is 1 averaged to `0.0` instead of
  `0.5` (each value was rounded while accumulating), and two equal finite
  `1e308` values averaged to `Null` instead of `1e308` (the intermediate sum
  overflowed, looking the same as no rows at all). The mean is now computed
  exactly over all numeric inputs — integers, floats and decimals share one
  exact unit total, so a cancelling float pair no longer swallows a
  neighbouring value — and the quotient is rounded ONCE, to nearest with
  ties to even, staying finite whenever it is representable. Grouped
  averages behave the same; `AVG` over no rows is still `Null` (#2667).
- Full-text search now finds words written with a titlecase letter. A letter
  such as `ǅ` (U+01C5) is not an uppercase letter, so the tokenizer's fast
  path left a word containing only such letters unfolded: a document written
  `ǅungla` was not found by the query `ǆungla`, although `ǄUNGLA` was. Every
  word tokenizer (`whitespace`, `unicode`, `stemmed_*`) now folds titlecase
  letters like any other letter. **Indexes filled by an earlier build can
  still hold the old titlecase tokens and must be dropped and created again**
  to become consistent; nothing marks such an index
  as old. N-gram indexes were unaffected (#2667).
- A removed repository's subscription caches are no longer kept for the life
  of the server process. The static decode and deliver caches held the last
  entries, dictionary views and serialised payloads of a repository whose
  instance was gone, because only per-event eviction ever reached them; and
  a subscription resuming from an older version could put already evicted
  history back, where it stayed. The shared cache state is now released when
  the repository's last subscription ends, and an insert at or below a
  version already evicted is refused instead of stored (#2667).

- A repository's group-commit flush no longer hangs forever after its leader
  task is destroyed while holding leadership (for example when the Tokio
  runtime that spawned it shuts down and the same `GroupCommit` is used from
  another runtime). The leader now owns a lifetime watch whose closure
  signals its death; the next caller detects it, reclaims leadership, and
  runs a fresh flush for itself, while waiters queued for the dead leader
  are answered with an error instead of a fake success (the interrupted
  flush's durability outcome is unknown) (#2692).

- The shell `data query` / `data apply` aggregate document accepts `count`
  given as a segment list (`"count": ["price.net"]`) exactly like `sum`,
  `avg`, `min` and `max`; previously only a dotted string was accepted, which
  cannot name a field whose name contains a dot. The raw string is checked
  before the path is normalized, so `"*"` stays count-all while the list
  `["*"]` keeps the star as a literal field name. An aggregate argument
  written as an explicit `null` now refuses the document instead of being
  silently treated as an absent key, so `{"sum": "price", "max": null}` no
  longer parses as a plain sum (#2695, #2696).
- The native Rust client no longer walks a batch to classify long operations
  when the caller set an explicit `request_timeout`: the explicit limit
  applies as given and only an unset option triggers the batch walk. The
  chosen deadline is unchanged in every case (#2736).
- Aggregate validation in the query engine is exhaustive on purpose:
  `is_execution_constant` now names every `FilterValue` variant instead of a
  wildcard default, and the `DISTINCT` check matches every `AggFunc` instead
  of `matches!` with an implicit allow, so a future variant must pick its
  semantics at compile time. Behaviour for existing variants is unchanged
  (#2748).

- `logical-export` and `logical-import`: a failed final stdout write or flush
  (closed pipe, full volume) is now exit code 1 with a best-effort stderr
  note that the operation already completed and its result is published,
  instead of a `println!` panic misreported as exit 70 (#2697). The
  diagnostic stderr writes on the ordinary error and panic paths are also
  best-effort now (#2698).
- Scheduled-backup adoption bookkeeping: `retire_adopted` no longer clones
  two strings per adopted provenance record under the record lock; it
  compares the recorded fields by reference (#2737).
- Subscription log correlation: every bridge event line (`delivering journal
  event`, `bridge exited`, the four change-delivery sites, and the snapshot
  and teardown paths) carries `sub_id` as an explicit event field, so a
  bridge task started before a `warn → debug` level raise still logs a
  correct `sub_id` without a reconnect (#2702).

- Replication status checks no longer perform a separate unfiltered
  pre-read of the subscription catalogue and no longer take the
  process-wide status mutex (#2701).

- Repeated `IN` keys against a sorted index no longer re-scan the same key
  ranges: a sorted probe's duplicate lookups are now collapsed by the key
  ranges the scan actually expands to, so `Int(7)` and `Float(7.0)` (which
  expand to identical ranges) issue one lookup, as they already do on hash
  and unique indexes (#2725).
- `DROP USER` no longer deletes from the directory when the target's
  ownership cannot be resolved. Previously, with a user-administration port
  installed but no principal resolver (or a resolver that did not know the
  target), the ownership scan was silently skipped and the drop proceeded —
  objects could keep an owner that no longer exists. The port is now never
  called with unresolved ownership: without `IF EXISTS` the drop is refused
  (`not_found` for an unknown principal, `not_supported` when no resolver is
  configured); with `IF EXISTS` an unknown principal stays the documented
  no-op answering `existed: false`. Drops of principals the resolver knows
  are unchanged (#2641).
- Age-based background vacuum (`max_age_secs`) no longer leaves interior
  gaps in a row's kept history: it reclaims only a contiguous oldest
  prefix of each row's versions, stopping at the first version that any
  retention cap or MVCC invariant keeps, and may keep more than the caps
  strictly require rather than open a gap. Previously each version was
  dropped independently by its own successor's commit time, which could
  remove a version between two retained ones and make an `AS OF` read at
  a kept moment return a wrong row. Because a hole also hid a version's
  true replacement from the explicit `PurgeHistory` scan, the fix also
  stops the purge from over-removing the predecessor of an already-dropped
  version. Count-only retention behaviour is unchanged (#2652).
- The offline logical import no longer throws away a finished load with
  `staged stores still locked` when closing its stores takes longer than
  10 seconds, as it can on a slow or busy disk.

- Subscription pushes waiting to be written now count in the reply byte
  budget, under the same per-session share as replies. Before, the queued
  frames of a connection were limited only by their number (#2638).

- Pull replication page encoding now reserves the exact MessagePack array
  header for the truncated prefix length (1/3/5 bytes instead of a fixed
  5-byte worst case) (#2625), so a single journal event that fits its real
  header is no longer refused as an empty page, and a full page that fits
  the budget is still returned as one whole encoding.
- The TypeScript replication codec now rejects an unregistered fault id in a
  `ReplResponse::error` frame on both the read and the write side, matching
  the Rust and Node codecs, which already refuse unregistered numbers.
- `shamir-server service install` on Windows now refuses to install, with a
  clear error and no change to the system, when the log file would be named
  like the server program or the configuration file, including the default
  log name next to the configuration (#2594).
- `shamir-server service install` on Windows no longer confuses folders that
  differ only in capitalization or separator spelling: a data directory is
  still refused when it really holds the program or configuration under
  another spelling, while folders that merely look similar (a longer sibling
  name or a deeper folder) are correctly treated as separate and stay
  usable (#2594).
- `SELECT count(*) WHERE indexed_field = value` no longer counts postings
  whose row was deleted or whose stored bytes no longer decode between the
  index lookup and the count's row read (#2616): every candidate row is read,
  validated and rechecked against the condition, undecodable rows are skipped
  and reported in `corrupt_records` like on every other read path, and the
  rows actually examined (rejects included) are recorded in the row metrics
  instead of a hardcoded zero.
- Aborting (cancelling) a `CREATE FUNCTION`, `CREATE OR REPLACE` or function
  rename caller mid-step no longer splits the operation (#2639): the per-name
  DDL guards now move into the awaited catalogue-writer task, so the detached
  writer finishes the catalogue writes, compensation, registry swap and
  metadata moves as one unit while still holding the locks. Deterministic
  facade tests abort the caller at each hook point (including a new rename
  hook between the two catalogue writes), verify fail-closed reads in the
  window plus catalogue/registry names, artifact identity and invocation
  before and after a real restart.
- Success replies within one query-version major (#2618): every first-party
  client (Rust, TypeScript, Node) now skips members of any success reply it
  does not know — including values nested inside a skipped member — does not
  return them to the caller and does not write them back in any later
  request. Requests remain strict (an unknown request member is refused) and
  a duplicate member id — known or unknown — remains invalid, as do a wrong
  member type, a missing required member, an unknown variant and trailing
  bytes. A schema change an older peer cannot name still takes a new
  `query_version`.

- `DROP USER` can no longer lose the race against a concurrent create that
  stamps the dropped principal as owner. The drop's owned-objects check and
  the directory drop now run under an exclusive ownership gate, and every
  owner-stamping create (databases, repositories, tables, functions,
  function folders, validators and groups — for `User` and admin principals
  alike) takes the same gate shared and re-validates that its owner still
  exists before saving: the racing create is refused instead of committing
  a catalogue row owned by a principal that no longer exists (#2630).
- A transactional multi-row insert refused at a later row no longer leaves
  that statement's vector embeddings staged in the transaction while its
  rows are not. Vectors are now collected during per-row planning and
  staged together with the rows after the last fallible step, so a refused
  statement leaves neither; earlier statements of the same transaction keep
  their staged rows and vectors (#2601).
- A direct multi-row insert that succeeds no longer bypasses serializable
  isolation: a concurrent serializable transaction now detects the
  conflicting inserts at commit and aborts with the serialization error.
- When a direct commit fails after a repository rename, it now releases
  record locks in the original repository.
- On Unix, an error syncing the parent directory of the WAL file is no
  longer swallowed at open or during WAL rotation retry: the directory
  fsync's result propagates to the caller instead of reporting a WAL a
  power loss could take with the unsynced directory entry.
- The vendored HNSW library's full iterator reuses the graph guard it
  already holds instead of reacquiring it, so it no longer deadlocks
  against a writer queued for the graph lock.
- A retention vacuum no longer drops a guaranteed old version when a
  failed write left a phantom version number in the row's cell.
- A snapshot opened while the eager vacuum's fast path was mid-check no
  longer loses the history version it needs at its floor.

### Vector search during a quantization transition no longer stalls the runtime
- Fixed: while an SQ8 quantization fit was settling, filtered and unfiltered
  vector searches scored the candidate rows inline on an async worker. On
  runtimes with a single worker thread this stalled every other task until
  the scan finished. The exact transition scoring now runs on the blocking
  pool like the graph paths, with the same results.

### Vector search after a quantization flip on small indexes
- Fixed: a vector search on a small index (at most 256 live rows) could
  return almost no committed rows if an SQ8 quantization fit completed
  while the search was reading the pre-quantization buffer — the fit
  drains that buffer after publication, so the search scored an emptied
  set and only the transaction's own staged rows came back. The search now
  re-checks the quantization flag after its scan and, when the flip has
  happened, scores the live rows through the quantized route; staged rows
  still merge on every route.

### Vector index: replacements survive a restart
- Fixed: when one transaction replaced a vector (deleted and re-added the
  same row id), the durable delta log recorded the upsert before the
  delete — the opposite of the order the live index applies. After a
  restart that replayed the log, the row's replacement vector was deleted
  and the row disappeared from vector search results. The delta log now
  records explicit deletes first and admitted upserts last, matching the
  live promotion order; a replay restores the replacement exactly.

### Vector search during the SQ8 quantization transition
- Fixed: the plain post-filter vector search over a quantized index
  silently dropped rows with codes not yet transferred while a fit was
  settling (on small indexes); the graph path additionally dropped rows
  whose graph node was not built yet, at any `k`, and a mid-request retry
  lost the transaction's staged vectors. Rows in the transition window are
  now scored exactly, and staged rows merge on every route.

### Server resource limits
- Repository and process dictionary alerts now fire on the first evaluation
  showing at least 80% of either the name or byte quota. New repository gauges
  expose usage and limits. Rapid growth can exhaust a quota before notification.
- The pre-auth limiter now tracks at most 8,192 subnets overall and 512 IPv6
  /64s per /48, both live and on snapshot restore. An IPv4 /16 contains at most
  256 /24s. New subnets exceeding either limit are rate-limited without evicting
  active ones.
- Omitting `argon2_concurrent_max` now allows 6 concurrent user-creation KDFs
  instead of 64. At 128 MiB each, the old default alone could exceed the
  shipped service's 4 GiB limit. Explicit settings are unchanged.

### The first start of the server is cheaper on a slow disk
- Fixed: a first start no longer flushes the freshly created repository identity
  twice, persists the shared field-name dictionary once instead of per system
  table, and leaves the roles, replication-profiles and publications catalogues
  unopened until first access on a fresh directory. Recovery, bumps, retries
  and the power-loss durability of identity and dictionary writes are
  unchanged, and interrupted startups re-run the idempotent mint on next boot.
- Added: startup logs, at info level, the start and elapsed time of each phase
  (storage open, bootstrap, system tables, migrations and recovery, default
  database, listeners including observability), so a slow or failed start
  names where the time went. The lines contain no secrets.

### A fresh data directory does not pay for an index migration it does not need
- Fixed: first start now initializes the index identity version directly for
  tables with empty metadata. Previously it entered the blocking migration
  even when there were no indexes. Existing and interrupted migrations still
  rebuild on open.

### Unix IPC socket permissions
- Fixed: some valid Unix socket names could fail to bind. The staging
  directory now skips the requested endpoint.
- Fixed: a newly bound Unix IPC socket could be visible at its public path
  before its permissions were restricted. The socket now starts owner-only
  in a private directory and is published only after verifying mode 0600
  and starting to listen. Staging no longer shortens the supported path.

### Function catalogue reads and compile deadlines
- Fixed: describing a private function during rename or removal could reveal
  runtime details. Describe now withholds those details while the name is changing.
- Fixed: concurrent catalogue changes could expose private function details
  or exports. Describe and export now check read and write permissions,
  respectively, on the exact record returned by the catalogue.
- Fixed: stored function calls and checked nested calls now use service
  metadata only. Even after a failed or cancelled catalogue write, service
  lookups never reload modules or source code. If metadata is unavailable,
  calls fail closed rather than relying on stale permissions.
- Fixed: Shamir create/check now holds one permit from callable signature
  collection through host-side admission and Wasmtime compilation. A timed-out
  worker keeps its permit until it exits. Waiting for a permit and waiting for
  compilation to finish each have an independent `max_compile_time` limit.

### Temporal reads answer whole or refuse
- A historical read keeps its chosen version from the moment it is resolved
  until the read ends: the version is pinned, so a version removed by
  retention in between cannot be mistaken for "the row did not exist yet" —
  the indexed keyset seek included. Below the kept history it is refused,
  never silently incomplete.
- A table that keeps only the current version records its history floor in
  blocks of 1024 versions, and writes nothing extra while the floor advances
  inside one block. After a restart the persisted block ceiling is used
  directly as the floor: it can stand above the exact removal point, so
  until the version count catches up an explicit `AsOf` read of a point
  inside the last partially-used block — even one the previous run
  answered — may be refused. `Latest` reads are unaffected.

### Purged and deleted rows stay gone
- Fixed: the `history()` documentation claimed deleted rows appear with
  their past versions. `history()` covers live rows only; a deleted row's
  past versions are visible only through `AsOf` reads.
- Fixed: `asOfTimestamp` resolves to the newest version stamped not after
  the given time, so with a server clock set back (NTP correction) changes
  written in between, with later timestamps, can appear in the answer.
  Documented in the OQL guide; prefer `asOfVersion`.
- Fixed: `PurgeHistory` reported `purged: N` even when the log transfer of
  the purge had failed, so the operator believed erased data was done.
  It now returns an error when the transfer fails, and the purged version
  is remembered as a durable per-table watermark so an ordinary
  subscriber with `from_version` receives a required `Gap` frame at that
  watermark — retried like an event frame, ending in `Closed` once
  accepted — instead of events for rows that were deleted and purged (debug-level
  logs for subscribe and unsubscribe). The same watermark limits
  reclamation: writes above it remain for a later purge.
- Fixed: a cancelled purge or replay could leave stale history-floor or
  subscription-cutoff values that overwrote newer ones. Purges now judge
  supersession by same-row replacement timestamps.
- Fixed: on a storage backend that applies a transaction operation by
  operation, a reclaimed version could land while its history-floor update
  did not. After a restart, reads inside the lost floor were answered
  incompletely instead of refused; the durable order now holds there too.
- Fixed: the purge watermark could sit in a write-back buffer and be lost
  when the server was killed, letting a restarted server replay purged
  rows' events to subscribers. It now reaches the backing store before any
  version is removed.
- Fixed: cancelling an in-flight reclamation could leave the reclaimed
  row's stale copy visible in the overlay or its record cell behind, so a
  later sweep could resurrect a deleted row on a current read. The whole
  removal — storage batch, timestamp index, overlay and cell cleanup —
  now runs as one owned task that survives cancellation, and a tombstone
  is only reclaimed once no older undrained copy of its row remains.
- Fixed: `PurgeHistory` judged a version's age by the newest timestamp
  anywhere in its row's history, so a clock set back could reclaim a
  version whose own replacement was newer than the cutoff. A version is
  now removed only when its IMMEDIATE successor among the versions the
  log still holds proves the cutoff, and a purge removes one unbroken run
  from the oldest version, stopping at the first version that has to stay
  — including when a fresh historical read makes an in-flight batch come
  back short; while the history, the
  cutoff and the protections are unchanged, repeating the same purge
  cannot cut deeper through the gap an earlier purge left.
- Fixed: a subscription `Gap` frame could be dropped when the client's
  queue was momentarily full and did not advance the stream. Gaps are now
  required frames: retried with backpressure and delivered once, in
  sequence.

- Fixed: a low-level dropped table could be recreated without a store ID
  and attach to the old registration's retained history. When that legacy
  history exists, recreation now gets a fresh store identity; the old
  physical history remains retained but is not reattached.

### Memory budgets are shared, not first-come
- Fixed: one account with 16 signed-in connections could hold the whole
  256 MiB request-body budget, so large requests of other accounts were
  refused. Charged request bodies now also count against the account's share
  of the budget (1/16 of the cap): one account can no longer take the whole
  ingress budget, and HTTPS REST requests are charged before their body is
  read, the same as the stream transports.
- Fixed: one session that stopped reading its replies could hold the whole
  reply byte budget, so other sessions waited behind it. A session now gets a
  bounded share of the reply budget (half of the cap) and a second session
  still gets its reply in time. This is a per-session share, not a per-user
  quota: one account spread over many sessions still holds a proportional
  part of the budget.
- Fixed: subscription pushes left their exact framed bytes uncharged while a
  sink refused them, so a frame could be re-serialized and re-reserved on
  every retry attempt. The reservation is now made once, up front, under the
  session's reply share and counts continuously from the first enqueue
  attempt through queue retries until the write completes or the queued
  message is discarded; a retry keeps the same prepared frame and charge. If
  the reservation cannot be made, the frame is dropped immediately and the
  existing slow-consumer shutdown path runs (terminal notifications remain
  best-effort). The queue-full retry bound is unchanged: at most 100 attempts
  with 5 ms between attempts — 495 ms of retry sleep per frame, plus
  executor scheduling latency. Temporary framing/encoding allocations stay
  outside the ledger, as before.
- Breaking: a configured `security.query_limits.max_inflight_response_bytes`
  smaller than twice `max_result_size_bytes` is refused at boot with a
  validation error. The old rule (at least one max-size response) let the
  first session's reply occupy the whole budget for its lifetime; the new
  rule keeps the other half available to competing sessions. Shipped
  profiles (at least 4×) are unaffected, and an explicit `null` (unbounded)
  stays accepted.
- Fixed: a parked point read (`GetRecord`) and a cursor page fetch waited
  without a deadline, so a stuck reader could hold them indefinitely. Both now
  give up after a bounded wait instead of blocking the connection.
- Fixed: when a finalized reply (a subscription acknowledgement in
  particular) encoded larger than its upfront estimate, the difference was
  added to the reply budget unconditionally — past the cap and past the
  session's share. It is now charged only when both have room; a reply that
  cannot fit is refused `server_busy`, removes this request's subscription
  reservations (no grant is emitted for a subscription that no longer
  exists), and stashes nothing. A batch with writes keeps its full
  reservation from the start, so a committed write is never refused here.
- Fixed: `$cond` filters in aggregate inputs, grouped projections and HAVING
  could compile repeatedly. They now compile once per query. Converting
  grouped results to numeric output slots no longer recompiles projection
  filters.

### Follower receipt: proof-commit failure now fails the repo closed
- Fixed: when the durable proof that a failed follower batch's allocated
  versions were never written could itself not be persisted (plain commit
  failure, or an uncertain commit whose read-back cannot prove the
  versions), the pipeline previously returned the ambiguous original
  storage error while keeping the repo writable. It now parks the armed
  guards, fences the repo's direct MVCC writes, and fails with the typed
  `RepoRequiresReopen` error naming the repo and the proof failure — no
  recovery runs against the unproven state; a reopen resumes cleanly.

### Replication detach (confirmed/unconfirmed drop) durability
- Fixed: the UNCONFIRMED drop no longer silently skips detachment of a
  destination it is the last owner of: confirmed and unconfirmed drops now
  route the detachment through the SAME serialized receipt-worker abandon
  job. The unconfirmed form refuses ambiguous follower state (unresolved
  parked versions, a write reservation, an outstanding receipt) with the
  typed `replication_destination_quarantined` error and keeps the binding;
  a healthy destination keeps its old no-detach behavior.
- Fixed: allocations proven never written (a follower batch that fails
  before its Prepared commit) now record durable exact per-version proof
  (with a non-regressing version floor, so the ids are never reused), and
  the abandonment certifies such holes only from that proof — an
  unexplained journal hole fails the drop closed instead of being silently
  skipped.

### The history of a table tells what it no longer has
- Fixed: `max_count` and `min_count` counted the current version, so one old
  version fewer than asked for was kept. They count old versions only.
- Fixed: the age of a version (`max_age_secs`, a purge older than a point) was
  counted from the time it was written, so a value that had just been replaced
  could go at once. It is counted from the time it was replaced.
- Breaking: a read as of a version or a time whose history has been removed
  answered without the rows, as if they had not existed. It is now refused with
  `as_of_below_history_floor`, unless a snapshot holds that version. Each table
  keeps this floor. A data directory written earlier opens with no floor: what
  was removed before is not known, and the floor starts with the next removal.

### Long reads keep the rows updated under them
- Fixed: a read outside a transaction that ran longer than about half a minute
  could silently leave out rows updated after it began: missing from the answer,
  and from counts and sums. The same held for a read as of a version, and a row
  rewritten twice during a short read could be left out too. Old versions now
  stay while a read that needs them is running.
- Fixed: the memory held by commit records of serializable transactions grew
  until a restart.
- Fixed: `shamir_gc_runs_total` and `shamir_gc_entries_deleted_total` stayed at
  zero.

### A quarantined subscription can be dropped on purpose
- Fixed: a quarantined (`resync_required`) subscription could never be
  dropped, so its stale replica data was locked away forever in the old data
  directory. `DROP SUBSCRIPTION` now accepts an explicit confirmation: the
  wire field `confirm_quarantine` (default `false`), the Rust builder
  `.confirm_quarantine()`, `{ confirmQuarantine: true }` in the TypeScript
  and Node clients, `--confirm-quarantine` in the shell. Without the
  confirmation the drop stays refused with
  `replication_destination_quarantined`.
- Breaking: Rust code that constructs `DropSubscriptionOp` as a struct
  literal must now name the new `confirm_quarantine: false` field. The wire
  format is unchanged for existing senders: the field is optional and
  defaults to `false`, so an unconfirmed drop from an older client is
  refused as before.
- With the confirmation the drop releases every destination the
  subscription covered (each repository becomes an ordinary one, unless
  independently quarantined by another subscription). Its data stays on
  disk and reads as ordinary data, but nothing proves it current: verify
  it against the source before promoting it. The follower's seed
  provenance (receipt, bookmark) is detached, so the repository cannot
  `Resume` again. The replacement seed is still installed into a NEW
  follower data directory.
- Documented: publications do not filter what a leader serves (a pull needs
  only the `replicator` role and read rights on the repository), and
  deleting a publication stops no replica at once.
- Documented: `leader_epoch` is always `1` from a production leader; the
  lineage/history-epoch identity fence is what stops a stale source. The
  replication lag metric is the value observed at the last successful pull
  and does not grow during an outage; the stream state is covered by the
  `ShamirReplicationStreamDown` alert and
  `shamir_replication_lag_versions`.
- Documented: a follower without a seed cannot take tables whose `unique`
  or foreign-key rules need an index; the seed export refuses foreign-key
  (and `references`) rules outright and excludes the indexes such rules
  need; the leader tracks a nominal 1024 live-replica slots per repository
  (600 s each, concurrent starts may overshoot)
  with no per-account quota.
- Fixed: a confirmed DROP finishes outstanding apply before detaching.
  Unconfirmed DROP refuses even when only a pending quarantine claim
  survives a lost catalogue row.
- Fixed: when SEVERAL subscriptions bind the same repository, dropping one
  of them removes only its own binding: no detach, no receipt release. While
  a remaining binding's interrupted apply leaves an unresolved reservation,
  ordinary writes of the repository stay blocked and its unconfirmed DROP is
  refused. The LAST confirmed DROP finishes the interrupted receipt first —
  applied versions and a verified journal suffix survive, allocations proven
  never written settle as aborted — then retires the repository's seed
  provenance, and ordinary writes work again.
- Changed: a leader now distinguishes missing identity-fence support
  (`unsupported_operation`) from a quarantined source (`resync_required`
  or, at the final Pull check, `replication_destination_quarantined`).
  Diagnostics can tell the three refusals apart.

### Replication: a schema mismatch on a follower no longer quarantines it
- Fixed: a change for a table that the follower lacks, has indexed or keeps no
  versions of put the whole subscription into quarantine (`resync_required`,
  reads refused, new seed needed), with "journal gap" as the reason. The
  subscription now stops in the state `schema_refused`; reads go on, the status
  names the table and the index, and `Resume` continues after the repair.
- Breaking: `CREATE INDEX` on a repository that is the destination of a
  subscription is refused (`replication_destination_bound`).
- Fixed: the guide told to `DROP` a quarantined subscription, which the server
  refuses; it now describes the recovery that works.

### Replication: a read failure is not a journal gap
- Fixed: a follower could mark its subscription `resync_required` and refuse
  reads, although the leader's journal was intact: after a large transaction, or
  after one failed read of the journal on the leader. The leader now answers
  with an error, the follower retries, and it stops only at a gap the leader
  confirms.
- Fixed: a page of changes is now measured as sent, so it fits one reply; after a
  failed pull the follower asks for fewer events.
- Fixed: `changes_since` answers a failed journal read with an error instead of
  `gap_at`.
- Limit: one transaction whose journal event is larger than a reply (16 MiB)
  still cannot be replicated; the subscription says so in its status
  (`KNOWN_LIMITATIONS.md`, section 5).

### Reads through indexes check the row
- Fixed: `min` and `max` over a sorted index could fail with "not found" or
  answer the new value of a row changed at that moment.
- Fixed: a functional or full-text search without other conditions could return
  a row that no longer matched it.
- Fixed: a covering index could return outdated or deleted rows, above all after
  a restart. Such reads now fetch the row when its version is not known.
- Fixed: in a `pessimistic` transaction, vector, full-text and functional search
  did not see the transaction's own inserts, changes and deletions. It now
  answers as in a `snapshot` transaction, by scanning the table.
- Fixed: `count(*)` answered by an equality index counted its entries, so a
  row deleted at that moment still raised the count, and a count of zero could
  stay above zero. Each counted row is now read and checked against the
  condition; a count through the index stays a count through the index.

### Multi-line text in `like`, and waiting for one's own write
- Fixed: `%` and `_` of `like` and `ilike` did not match a line break, so rows
  with multi-line text were silently missing from reads and left out of updates
  and deletes. They now match it, as in SQL. A condition under `not` matches
  correspondingly fewer rows. `regex` is unchanged.
- Fixed: `WaitForVisibility` was refused to a user who has rights on a table but
  not `r` on its repository. It now needs `r` on the repository, or `r` or `w`
  on one of its tables.

### Vector indexes and rows they cannot take
- Fixed: one row with an empty list, a list of another length or a number
  outside `f32` could leave the vector index failed after a restart, with every
  similarity query refused. Rows already stored this way are now left out of
  the index, counted in the log, and the index opens.
- Breaking: an insert, or an update of the indexed field, with a value that is
  not a list of exactly `vector_dim` finite numbers is refused. A row without
  the field, or with null, is accepted as before.
- Fixed: every update of a row indexed its unchanged vector again.
- Fixed: with `sq8`, a very large coordinate could make searches return
  arbitrary rows. Such an index now stays on `f32`.
- Fixed: `f32` compaction of production indexes now fires when the deleted
  ratio reaches the threshold and either the minimum live rows or the minimum
  tombstones are present — the old live-count veto let deletion churn pile up
  in the graph and in memory indefinitely.
- Fixed: the commit-path trigger runs compaction and the background snapshot
  under one shared reservation, so a racing trigger can no longer silently
  drop the post-compaction snapshot. The reservation is not a success
  guarantee: a snapshot that fails is left to the ordinary snapshot path.
- Fixed: indexes configured for `sq8` quantization are skipped by the
  background compaction trigger. The quantizer refits from the source while
  the live set is scanned into the compaction target, and that fitting race
  could lose vectors; such indexes keep their tombstones until a safe
  compaction path exists.
- Fixed: a filtered vector search over an `sq8` index missed rows whose
  quantized code was missing; such rows now fall back to their `f32` vector.
- Fixed: while an `sq8` index is still completing its fit (rows are being
  migrated to quantized codes), a filtered search answered from the
  partially built quantized graph and could miss rows that had no code or
  no graph entry yet. During that window co-filter scores the allowed rows
  directly instead of walking the incomplete graph.

### `update` and `delete` by condition are bounded
- Fixed: one `update` or `delete` over a large table loaded every matching row
  into server memory before any size limit applied.
- Breaking: a statement whose matching rows (with the child rows of foreign-key
  actions and the rows already staged) exceed `max_tx_bytes`, or 64 MiB, is now
  refused with `tx_too_large`, also a `delete` that used to succeed. Split it by
  a narrower condition.
- Fixed: the scan of such a statement now stops at the execution deadline and
  on cancellation.

### Memory of requests is bounded
- Breaking: a request holding more than 2,097,152 values (every number, string,
  key, list and map counts as one) is refused with a validation error before it
  is decoded. Split a larger bulk insert into several requests.
- Fixed: the memory of request bodies had no server-wide bound. Bodies above
  64 KiB now share 256 MiB; a request that gets no room within 30 s, or whose
  body does not arrive within 30 s after it got room, loses its connection.
  Over WebSocket the message is received before it is counted.
- Bodies above 1 MiB are decoded without holding up other work of the same
  runtime thread.

### Limits of subscriptions, cursors and patterns
- Breaking: one subscription may name at most 64 sources and take at most
  256 KiB encoded; the query of a cursor at most 256 KiB. Larger ones are
  refused with `validation`. Before, the server kept them without a limit.
- Breaking: a cursor now ends 10 minutes after it was opened, however often it
  is fetched (`cursor_expired`); `security.cursors.max_lifetime_secs` sets it.
- Breaking: one request may use at most 64 different `regex`/`like`/`ilike`
  patterns of 128 KiB in total; equal ones count once.

### Full-text search: punctuation and long queries
- Breaking: `stemmed_*` indexes now cut words at punctuation, not only at
  spaces, so `cats,` is found by `cat` and `the,` is a stop word. Existing
  `stemmed_*` indexes must be dropped and created again: their old entries are
  not converted, and nothing marks an old index as such.
- Breaking: a full-text query may hold at most 1024 different words; more is a
  `validation` error.
- Fixed: a word repeated in a query was read from the index once per repeat.
  A ranked search now holds one word's entries at a time.
- Fixed: the BM25 inverse document frequency could go below zero when a stale
  document counter disagreed with the postings, making a term lower a
  document's score. It is clamped at zero now.
- Breaking: The `unicode` tokenizer now retains an attached U+0301 instead of
  splitting a word there. Drop and recreate affected `unicode` indexes.
- Fixed: a vector search with a query of the wrong length or containing NaN
  or infinite coordinates now fails with a clear validation error instead of
  returning arbitrary or empty results.
  Pessimistic reads validate before locking candidate rows.
- Fixed: vector search results are ordered by a total order over distances,
  so NaN or equal distances can no longer break the ranking.

### Catalogue and access rules
- Fixed: a disk repository whose store or journal directory was gone was created
  empty at start and served as if it held no rows. It now stays closed, with the
  reason in the log, and the others open. `doctor --apply --accept-loss` accepts
  the loss. Repositories created earlier open as before.
- Breaking: `List Indexes` answers `unknown_table` for a table closed to the
  caller, as for a missing one (it answered `access_denied`).
- Fixed: beginning a transaction told of a repository's quarantine to a caller
  without rights on the repository.
- Breaking: a user who owns objects is not dropped until they are handed over.

### Function calls under load
- Fixed: when too many functions ran at once, further calls failed with an
  instantiation error and writes to tables with a WASM validator were refused as
  if the validator were broken. A call now waits for a free place within its own
  deadline, and a refusal carries the code `server_busy`, which may be retried.
- Breaking: at most 64 root calls, 32 nested calls and 32 validators run at
  once per engine, and all their instances share 2 GiB of memory. A nested call
  that finds no free place is refused at once.
- Breaking: the per-batch scratchpad written by a function is bounded (16384
  keys, 64 MiB, 1 MiB per value), and every value a function hands to the server,
  including its result, is limited to 1,000,000 elements and 256 levels.
- The stack on which a function's database operations run is 4 MiB (was 2 MiB).

### Service installation
- Breaking: `service install` refuses when the program, the configuration or a
  folder above them can be changed by someone who is not an administrator. It
  names each path and the reason. The configuration file must exist.
- Breaking: the Windows service runs as `NT SERVICE\shamir-server`, not as
  `LocalSystem`. `data_dir` (and `logging.file`, if set) must be absolute; other
  folders the server writes to need a grant for that account. Reinstall an
  existing service to move it.
- Fixed: `--user` was silently ignored on macOS, BSD and Windows. It now takes
  effect on macOS and FreeBSD and is refused where it cannot.
- Fixed: paths with special characters are escaped in the unit, plist and rc
  script.
- Breaking: the Windows service no longer accepts `--bootstrap-password` on its
  command line.

### Release and CI
- Fixed: on a platform without its file the Node binding asked for packages the
  project does not publish. It now loads only its own files and names the
  unsupported platform in the error.
- Advisories of the npm lock files are checked (production dependencies block),
  and `cargo audit` / `cargo deny` also read the lock files of `tools/`.
- A release is made only in the project repository, never replaces an existing
  one, and is a pre-release only when the tag has a suffix.
- The systemd units narrow the privileges of the service further.
- Breaking: the container image runs as UID 10001 instead of 1000. Change the
  owner of a mounted data directory before starting the new image.
- Fixed: a release by tag would have stopped: the check for the version heading
  of this file could not match, and the release expected signature files that
  the signing tool does not write. A release carries a `.bundle` per archive, as
  `deploy/VERIFY.md` describes.
- A release build restores no shared CI cache.
- Fixed: the release notes preamble said that there is no online backup.
- The performance runner guide names the settings that protect a self-hosted
  runner of a public repository.

### Search indexes rebuilt at open see the rows
- Fixed: a vector index without a usable snapshot (never written yet, damaged,
  or of an older format) came back empty after a restart, or with only the
  latest changes. Queries answered without an error.
- Fixed: ranked full-text search gave other scores, and could give another
  order, after a restart.
- Fixed: after a crash, a row recovered from the journal could be missing from
  vector search and from the ranked statistics.
- Fixed: the same for a regular or unique index that the open builds itself,
  after an interrupted rename or a format upgrade. An interrupted rename could
  also leave the index built over the wrong fields.
- A unique index that this repair finds holding duplicate values no longer
  keeps the repository from opening: writes of its fields are refused and the
  log names it. Remove the duplicates, drop the index and create it again.
- A restart after a clean stop repeats none of this repair; after a crash it
  runs once for the writes not yet covered.
- Nothing to do for search indexes: they are rebuilt correctly at the next
  open. A regular or unique index already damaged this way has to be created
  again.

### Indexes forget a write lost in a power cut
- Fixed: after a power loss, two rows could share a unique value. With the
  default `buffered` durability the index could keep the changes of a delete or
  update that did not survive: the old row was back, but not in the index.
- Fixed in the same way: the unique value of a lost insert was refused as taken,
  and a vector search could miss a row or rank a lost one.
- Fixed: the change journal could serve an event of a lost write, and after a
  second power loss the repository could refuse to open.
- Creating, renaming, dropping or repairing an index, and renaming a table, now
  wait for the write-ahead log to reach the disk first. A table rename could
  store a write the log had not, and leave its unique value taken.
- Repositories written by an earlier version open as before; damage already in
  them is not repaired (create the index again).
- Unsupported: opening a repository with a build from before this change after
  this one has written to it, and then with this one again. As before,
  pre-release versions have no in-place upgrade or downgrade.

### Writes not yet moved into the table store
- Fixed: an online export failed with an I/O error, and a replica seed or the
  catalogue check could fail, when several rows were committed just before it.
- Fixed: after a table without a store id (created by an early build) was renamed
  or dropped and a new table took its name, a late write of the old table could
  appear in the new one.
- A table rename copies rows only after the write-ahead log is on disk.
- Fixed: a read of the state at a point in time, made right after a
  transaction, could return the state before it, or fail with "no committed
  version" on a new table.
- Fixed: after a restart, transactions still in the write-ahead log were given
  the time of the restart, so a read of the state at an earlier time missed
  them, and history kept by age was kept too long.
- Fixed, for programs that embed the engine and call its history collection: a
  repeated read could return the value before the last commit.

### A new directory survives a power loss
- On Linux a folder that had just been created (the data directory, a database
  or repository, the WAL, the folder of a new table or index inside the storage
  backend) could vanish in a power cut, with a commit already acknowledged as
  synced. The backend did not report it: the database opened and the table came
  back empty. Each such folder is now synced into its parent before it is used,
  and again when it is next opened; a failed sync of a new folder fails the
  operation.

### A write lost in a power cut stays lost
- Fixed: with the default `buffered` durability, a write that was absent after a
  power loss could appear again once later writes were made, and a transaction
  over two tables could come back in part. The table store now receives a commit
  only after the write-ahead log of that commit is on disk. No fsync is added per
  commit; the background move into the store waits for the log's own fsync, so
  it runs a fraction of a second later than before.

### One form of `tx_id` and `abort_code` in the JavaScript clients
- Breaking: in every reply of the TypeScript and Node clients `tx_id` of a
  transaction is a `bigint`, also when small, and `abort_code` is a `number`.
  Before, the Node client gave `7` or a `bigint` by size, and `abort_code` came
  as a `bigint` from the TypeScript client, so `===` against a constant failed
  without a word. Compare with `7n`, and convert `tx_id` before
  `JSON.stringify`. A reply with an `abort_code` above
  `Number.MAX_SAFE_INTEGER` is refused as malformed.
- Breaking: in the same way `snapshot_version` and `commit_version` are a
  `bigint` in every reply of both clients, also when small: opened and committed
  transactions, the transaction of a batch or an error, receipts, and the
  `commitVersion` of a subscription push. Before, a small value came as a
  `number` from the Node client and in places from the TypeScript client, and the
  declared type was `number | bigint`. Compare with `9n`, not `9`.
- Breaking (Node client): `visible_through` and `blocking_version` of a pending
  visibility are always a `bigint`, as in the TypeScript client; a small value
  came as a `number` before.

### Documentation site
- New: the sources of a documentation site (`website/`), built from
  `docs/guide-docs/` in English and Russian, with search. CI builds it and checks
  its links; it is not published yet.

### Slow-query log
- Fixed: a slow `Execute` that was refused or cancelled, for example
  `server_busy` after waiting for the response budget, left no slow-query line.
  Every `Execute` over the threshold now writes exactly one, and `outcome` names
  the refusal.
- Changed: `elapsed_us` of an `Execute` is measured from its arrival, so waits
  count. A slow `AsOf` visibility timeout of `TxExecute` or a cursor request is
  no longer logged as `ok`.

### Replacing a stolen server identity key
- Added: `shamir-server replace-server-key` (server stopped) for a copy of the
  server identity key in the wrong hands. Before, only a new data directory got
  a new key. It stores a new key at once, with no overlap with the old one, and
  replaces `server_secret`, `lockout_secret` and the ticket key. Passwords,
  login keys and data stay.
- Breaking: after it, every client, shell profile and follower refuses the
  server until it is given the new pin, which the command prints. Failed-login
  counters and account lockouts start again.
- The audit-log chain key is not replaced, and backups made earlier still hold
  the old key.

### Power-loss test
- Added: a weekly Linux check that drops unsynced data under the running engine
  and verifies what survives. Until now the crash tests only killed the process,
  which cannot show a missing fsync. What it does not cover is listed in
  `docs/guide-docs/KNOWN_LIMITATIONS.md`.

### Idle write threads
- Changed: each store that had written kept its own write thread until it was
  closed, about two per table, so a database with 1000 tables held about 2000
  threads, almost all asleep. A write thread now ends after 10 s without a write
  and the next write starts a new one. A store that could not start its thread
  refused writes until it was reopened; the next write now tries again.

### Stop during the start
- Fixed: a stop (`docker stop`, SIGTERM) that came while the server was starting
  was lost in a container, and the server ran until it was killed. The stop is
  kept: the server finishes its start and then shuts down in order. Outside a
  container, too, where such a stop ended the process in the middle of the start.

### TypeScript client types
- Fixed: `DdlOpState` and `DdlOpKind` declared `{ kind: 'succeeded', ... }`,
  while the client returns `{ succeeded: { completed_at } }` and a plain string
  (`'in_progress'`, `'other'`) where there are no fields. Code that read
  `state.kind` never matched. A failed operation carries `fault`, not `detail`.
  No run-time change.
- Fixed: integers of replies declared as `number` can be `bigint`: query
  statistics, pagination counters, `estimated_rows` and `execution_time_us`.
  `abort_code` was declared a `string`; the form of the integers of a
  transaction is described above.
- Fixed: `batch.execute(client, db)` and `ApplicationMigrationClient` did not
  type-check with the client of the Node package. `execute` now returns the
  reply type of the client it is given.
- Breaking (TypeScript types only): code that used these replies as `number`,
  or read `.kind` of a DDL state or kind, no longer compiles.

### Node client types
- Fixed: the published TypeScript declarations of the Node client typed most
  results as `object`, `any` or an untyped record, so `execute`, `txCommit`,
  `addAuthKey` and others needed casts. They now describe the replies: batch and
  cursor results, committed transactions, receipts, subscription pushes,
  operator, DDL and backup status, activity, shape statistics and login keys.
  No run-time change.
- Breaking (TypeScript types only): `TransactionInfo` has no index signature
  any more, `CancelOutcome` and `SessionAuthError.code` are literal unions, and
  casts written for the old loose types may no longer compile.

### A failed write no longer costs the row's committed value
- Fixed: when a single write, a batched write or a delete failed inside the
  storage log, the background cleanup of old versions took the failed
  version as the newest and destroyed the row's last committed value, in
  memory and after a restart. The cleanup now never removes the newest
  version the log actually holds for the row.

### Long reads and the runtime
- Fixed: `DISTINCT`, `HAVING`, the ordering of `GROUP BY` keys and the sort of a
  history read held a runtime thread over many rows. They now yield or run on
  the blocking pool.

### Start with many repositories
- Changed: repositories open up to four at a time instead of one after another.
  A repository that fails to open still refuses the start with the same error
  (the first one in catalogue order); the others are opened to the end first and
  any further failure is logged.

### Client guides
- Fixed: several examples of the Node and Rust client guides did not type-check
  or compile (a missing import, the wrong option type for a reconnect by state, a
  match on `ConnectionClosed` with one field). CI now checks every example of
  both pages. The Node guide says which Node versions can `require`
  `@shamir/client`.

### Functions, operation and alerts
- Fixed: a `db_execute` or other database request of a function ran under the
  limits of an embedded caller. It is now held to the server's limits on the
  request that called the function; a result over the size limit is refused.
- Fixed: a corrupt `schema_validator_id` was silently replaced by a schema
  change. The change is now refused with an error that names the table.
- Fixed: slow `TxExecute` requests, cursor openings and cursor fetches were
  missing from the slow-query log.
- Fixed: a hung online backup kept the server from stopping for minutes. After
  the shutdown deadline it now gets 5 seconds; the unfinished copy has no
  manifest.
- Fixed: `/healthz` did not answer for a moment between boot and the start of
  the main observability port.
- Changed: the start warns when the previous stop was not clean.
- Added: `shamir_log_lines_lost_total`, and alert rules for lost audit events
  and for connections refused at the limit of one address.
- Changed: `service install` writes a systemd unit with the protections of the
  packaged one (`ProtectSystem=full`, since the data directory is not known).

### Corrupt rows, the journal of an idle repository and byte accounting
- Fixed: a row that could not be decoded took a place on a page of a snapshot or
  index read. The page came back short, and a cursor could end early with rows
  left. Such a row is now dropped before the page is cut and is still reported
  in `corrupt_records`.
- Fixed: a repository that received no write after a restart never cut its
  changefeed journal to the retention limits.
- Fixed: the response byte budget did not count the rows an `AS OF` read with
  `order by` and `limit` holds, or the value `min`, `max`, `first` and `last`
  keep for a group.
- Fixed: a long read, sort, grouping or history purge kept its runtime worker
  until it finished. It now yields between batches, and a large sort runs on
  the blocking pool.
- Fixed: the keyset fallback of an `AS OF` read did not charge the rows it
  holds, and a history read with `where` dropped a corrupt row in silence.
- Breaking: text with `_` (`"1_000"`) is no longer read as a number when
  compared, looked up or cast.
- Fixed: `DISTINCT` compared two sets by the order of their members. A set is
  now compared by members and is no longer equal to a list.
- Fixed: a decimal written through the embedding API was indexed differently
  from the stored row, which left stale index entries behind.
- Fixed: a transaction that moved a unique value from one row to another could
  lose the entry when an index was created before its commit.

### Commits, the response byte budget and idle repositories
- Fixed: every commit stored two recovery markers under one lock of its
  repository before it answered. They are now stored once per background pass.
- Fixed: a batch reserved its whole `max_result_size` out of the shared byte
  budget before it ran, so a few dozen batches shut out all others. A batch that
  only reads now starts small and grows with its result; a batch with any write
  — including one nested in `for_each` — keeps its full reservation from the
  start, so a committed write is never failed for the budget. A read
  whose result does not fit in the budget is answered `server_busy` at once.
- Fixed: every idle repository woke 20 times a second; it now backs off to once
  in 10 seconds.
- Fixed: each idle repository on disk woke four times a second to sync a write
  log nothing had been written to. It now sleeps until there is something to sync.

### Loading, subscriptions and clients do less repeated work
- Fixed: a login of a user with rights on single tables read the whole table
  catalogue once per repository. It is read once per login.
- Changed: an insert decodes each row once instead of two or three times, and
  `on_conflict` no longer searches all claimed unique keys for every row.
- Changed (Rust, TypeScript, Node): a request whose field names are all known is
  translated once. The closure of `execute_named` then runs once, not twice.
- Fixed (Rust, TypeScript, Node): a filter on a field nobody wrote made a
  read-only user ask to register it on every request, and the TypeScript and
  Node clients downloaded the whole dictionary each time. The refusal is
  remembered and only the new dictionary entries are fetched, which is how a
  name registered by someone else is found.
- Changed: the snapshot of a large vector index is rewritten after 5 % of its
  live vectors changed (at least 10,000), so bytes written per insert no longer
  grow with the index. An open after a crash replays up to that much.
  `SHAMIR_VECTOR_SNAPSHOT_DELTA_THRESHOLD` still sets the number as given.
- Changed: subscriptions of one repository share the decoded journal page of a
  commit (bounded to 16 MiB). Rights are still checked per subscription.
- Docs: the published performance numbers name the build they come from, a
  functional index is not rebuilt on open, and the capacity guide carries no
  unmeasured figures.

### Documents say what the server does; unused code removed
- Fixed: the compromise instructions named commands and flags that do not exist.
  They now list what an operator can do today; there is no command that changes
  the server identity key or the other server secrets.
- Fixed: the threat model, the implementation guide, the replication guide and
  other pages promised protections, metrics and behaviour that are not there.
  New: one table of error codes (`docs/guide-docs/reference/ERRORS.md`).
- Fixed: on Windows an access entry of an unknown type on a directory was
  skipped by the offline commands; it now counts as write access by others.
- Fixed: the TypeScript and Rust client archives carry the licence files.
- Breaking: the embedded Rust API lost `shamir_db::api` and the unused
  role-matrix `SessionPermissions`. Unused dependencies are gone.

### Indexes and limits do the work they promise
- Fixed: dropping or repairing an `fts` or a functional index could remove the
  entries of a regular or a unique index of the same table.
- Fixed: a `unique` schema rule read the whole table on every insert although
  its index had answered. A unique index on the field now serves the rule too,
  and is enough to add it (and a `foreign_key`).
- Fixed: `eq` and `in` ignored a unique or a sorted index, so reads, updates,
  deletes, upserts and foreign key checks scanned the table. An upsert also uses
  a composite index on its key.
- Fixed: of two bounds on one field (`ts >= a and ts < b`) only one narrowed the
  index.
- Fixed: a `limit` was applied after every row found by an index had been read.
- Fixed: a page served through an index without `countTotal` reported
  `has_next: false` although more rows followed.
- Fixed: every short read from disk cost one more empty trip, and a first read
  of a row walked all its stored versions.
- Fixed: subscription caches of a repository with a low commit version were
  never cleaned once a busier repository had been served.

- Fixed: `sum`, `avg`, `count(*)` with a condition, `group by` and
  `order by … limit` without an index were refused with `result_too_large` once
  about 10 MiB of rows matched. The byte budget is now charged for what the
  answer holds: a group, or the rows of the page. `count distinct`, `median`,
  collected lists and other aggregates that keep their values stay charged for
  them.
- Fixed: `update` and `delete` by a range scanned the table although a sorted
  index covered it; `or` of indexed conditions and `like 'abc%'` over a sorted
  index scanned too.
- Fixed: every page of an unordered cursor scanned the pinned version from its
  start, and a point-in-time read looked every row up again. A later page now
  starts after the previous one; a `limit` stops the pass.
- Fixed: a select of fields that a row has none of failed a scan of the typed
  clients with a validation error; the row now comes back empty.
- Fixed: a pessimistic read locked every matching row of the table, also for
  `limit 1`. It now finds them through an index where one answers and locks no
  further than its page.

### One condition, one answer
- Fixed: `ORDER BY` over a column holding values of different kinds could fail the
  request and ordered them by chance. Kinds now order as in a sorted index:
  boolean, number, text, bytes (then lists and objects); a `NaN` is the greatest
  number. Breaking: a float and a decimal are compared exactly (`0.1` as a float
  is above the decimal `0.1`), and bytes are ordered by content.
- Fixed: `fts` under `or` or `not`, in a transaction, in the `where` of an update
  or delete and beside a vector condition compared words literally, so a delete
  could take other rows than the same select showed. It now compares them as the
  field's `fts` index does.
- Fixed: a functional index stored a missing field as `null`, so
  `computed(...) = null` answered differently with it. Drop and create such an
  index to remove the entries an earlier build wrote.
- Fixed: a vector inserted and deleted in one transaction stayed in the vector
  index.
- Fixed: `GROUP BY` and `DISTINCT` told objects apart by the order of their keys.
  Breaking: `DISTINCT` no longer merges bytes with a list of the same numbers.
- Fixed: a large integer written as text could match a row by a scan and not
  through an index, and a stored `float32` compared with a large integer was
  rounded.

### Replication, doctor and history
- Fixed: a storage failure during a replication seed check was reported as
  `seed_wrong_scope`, `seed_conflicting_binding` or `seed_incomplete_install`,
  and a profile that could not be read passed as "no profile". It is now refused
  with `seed_storage_failure` (`internal_error` over the network), and the cause is in
  the server log.
- Fixed: `doctor` compared only the number of index entries, so a wrong entry, or
  a missing one next to a surplus one, stayed unnoticed. It now compares every
  entry with the rows and `--apply` repairs `fts` and `functional` indexes too.
  A vector index is compared by the rows it holds, not by the vector values.
- Fixed: rows written by one commit share its commit time, and removing one row
  removed the time for all of them, so under retention by age the others stayed
  for ever. The time now goes with the last of them. Rows affected before this
  release are not repaired. An earlier build reads such a time as unknown.
- Fixed: a deleted row left its removal marker, commit time and memory entry
  for ever. They go once no snapshot and no retention needs them; rows deleted
  before a restart go with `PurgeHistory`.

### Changefeed journal
- Fixed (security): the changefeed journal was never cut, so the disk grew without
  end and deleted data stayed readable. It now keeps 7 days and at most 1 GiB per
  repository. New repository options
  `durability.changelog_retention_max_age_secs` and
  `durability.changelog_retention_max_bytes` in `CREATE REPO` / `ALTER REPO`.
- Breaking: a read or pull from a version that was cut now reports `gap_at`; a
  replica that far behind must be seeded again. Hello reports `journal_floor`.

### Rights on reading, subscriptions and names
- Breaking (security): `update` and `delete` need `read` on the table besides
  `write`, as `insert ... on_conflict` does. An `upsert` without `read` still
  runs and answers only with the value it was given: no stored field, no
  `_created`.
- Breaking (security): a subscription delivery runs under the operator's query
  limits; one that writes into a table it subscribes to is refused with
  `unsupported_operation`; a read-only node refuses one that writes.
- Breaking (security): a function that runs as its owner (definer or setuid) is
  refused outside the database it was created in. Functions stored before this
  release, or created through the embedded API, carry no database: replace them
  through a request to bind them.
- Breaking: `chown` of a function makes it `invoker` and clears `setuid`.
- Breaking: a function is called only by one who may traverse (`x`) the
  repository of the call; `tx_begin` needs the same. A closed repository answers
  as an absent one.
- Fixed: `tx_commit` needs what the batches of the transaction needed, checked
  again at commit, and no longer `write` on the database.
- Fixed (security): a refused cursor, a list of validators, an unknown function
  and a field lookup from a function no longer show what the caller may not see.
- Fixed (security): a function named `folder/name` needs `create` on the folder;
  `db_execute` from a function is held to the depth and alias limits of a frame.

### Waits without an end
- Fixed: while an index was built, no table of the repository that was not yet
  open could be read, and after a restart tables opened one behind another. Other
  tables are now opened while one is being built, and a schema change that waits
  for a busy repository no longer holds changes in other databases back.
- Fixed: `CreateCursor`, temporal reads and `PurgeHistory` could run for ever
  under a stream of writes. They wait only for the writes made before them. A
  connection dropped meanwhile no longer stops that work half way.
- Fixed: a WASM function that only computes held a runtime worker until it ended.
  It now yields every 100 ms.
- Changed: the server takes one worker thread per CPU core, at least four,
  instead of four. `SHAMIR_WORKER_THREADS` sets the number.
- Fixed: `/healthz` and the other observability routes answer while every worker
  is busy.
- Fixed: after a panic the background writer of committed data never ran again
  until a restart.
- Fixed: removing dropped data kept a backup from starting while an index was
  built in the same repository; a table rename waiting for writes could wait for
  itself until its 30 s limit.

### Protocol and client API before 0.1.0
- Fixed: an error reply of a newer server, with a fault code or a fault member
  unknown to the client, failed to decode. The clients now report the refusal;
  an unknown code reads `unknown_fault(N)`, is not retryable and leaves the
  outcome of a write unknown.
- Fixed: a request of an unsupported query language whose shape the server could
  not decode was answered `invalid_request`. It is `unsupported_query_version`,
  with the lowest supported version in fault member 8 and the highest in member 9.
- Breaking (Rust client): `ConnectOptions`, the other `*Options` structs and the
  public error and resolution enums are `#[non_exhaustive]`. Build options with
  `new(...)` and assign the optional fields.
- Breaking (TypeScript): `BatchRequest` no longer declares `interner_epochs` and
  `result_encoding`; the server refused both.
- The numbers of `wire-dictionary.json` are written where they differ from the
  declaration order, and CI refuses a removed or reused one.

### Requests that could exhaust the server
- Fixed (security): writing a reply has a time limit, 30 s plus the time the reply
  takes at 128 KiB/s; then the connection is closed and its share of the response
  budget is free again. A request waits for the budget 30 s at most: then it is
  refused with `server_busy`, with nothing executed.
- Fixed: one transaction whose journal entry was longer than 64 MiB (an `UPDATE` of
  a large table) closed the repository for writes until the process was restarted.
  It is refused alone with `tx_too_large`, and nothing of it is written.
- Fixed (security): operands nested in operands are refused before they are
  decoded, and an operand is held to the nesting limit of a frame.
- Fixed (security): `strings/concat`, `strings/replace`, `strings/reg_replace` and
  `arrays/join` refuse a result above 16 MiB with `out_of_range` before building
  it. `text/levenshtein` and `text/jaro_winkler` refuse texts whose lengths
  multiply to more than 16,777,216.

### Disk space
- Fixed: old versions of rows written by clients were never removed, whatever the
  retention of the table said, so the data directory and full scans grew with
  every `UPDATE` and `DELETE`. They go in the background now, about 40 seconds
  after the write.

### Upsert and foreign keys
- Fixed: an `upsert` that gave a parent row another key ignored `onUpdate`; the
  children kept the old one. It now follows the rule as `UPDATE` does.
- Fixed: an `upsert` inside a transaction did not see what the transaction had
  changed: a new key given twice made two rows, a row whose key had moved was
  found by the old key, and a deleted row was reported as missing.
- Fixed: a child inserted by a transaction could be committed after its parent row
  had been deleted or had got another key. The commit is refused with
  `tx_conflict`; a single insert is repeated by the server and then judged anew.
- Fixed: `onUpdate` reached the children only. Tables that refer to the changed
  field of a child follow now, to any depth.
- Fixed: `onDelete: restrict` held for the deleted row only. A row deleted by a
  cascade is protected too: the whole command is refused.
- Fixed: with an index on the foreign key a parent could not be deleted after its
  children in one transaction.
- Fixed: `cascade` and `set_null` passed over a child row that cannot be decoded.
  Every rule refuses the command now, as `restrict` did.
- Deleting or updating a few rows of a parent table finds them by an index; the
  foreign-key rules read the whole table before.
- Breaking: an `upsert` with an empty key is refused; it changed an arbitrary row.

### Two writers of one row
- Fixed (data loss): of two single `update` or `upsert` operations on one row at
  about the same time one was undone, although they set different fields, and an
  update could bring a deleted row back. The server notices that the row has
  changed and repeats the operation, up to ten times; then it answers
  `tx_conflict`.
- Fixed (data loss): an `UPDATE` in a `pessimistic` transaction that had waited for
  another one wrote the row as it was before the wait.
- Changed: a `pessimistic` commit is refused with `tx_conflict` when a writer that
  takes no locks has changed one of its rows.
- Fixed: `serializable` did not count what `UPDATE`, `DELETE` and `upsert` read:
  two transactions could swap values that one after the other would have made
  equal. One of them gets `tx_conflict`.

### Writes that changed the wrong rows or fields
- Fixed (data loss): an `upsert` of an existing row reset every field that has a
  schema `default` and was not given. A default now fills a field on insert only.
- Fixed (data loss): a null key of a parent row matched every child with a null
  reference. `CASCADE` deleted or re-keyed such children, `SET NULL` touched them
  and `RESTRICT` refused. A null references nothing.
- Fixed: inside a transaction `UPDATE` and `DELETE` picked rows by their values
  from before it, so a row the transaction had already changed was still found by
  its old value. Rows are now judged as the transaction sees them, and
  `DELETE … RETURNING` answers with those values.
- Fixed (data loss): a row found through an index is checked against the whole
  condition before it is returned, updated or deleted. After concurrent writes of
  one row an index entry can outlive its value, and `DELETE WHERE status = 'a'`
  could remove a row with another status.
- Fixed (data loss): two transactions that wrote one row at about the same time
  could leave index entries for a value the row no longer has, or none for the
  value it has. It took one update of an indexed field between the write and the
  commit of another transaction. Commits of one row now follow each other, and
  entries of every kind of index are planned from the value the row has then.
- Fixed: a row deleted by one transaction and updated by another comes back, as
  documented, but only the updated fields were indexed: it was not found by the
  others, and a unique value it held could be given to a second row.
- Fixed: an index created between a write and its commit kept the old value.
- Fixed: an `UPDATE` that removed a vector from a row left it in the vector index.
- Entries left by the older version stay: drop and create the regular, unique and
  sorted indexes of a table that parallel transactions wrote.
- Fixed: a journal that ends in zeros, as a power loss can leave it, kept the
  repository from opening. The zeros are cut like any torn tail.
- Fixed: a functional index answered for any function of its field: with an index
  on `lower(name)` a search for `upper(name)` found nothing.

### Running the server
- Fixed: the example of a daily backup in `deploy/README.md` could not work on a
  running server. It shows the built-in schedule now, and `restore` instead of
  copying files by hand.
- Fixed: `deploy/shamir-db.service` forbade executable memory, which stored
  functions need.

### Secrets on disk
- Fixed: when the one-time password of the first superuser could not be written,
  the account stayed without a known password. The file is written first now.
- Fixed (security): the one-time password and a generated TLS key were readable by
  other accounts of the computer for a moment, and for good when the change of
  the file mode failed. Both files are created with mode `0600`.
- Fixed: an error while an interrupted rename of a sorted index was finished could
  leave the index empty after the next start.

### Login errors, shell error codes, checked examples
- Fixed: the Rust client (and the Node binding through it) tries the next
  address of a host name only while the TCP connect itself fails. After an
  address answered, its error is returned, `ServerIdentityChanged` included,
  and the password is not sent to a second address.
- Changed: a login refused before the challenge (the server throttles logins)
  is retryable: `is_retryable()` in Rust, `retryable` on `LoginRefusedError` in
  TypeScript and Node. Their message no longer names fixed limits.
- Breaking: the admin shell prints the server's own code where it printed
  `server_error` (`unique_violation`, `tx_conflict`, `unknown_repo`, …), and
  `login_refused`, `rate_limited` or `primary_login_required` where it said
  `authentication_failed` for a refusal that is not about the password. A
  connection lost behind a sent write is `connection_lost`. Exit codes are
  unchanged.
- Added: every shell error says whether a repeat makes sense: `retryable` in the
  JSON record and in the text block. Rust: `fault_words` and
  `fault_is_retryable`.
- Fixed: the `HMAC required` errors of the TypeScript builders say what to pass.
- Fixed: examples of the guide that did not type-check or could not run
  (validator operations, `dropIndex` with `unique`, comparison of a `switchCase`
  value, `listTables` of another database) and the procedure builder example.
  CI now type-checks the guide pages and the examples in `examples/`.

### Settings, metrics, service and log
- Breaking: a misspelt key inside any block of the server settings is refused,
  naming the key and the block. It used to be ignored.
- Breaking: KDF parameters above what clients accept, a zero login timeout or
  transaction budget, and a public metrics address without
  `allow_public_metrics` are refused when the settings are checked.
- New: `shamir-server --config <file> check` checks the settings without
  starting the server.
- Fixed: the transaction and history-cleaning metrics were always zero. They
  are now read from each open repository and carry `db` and `repo` labels.
- New: refusals at the per-address connection limit are counted
  (`shamir_connections_rejected_per_ip_total`) and logged.
- Fixed: the slow-query line is written for failed batches too and names the
  user and the outcome; `timeout`, `unique_violation` and `result_too_large`
  have their own error codes in the metrics.
- Fixed: `/healthz` answers while the server is still recovering.
- Fixed: at `info` other libraries log from `warn`; the log file has no color
  codes and is reopened on `SIGHUP`.
- New: the start reports a one-time token that is unused and whose file is gone.
- Fixed: `doctor` goes on past a table it cannot open and reports it.
- Fixed: the generated service unit sets the file and start limits; the Windows
  service leaves a log and names why it could not start.
- Fixed: `declare_gap` no longer claims at start that it is not implemented.

### A damaged vector index file is an error
- Fixed: a damaged HNSW snapshot could end the server process, take memory for
  a number it only declared, or be read past the end of a buffer. Such a
  snapshot is refused and the index is rebuilt from the rows. A graph of
  another dimension than its index is refused as well.
- Fixed: on a processor with AVX2 and without FMA vector distances used
  instructions the processor lacks.

### Less room for a careless or hostile peer
- Fixed: before the login a WebSocket peer may send 128 KiB in all. A message
  was collected up to 16 MiB before its size was checked.
- Fixed: an address with a line break is refused by `http_fetch`.
- Fixed: compiled patterns of string functions take at most 256 MiB, and a full
  cache takes new patterns. A pattern longer than 64 KiB or larger than 2 MiB
  when compiled is `bad_regex`.
- Fixed: peers refused by the rate limit fill the audit log no faster than one
  record per minute, subnet and listener.
- Added: the metric `shamir_audit_events_lost_total` counts audit events that
  were not written.
- Fixed: a new data directory is open to its owner only (Unix). An existing one
  that other accounts can enter is named in the log. The systemd unit sets
  `UMask=0077` and `LimitCORE=0`.
- Fixed: TypeScript kept a field called `__proto__` as the prototype of the
  row, so its members looked like fields of the row.
- Fixed: Rust `FilterValue::from(QueryValue)` turned a value it could not convert
  into `Null` in release builds. It panics now; use
  `FilterValue::try_from_query_value` for values from outside.
- Documented: how to check the signature of a release, the real lockout rule
  and the 24 hours of a bootstrap token.

### Text search next to other conditions
- Fixed: an `fts` condition joined with others by `and` ignored its index. The
  table was scanned, words were compared literally and nothing was ranked: with a
  stemming tokenizer `captains` found `captain` alone, but not next to
  `lang = 'en'`. The index now finds the words, the other conditions filter what
  it found, and the best match stays first. `explain` names the index.
- Under `or` and `not`, in transactions, in updates and deletes and beside a
  vector condition words are still compared literally.

### An object from outside is not an expression
- Fixed (security): TypeScript and Node took any object with a `$` key for an
  expression. An application that put an unchecked value of a request body into
  a filter could be made to compare a field with itself: `filter.eq('token',
  {"$ref": "token"})` matched every row with a token. The same held for written
  values and call parameters.
- Breaking: an expression is made by a `filter.*` constructor only. A
  hand-written `{ $param: 'x' }`, `{ $fn: … }` and the like is refused; write
  `filter.param('x')`, `filter.fn(…)`. A copy of an expression has to keep its
  symbols (`structuredClone` and JSON do not).
- Added: [OQL](docs/guide-docs/reference/OQL.md) and
  [DDL](docs/guide-docs/reference/DDL.md) references.

### A refused batch cannot be half committed
- Fixed: a batch refused inside an interactive transaction could leave part of
  its writes staged, and a commit stored them (for example the children changed
  by `ON UPDATE CASCADE` while the parent update was refused, breaking the
  foreign key).
- Breaking: after a refused `tx_execute` batch that staged anything, further
  batches and the commit answer the new fault `tx_rollback_only` (111); only
  rollback is possible. A batch refused before it staged anything leaves the
  transaction usable. Clients name the action `rollback_and_restart`, not
  retryable. TypeScript and Node `db.tx` roll the transaction back.

### A follower survives what is not its end
- Fixed: a `default`, `auto_now`, `auto_now_add`, `foreign_key`, `scalar` or
  `transform` rule on the leader made every Hello and Pull fail and stopped the
  followers. Such rules are now part of the live schema digest; only a seed
  export refuses them. The digest of other schemas is unchanged. A seeded
  follower whose leader gained such a rule stops with `seed_wrong_schema`.
- Fixed: one repository the leader cannot describe no longer fails the Hello of
  the others.
- Fixed: an error reply to a Hello, or a Hello without the repository, marked
  the subscription `resync_required`; it is now retried.
- Fixed: a follower never reconnected after losing its connection to the leader.
- Fixed: one of several targets of a subscription could stop unnoticed; the
  status names it and the subscription is started again.
- Fixed: a healthy idle follower could report a stall.
- Fixed: a rejected replicated event was reported with the version of the first
  event of its batch. The events before the rejected one are now applied.
- Fixed: a configured (or learned) upstream pin is checked before the password
  is proven.
- Breaking: an upstream key mismatch no longer ends the subscription in
  `upstream_key_mismatch`; it is retried and shown at once in `status_message`.
- Fixed: a pull could open a session and run on it before a Hello.
- Fixed: a server answering with changing keys could be dialled without end.
- Changed: a follower with several configured keys retries under the one the
  leader presented last; beginning with a wrong one cost a login each time.

### Table rights reach the field dictionary; `$query` results are named by their producer
- Fixed (regression of the numeric field ids): a user given only some tables of
  a repository, without `r` on the repository, could neither read nor write them
  through any client. `r` or `w` on a table now gives the repository's field
  dictionary, in the login reply and the dictionary dump, and `w` on a table is
  enough to register field names. The same holds for the functions such a user
  calls. A read by such a user has to declare the dictionary, as any other.
- The names of all fields of a repository are therefore visible to everyone who
  may read or write one of its tables; the data are not. Keep tables with secret
  field names in a repository of their own.
- Fixed: a `$query` value in `bind`, `for_each` and `when` was resolved without
  the repository's dictionary: a whole row or nested document could not be
  bound, and a loop over whole rows ran zero times. Every reference now uses the
  dictionary of the repository that produced the result, call parameters,
  SELECT expressions, aggregate inputs and sub-batches over several
  repositories too.

### Clients refuse what they would have lost in silence
- Breaking: `NaN` and the infinities are not stored: the server refuses them in
  inserts, `set` and updates (`validation`), computed values included, and the
  Rust builder refuses them in written values and filters (`NonFiniteFloat`), as
  TypeScript and Node do; all refuse them in call parameters too. Rows stored
  before are still read.
- Fixed: TypeScript and Node `insert` rounded an integer above 2^53 given as
  `litU64`; it goes out exactly or is refused.
- Breaking: TypeScript `litU64` above `i64::MAX` returns a `bigint`, no longer a
  decimal string, so a written value is stored as the number. In a filter it is
  still sent as text. Where the text could be stored (`$fn` argument or `$cond`
  branch of a written value, `bind`, `for_each`, call parameter, schema
  `default`) it is refused.
- Fixed: an `ON UPDATE` cascade staged a non-finite value before the parent
  update was refused, and an interactive transaction could commit it.
- Fixed: TypeScript and Node refused a fractional `oversample`; a `close` or
  `logout` of the Rust client could report the server's hang-up as a lost
  connection; `on()` swallowed what its handler threw; Node `runLive` rejected
  when the client was closed right after its batch.
- Breaking: the shell refuses an integer of a JSON document that does not fit in
  64 bits; it was rounded.
- Fixed: a TypeScript subscription waited forever on a lost connection; it now
  ends with the connection error, as `runLive` of the Node package and
  `data watch` of the shell (`connection_lost`, exit code 2) do.
- Fixed: `incarnations` of a TypeScript subscription was refused by the client; a
  subscription whose result is not returned failed after its batch had run; a
  refused `txExecute` of the Node package now marks an unknown outcome.
- Breaking: one alias given twice in a batch, an unknown member beside `$param`,
  `$fn`, `$ref`, `$expr`, `$cond` or `$event`, `bind` without `handle` and a
  delivery mode missing on one of several sources are refused before sending.
- Removed: `profile` of the TypeScript `createUser`; the server ignored it.
- Changed: `group rename` of the shell prints `renamed_group`; it was `group_id`.

### The `shamir` language: five defects
- Fixed: a procedure failed with `field resolution failed` after its batches
  had committed when another client had registered a field before the
  procedure registered one of its own. A field registration no longer moves the
  guest's dictionary watermark.
- Fixed: the same failure when the dictionary grew between the two passes of a
  `db_touch_fields` or `db_refresh` call. The longer reply is fetched again, up
  to four times.
- Fixed: `==` and `!=` with a `null`-typed side skipped an operand and its
  effects. Both operands always run, left first.
- Fixed: internal compiler errors for `T? == T`, for `-2147483648` as an
  `i32`, for a call of a `-> null` function used as a value and for a record
  literal where an optional record is expected.
- Breaking: `==` between an opaque value (`Batch`, `Request`, `Response`) and
  its optional is now `T003`; it ended in an internal error before.
- Functions, procedures and validators stored by an earlier build keep the code
  that build compiled. Create them again from their source to get these fixes.

### A reactive delivery reads its event again
- Fixed (regression of the numeric field ids): the batch or call of a
  subscription could no longer read the event that caused it; `$event.*` was
  gone and the event value resolved to nothing. It now has the value of its own
  delivery everywhere a value stands, written values included. Written as
  `val::event` (Rust) or `filter.event` (TypeScript, Node); the old
  `{ $param: "$event.key" }` spelling is replaced by it.
- Breaking: an event value outside a subscription's `deliver` refuses the batch
  (`validation`); in a filter it matched nothing.
- Breaking: the filter of a subscription source refuses `$param`, `$query` and
  an event value (`validation`). They had no value there, and `ne` let every
  change by.
- Breaking: `$event` is a reserved key in written data, as `$fn` and `$param`
  are: a record cannot hold a field of this name.

### A call parameter reaches the function with its value
- Fixed: `$param`, `$fn`, `$expr` and `$cond` in the parameters of a `Call`
  reached the function as `null`; so did a `$query` into a sub-batch or loop
  result. A parameter now has the value the same expression gets in the `bind`
  of a sub-batch.
- Breaking: a parameter that cannot be resolved fails the call before the
  function runs (`unbound_param` for a missing `$param`); it was `null`. So does
  a whole read that selected columns (its rows were `null`). A missing row or
  field stays `null`, and a `$query` column still leaves out rows without the
  field.
- Fixed: `$query` of inserted rows as a whole resolves in `bind` and loop lists
  too. A `for_each` over inserted rows ran no iteration; it now runs one for
  each row, with the writes in its body.

### A filter no row can answer is refused
- Fixed: `DELETE` and `UPDATE` whose filter held `vector_similarity` took every
  row, foreign-key actions included. Such a write is refused before any row is
  read; so are `when`, a subscription filter and `HAVING` with it.
- Breaking: a read with `vector_similarity` is answered only through a ready
  vector index, as the whole `WHERE` or one conjunct of its top-level `AND`.
  Without an index, inside `OR` or `NOT`, or twice, it is refused; it returned
  rows the predicate never saw.
- Breaking: a filter that addresses the record id or a selected output (outside
  `HAVING`), and a `computed` comparison with an unknown `cmp` or with
  `expr_args`, are refused.
- Breaking: a cursor with `explain` is refused.
- Fixed: a cursor over `GROUP BY` or `DISTINCT` always pages by offset; a page
  could begin after a value and lose the rest of its rows.

### A read answers what was asked, or refuses
- Breaking: a `History` read refuses `ORDER BY`, `GROUP BY`, `HAVING`,
  aggregates, `DISTINCT`, keyset pagination and `explain`; they were ignored.
  Its `limit`/`offset` and `count_total` now apply, after the History `limit`.
- Breaking: an `AsOf` read refuses `with_version` and `explain`; it answered
  without versions and with rows instead of a plan. Both temporal reads refuse
  vector similarity, which matched every row.
- Breaking: keyset pagination with `GROUP BY`, aggregates, `DISTINCT`, a key
  that does not match `ORDER BY` or a key value that is not an indexable scalar
  is refused on every read; an as-of read returned the first page.
- Breaking: `ORDER BY` in a grouped query must name a grouping field, a
  selected field or a selected output, and an `ORDER BY` output must exist and
  have its own label. Such orders did not sort.
- Fixed: `ORDER BY` a nested grouping field did not sort.
- Fixed: a keyset page of a snapshot read dropped `count_total`.
- Fixed: a read over an index could return no `with_version` versions, and a
  grouped range read over a sorted index ignored `DISTINCT`.

### Recursion in the `shamir` language
- New: a function may call itself, directly or through others. At most 128
  recursive calls are active; one more is the error `call depth exceeded`.

### The browser client works in a bundled application
- Fixed: an application built by an ordinary bundler could not log in with a
  password, because the bundler did not find the Argon2 WebAssembly file. It
  needs no setting now.

### An index is read only while it is complete
- Fixed: `doctor` repair removed every index definition and built it again, so a
  read could take a partly filled index, and a failure or a stop in the middle
  lost definitions. The definitions now stay; reads scan the table while an
  index is rebuilt. Writes wait until the repair ends.
- Fixed: after a restart, an as-of page from a sorted index could miss a row
  deleted before the restart. Such a read of a version older than the open now
  scans the table.
- Fixed: a read running during `RENAME INDEX` of a sorted index could take
  partly moved entries.
- Fixed: a read, or the row search of `UPDATE`, `DELETE`, an upsert or a
  foreign-key check, planned just before `DROP INDEX` or `RENAME INDEX` could
  answer empty, or from an index created again on other fields. It scans now.
- Fixed: an insert with `on_conflict` could be arbitrated by a unique index
  created again on other fields; it is refused with `validation`.
- Fixed: a filtered vector search could run while its index was being dropped.
- **Breaking:** a value that depends on a row where none is read is refused
  with `validation` before the batch runs: in inserted rows, `update.set`,
  upsert, sub-batch `bind`, the list of `for_each` and call parameters, a
  `$cond` that tests a field (any depth; compare values with `value_eq` and the
  like), a `$ref` compared inside a `$cond`, and a `$nav`; in call parameters
  also any `$ref`. Such a condition chose a branch in silence and such a `$ref`
  was null. A `$ref` to a field of the written document works
  as before, as an argument of `$fn` only.

### An answer no longer depends on an index
- Fixed: a sorted index compared numbers by type: ranges, `ORDER BY`, keyset
  pages, `min`/`max` and `count(*)` over `$in` now answer integers, floats and
  large integers as a scan does.
- Fixed: a page from a sorted index could drop rows that lack the field or hold
  null, or order ties differently from a scan.
- Fixed: a serializable range read missed a concurrent insert of a number of
  the other type.
- Fixed: `ORDER BY` a field that `select` omits did not sort.
- Changed: rows with equal sort values, and rows without a value, come by record
  id in the direction of the last `ORDER BY` item on every read path (see the
  `ORDER BY` section of the guide). A descending `LIMIT` page and the keyset
  page after it could lose a tied row.
- Changed: a large integer and a float are compared exactly by filters and
  `ORDER BY`, as the sorted index does; they could be equal after rounding.
- Fixed: `RENAME INDEX` onto the name of a dropped index, and `doctor` repair,
  kept a claim that every row holds a value.
- Fixed: `DISTINCT` was ignored by a range read over a sorted index.
- Changed: `min` and `max` ignore nulls and absent fields, also per group; the
  answer is null only if no row has a value. It depended on the row order.
- Fixed: an as-of keyset read without a usable sorted index returned the first
  page instead of the page after the key.
- After a restart, a descending `LIMIT` page uses the sorted index again: the
  first one reads the table once to check that every row holds a value.

### What a closed connection or a refused migration step leaves behind
- A kick, a logout or a closed connection stops a writing batch between its
  operations, interactive transactions included. The operation under way
  completes; what was applied stays.
- Writes of one server are bounded at 1024 at once; the queue of 32 behind an
  online-export freeze applies only while a freeze holds writes back. The byte
  budget stays charged until a write ends.
- A schema migration step refused with nothing changed ends the run: the fence
  is released and a corrected body for the same ordinal continues. Such a
  journal cannot be read by an earlier server.
- Fixed: a corrected migration run stopped while it recorded the operations
  already applied could run one of them again on resume, or leave the database
  in `schema_migration_in_doubt` for good.
- Fixed: a failed read while checking the operations already applied, or a
  refused second run, could make a corrected migration run one of them again.
- More refusals of a migration are answered before anything is journaled: a
  missing function or validator, a too long store name, rules that cannot be
  parsed, an index name two kinds share.
- A publication or replication profile naming a table of a database under a
  migration is refused with `schema_migration_in_progress`.
- Fixed: a crash in the middle of `CREATE TABLE` with `retention` could lose
  the policy.
- Fixed: a `DROP TABLE` with cascade during an online backup could leave the
  copy with half of the indexes; it is refused with `tx_conflict`.
- Fixed: after a later change of one rule, the end of a migration run no longer
  checked the rules an earlier step set.

### One stored form of a value (breaking)
- An upsert refuses a computed default that gives a decimal, as an insert does.
- A new schema rule of type `dec` or `set` is refused: a record holds neither.
- Fixed: two transactions deleting one record, or one updating what the other
  deleted, left the record count wrong.
- TypeScript and Node: an insert row or nested value `{ f64: number }` is an
  object, as in `update`; it was sent as a float.

### Exact counts, one bound for the read caches
- Fixed: `count(*)` without a filter answered an old number, often 0, after a
  restart: the record counter was never saved. A schema rule bound then took an
  occupied table for an empty one and let keyset paging skip rows. The counter
  is now saved at a clean shutdown; after a killed process, a restored online
  backup or a directory of an earlier release the table is counted once. The
  emptiness proof reads the records.
- Fixed: a table moved by a storage migration counted 0.
- `doctor` reports a counter that is not trusted (`counter_exact: false`)
  instead of treating it as wrong, and closes the database cleanly.
- All read caches of a server share one ceiling, `read_cache.max_bytes`
  (default 512 MiB, `0` off; embedders:
  `shamir_db::storage::storage_membuffer::ReadCacheBudget`). Idle caches give
  way to busy ones. Metrics `shamir_read_cache_bytes` and
  `shamir_read_cache_max_bytes`.
- A write through a read cache no longer spawns a task.
- Two refusals about atomic batches named a raw repository; a `fjall` one works.

### A replica no longer stops on a large write
- Fixed: a follower stopped for good when the changes it pulled in one step
  took more than about 4 MiB, or when one transaction had more than about 4000
  operations. The batch is now cut by size as well, and a single transaction is
  applied whole. A replica already stopped by the size needs no reseed:
  after the upgrade, resume its subscription if it is `reopen_required`.

### An unsigned integer above the signed range stays a number
- Fixed: an update or an upsert stored a value above `i64::MAX` as text, while
  an insert stored a number. A `one_of` member of that size came back as text
  after a later rule change. Rows already stored as text are not converted;
  see "Integers above `i64::MAX`" in `docs/guide-docs/guide/07-operations.md`.
- Filters, `$in`, `between`, index lookups, unique and foreign keys, upsert keys
  and the logical export read such a number. A sorted index built before the
  upgrade lacks it: drop the index and create it again.
- The function `to_json` writes such a value as a number, not as a string.

### A partly applied batch is no longer reported as safe to repeat (breaking)
- Fixed: a batch that is not transactional commits each operation on its own
  but answers one error. Every client called that error by its code alone, so
  `[insert, rename table]` refused with `tx_conflict` was retryable and the
  insert ran twice. Such a refusal of a batch with a write is now unknown and
  not retryable, unless the code is given only before anything ran.
- `result_too_large`, `cancelled`, `wal_durability` and
  `schema_migration_in_doubt` on a write are unknown outcomes.
- REST: `408`, `429` and `503` leave a write unknown unless the pinned server
  itself answered; a proxy can give them after it forwarded the request.
- A batch with an administrative write no longer trusts
  `schema_migration_in_progress`, and a `tx_execute` batch with one is judged
  like any batch that applies operation by operation: those writes commit at
  once.
- Rust (breaking): `ClientError::Db` and `AsOfVisibilityTimeout` have an
  `outcome` member.

### Own signer and resumed session in the Rust and Node clients (breaking)
- Added: a key login takes a caller-held async signer next to the 32-byte seed
  (Rust `CredentialSigner` with `CredentialKey::from_signer`; Node `publicKey`
  and `sign`), on every transport. The signature is verified against the public
  key before it is sent; the signer's error is the cause, and a silent signer
  ends at the handshake deadline.
- Added: the session state is exported and resumed after the client is gone
  (Rust `Client::reconnect_state`, Node `reconnectState()`). It is never
  printed, works once per generation and not after logout.
- Breaking (Rust): `CredentialKey::sign` is `async` and returns a `Result`;
  `ClientError` has the new variant `CredentialSigner`.
- Node key-login options: `privateKey` is optional in the declarations.

### The Node client has every call of the TypeScript client
- New on the Node `ShamirClient`: `changesSince`, `resolvePrincipal`, `signOp`,
  `startBackup`, `backupStatus`, `cancelBackup`, `startExport`, `exportStatus`,
  `cancelExport`, `probeCursorOp`, `trustedPin`, `generation`, `dictionaries`.
  REST sessions have `authority` and `expiresAtNs`, and `openRestSession` takes
  `requestTimeoutMs`. Cursors have `terminate`; subscriptions have `on`,
  `dropped` and `throw`.
- The Node package also exports the TypeScript error names for the same
  conditions: `ConnectionLostError`, `ShamirServerError`, `ShamirTimeoutError`,
  `LoginRefusedError`, `HandshakeVersionMismatchError`, `ChallengeLayoutError`,
  `LoggedOutError`, `SessionAuthError`, `RestConfigError`.
- Changed: a call on a closed Node client rejects with `ConnectionClosedError`
  instead of a plain `Error`, and after `logout` with `LoggedOutError`.
- Rust: `Client::generation` and `RestSession::with_request_timeout`.

### Seed export of a repository nobody has written to
- Fixed: `replication-seed-export` of a repository without a committed write
  produced an artifact that `replication-seed-install` refused with
  `invalid seed receipt`. The export now refuses and says why.

### A subscription source without `store` is of `main`
- Fixed: `subscribe({ table })` of the TypeScript client, which the Node guide
  shows, was refused before sending; `store` is optional now.

### A renamed table without a store id keeps its rows to itself
- Fixed: after a restart or a restore, rows written to a table without a
  store id (one made by an early version) could appear in a new table created
  under its old name after it was dropped or renamed away.

### Logical dump and writes during shutdown
- A logical dump carries a table's buffer configuration whole. A table with a
  non-default `max_bytes`, `max_entries` or flush setting no longer makes the
  export fail, and a stored default configuration is no longer dropped. Such a
  dump has a new `buffer_settings` member; earlier versions refuse it.
- Fixed: without `security.export_root`, a write ran on its connection's request
  task, so shutdown or a disconnect could cut it half way, for example leaving
  an index unbuilt or a new table without its retention policy. It now runs to a
  safe point and shutdown waits for it.

### No disk repository delays a write
- Fixed: `default.main` and imported repositories put table metadata and index
  postings on disk some time after the reply. A killed process, an online
  backup or a `RENAME TABLE` in that window lost them: an index could miss
  rows or be gone. Every write now reaches the storage engine before the reply.
  Indexes already damaged this way are not repaired: drop and create them again.
- `CREATE REPO` with `fjall`, or without an engine, now has the same read cache
  as `default.main`, so its tables take a buffer configuration. Repositories
  made earlier open as they were made.
- `default.main` and imported repositories can now be replication destinations.

### The last differences between the clients (breaking)
- Rust: a failed call says whether a write may be behind it.
  `ClientError::ConnectionClosed` and `RequestTimeout` take a second field,
  `Server`, `RestStatus` and `RestOutcomeUnknown` a new `outcome`
  (`LostOutcome`), and `RestNotSent` is new. A read, an idempotent close and a
  call that was never sent have no unknown outcome, and the timeout of such a
  read is retryable. An `application_error` envelope now leaves a write unknown;
  `rate_limited` and REST `408`/`429`/`503` are retryable.
- Fixed (TypeScript): after a lost connection later calls failed with
  `protocol_violation: request signing or send failed`. Every call now names the
  lost connection, with `unknownOutcome: false`.
- TypeScript and Node: a REST reply lost by a read has `unknownOutcome: false`;
  `RestHttpError` is retryable for `429` too.
- Node: `client.db(name)` (with `tx` and `runLive`), `{ signal }` per call,
  `RestSession.request`, `error.clientAction`, `executeWithReceipts`,
  `reconcileReceipts` and `executeWithTouch`.
- Rust: a DDL sent as a whole request (`send_request`, `RestSession::request`)
  drops the dictionaries it retires, as `execute` does.
- Rust: a batch with field ids of a repository whose dictionary the client holds
  and the batch does not declare is refused before it is sent
  (`unknown_repo_scope`).

### A schema rule that could not be enforced is refused (breaking)
- A constraint that does not fit the type of its field was accepted and ignored
  or refused every value: `max` on a string (use `max_len`), `len` on a number,
  `unsigned` on a float, `array_of` outside `list`, and the other pairs of the
  table in the operations guide. Setting such a rule now answers `bad_schema`,
  and so do `one_of: []` and a `default` that a write would never stamp
  (`$param`, `$expr`, an unknown function). A migration file that holds such a
  rule no longer applies to a database that has not run it.
- Stored rules of this kind keep working as before and are named at start. A
  journaled migration that holds one resumes.
- Fixed: `min` and `max` were ignored for a big integer in an `any` field (and
  on a `dec` field), and `compare` passed a big integer, a list or a map.
- Fixed (TypeScript, Node): a `Date`, `Map`, `Set` or class instance without own
  members in a record, filter or parameter was sent as an empty map, and an
  insert row with a field named `f64` among others as a float. They are refused,
  or the record is sent as it is.

### Schema rules are stored as sent, or refused (breaking)
- Fixed: a map in `one_of` was stored as `null`, so the rule admitted every map.
  Maps are now stored and compared. A rule that still holds the `null` refuses
  every map: the server names its table and field at start, set the rule again.
- Fixed: a `u64` above `i64::MAX` in `one_of` was lost by the next
  `add_schema_rule` or `remove_schema_rule`.
- Fixed: a map value, or a list holding maps, reached `one_of`, `scalar`,
  `unique` and `foreign_key` checks as `null`.
- Fixed: a `min` or `max` of the other numeric kind than the value was ignored.
- Refused with `bad_schema` instead of being silently altered: a `default` with
  `$ref`, `$query`, `$cond` or a map, an unknown field id in `compare`, and a
  NaN bound. `shamir-client-ts` refuses a `Date`, `Map` or `Set` in `oneOf`, and
  the shell an integer `min` or `max` beyond `i64`.
- The shell accepts maps and integers up to `u64` in `one_of`.
- `repos_created_during` of an online backup no longer counts in-memory
  repositories.

### Renames survive a crash
- `RENAME TABLE` removes the old stores once readers release them. Before, they
  stayed on disk.
- A `RENAME DATABASE` or `RENAME REPO` cut short is finished at the next start.
- A repository row without its database no longer stops the server. The
  repository is not opened, its database name cannot be reused, and
  `doctor --db <name> --apply` restores the database record.
- `DROP TABLE` and `RENAME TABLE` are refused with `replication_destination_bound`
  while a publication or replication profile names the table. The refusal names
  the holder only to a caller with `List` on the root.
- A schema migration and an online backup exclude each other for the whole run.
  `create_index`, `drop_index` and `rename_index` are refused with `tx_conflict`
  while a backup runs.
- A rename is finished or forgotten by what was renamed, never by names alone:
  a record left behind cannot move a later database or repository of that name.
  While it cannot be finished, creating and dropping databases, repositories and
  tables, renames and seed installs are refused (`tx_conflict`), and an online
  backup fails with `rename-unfinished`.
- A rename that completes after a failed catalogue write reports success.
- A rename or drop the server accepted runs to its end when the request's
  connection closes. One given up while it still waits for its locks changes
  nothing.
- Validator bindings and schema validators follow a renamed table, repository
  or database.
- Fixed: after `RENAME TABLE`, dropping the new name could remove its data from
  under a reader once the last reader of the old name ended.
- A schema migration that renames a table named by a publication or replication
  profile is refused by `plan` and `apply` before anything is journaled.

### Foreign keys outside `main`
- Fixed: the foreign key of a table in another repository looked for its parent
  in `main`. An existing parent was refused with `fk_violation`, and a table of
  the same name in `main` could admit a row without a parent. The parent is now
  the table of the written row's repository. Rows admitted that way are not
  re-checked.

### Math functions in the `shamir` language
- New qualified builtins: `math::abs`, `neg`, `sign`, `mod`, `ceil`, `floor`,
  `trunc`, `round`, `sqrt`, `min`, `max`, `clamp` and `between`. `min`, `max`,
  `clamp` and `between` take `i64` or `f64` arguments of one type. They answer
  only when the result is exact; `pow`, `exp`, `ln` and `log` stay unavailable.
  See [the functions guide](docs/guide-docs/guide/05-functions.md).

### `shamir` call chains are bounded by the stack (breaking)
- A module whose call chain could exhaust the Wasm stack no longer compiles
  (`B001`, naming the function). A stack overflow at run time now reports
  `wasm stack exhausted`, not `call depth exceeded`.

### Tiny floating point values in queries (breaking)
- `math/floor` and `math/ceil` of a nonzero `float` below the decimal range now
  answer -1 and 1 instead of 0, `math/sign` answers -1 or 1, and
  `validate/in_range` orders it correctly.
- `math/sqrt`, `pow`, `exp`, `ln`, `log`, `abs`, `neg`, `mod` and
  `cast/to_float` return a `float`, not a truncated or zero `dec`, for a
  nonzero value below `1e-11` in magnitude.
- `math/mod` by a nonzero divisor below the decimal range reports
  `out_of_range`, not `div_by_zero`.
- Built-in functions cannot back a functional index, so no index needs a
  rebuild; values already written to records are not rewritten.

### A replica never mixes tables or dictionaries (breaking)
- A source table dropped and created again, or one renamed into the name, no
  longer receives its changes into the follower's earlier table. The follower
  stops with the subscription state `table_replaced` and the reason in
  `status_message`; drop and re-create the table there, then resume. See
  [guide 08](docs/guide-docs/guide/08-interconnect.md), which lists what is not
  detected.
- Pulled events name their table incarnations and the dictionary their values
  were written under. Older sources and followers keep working by name. The
  replication journal stores the incarnations: a server without this change
  cannot read a journal entry that has them.
- Rust: `Client::name_record` takes the dictionary incarnation of the record
  (`ReplicatedEvent::dictionary`, or the new
  `Client::changes_since_with_dictionary`) and names it by that one only.
  `ReplicatedEvent` and `ReplicatedRecordChange` have new public fields, and
  `ChangelogEvent` has `table_incarnations`.
- A replication hello or pull reads the source repository's stored identity
  without write admission or a flush. The first pull from a repository whose
  dictionary nobody fetched yet still takes admission once.
- A seed artifact names the source incarnation of every table (format 2), and
  a follower installed from it refuses a table replaced after the export, also
  before the first pull. Verify and install still read format 1 and refuse a
  newer format by name; an installer built before this cannot read format 2.
- A replication Hello lists the source tables with their incarnations. A
  follower that records nothing about a table takes it from that list once it
  is caught up. `ReplRepoInfo` has a new public field, `tables`.

### Nothing of a table that left its name (security, breaking)
- Fixed: once a source table of a live subscription was dropped or renamed, the
  read check found no record, which reads as open, so the rest of the backlog
  went to every subscriber, rows written after a revocation included. Only a
  superuser is now given what such a table wrote and was not yet delivered.
- Fixed: a resume (`from_version`) on a re-created table replayed the earlier
  table's rows under the new table's rights. A subscriber that is not a
  superuser now gets `unknown_table` at such a change, and also at a change the
  journal records no table incarnation for (journals written before
  incarnations were recorded).
- Fixed: a dropped table ended a subscription over several repositories before
  the others were delivered up to the drop.
- Fixed: a cursor whose table was dropped or renamed kept paging when another
  table took the name, reading it or reporting the end of the result; it now
  answers `unknown_table`.
- Fixed: a replica's note about tables taken on trust was lost at a restart. It
  stays until the replica table is re-created or the replica is seeded anew.

### A table is followed, not its name (breaking)
- A live subscription ends with `unknown_table` and `closed` as soon as a source
  table is dropped or renamed (for what is still delivered, see above); before,
  it stayed open and silent, or continued with a new table of the name.
- A subscription whose repository or database is dropped or renamed ends with
  `unknown_table` instead of `dictionary_mismatch`, which now means that another
  instance or dictionary is under the repository's name.
- Fixed: subscribers of one repository with different source lists could get
  each other's `source_ordinal`, so that a record was named with the wrong
  dictionary or refused by the client.
- A follower asks for the Hello again when the one at its start failed. A
  replica that cannot check which source table some of its tables came from says
  so in the subscription's `status_message`.
- On request (`incarnations`), `changes_since` record changes and subscription
  records carry the incarnation of their table: TypeScript
  `subscribe(..., { incarnations: true })` and the `changesSince` flag, Rust
  `Subscribe::incarnations` and `Client::changes_since_with_incarnations`, shell
  `--incarnations`. A server without this change refuses the member.
- Rust: `SubscribeOp`, `ChangesSinceOp`, `ChangesSinceRecordChange`,
  `SubscriptionRecord`, `SubscriptionKeyRecord` and `NamedChange` have new
  public fields.

### Lambdas in the `shamir` language (breaking)
- `map`, `filter`, `fold` and `sort_by` are reserved builtin names: a source
  that declares one no longer compiles (`N002`).
- New: these four take a lambda, `|x| ...`, which reads immutable outer
  bindings and calls no database or validator builtin. See
  [the functions guide](docs/guide-docs/guide/05-functions.md).
- `push` in a loop no longer copies the list each time; a list built this way
  takes memory in proportion to its length.

### One numeric entry for database bodies (breaking, Rust)
- `shamir_query_types::wire::preflight`: `decode_db_request` returns
  `DbRequest`, `decode_db_response` returns `DbResponse` and `encode_reply`
  takes the reply alone. `BodyCodec`, `sniff_root`, the body-codec header
  parser, `validate_request_alias_caps` and the named variants of the decode
  errors are removed; `check_numeric_root` says why a root is refused.
- `shamir_db::AdminReplyCodec` and the `admin_codec` field of
  `AdminExecOptions` and `TxExecOptions` are removed: both values built the
  same replies.
- The bytes on the wire do not change, the refusal of a named body included.
- The Rust and TypeScript clients now say that a reply which is not numeric is
  not keyed by field ids.

### The clients behave alike (breaking)
- Request deadline: Rust, Node and TypeScript now default to 35 s, and `0`
  (`Duration::ZERO`) means no deadline. Before, Rust and Node had no default and
  treated `0` as "expire at once". A long strict visibility wait needs
  `request_timeout: Some(Duration::ZERO)` or `requestTimeoutMs: 0`.
- A long operation (index create or rename, table rename, schema change,
  migration start, apply and commit, history purge, function and validator
  compilation) has no default deadline; a deadline the caller sets still
  applies. The shell waits for such a command without its 60 s limit. Rust:
  `is_long_operation`, `batch_deadline`, `request_deadline`.
- Connect deadline: 10 s by default in Rust and Node too, as in TypeScript.
  Handshake deadline: 30 s by default in every client, local IPC included
  (before: none); `0` is none. Rust: `ConnectLocalOptions`, `KeyLocalOptions`
  and `ReconnectLocalOptions` gain `handshake_timeout`.
- TypeScript: new `handshakeTimeoutMs`; a REST session takes the deadline of its
  connection (before: 30 s); `reconnectState()` carries `requestTimeoutMs`.
- TypeScript and Node: `txCommit` rejects an aborted or indeterminate commit
  with `ShamirDbError` carrying `transaction`, as Rust does. Before, it
  resolved and the status had to be checked.
- A changed server identity is one error in every client, a signed rotation
  riding on it. Rust: `ClientError::ServerIdentityChanged` replaces
  `IdentityRotationPending` and also takes the pin and identity-signature
  failures that were `Handshake`. Node: `ServerIdentityChangedError` replaces
  `IdentityRotationPendingError`; a wrong pin is no longer a plain `Error`.
  Each carries `reason`: `pin_mismatch` or `identity_sig_invalid`.
- TypeScript: `SubscriptionHandle.nameData` gives a push its field names.
- Node: `isOutcomeUnknown`, `isVersionConflict`, `isCursorHandleLost`;
  `execute` takes `visibilityWait`; a cursor stream has `setPageSize`; a connect
  or handshake timeout is a `ConnectTimeoutError`. Rust:
  `ClientError::is_version_conflict` and `is_cursor_handle_lost`,
  `CursorStream::set_page_size`.

### Lists in the `shamir` language (breaking)
- `push`, `set_at`, `reverse`, `sort` and `keys` are reserved builtin names: a
  source that declares one no longer compiles (`N002`).
- New: `+` joins two lists of one element type, `push(a, v)`,
  `slice(a, start, len)`, `set_at(a, i, v)`, `reverse` of a list or a string,
  `sort` of numbers or strings (at most 100,000 elements) and `keys(record)`.
  All return a new value. See
  [the functions guide](docs/guide-docs/guide/05-functions.md).

### Strings in the `shamir` language (breaking)
- `len(string)` now counts Unicode code points; before, it returned UTF-8
  bytes. A stored source that sized bytes with it must use
  `strings::byte_length` and be compiled again. `len(bytes)` is unchanged.
- `slice` is a reserved builtin name: a source that declares it no longer
  compiles (`N002`).
- New: `+` joins two strings or two byte strings (at most 1 MiB), `s[i]` is the
  code point at `i`, `slice(s, start, len)` takes code points.
- New qualified builtins: the non-regex `strings` functions and
  `validate::is_email`, `is_url`, `is_uuid`, `is_ipv4`, `is_phone`. See
  [the functions guide](docs/guide-docs/guide/05-functions.md).

### A repository dictionary can no longer be lost on the way into a batch (breaking)
- Rust: a dictionary that declares a repository (`Client::repo_scope`,
  `RepoDictionaryScope`) no longer yields bare wire values. `Query::build`, the
  `Insert`, `Update`, `Upsert` and `Delete` builders, every terminal of
  `create_index` (`hash`, `vector`, …) and the schema-rule builders refuse it
  with `DictError::ScopeWouldBeDropped`; before, the batch lost the dictionary
  silently and the server refused it. Register through the `Batch::try_*`
  entries (new: `try_create_index_with` for the typed index constructors), or
  lower through `dict::Detached` and declare the repository yourself.
  `Batch::try_op` now declares the dictionary of an `Update`, `Upsert` or
  `Delete`. The scopes of `execute_named` are unaffected: the client declares
  them.

### Stored migration history and convergence checks
- A schema-migration journal row written before field ids could not be read
  when it held a schema rule or an index: the whole history of its database was
  unreadable. Such rows now load with their names and `min`/`max` bounds, and
  an interrupted migration among them can be recovered.
- The replication and seed convergence tests compare record ids, not only
  fields.

### Journal holds: one per follower, bounded, listed online (breaking)
- Each follower of a source now has its own journal hold, taken with its first
  pull (from the export's hold, or starting from version 0 without a seed) and
  bound to the authenticated account. One follower catching up no longer
  releases the hold that other followers of the same export depend on; the
  export's hold stays until it expires.
- A hold is extended only while its follower advances, may keep at most four
  times `wal_retention_max_bytes` of WAL (past that it is given up: log line
  and `shamir_journal_holds_given_up_total`). A repository keeps at most 64
  export holds and 64 follower holds, at most 8 per account; follower holds
  never count against an export, and a pull that names no follower takes none.
- A reactive delivery batch of a subscription may no longer carry `alter_repo`
  or `cancel_journal_hold`: both are audited, and a delivery is not.
- `list_journal_holds` / `cancel_journal_hold` on a running server (superuser):
  Rust, TypeScript, Node and the shell (`holds list` / `holds cancel`).
  Cancellations, online and by `replication-seed-holds --release`, are written
  to the audit log.

### Client gaps: REST by name, keepalive, session places, refusal codes (breaking)
- `close()` of the Rust, TypeScript and Node clients now ends the session, so
  its place (16 per account) is free at once. A client that reconnected, or
  whose reconnect state was taken (TypeScript), only closes; `disconnect()`
  always only closes.
- Clients send `Ping` by themselves after three quiet minutes, so a session
  that only holds subscriptions is not dropped as idle; `set_keepalive` /
  `setKeepalive` changes or switches it off.
- A login the server closes without a reply names the login throttle and the
  session limit instead of "another handshake version"
  (`ClientError::Handshake` from `shamir_connect::Error::LoginRefused`;
  `LoginRefusedError` in TypeScript).
- Every refusal label the server writes has a decided wire code; 13 are new
  (`rename_index_failed` 98 to `transaction_aborted` 110). `unknown_repo_scope`
  no longer arrives as `invalid_request`, and names the operation in
  `op_trace`.
- Rust: `RestSession::execute_named`; REST batches discard the cached
  dictionaries their DDL retires.
- TypeScript retries a transaction aborted with `dictionary_mismatch` once, as
  Rust does. Refused writes also name their field paths, by the dictionary the
  request declared (`fields` in TypeScript and Node, `fields=[..]` in the Rust
  message, `Client::refused_field_names`).

### Reads and subscriptions declare their dictionary (breaking)
- Replies and pushes are keyed by field ids, so the server now refuses with
  `dictionary_mismatch`, before anything runs, a batch that reads, subscribes,
  calls a function, or asks `changes_since` / `GetTableSchema` / `DescribeTable`
  of a repository without declaring its dictionary in the scope table. It
  applies to repositories whose dictionary the caller may fetch.
- The Rust, TypeScript, Node and shell clients declare the dictionaries
  delivered at login and reconnect, fetch a missing or replaced one and send the
  request once more. A client written against the wire must do the same.
- Fixed: ids of a replaced repository are no longer named by the new
  repository's dictionary; `Client::resolve_field` and `field_name` see the
  dictionaries delivered at login; the Node package uses them too; the
  TypeScript client learns a name another writer registered without write
  access; `shamir-server shell data watch` reports why a watch ended.

### Replica first load survives retention and restarts
- `replication-seed-export` leaves a journal hold on the source (`--hold-hours`,
  default 72, at most 720, `0` = none): WAL retention certifies no recovery gap
  above the exported version until the replica has caught up or the hold
  expires. `replication-seed-holds` lists and cancels holds.
- An interrupted `replication-seed-install` continues its staging attempt and
  verifies the rows already loaded. A different artifact now starts a clean
  attempt instead of being refused (`conflicting incomplete seed receipt`).

### P1 query-types remediation
- `InsertedRecord::get_value_owned("_id")` now also finds a decoded `_id`
  (previously `None` for every deserialized record).
- `BatchOp` decode rejects only ambiguous discriminator sets (`update` +
  `set` stays legal — `set` is a payload field of `UpdateOp`); non-
  discriminator payload keys are validated by each typed op, not by the
  `BatchOp` layer. The decode makes a single buffering pass.
- `BatchLimits` accepts partial `limits` maps: every field now carries a
  `#[serde(default)]` with the same value as `Default`.
- `DbRequest`'s `Debug` no longer prints `ChangePasswordVerify` SCRAM
  credential material (redacted; wire bytes unchanged).

### RU6
- `QueryResult::op_id`, `DdlOpStatus.op_id`, `DropIndexOp.request_id` and
  `RenameIndexOp.request_id` now serialize on the wire as the canonical
  base58 string (`RecordId::to_string()`), matching the string the
  `GetDdlOpStatus` poll request takes; decode is strict-string only (old
  raw-`bin` values are rejected). An old Rust client cannot decode a new
  server's string `op_id` — acceptable pre-v1. The DDL op log's bincode disk
  encoding is unchanged.

### RU7
- Decode raw MessagePack `u64` values above `i64::MAX` as exact `Big` values across shamir-types codecs and RecordView lenses; the existing v1 decimal-text encoding projection is unchanged.

The older engineering log is in
`docs/dev-artifacts/checkpoints/2026-08-engineering-log.md`.

### Changed
- Replaced the date/time implementation with the maintained alternative; `datetime/` scalar contracts are covered by explicit compatibility code and pinned golden vectors (RUSTSEC-2026-0543).
- Documented the v1 wire/storage projection of `Dec`/`Big`/`Set` (RV-TYPES-F28FAFBF; documented projection, NOT a protocol change — the bytes are unchanged): on MessagePack encode `Dec`/`Big` are written as their decimal string and `Set` as a plain array in insertion order; on decode they come back as `Str`/`List`. The `codecs` README now states this instead of claiming all-type MessagePack round trips. Supporting it, `scalar_ref_numeric_eq` gained the missing typed-RHS arms: a stored decimal string (a projected `Dec`/`Big`) is now equal to an equal typed `Dec`/`Big` filter literal, compared via the canonical `NumericKey` (THE ONE RULE); an unparseable stored string simply does not match.
- WebSocket endpoints `/shamir/v1` and `/shamir/v1/browser` now require the `shamir-v1` WebSocket subprotocol; requests without it (or offering only incompatible protocols) are rejected with HTTP 400 (RV-TRANSPORT-WS-C0C43A18; alpha policy: no compatibility shim). First-party clients now offer it.

### Changed
- DISTINCT and GROUP BY now bucket values by the exact shared canonical numeric key: `Int(1)`, `F64(1.0)`, `-0.0`, an equal `Big`/`Dec` form one class; Int↔Big/Dec equality is exact (never through `f64`); each NaN occurrence is its own DISTINCT value / GROUP BY group (NaN != NaN) and never matches a foreign key; the lossy `F64`↔`Dec`/`Big` comparison now applies to ORDERING only (RV-FUNCLIB-5FA455F7). Note: records STORED on disk serialise `Big`/`Dec` as their decimal string, so GROUP BY over stored bytes groups them with equal-looking strings (the documented v1 wire/storage projection, RV-TYPES-F28FAFBF); the exact numeric classes apply to the type-preserving in-memory path.
- Equality simplification (RV-FUNCLIB-5FA455F7, round 3 — ONE rule: equal iff equal canonical keys and neither side NaN): an integral finite `f64` of ANY magnitude (e.g. `F64(2^63)`) now equals the same integer as `Int`/`Big`/`Dec`; a NON-integral `F64` and a non-integral `Dec` are separate equality classes (`F64(0.5) != Dec(0.5)` — lossy F64↔Dec stays ordering-only); NaN never equals anything (itself included) at ANY equality decision path (filter Eq/Ne, dynamic IN, `$contains`/`ContainsAny`/`ContainsAll`, DISTINCT per-occurrence NaN at any depth, FK matching on both the batch and INSERT-side validator funnels).

### Changed (index rebuild required)
- Functional index posting hashes: computed `Dec`/`Big`/`Bin`/`Set` values now hash by content (previously collapsed to one shared tag-255 hash, RV-INDEX-56A505F0). Existing functional indexes hold postings under the old hashes and MUST be dropped and re-created after upgrading.
- FTS tokenizers (Whitespace, Full): non-ASCII uppercase words (e.g. Russian/Greek) are now case-folded before hashing (RV-INDEX-A570106D). Existing FTS indexes contain pre-fix token hashes and MUST be dropped and re-created after upgrading.
- Legacy regular/unique/functional index posting hashes for numeric (Int/F64) keys are canonical now — `Int(1)` and `F64(1.0)` share one key, `-0.0` keys as `0`, NaN is never matched by an equality probe nor a unique conflict (RV-FUNCLIB-5FA455F7). Existing indexes holding numeric keys MUST be dropped and re-created after upgrading (alpha: no in-place upgrade path).
- Legacy regular/unique/functional index posting hashes for `Big`/`Dec` keys are canonical now (index format version 3): an integral `Big`/`Dec` keys like the equal `Int` (RV-FUNCLIB-5FA455F7). Existing indexes holding `Big`/`Dec` keys MUST be dropped and re-created after upgrading (alpha: no in-place upgrade path; the engine's rebuild-on-open handles the version stamp).
