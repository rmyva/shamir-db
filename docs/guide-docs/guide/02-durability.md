בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Этаж 2 — Durability и транзакции

## Migration note

For the current query protocol version and required client/server upgrades, see [PR1c migration](./PR1C-MIGRATION.md).

На этажах 0–1 мы не касались durability — всё работало из коробки.
По умолчанию `buffered` подтверждает запись после локального write в WAL
(страничный кеш ОС), а не после одной лишь записи в MemBuffer. Для файлового
WAL это переживает падение процесса (`kill -9`), но не гарантирует сохранение
хвоста при потере питания. Фоновый fsync имеет номинальный таймер 250 мс —
**не жёсткий максимум**: задержки планировщика/накопителя и ошибки storage
могут увеличить окно. Штатная остановка пытается долить данные; проверяйте
результат shutdown и ошибки хранения.

Этот этаж — о том, как явно управлять надёжностью: от «synced-на-каждый
коммит» до транзакционных батчей с изоляцией.

## 1. Durability: `buffered` (дефолт) и `synced`

`durability.wal_commit` задаёт серверный default для всех открываемых и
создаваемых репозиториев. `synced` на сервере нельзя ослабить клиентским
`buffered`. Батч может усилить durability через `.durability('synced')`:

```ts
import { write } from '@shamir/client';

const db = client.db('default');

await db.batch()
  .add('p', write.upsert('orders', { id: 'ORD-1' }, { id: 'ORD-1', amount: 9990, status: 'new' }))
  .durability('synced')
  .run();
```

| Уровень | Что происходит на файловом WAL | Переживает |
|---|---|---|
| `buffered` (default) | ack после локального WAL write | падение процесса; хвост до успешного fsync может исчезнуть при потере питания |
| `synced` | ack после coalesced WAL fsync | падение процесса и потерю питания, если storage честно выполняет fsync |

`synced` синхронизирует WAL с байтами записи, а не требует синхронной
материализации всех проекций. Конкурентные запросы объединяют fsync
(coalesced group commit); задержка зависит от накопителя.

### Когда что

* **`buffered`** (дефолт) — допустима потеря ещё не fsync-нутого хвоста
  при потере питания. Номинальные 250 мс фонового таймера не задают
  максимальный RPO; storage errors могут задержать успешную синхронизацию.
* **`synced`** — деньги, заказы, критичные ключи. Осознанный opt-in: «терять
  нельзя даже при потере питания».

### Серверная политика (PR1)

```ktav
durability: {
    wal_commit: buffered
    wal_retention_max_bytes: 1073741824
    on_wal_retention_exceeded: refuse_writes
    replication_serve: durable
}
```

Это defaults при отсутствующем блоке/полях. Неизвестные ключи ВНУТРИ блока
и неверные значения enum отвергаются при parsing. Общего детектора опечаток
имени верхнеуровневого блока нет. `wal_commit`: `buffered|synced`;
`on_wal_retention_exceeded`: `refuse_writes|declare_gap`. Retention budget
(1 GiB default) должен быть не меньше **2 × effective WAL segment size**,
включая `SHAMIR_WAL_SEGMENT_MAX_BYTES`. Проверка выполняется до init.
**До PR2 retention только parsed/validated: ни cap, ни overflow action ещё
не enforced.** `declare_gap` выдаёт предупреждение при boot, не включает
эвикцию. Режим `replication_serve: completed_reseed` разрешён (семантика
и стоимость — в [Этаж 7](./07-operations.md)): отдаётся `min(confirmed, W)`
— completed prefix без R-clamp; некорректный перезапуск консервативно
увеличивает `history_epoch` и требует reseed.

На in-memory/hybrid WAL нет persistence: commit tier игнорируется,
предупреждение выдаётся один раз при открытии WAL. `synced` не превращает
такие репозитории в долговечные.

**Пер-репозиторная политика (S5c-X PR1b).** Помимо серверного default, репозиторий может задавать sparse override при `CREATE REPO` или менять его через `ALTER REPO`. Неуказанные поля наследуют серверную политику; `ALTER` — patch: переданные поля заменяются, остальные override остаются. Это настройка WAL репозитория, не per-batch настройка.

Query-builder API (пример builder; это не wire-протокол):

```ts
const create = ddl.createRepo('archive', { durability: { wal_commit: 'synced' } });
const alter = ddl.alterRepo('archive', { on_wal_retention_exceeded: 'refuse_writes' });
const described = ddl.describeRepo('archive');
```

Политика durability репозитория наследует серверные значения по умолчанию; sparse override задаётся при создании репозитория и изменяется через `ALTER REPO`. Rust DTO запроса всегда передаёт `wal_retention_max_bytes` десятичной строкой. TypeScript принимает положительные безопасные числа, `bigint` и канонические десятичные строки и нормализует значения выше `i64::MAX` в десятичный текст. В эффективном ответе значения до `i64::MAX` включительно передаются как native MessagePack integer и декодируются в TypeScript как `number` или `bigint` в зависимости от ширины wire integer; значения выше `i64::MAX` передаются строками. Неизвестные поля и значения отвергаются. Retention должен быть не меньше 2 × effective WAL segment size. `completed_reseed` — поддерживаемый режим репликационной отдачи (default по-прежнему `durable`; семантика и стоимость — в [Этаж 7](./07-operations.md)). На in-memory/hybrid WAL `wal_commit` игнорируется (не добавляет persistence); для репликации такие репозитории обслуживаются только с явным `completed_reseed`. Политика открытого репозитория применяется live через shared policy swap. `DESCRIBE REPO` показывает обе секции: эффективную `durability` и sparse `durability_override`; отсутствующий override в старой записи каталога читается как `None`. При старте persisted override имеет приоритет над серверным default.

### Срок хранения журнала изменений

Журнал changefeed (`__changelog__`) обрезается с начала: события старше 7 дней
и самые старые сверх 1 ГиБ на репозиторий. Оба предела — поля того же
override: `changelog_retention_max_age_secs` и `changelog_retention_max_bytes`.

```ts
const alter = ddl.alterRepo('archive', { changelog_retention_max_age_secs: 86400 });
```

Чтение с обрезанной версии возвращает `gap_at`; отставшей реплике нужен новый
seed. Подробнее — [Этаж 8](./08-interconnect.md).

### Durability и replication lag

`R` — **непрерывный префикс recoverability**, а не максимальная версия,
когда-либо fsync-нутая. Durable Pull отдаёт не выше
`min(confirmed, W, R)` (confirmed — подтверждение journal, W — settled bound
коммитов в чтении). При нехватке R pull создаёт coalesced sync demand и
ограниченно ждёт продвижения recoverability; при ошибке/таймауте остаётся
старый безопасный bound. Это не обязательное ожидание следующего 250 мс tick
и не ожидание follower на commit path. Локальный `buffered` ack может быть
выше R: хвост ещё нельзя безопасно отдать follower с durable bookmark.

`index_visibility` выбирает видимость индексов: `sync` ждёт синхронного обновления, `async` допускает отложенную видимость. Эти варианты отдельны от durability: запрос durability принимает только `buffered` или `synced`. Старые примеры с предыдущий параметр асинхронного обновления индексов следует мигрировать на `index_visibility: async`; см. [заметку PR1c](./PR1C-MIGRATION.md).


`.transactional()` оборачивает весь батч в MVCC-транзакцию.
Все операции видят консистентный срез (snapshot) данных, коммит — атомарный.

### Snapshot Isolation (SI)

```ts
import { write } from '@shamir/client';

const db = client.db('default');

const resp = await db.batch()
  .add('ins', write.insert('items', [{ name: 'widget', qty: 10 }]))
  .transactional()
  .run();

resp.transaction?.status;          // 'committed'
resp.transaction?.tx_id;           // number
resp.transaction?.commit_version;  // number
```

`materialized: true` — проекции (data-store, индексы) успели
построиться до ответа. Если `false` — коммит durable, но какие-то
проекции отложены до recovery (данные появятся после рестарта).

При аборте `resp.transaction?.status` равен `'aborted'`. Поле
`resp.transaction?.reason` — не «просто debug-текст»: обычный план-аборт
складывает туда `{:?}`-форму ошибки
(`crates/engine/shamir-engine/src/query/batch/exec/batch_execute/transactional.rs`),
но `skip_aborted` спецслучаем записывается как сам код — единственное такое
исключение (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/helpers.rs`).
Стабильный машиночитаемый код упавшей операции вынесен отдельно в
`resp.transaction?.abort_code`: это код план-аборта (например
`call_in_tx_not_supported` или `skip_aborted`) и — теперь — код
commit-time классификации: `tx_conflict`, `unique_violation`,
`version_conflict`, `table_migrating`, `wal_retention_exceeded`,
`commit_admission_refused`, `wal_requires_reopen`, `cancelled`
(`crates/engine/shamir-engine-tx/src/commit/pipeline/phase/commit/entry.rs`).
Классификации без стабильного слова (`Storage` без собственного `code`,
`Expired`) по-прежнему оставляют `abort_code` пустым
(`crates/query/shamir-query-types/src/ops/batch/req/transaction_info.rs`).
Для `committed` и `indeterminate` исходов `abort_code` отсутствует
(там же: строки 79 и 126 — соответствующие конструкторы оставляют `None`).

Тело `for_each` с собственным `transactional: true` разбирает исход коммита
явно по `status`
(`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms/read.rs`):

* `aborted` на первой итерации — итерация падает с кодом из `abort_code`
  (или `transaction_aborted`, если кода нет): коммита не было, поэтому пустой
  результат не выдаётся за вычисленное значение. После уже закоммиченного
  префикса запрос получает НЕ повторяемый `tx_conflict`, а
  `transaction_aborted`: код причины остаётся в тексте
  (`abort code tx_conflict`) вместе с числом закоммиченных итераций, потому что
  повтор внешнего батча повторил бы закоммиченный префикс
  (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms/read.rs`);
* `indeterminate` — итерация падает с кодом `wal_requires_reopen`: коммит МОГ
  пройти (WAL-кадр, возможно, записан), поэтому цикл останавливается — иначе
  результирующий список имел бы неизвестный префикс. Если известна
  предпринятая версия коммита, ошибка типизирована (`WalOutcomeUnknown`, версия
  в тексте); без версии текст берётся из `reason`/`error`. Клиент обязан сначала
  согласовать исход (reopen и WAL replay), а не повторять слепо
  (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms/read.rs`);
* `committed` — результаты итерации добавляются в список; если же обязательный
  синхронный flush после коммита не удался, цикл останавливается с кодом
  `wal_durability` (коммит состоялся, код не похож на отмену)
  (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms/read.rs`);
* любой другой статус — отказ с фиксированным кодом `internal`
  (`crates/engine/shamir-engine/src/query/batch/runner/query_runner/arms/read.rs`).

Уже закоммиченный префикс при этом НЕ откатывается: каждая итерация коммитит
свою собственную транзакцию, поэтому ошибка на поздней итерации означает
«остановиться здесь», а не «отменить закоммиченное»
(`crates/engine/shamir-engine/src/query/batch/exec/batch_execute/transactional.rs`
возвращает метаданные как есть, а диспозицию выбирает вызывающий).

### Кросс-таблицная атомарность

```ts
const resp = await db.batch()
  .add('ins_items', write.insert('items', [{ name: 'cross-item' }]))
  .add('ins_logs',  write.insert('logs',  [{ event: 'item_created' }]))
  .transactional()
  .run();

resp.transaction?.status; // 'committed'
```

Обе таблицы — один репозиторий → одна транзакция. Либо обе вставки
закоммичены, либо ни одна.

### Serializable Snapshot Isolation (SSI)

```ts
const resp = await db.batch()
  .add('ins', write.insert('items', [{ name: 'ssi-item' }]))
  .transactional('serializable')
  .run();

resp.transaction?.status; // 'committed'
```

`transactional()` — дефолт (SI). `transactional('serializable')` добавляет
валидацию read-set'а на коммите: если конкурентная транзакция успела
изменить данные, которые ты читал, — твой коммит abort с причиной
`"tx_conflict"`. Ограничение: phantom-вставки конкурентных транзакций в
диапазон потокового скана не детектируются
(см. [`KNOWN_LIMITATIONS.md`](../KNOWN_LIMITATIONS.md) §1).

## 3. Нетранзакционные батчи — по-прежнему работают

Без `.transactional()` — автокоммит каждой операции. Поле `transaction`
в ответе отсутствует:

```ts
const resp = await db.batch()
  .add('ins', write.insert('items', [{ name: 'plain-item' }]))
  .run();

resp.transaction; // undefined
```

## 4. Деструктивные операции и HMAC-gate

`dropTable`, `dropDb`, `dropRepo`, `dropIndex`, `dropUser`, `dropGroup` —
деструктивные операции. Они требуют **HMAC-тег** — не для аутентификации
(транспорт уже TLS 1.3 + SCRAM), а как подтверждение намерения:
«ты точно уверен?».

### Как работает

1. Ключ = `SHA256("shamir-db hmac key v1\0" || session_id)` (без изменений).
2. Канонический вход: `b"shamir-db hmac canonical v2\0" || op_tag:u16be || fields`; строки — `u32be` длина UTF-8 в байтах и байты (без нормализации), `u64`/`u16` — big-endian, `bool` — `00`/`01`, `Option<T>` — `00` для None или `01 || T` для Some, списки — `u32be` count и элементы в wire order, enum — `u8` variant index и payload. Digest-поля — SHA-256 точных wire-string bytes. Порядок и схема полей определены для каждого op tag; теги v1 на null-separated bytes не принимаются.
3. HMAC-SHA256 → hex-тег → поле `"hmac"` в операции.

Изменение касается только ephemeral HMAC tags: на диске ничего не меняется. В Batch ForEach подписывается сама операция с неразрешёнными template-значениями; после разрешения на каждую итерацию новая подпись не создаётся. Отдельного template signing API нет.

TS-клиент скрывает механику — передай подключённый `client` как `signer`:

```ts
import { ddl, Batch } from '@shamir/client';

// ddl.dropTable(signer, dbInUse, repo, table)
const resp = await Batch.create('drop')
  .add('d', ddl.dropTable(client, 'default', 'main', 'old_table'))
  .execute(client, 'default');

// Или через bound-handle:
const qr = await db.dropTable('main', 'old_table');
qr.records[0]; // { dropped_table: 'old_table', existed: true }

// Любую операцию с меткой (в том числе во вложенном пакете) подписывает
// signOp(db, op); canonicalBatchOp открыт для особых случаев.
client.signOp('default', { drop_function: 'old_fn', if_exists: true });
```

### Три состояния

| Запрос | Результат |
|---|---|
| Без HMAC | ошибка `hmac_required` |
| HMAC неверный | ошибка `hmac_mismatch` |
| HMAC верный (через `ddl.*` / `db.dropTable(...)`) | успех, `records: [{ dropped_table: "...", existed: true }]` |

**Без hmac-тега** работают: read-операции, `create_table`, `create_db`,
`create_repo`, `create_index`. HMAC требуется для `drop_db`/`drop_repo`/
`drop_table`/`drop_index`/`drop_user`/`drop_function`/`drop_validator`, для
удаления публикаций, подписок и профилей репликации, для `set_retention` и
`purge_history`, для операций доступа (`chmod`/`chown`/`chgrp`, группы,
`grantRole`/`revokeRole`, `createUser`, `createScramUser`, `setSuperuser`,
`setReplicator`, `kickSessions`) и миграций движка, а у `createFunction` и
`createValidator` — при `replace`, `security: 'definer'` или `secret_grants`.

В TS- и Node-билдерах подписант — первый аргумент `client`, у `dropFunction`,
`dropValidator`, `createFunction` и `createValidator` — опция `signer: client`; в
Rust — подписывающие билдеры и `Client::sign_op`.

### Тег привязан к цели

HMAC вычисляется по конкретному db + repo + table + index. Подставить
тег от таблицы A к таблице B → `hmac_mismatch`. Подделать без `session_id`
— невозможно.

## 5. Graceful shutdown

Сервер умеет штатно останавливаться:

1. Прекратить приём новых соединений.
2. Дождаться in-flight запросов (в пределах дедлайна).
3. Долить все MemBuffer'ы на диск → fsync.
4. Освободить файловые блокировки.

После **успешного clean shutdown** файлового репозитория подтверждённые
записи долиты; unclean shutdown или ошибки storage не дают этой гарантии.
In-memory/hybrid данные не сохраняются при перезапуске.

Сигнал остановки: `Ctrl+C` на всех системах, `SIGTERM` на Unix, `systemctl stop`
для службы systemd, остановка службы в Windows. Дедлайн — 30 секунд, он не
настраивается. Подробности — на [этаже 7](./07-operations.md).

## Что важно знать уже сейчас (дозированно)

* **Durability ≠ материализация.** На файловом WAL `synced` ждёт успешного fsync.
  Вторичные индексы, HNSW-граф — проекции, восстанавливаемые из WAL при
  crash recovery. См. сквозной принцип в README.
* **Транзакция — один репозиторий.** Кросс-репо 2PC не поддерживается:
  если батч ссылается на таблицы из разных репо → ошибка
  `tx_cross_repo_not_supported`. Разноси такие операции в отдельные
  батчи.
* **`buffered`: power-loss окно не имеет жёсткого максимума 250 мс.**
  Это номинальный таймер; ошибки storage и задержки могут растянуть окно.
  Для критичных данных выбирайте файловое хранилище и `synced`.

## Куда дальше

| Упёрся в… | Поднимайся на |
|---|---|
| «несколько хранилищ, бэкап, миграции» | [Этаж 3 — Хранилища](./03-storage.md) |
| «пользователей много, нужны права» | [Этаж 4 — Доступ](./04-access.md) |
