בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Этаж 8 — Interconnect: P2P / Chat (the "I")

**Когда подниматься:** нужна децентрализация.

Буква **"I"** в расшифровке имени ShamirDB — Interconnected. Это самый высокий этаж
спирали. Часть его (changefeed, network pull, leader-follower
репликация, live subscriptions) уже реализована и покрыта тестами;
верхний слой — децентрализованный P2P/gossip/chat — ещё нет. Здесь
честно описано, что существует, что планируется и почему.

> ⚠ **Этот этаж — частично реализация, частично роадмап.**
> Leader-follower репликация, network changefeed (pull API) и live
> subscriptions (server-push) реализованы и покрыты тестами — см.
> §1. Но P2P-протокол, gossip, peer discovery и chat **не имеют
> рабочего кода** — это по-прежнему чистый роадмап. Не пытайся
> использовать примеры Шага 4 ниже как API — их нет.

## 1. Что существует сегодня

### Changefeed — the substrate under replication

Базовый строительный блок для "I" — локальный changefeed
(`shamir-tx/src/changefeed.rs`):

* **Hybrid live-push** (`tokio::sync::broadcast`) + **durable journal**
  (append-log, keyed by `commit_version`).
* `ChangelogEvent` = `{ repo, commit_version, tx_id, actor, timestamp_ns,
  changes: Vec<RecordChange> }`.
* `read_from(version, limit)` — resumable pull API.
* A pull returns events in `commit_version` order, only up to the point below
  which every commit has settled. A version the journal lost is reported as
  `gap_at` ([Known Limitations §5](../KNOWN_LIMITATIONS.md#5-replication)).
* **Retention.** The journal is cut from the oldest end: events older than 7
  days, and the oldest ones past 1 GiB per repository
  (`durability.changelog_retention_max_age_secs` / `_max_bytes`, in `CREATE
  REPO` and `ALTER REPO`). The cut version F is stored before any row is
  deleted; a read from a version up to F reports `gap_at`, and
  `journal_floor` in Hello is F+1. A replica behind F must be seeded anew.
  The age limit waits for a replica that pulled within the last 10 minutes,
  for journal holds and for an online backup (and for 60 s after the
  repository's first write since start). The size limit is hard: a hold it
  overruns is ended.
* Gap markers (`gap_at`) and a persistence watermark exist, but gap
  detection is incomplete; see the replication limitations below.
* E2E-тесты: `shamir-db/tests/query_dml/changefeeds/changefeed_e2e.rs`.
* **Журнальное событие выводится из WAL-записи (S5c-X, инвариант I1).**
  WAL-запись формата версии 3 несёт заголовок события
  (`shamir_wal::WalEventHeader`: repo, actor, публичный tx_id — 0 для
  implicit-записи, timestamp, имена таблиц, редкие изменения с
  не-`RecordId` ключами). Единственная функция
  `shamir_tx::event_from_wal_entry` строит `ChangelogEvent` из записи;
  live-коммит использует именно её. Записи старых форматов (версии 1-2)
  декодируются без заголовка — событие из них вывести нельзя, recovery
  трактует такие коммиты консервативно (GAP). Неизвестная будущая версия
  — ошибка декодирования, никогда не молчаливый пропуск.

Начиналось как **локальный** механизм (внутри одного процесса). Сейчас
поверх него уже построен network-транспорт — pull API по wire-протоколу
(`ReplRequest::Pull`) и push-доставка подписчикам (live subscriptions),
см. ниже.

### Транспорты

`shamir-transport-tcp` и `shamir-transport-ws` — клиент↔серверные
транспорты (TLS 1.3, framing). Они не содержат peer-discovery, gossip
или mesh-логики.

### Network changefeed (pull API over wire) — реализовано

`ReplRequest::Pull` is an implemented wire operation
(`crates/query/shamir-query-types/src/wire/replicated/repl.rs`). An authorized follower
requests changelog events for one repo from `from_version`, optionally
using long-poll (`wait_ms`). `ReplResponse::Pull` carries `leader_epoch`, msgpack-encoded `events`, optional
`gap_at` for a reported journal gap, and `current_version` for lag calculation.
`leader_epoch` is a field for future fencing: a production leader always
answers `1` (only tests set another value), so the stale-leader epoch branch
is unreachable today. The real protection against a stale or recreated source
is the lineage/history-epoch identity fence ([guide 09](./09-seed-recovery.md)
§3.1). There is no
automatic snapshot/reseed; a follower behind a gap gets a new replica from a
seed ([guide 09](./09-seed-recovery.md)).
Dispatcher: `crates/server/shamir-server/src/engine/db_handler/handlers/repl_handler.rs`.

### PR1: локальный WAL и replication lag

Durable Pull ограничен `min(confirmed, W, R)`; R — **непрерывный префикс
recoverability**, а не максимальная версия, прошедшая fsync. При нехватке
R pull запрашивает coalesced demand sync и ограниченно ждёт продвижения R;
на ошибке/таймауте остаётся старый безопасный bound. Lag — не обязательное
ожидание 250 мс фонового tick: journal confirmation, WAL recoverability и
скорость follower apply — разные источники отставания. Не продвигайте
bookmark по одному лишь `current_version` вместо реально применённых событий.

Серверный `durability.wal_commit: buffered` подтверждает локальный WAL write
на файловом backend; process crash ≠ power loss. Номинальные 250 мс
background fsync не hard maximum (storage errors и задержки могут растянуть
окно). `synced` ждёт coalesced fsync, но не follower. Mem/hybrid не persistent,
tier игнорируется с одним warn при open. Ограничение удерживаемого WAL и действие при превышении
(`refuse_writes` / `declare_gap`) действуют; `declare_gap` записывает GAP, но не
удаляет WAL, данные которого не подтверждены. `replication_serve` принимает `durable` (default) и `completed_reseed`: с PR8
`completed_reseed` поддерживается — safe convergence, reseed после unclean
restart (см. [07-operations](./07-operations.md)).

`shamir_wal_synced_lag_versions`, `shamir_wal_sync_now_calls`,
`shamir_replication_pull_held_back_ns` и `..._held_back_count` существуют в
exporter с labels `db` и `repo`; источники принадлежат repo/WAL instance.
Sync calls учитываются сразу при demand, rounds — после завершения;
duration включает snapshot replay и sync, не только fsync syscall. Подробнее:
[durability](./02-durability.md) и [operations](./07-operations.md).
PR1 не превращает экспериментальную репликацию в HA/failover и не заменяет
проверки identity/schema/gaps при seeded Resume.

### Leader-follower репликация — реализовано (Experimental)

Follower-цикл, супервизор и источники (`InProcess`/`Wire`) живут в
`crates/server/shamir-server/src/replication/`: `follower_loop.rs`,
`supervisor.rs`, `source.rs`, `wire_source.rs`, `in_process.rs`,
`prod_factory.rs`. Follower подключается к leader'у через
`ReplRequest::Hello` (handshake — версия протокола, epoch, список
реплицируемых репо) и затем циклически тянет `Pull`, применяя события
локально. Тесты:
`replication::tests::{follower_loop_tests, supervisor_tests}` (lib),
плюс e2e-сьюты `crates/server/shamir-server/tests/repl/repl_pull_e2e.rs`,
`repl_convergence_e2e.rs`, `repl_supervisor_boot.rs`,
`set_replicator_wire.rs`.

### Offline seeded subscriptions: paused install and validated Resume (SEED-4)

This contract supersedes the older metadata-only Resume description below for
seeded repositories. Replication remains experimental; this is offline R2-lite,
not online snapshots, automatic reseeding, promotion, or full disaster recovery.
The operator runbook for the full recovery procedure (export / verify /
install / Resume, refusal codes, failure boundaries) is
[`09-seed-recovery.md`](./09-seed-recovery.md); the artifact wire/format
contract is [`../architecture/SEED_FORMAT.md`](../architecture/SEED_FORMAT.md).

On Unix, `replication-seed-install --db app --repo main --artifact DIR
--manifest-digest DIGEST --subscription app-main --upstream ENDPOINT
--publication PUBLICATION --profile PROFILE` installs a new isolated image and,
as its final durable step, creates an exact whole-repository pull profile and a
**paused** subscription bound to the repository's Complete receipt. No follower
loop or Pull starts while paused. An exact artifact/identity/arguments retry
finishes a missing subscription without importing rows again; an existing
matching subscription is left unchanged, including if already active. Conflicts
are refused. Durable publication is unsupported off Unix. A repository without a single
committed write has nothing to seed, and the export refuses it. Offline authorization
is OS filesystem authority; protect seed artifacts as sensitive data.

An interrupted install continues in the same data directory with the same
artifact, verifying the rows already loaded; a newly exported artifact starts
clean. `replication-seed-export --hold-hours N` (default 72, `0` = none) makes
the source keep the catch-up journal: retention certifies no gap above the
exported version until the hold expires. Each follower then has its own hold,
taken with its first pull (also without a seed, from version 0), released when
it reaches the head, extended only while it advances and bounded in bytes. A
follower names itself on each pull with the capability
`follower:<id>@<node_id>`, and a seeded one its artifact with
`seed_hold:<manifest digest>`. Details, listing and cancelling:
[`09-seed-recovery.md`](./09-seed-recovery.md) §3.2.

Online `Resume` still requires root `Manage`. Before writing active state it
contacts the real authenticated upstream using Hello and validates the named
publication and local read-only pull profile as exactly the receipt's complete
`(db, repo)` scope. Hello publication scopes are advertised only when all their
repository read checks succeed. An older peer without publication metadata is
refused. Complete installation, lineage, history epoch, canonical schema,
settled source position, certified affected horizon, exclusive upstream owner,
and checked bookmark-plus-one are required. Refusal leaves the subscription
unchanged and returns a distinct `seed_*` code. Dropping/recreating a subscription
does not remove the repository receipt or bypass these checks.

History retention is a per-node storage setting: neither the seed image nor the
change stream carries the leader's `set_retention` policy. A seeded table starts
as current-only; set the policy on the follower, again after every new seed
install, and before relying on the follower as a replacement for the leader.

The follower fences Hello and every Pull's identity/schema metadata **before
payload decoding or apply**. Missing identity, a new lineage/history epoch, or
schema divergence is a terminal typed reason, persisted for status. DDL is not
replicated in R2-lite: freeze source DDL for this relationship. A new certified
gap beyond the bookmark still stops the follower; no certificate is cleared and
no missing interval is excused. The first pull after seed version V is V+1.

Root `List` / `ReplicationStatus` reports per repository:
`installation_state`, `artifact_digest`, `source_db`, `source_repo`,
`source_lineage_id`, `source_history_epoch`, `seed_source_version`,
`upstream_bookmark`, `next_pull_version`, `local_baseline_version`,
`local_consistent_version`, `schema_digest`, `certified_gap_first`,
`certified_gap_through`, `subscription_state`, and `last_terminal_reason`.
Source seed/bookmark/next-pull positions are **upstream versions**; baseline and
consistent positions are **destination-local versions** (seed baseline 1).
The certified interval shown is the destination repository's certificate.
New peer metadata is additive/defaulted so old payloads decode, but seeded
activation fails closed when required evidence is absent. The full recovery
runbook and real process-crash acceptance scenario belong to SEED-5.

### Live subscriptions (server-push) — реализовано

`crates/server/shamir-server/src/engine/subscriptions/core/bridge.rs` — сервер держит
живое соединение и отправляет unsolicited push-фреймы с изменениями,
матчащими подписку клиента. При отказе повторной ACL-проверки во время activation весь ответ запроса заменяется фиксированным `unknown_table` (`table is unavailable`), хотя более ранние записи batch уже могли commit-иться. Раньше, ещё на batch-preflight (до выполнения любой операции batch), каждый источник подписки классифицируется: отсутствующий ИЛИ закрытый для актора источник отказывает весь запрос ОДИН раз фиксированным `unknown_table` (`table is unavailable`) — без частичной подписки и без деталей по конкретным таблицам (`SUBSCRIPTIONS.md`, §7). На wire-уровне это `BatchOp::Subscribe`
(`SubscribeOp`) / `BatchOp::Unsubscribe` (`UnsubscribeOp`)
(`crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs`), Не путать с DDL
`CreateSubscription`/`DropSubscription`/`AlterSubscription`/`ListSubscriptions`:
это подписки **репликации** (follower → leader, `REPLICATION.md §5.5`), а
не клиентский push. Подписка держится за таблицу, а не за имя: если таблицу
источника (или её репозиторий либо базу) удалили или переименовали, поток
завершается `ReactiveError{unknown_table}` и `Closed`. При удалении или
переименовании таблицы остальные репозитории подписки до этого дочитываются, а
ещё не доставленные изменения самой ушедшей таблицы получает только
суперпользователь: проверить по ним право чтения уже не по чему. По той же
причине resume (`from_version`), дошедший до изменения прежней таблицы под этим
именем (или изменения без записанной инкарнации), для не-суперпользователя
завершается `unknown_table` (`SUBSCRIPTIONS.md`, §1). Тесты:
`subscriptions::tests::{bridge_tests, registry_tests,
target_match_tests, filter_eval_tests, filter_lens_parity_tests,
cache_eviction_tests, cache_depth_probe_tests, reactive_limits_tests,
reactive_event_tests}` — широкая, реальная сьюта.

Подписка может вместо самих записей выполнять на каждое изменение свой пакет
(`deliver_batch`, в TS `handle`) или вызывать функцию (`deliver_call`, `call`).
Они читают вызвавшее их событие — таблицу, `"put"`/`"delete"`, ключ записи в
hex и версию коммита — там же, где стоит любое значение: в фильтрах, `when`,
записываемых значениях, `bind`, списках циклов и параметрах вызова. Rust:
`val::event(ReactiveEventField::Key)`; TypeScript и Node: `filter.event('key')`.

```ts
db.batch('s').subscribe('e', {
  table: 'orders',
  handle: (b) => b.add('log', write.insert('audit', [{ order: filter.event('key') }])),
});
```

Вне доставки такое значение отклоняется до выполнения пакета (`SUBSCRIPTIONS.md`,
раздел о `DeliverMode`).

### Что не существует

| Компонент | Статус |
|---|---|
| P2P-протокол / gossip | ❌ Нет кода |
| Peer discovery | ❌ Нет кода |
| Chat-протокол | ❌ Нет кода |
| `shamir-interconnect` crate | ❌ Не существует |

## 2. Планируемая архитектура

Из роадмапа (`docs/dev-artifacts/roadmap/PLAN.md`, Movement C — "parked by request").
Шаги 1–3 ниже уже реализованы (см. §1); Шаг 4 остаётся чистым роадмапом:

```
                ┌─────────────────────┐
                │  Этап F: Interconnect  │
                └─────────┬───────────┘
                          │
          ┌───────────────┼───────────────┐
          ▼               ▼               ▼
   Network changefeed  Live subs     Leader-follower
   (pull API over      (server-push   replication
    existing journal)   to clients)   (follower subscribes)
     ✅ реализовано     ✅ реализовано   ✅ реализовано
          │               │               │
          └───────────────┼───────────────┘
                          ▼
                    P2P / gossip → chat
                    ❌ роадмап (Шаг 4)
```

### Шаг 1: Network changefeed — реализовано

Wire-запрос поверх существующего durable journal:
`ReplRequest::Pull` (`crates/query/shamir-query-types/src/wire/replicated/repl.rs`).
Реальные поля (не иллюстративный набросок) —

```
REQUEST  → ReplRequest::Pull { db, repo, from_version: 42, limit: 100, wait_ms: Some(5000) }
RESPONSE ← ReplResponse::Pull { leader_epoch, events: <msgpack Vec<ChangelogEvent>>, gap_at: None, current_version }
```

`from_version` is a `commit_version`. The follower records the last
applied version and requests subsequent events after reconnecting;
`wait_ms` enables a deadline-bounded long-poll: the leader arms a shared
per-repository visibility wake before its final journal read, with a coarse
fallback for completion-watermark lag. A reported gap stops replication;
recovery is manual (see Step 3).

### Шаг 2: Live subscriptions (server-push) — реализовано

Транспортный механизм для server→client push:
`crates/server/shamir-server/src/engine/subscriptions/core/bridge.rs`. Design doc (история задачи):
`docs/dev-artifacts/roadmap/LIVE_SUBSCRIPTIONS.md`.

* Wire-операции: `BatchOp::Subscribe(SubscribeOp)` /
  `BatchOp::Unsubscribe(UnsubscribeOp)`
  (`crates/query/shamir-query-types/src/ops/batch/ops/batch_op.rs`).
* Сервер отправляет unsolicited push-фреймы с change-событиями,
  матчащими зарегистрированную подписку (`registry.rs`,
  `target_match.rs`, `filter_eval.rs`, `reactive.rs`, `push.rs`).
* Публикации/подписки управляются DDL-операциями
  (`CreateSubscription`/`DropSubscription`/`AlterSubscription`/
  `ListSubscriptions`).

### Шаг 3: Leader-follower replication — реализовано (Experimental)

Follower подключается к leader'у и тянет changefeed:

```
Follower  ──ReplRequest::Hello──►  Leader   (handshake: proto_ver, node_id)
Follower  ◄──ReplResponse::Hello──  Leader   (leader_epoch, реплицируемые репо)
Follower  ──ReplRequest::Pull────►  Leader   (from_version, limit, wait_ms)
Follower  ◄──ReplResponse::Pull──  Leader   (events, gap_at?, current_version)
Follower  ──apply changes───────►  Local store
```

The intended result is a single-leader async read replica, **not a
clustering/HA solution and not for production data**. The follower pulls
and applies changes through
`crates/server/shamir-sync/src/sync/replication/follower_loop` and `supervisor.rs`.
`leader_epoch` is always `1` from a production leader (the VR-style
stale-leader check is unreachable); what actually fences a stale or recreated
source is the lineage/history-epoch identity fence ([guide 09](./09-seed-recovery.md)
§3.1), and **`ReplMode::ReadOnly` is not enforced: followers accept local
writes**.

* **Failures and reconnects.** The follower stops only on a proven
  difference (leader lineage or history epoch, seed schema digest, regressed
  leader epoch, or a listing without identity). A Hello that fails, is
  answered with an error or does not list the repository is retried with
  back-off and shown in `status_message`. A lost connection is replaced by a
  new session; only a Hello opens one, and it checks the pin. When one
  target of a subscription ends on an error, `status_message` names it and the
  supervisor starts the subscription again; that target's first successful
  pull clears the note. A pull that finds the follower
  caught up resets its count of failures. The replication lag is the **last
  observed** value: it is recomputed only on a successful pull, so during an
  outage it does not grow; watch the stream state instead (alert
  `ShamirReplicationStreamDown` covers `backing_off`/`stopped`; see
  [07-operations](./07-operations.md)). The leader tracks a nominal cap of
  1024 live replicas per repository (each forgotten after 600 s without a
  pull; concurrent starts can overshoot the number), with no
  per-user quota, so one replication account can hold the slots for
  those 10 minutes. A rejected event is reported by its
  own leader version, and the events before it are applied.
* **Upstream identity pinning.** `[replication].upstream_pins` maps normalized
  upstream addresses (`tcp://`, `tls://` and bare `host:port` share a key) to
  lists of 64-hex SHA256 hashes of the leader Ed25519 public key. Configured
  pins are the only durable, verified enrollment, and a known key is checked
  before the password is proven. Without a configured pin,
  the first successful connection in each process is trusted (TOFU), logged
  at `warn` with a ready-to-paste enrollment line, then enforced for the rest
  of that process. Learned pins are not persisted and are re-learned after
  every restart. The leader logs its identity pin at `info` on boot for
  out-of-band comparison. A leader's key is replaced only offline, with
  `replace-server-key` (for a compromised key, without an overlap); there
  is no online rotation command. A key that does not match never receives
  the password proof and does not end the subscription: it is retried with
  back-off and shown at once in `status_message` (`leader key mismatch: ...`,
  with the presented key). If the leader's key really changed, confirm the new
  one out of band, set it in `upstream_pins` and restart the follower.
* **Publications do not limit what is served.** A Pull is authorized by the
  `replicator` flag of the account (or superuser) plus `Read` on the repository;
  the leader does not consult publications when serving. To cut a replica off,
  take the flag away (`setReplicator`, `user replicator NAME off` in the shell)
  or its `r` on the repository. A publication names a scope
  for seed validation (`Resume` checks the receipt's `(db, repo)` against
  the advertised publication) and for advertisement. Deleting a publication
  stops no replica at once: a follower without a seed keeps pulling
  regardless, and a seeded one notices only when those validation checks
  next run. Do not treat a publication as an access filter.
* **A name keeps its content.** `create_publication` and
  `create_replication_profile` replace nothing. If the name exists with the same
  list, the request succeeds and changes nothing, so it can be sent again after a
  lost reply. If it exists with another list, the request is refused with
  `exists`; the same entries in another order are another list. To change a
  publication, drop it and create it again. To give a subscription other rules,
  create a profile under a new name and choose it with `set_profile`; its Pull
  destinations have to be the same. A subscription over a seeded repository
  refuses `set_profile` with `seed_wrong_scope`: it keeps its profile.
* **Do not drop a profile that a subscription uses.** The server does not refuse
  it. If you create the profile again, give it the same Pull destinations. With
  others the running follower goes on, but after the next restart of the server
  the subscription does not start: it stays `active` and receives nothing.
  `status_message` then begins with `start failed:` and names the reason, and the
  server tries again every 10 seconds. A profile with the old Pull destinations
  repairs it, and the message goes away. When a start is deferred (for example,
  by a valid lease or a catalogue flush failure), `status_message` records the
  current `start deferred:` reason and clears it once the subscription starts.
  A note from an older binding generation cannot overwrite or clear the current
  binding's status.
* **Field names travel with the events.** Record values are keyed by the
  leader's interner ids; each event carries the name of every id its records
  use, and the follower rewrites them into its own dictionary. An event that
  uses an id it does not name is refused before anything of it is applied.
* **Follower secondary indexes are unsupported and fail closed.** Events
  touching any indexed table (hash, unique, sorted, FTS, functional or vector)
  are rejected before any data or version is applied, naming the table and
  index. Full index maintenance is a later project. **`COUNT(*)` on a follower:** each table's final operation per key is
  compared with its current pre-image, and the new count is written in the
  same atomic batch as the data. After an unclean stop the table is counted
  once.
* **DDL, schema and metadata are not replicated**, only transaction data
  writes. Create the same databases, repos and tables on the follower first;
  **do not create secondary indexes there**. A missing repo causes backoff
  (`ReplError::UnknownFollowerRepo`). `CREATE INDEX` on any table of a
  repository that is the destination of a subscription is refused with
  `replication_destination_bound`. Tables with `unique` or foreign-key
  rules cannot be created on a subscribed follower either — both need an
  index. A seed export refuses foreign-key (and `references`) rules
  outright, and it excludes the indexes every rule of this kind needs;
  replicate such tables only where the rules can be absent.
* **An event the follower's schema cannot take stops the subscription, without
  quarantine.** A missing table, an index on the table or a table without a
  version store: nothing of the event is applied, reads stay available, the
  subscription takes the state `schema_refused` and `status_message` names the
  table (and the index). Repair the schema on the follower, then
  `replication subscription-resume NAME`: it continues from the same bookmark.
  Damaged or missing data still quarantines (`resync_required`).
* **A replaced source table stops the follower.** Each pulled change carries the
  incarnation of the table it was written to; the follower records which one its
  table of that name follows. When the source table behind a name is dropped and
  created again (or another one is renamed into the name) while the follower's
  table stays, the follower applies what precedes the replacement, nothing of the
  new table, and the subscription takes the state `table_replaced` (not
  quarantined: reads stay available, `status_message` says which table). To go
  on: drop and re-create that table on the follower, then
  the shell command `replication subscription-resume NAME`. If the source renamed a table into the name,
  the rows it already had are not in the journal: rename the follower's table the
  same way instead, or reseed ([guide 09](./09-seed-recovery.md)). Events from an
  older source, and journal entries written before this, carry no incarnation and
  are applied by table name, as before; an older follower ignores it.
* **What a follower records, and when.** A format 2 seed install records the
  source incarnations it copied ([guide 09](./09-seed-recovery.md)). A follower
  with nothing recorded for a table (upgraded, or seeded from a format 1
  artifact) takes them from the leader's Hello, which lists the repository's
  tables, once it has applied everything up to the version that Hello names or
  the leader has nothing more for it; a change pulled before that records the
  incarnation it carries. A Hello that fails when the loop starts is asked for
  again once a pull succeeds. A leader that lists no tables records nothing, so
  there the first change decides.
* **What a follower takes on trust.** A replica table that held rows before
  anything recorded its source table cannot be checked: a source table dropped
  and created again before that contact, or between the follower's position and
  it with no change of the earlier table left to read, gives the same Hello and
  the same changes as one that never was. The subscription stays `active` and
  its `status_message` names those tables. The follower keeps this on disk, so
  the status says it again after a restart, until you re-create the table on the
  follower or seed the replica anew. If the source did re-create one, drop and
  re-create it on the follower and reseed ([guide 09](./09-seed-recovery.md)).
* **Leader refusal codes a follower can tell apart.** A Pull that misses a
  required identity-fence check is refused with the `unsupported_operation`
  wire code and is terminal: a follower that understands the code ends the
  run with the typed seed refusal and the subscription is marked
  `resync_required` (a truly old follower keeps retrying while the leader
  keeps refusing — fail closed at the leader). Refusals of reads of a
  quarantined destination (`resync_required`, downstream) and the
  quarantine-cache check immediately before sending a Pull reply
  (`replication_destination_quarantined`) are retryable. `denied_repo` and
  `unknown_repo` map to `access_denied`. A Hello that fails or is answered
  with an error is retried with back-off.
* **Gaps stop the loop.** A version the journal could not keep (unreadable
  entry, lost tail that cannot be rebuilt from the WAL) is reported as `gap_at`;
  the loop stops with `ReplError::JournalGap` and marks the subscription
  `resync_required` (visible via `ReplicationStatus`/`ListSubscriptions`).
  `Resume` does not repair data. There is no automatic snapshot/reseed:
  the recovery is a new seed ([guide 09](./09-seed-recovery.md)); dropping
  the subscription is optional, and a quarantined one drops only with the
  explicit `confirm_quarantine` confirmation. Details and remaining limits:
  [Known Limitations §5](../KNOWN_LIMITATIONS.md#5-replication).
* **A failed read is not a gap.** When the leader cannot read its journal it
  answers with an error and the follower asks again. The follower also asks
  again about a `gap_at` that neither `gap_first`/`gap_through` nor the journal
  floor of the Hello confirms. A transaction whose event does not fit one reply
  is such an error too; see Known Limitations §5.
* **One loop per repository; bookmarks advance safely.** The supervisor
  admits only one owner per `(db, repo)`: a second subscription covering
  the same repository is marked terminal `duplicate_owner` at start. The
  follower's apply is receipt-protected: data, counters, local journal and
  the receipt (to `Materialized`) go into ONE atomic batch, and a separate
  later checkpoint writes the bookmark+J and retires the receipt — a crash
  between them costs at most a re-read of the same batch, never a bookmark
  ahead of the data. Details:
  [Known Limitations §5](../KNOWN_LIMITATIONS.md#5-replication).

Existing operational limits remain: one shared `replicator` account
(username+password) authenticates all follower subscriptions; there is no
per-subscription credential store. The supervisor is **reconcile-driven,
not event-driven**: catalog changes (`system/subscriptions`) are picked up
on `reconcile()`/`notify_changed()`, not by continuous observation. There
is no leader election, quorum, automatic failover, multi-primary or
sharding. There is no replication on/off configuration switch: the follower
supervisor always boots, and leader-side `ReplRequest::Pull` is available
to any superuser/replicator session. Replication is inactive until
subscriptions and replicator credentials exist. See
[Known Limitations §5](../KNOWN_LIMITATIONS.md#5-replication).

### Шаг 4: P2P / gossip → chat

Децентрализованное состояние. Несколько ShamirDB-инстансов образуют mesh:

* **Gossip** — распространение метаданных (кто жив, какие данные у кого).
* **Anti-entropy** — фоновая синхронизация: Merkle-tree → diff → merge.
* **Chat** — прикладной слой поверх mesh: messaging, collaboration.

Это конечная цель "I" — полностью децентрализованная СУБД без
единой точки отказа.

## 3. Где это в роадмапе

Из `docs/dev-artifacts/roadmap/STAGES.md`:

```
A (эксплуатация) → C (доки) → B (бизнес-доступ) → D (поиск) →
E (перф) → F (P2P)
```

**Этап F — последний.** Перед ним: эксплуатация, документация,
бизнес-доступ, поиск, производительность. Это осознанный выбор:
P2P строится на стабильном фундаменте, а фундамент ещё дорабатывается.

## 4. Сквозной принцип и "I"

Из README:

> Истина живёт в **одном** месте — версионированном MVCC-сторе. Всё
> производное (кеши, индексы, проекции) — overlay над ней,
> восстановимый из WAL.

"I" не ломает этот принцип. Каждый peer владеет **своей** истиной
(свой MVCC store). Репликация — это **broadcast изменений** (через
changefeed), а не distributed lock. Конфликты — на уровне application
logic (CRDT, last-write-wins, merge-функции).

## Что важно знать уже сейчас (дозированно)

* **Changefeed and network pull are implemented; leader-follower
  replication is experimental and not for production data.** Version
  ids, `from_version`/`wait_ms` and `gap_at` exist; `leader_epoch` is always
  `1` today, and the identity fence (lineage/history epoch) is what stops a
  stale source.
  Reported gaps stop the loop with `resync_required`; there is no automatic
  snapshot/reseed. Follower reads, indexes, counters and bookmarks have
  the limitations listed in Step 3; no election/quorum/failover/multi-primary/
  sharding is provided. Replication uses `ReplRequest`/`ReplResponse`.
  Live subscriptions (server-push) are implemented and covered by tests,
  using `BatchOp::Subscribe`/`Unsubscribe`.
* **P2P, gossip, peer discovery и chat — по-прежнему роадмап.** Не жди
  децентрализованного mesh в ближайших релизах.
* **Смотри роадмап.** `docs/dev-artifacts/roadmap/STAGES.md` и `docs/dev-artifacts/roadmap/PLAN.md`
  — актуальное состояние планов.
