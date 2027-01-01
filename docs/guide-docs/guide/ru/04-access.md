בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

[English](../04-access.md)

# Этаж 4 — Доступ: Shomer (юзеры, группы, права)

**Когда подниматься:** >1 типа пользователей.

До этого этажа работал один bootstrap-админ — он может всё. Но продукт
растёт: появляются обычные пользователи, аналитики, read-only боты.
Нужно разграничить доступ.

**Shomer** (שׁוֹמֵר, «страж») — подсистема управления доступом ShamirDB.
Модель — POSIX-style DAC: владелец, группа, mode-биты (`rwx`) на ресурсах
в иерархическом дереве. Знакомая семантика `chmod`/`chown`/`chgrp`.

## 1. Пользователи

### Создание

Пользователь создаётся через `client.createScramUser`:

<!-- ts-declare serverPin: Uint8Array -->
<!-- ts-declare ownerId: bigint -->
<!-- ts-declare bobPrincipalId: bigint -->
```ts
const created = await client.createScramUser('alice', 'alice-password', []);
created.name;    // 'alice'
created.user_id; // Uint8Array(16)
```

Имя хранится строчными буквами и в общем виде Unicode — ровно так, как его ищет вход: `Alice` хранится как `alice`, и `created.name` это показывает. Для административных операций сервер сначала проверяет точное сохранённое написание, затем нормализованную форму входа; в ответе имя учётной записи приводится в сохранённом виде. Это разрешение имён также действует для выдачи/отзыва ролей, флагов учётной записи, управления ключами входа и завершения сессий. `drop_user` принимает только точное сохранённое имя: другое написание даёт `not_found`, а с `if_exists` — `existed: false`. В интерактивной оболочке `user drop` сначала находит учётную запись и просит ввести её фактическое сохранённое имя; пакетная команда `user drop NAME --yes` передаёт только `NAME`, и сервер всё равно требует точного совпадения. Чтобы удалить legacy-учётную запись, используйте точное сохранённое имя из `user list` или предупреждения при запуске. Если имя занято, создание возвращает `user_exists`; имя с пробелом или управляющим символом — `invalid_username`. `internal` значит, что сервер не может сказать, сохранён ли пользователь: посмотрите список, прежде чем повторять.

Пользователю сервер присваивает случайный 64-битный `principal64`
(проекция от 16-байтового `user_id`, НЕ hash от имени).
Этот ID используется в `chown`, `addGroupMember`/`removeGroupMember` и
т.д. Клиент не может вычислить его локально: нужно резолвить имя через
`client.resolvePrincipal(username)` (реальный round-trip к серверному
каталогу):

```ts
const ownerId = await client.resolvePrincipal('alice'); // bigint
await Batch.create('chown-db')
  .add('ch', admin.chown(client, admin.refDatabase('mydb'), ownerId))
  .execute(client, 'mydb');
```

### Подключение

Каждый пользователь подключается отдельно — SCRAM-аутентификация,
TLS 1.3. Сессия привязана к principal:

```ts
import { connect } from '@shamir/client';

const alice = await connect({
  host: '127.0.0.1',
  port: 7331,
  username: 'alice',
  password: 'alice-password',
  tls: { ca: serverCa }, // ваш CA; для публичного сертификата не нужно
  origin: 'https://127.0.0.1',
  trustedPin: serverPin, // SHA256 ключа сервера, полученный из доверенного источника
});
```

Для своего центра сертификации передайте его сертификат (PEM) в `tls.ca`; для
публично доверенного сертификата `tls` не нужен. В Node на транспорте по
умолчанию (`ws-browser`) `rejectUnauthorized: false` принимается только для
loopback-адресов; `transport: 'tcp'` и `'ws-native'` привязывают сессию к
TLS-каналу.

### Роли

Роль — строковая метка на пользователе; объекта «роль» с набором разрешений
нет (`CreateRole`/`DropRole` удалены). Метки задаются при создании
пользователя (`roles`) и через `grantRole`/`revokeRole` (HMAC-gated — первым
аргументом передаётся подключённый `client`):

```ts
import { admin, ddl, Batch } from '@shamir/client';

await Batch.create('grant')
  .add('g', admin.grantRole(client, 'analyst', 'alice'))
  .execute(client, 'default');

await Batch.create('revoke')
  .add('r', admin.revokeRole(client, 'analyst', 'alice'))
  .execute(client, 'default');
```

Права на ресурсы задаются не ролями, а Shomer (owner/group/mode, §2–§5).

`superuser` и `replicator` — не роли. Это флаги учётной записи, и у каждого свой
вызов: `client.setSuperuser(name, on)` и `client.setReplicator(name, on)`. В
`roles`, в `grantRole` и в `revokeRole` сервер отклоняет эти два имени кодом
`invalid_request` и ничего не меняет. Учётная запись для реплики создаётся в два
шага:

```ts
await client.createScramUser('replica', 'replica-password', []);
await client.setReplicator('replica', true);
```

Пользователь сохраняется вместе с ролями. После отказа не остаётся пользователя
без ролей.

### Интроспекция

```ts
const resp = await Batch.create('ls')
  .add('u', ddl.listUsers())
  .execute(client, 'default');
```

## 2. POSIX-режимы: `chmod`, `chown`, `chgrp`

Каждый ресурс в дереве Shomer (database, store, table, function) несёт
метаданные: **owner** (id пользователя), **group** (id группы), **mode**
(9 бит `rwx|rwx|rwx`).

### Ресурсы и адресация

Ресурс строится через `admin.ref*`:

| Ресурс | Вызов |
|---|---|
| База данных | `admin.refDatabase('mydb')` |
| Репозиторий | `admin.refStore('mydb', 'main')` |
| Таблица | `admin.refTable('mydb', 'main', 'users')` |
| Функция | `admin.refFunction('my_fn')` |
| Папка функций | `admin.refFunctionFolder(['reports', 'daily'])` |
| Пространство имён функций | `admin.refFunctionNamespace()` |
| Компилятор исходников (`compiler://`) | `admin.refCompiler()` |

### chmod — сменить режим

```ts
import { admin, Batch } from '@shamir/client';

await Batch.create('chmod-tbl')
  .add('cm', admin.chmod(client, admin.refTable('ptest', 'main', 'secret'), 0o700))
  .execute(client, 'ptest');
```

`0o700` = `448` = `rwx------` (только владелец).

| Примеры mode | Октал | Смысл |
|---|---|---|
| `rwxrwxrwx` | `0o777` (511) | полный доступ всем |
| `rwx------` | `0o700` (448) | только владелец (дефолт новых объектов) |
| `rwxr-x---` | `0o750` (488) | владелец — всё, группа — чтение и traversal |
| `r--r--r--` | `0o444` (292) | все только читают |

### chown — сменить владельца

```ts
await Batch.create('chown-db')
  .add('co', admin.chown(client, admin.refDatabase('analytics'), ownerId))
  .execute(client, 'default');
```

`owner` — `principal64` пользователя (`await client.resolvePrincipal(name)`). Команда оболочки `chown` ищет имя владельца в `user list`: точное сохранённое написание сначала, затем нормализованную форму входа; на сервер отправляется найденный числовой ID.

### chgrp — назначить группу

```ts
await Batch.create('chgrp-tbl')
  .add('cg', admin.chgrp(client, admin.refTable('gtest', 'main', 'shared'), 3))
  .execute(client, 'gtest');

// null — снять группу:
await Batch.create('chgrp-remove')
  .add('cg', admin.chgrp(client, admin.refDatabase('mydb'), null))
  .execute(client, 'default');
```

`group` — числовой ID группы. `null` — снять группу.

### Что требует `r` вместе с `w`

`r` и `w` — разные права, но запись, которая отвечает содержимым таблицы или
зависит от него, требует оба:

| Операция | Нужно |
|---|---|
| `insert` | `w` |
| `insert … on_conflict` | `w` и `r` |
| `upsert` | `w`; без `r` ответ содержит только переданное значение |
| `update`, `delete` | `w` и `r` |

## 3. Группы

Группа — множество пользователей. Создаётся администратором:

```ts
const resp = await Batch.create('mkgrp')
  .add('mk', admin.createGroup(client, 'devs'))
  .execute(client, 'gtest');

const groupId = resp.results.mk.records[0].group_id;
```

### Добавление и удаление участников

```ts
await Batch.create('add-bob')
  .add('am', admin.addGroupMember(client, admin.groupName('devs'), bobPrincipalId))
  .execute(client, 'gtest');

await Batch.create('rm-bob')
  .add('rm', admin.removeGroupMember(client, admin.groupId(1), bobPrincipalId))
  .execute(client, 'gtest');
```

Группа адресуется по имени или ID:

| Форма | Вызов |
|---|---|
| по имени | `admin.groupName('devs')` |
| по ID | `admin.groupId(1)` |

### Удаление группы

```ts
await Batch.create('dropgrp')
  .add('dg', admin.dropGroup(client, admin.groupName('devs')))
  .execute(client, 'gtest');
```

## 4. Как это работает вместе: типичный сценарий

**Задача:** дать разработчикам (bob) доступ к таблице `shared`,
запретить остальным (carol).

```ts
import { ddl, admin, Batch, connect } from '@shamir/client';

// 1. Создать базу и таблицу (от имени admin)
await Batch.create('setup-db')
  .add('mk', ddl.createDb('gtest'))
  .execute(client, 'default');

const gtest = client.db('gtest');
await gtest.run(ddl.createRepo('main'));
await gtest.run(ddl.createTable('shared', { repo: 'main' }));

// 2. Создать группу
const grpResp = await Batch.create('mkgrp')
  .add('mk', admin.createGroup(client, 'devs'))
  .execute(client, 'gtest');
const groupId = grpResp.results.mk.records[0].group_id as number;

// 3. Добавить bob в группу (bobPrincipalId = await client.resolvePrincipal('bob'))
await Batch.create('add-bob')
  .add('am', admin.addGroupMember(client, admin.groupName('devs'), bobPrincipalId))
  .execute(client, 'gtest');

// 4. База и репозиторий приватны по умолчанию: открыть проход к таблице
await Batch.create('traverse')
  .add('db', admin.chmod(client, admin.refDatabase('gtest'), 0o755))
  .add('st', admin.chmod(client, admin.refStore('gtest', 'main'), 0o711))
  .execute(client, 'gtest');

// 5. Назначить группе таблицу
await Batch.create('chgrp')
  .add('cg', admin.chgrp(client, admin.refTable('gtest', 'main', 'shared'), groupId))
  .execute(client, 'gtest');

// 6. Установить режим 0o750: owner rwx + group r-x + other ---
await Batch.create('chmod')
  .add('cm', admin.chmod(client, admin.refTable('gtest', 'main', 'shared'), 0o750))
  .execute(client, 'gtest');
```

Результат:

| Пользователь | Доступ | Почему |
|---|---|---|
| admin (owner) | ✅ разрешён | owner → bits `rwx` (0o700 portion) |
| bob (member of `devs`) | ✅ разрешён | group → bits `r-x` (0o050 portion) |
| carol (не в группе) | ❌ чтение — `unknown_table` (exit 5); запись — `access_denied` (exit 4) | other → bits `---` (0o000 portion) |

Отказ в доступе к таблице при **чтении данных** приходит кодом
`unknown_table` — тем же, что и для отсутствующей таблицы, чтобы ACL не
служил оракулом существования (подробнее — в `07-operations.md`, раздел про
административный шелл). Тот же отказ для `DescribeTable` и `GetTableSchema`
маскируется как `unknown_table` с фиксированным ответом table-unavailable
для закрытой или отсутствующей таблицы. Проверка родительской базы остаётся
отдельной: отказ `Database Read` по-прежнему даёт `access_denied`.
**Запись и DDL** сохраняют свои правила отказа.

### Права привязаны к таблице, а не к имени

Права переезжают вместе с таблицей при `rename_table`, а освободившееся имя
остаётся без записи и потому открытым. Поэтому пакет запоминает, какую таблицу
означало каждое имя в момент проверки прав. Если до выполнения операции таблицу
удалили и создали заново или переименовали в это имя другую, операция не
выполняется: отказ `access_denied` («the authorized table registration changed
during the request»). То же для `drop_table`, `rename_table`, операций над
индексами, настроек буфера и хранения истории, `describe_table` и
`get_table_schema`. Повторный запрос проверит права заново. Пакет, который сам выполняет
DDL, может менять свои имена: тогда права на новую таблицу под именем
проверяются повторно. `create_table` с `if_not_exists` не даёт права читать уже
существующую таблицу.

### Дефолт — приватный

Новые база, репозиторий, таблица, функция, папка функций и валидатор получают
`mode: 0o700`: доступ есть только у создателя (и администратора), остальным он
открывается через `chmod`/`chgrp`.

Открыты по умолчанию (`0o777`) пространство имён функций `fn://`, папки,
существующие лишь как часть имени функции, и записи каталога, сохранённые без
mode. Компилятор исходников `compiler://` — System, `0o700`, то есть только
суперпользователь, пока доступ не выдан (см. ниже).

Имя без записи каталога открыто, только пока под ним ничего не работает:
например, пакет проверяет права до того, как сам создаст свою таблицу. Таблица
или репозиторий, уже работающие на сервере без строки каталога (между
регистрацией и записью строки, во время переименования), закрыты для всех, кроме суперпользователя. Исключение — регистрации
через API движка (`DbInstance::create_table`, `DbInstance::add_repo`): строки у
них не бывает, они открыты. Права есть только у объектов, созданных методами
`ShamirDb` или запросами.

### Какое право что открывает: исходники и правила схемы

Суперпользователь может всё перечисленное без выдачи прав.

| Действие | Нужное право | Выдать | Отозвать |
|---|---|---|---|
| Компилировать `lang = "shamir"` на сервере: `create_function`, `check_function` с полем `source` | `x` на `compiler://` (плюс `Create` на `fn://`, открытый по умолчанию) | `chown compiler://` пользователю; либо `chgrp` + `chmod 0o710` группе; либо `chmod 0o701` всем | `chown` обратно на `0` (System) или администратора; `chmod 0o700`; убрать из группы |
| Менять правила схемы таблицы: `set_table_schema`, `add_schema_rule`, `remove_schema_rule` | быть владельцем таблицы (`Manage`); биты mode, в том числе `w` на данные, этого не дают; группе это право выдать нельзя | `chown` таблицы пользователю | `chown` таблицы другому владельцу или на `0` |

```ts
const aliceId = await client.resolvePrincipal('alice');
await Batch.create('grant')
  .add('c', admin.chown(client, admin.refCompiler(), aliceId))
  .add('t', admin.chown(client, admin.refTable('billing', 'main', 'invoices'), aliceId))
  .execute(client, 'billing');

// отзыв
await Batch.create('revoke')
  .add('c', admin.chown(client, admin.refCompiler(), 0))
  .add('t', admin.chown(client, admin.refTable('billing', 'main', 'invoices'), 0))
  .execute(client, 'billing');
```

В оболочке: `chown compiler:// alice --yes`,
`chown billing/main/invoices alice --yes`; в Rust-клиенте —
`client.chown(db, res::compiler(), id)` и `res::table(..)`. Сами `chmod`,
`chown` и `chgrp` по сети выполняет суперпользователь.

* **Группе это право не выдаётся.** `Manage` (правила схемы и прочие операции
  владельца объекта) есть только у владельца и у суперпользователя: для него
  нет бита mode, а владелец — всегда один пользователь (`chown` принимает
  пользователя, не группу). `chgrp` с `chmod 0o770` открывает группе данные
  таблицы, но не её правила. Причина: правила ограничивают пишущих, и право
  группы на `w` позволяло бы им самим эти ограничения снимать.
* Одно и то же правило действует для прямой операции и для миграции прикладной
  схемы (`plan`, `apply`, возобновление прерванной). Менеджер базы без владения
  таблицей не может через миграцию ни изменить, ни снять её правила; правила
  таблицы, которую создаёт сама миграция, принадлежат её автору.
* `foreign_key` требует владения и той таблицей, на которую он ссылается
  (вставки проверяют её значения, `restrict` блокирует в ней удаления). Без
  владения отказ `access_denied` одинаков для существующей, отсутствующей и
  не имеющей индекса таблицы. `set_table_schema` заменяет правила целиком,
  поэтому это касается и ключей, которые он сохраняет. То же для ключа в
  `schema` у `create_table`.
* Право на `compiler://` — только на язык `shamir`, компилируемый внутри
  сервера. Rust-исходник больше не принимается вовсе: сервер не запускает для
  него компилятор — собери модуль сам и загрузи готовый `.wasm`. Загрузка
  готового `.wasm`, `net_grants`, `secret_grants`, переименование,
  `alter_function`, привязка и отвязка валидаторов остаются у суперпользователя.
* Выдавайте право как право исполнять код: функция получателя, вызванная другим
  пользователем, по умолчанию работает с правами вызывающего.
* Интерактивная транзакция (`TxExecute`) эти операции принимает только от
  суперпользователя.

## 5. Иерархия и traversal

Ресурсы образуют дерево:

```
/                              ← root
├── databases/
│   └── <db>/                  ← Database
│       └── <store>/           ← Store (repo)
│           └── <table>/       ← Table
│               ├── records    ← наследует mode таблицы
│               └── indexes    ← наследует mode таблицы
├── functions/                 ← FunctionNamespace
│   └── <function>             ← Function
├── users/
└── groups/
```

Для доступа к глубокому ресурсу нужна `x` (execute/traverse) на каждом
предке — как `x` на каталогах в POSIX. Чтобы отправлять пакеты, на саму базу
нужна ещё и `r`: пользователю одной таблицы дайте `r-x` на базу, `--x` на
репозиторий и права на таблицу. Этого хватает и для транзакции: `tx_commit`
заново проверяет права, нужные её пакетам, и не требует `w` на базу.
`tx_begin` и `call` требуют `x` на репозиторий; закрытый репозиторий отвечает
так же, как отсутствующий.

Внешние ключи действуют от имени схемы: `cascade` и `set_null` меняют дочернюю
таблицу без проверки прав пишущего на неё, а отказ `restrict` называет эту
таблицу и поле.

`admin.accessTree()` (этаж 3) показывает актуальное дерево с владельцами
и режимами.

## 6. Бизнес-доступ через процедуры

Функции (WASM-процедуры, [этаж 5](../05-functions.md)) могут выполняться
с правами **definer** (setuid): вызывается от имени владельца функции,
а не вызывающего. Это позволяет:

* дать пользователю доступ к данным **только** через процедуру;
* скрыть реализацию (private function → `other` не имеет `x`);
* делегировать ограниченные права без раскрытия таблицы.

Такая функция выполняется только в базе, для которой создана: вызов из другой
базы получает `access_denied`. `chown` функции делает её `invoker` и снимает
`setuid`, чтобы код прежнего владельца не заработал от имени нового.

Глобальные переменные функций (`ctx.global_*`) общие на весь процесс и не
разделены по владельцам: любой модуль читает и переписывает чужие ключи, а
общий предел (64 МиБ и 16 384 записи) один модуль может занять целиком. Не
держите в них то, что другим функциям видеть нельзя.

## Что важно знать уже сейчас (дозированно)

* **Имена полей общие на репозиторий.** Имена всех полей репозитория видны
  каждому, кто может читать или писать хотя бы одну его таблицу (или читать сам
  репозиторий); данные закрытых таблиц — нет. Номера полей маленькие и идут
  подряд, поэтому скрыть часть имён одного словаря нельзя. Если секретны сами
  имена, держите такие таблицы в отдельном репозитории.
  * Клиенты читают словарь (`InternerDump`) и пополняют его (`InternerTouch`)
    сами, superuser не нужен. Без прав на репозиторий и на его таблицы словарь
    не выдаётся.
  * Регистрация новых имён требует права записи на репозиторий или на любую его
    таблицу. Такой пишущий может израсходовать лимит имён репозитория — так же,
    как до числовых номеров мог это сделать, записывая строки.
* **Shomer — DAC.** Доступ определяется owner/group/mode на ресурсах; для
  «дать доступ нескольким людям» — группы. Роли — строковые метки на
  пользователях; объекта «роль» с разрешениями нет.
* **Admin обходит все проверки.** Bootstrap-админ (и любой
  `Actor::System`) минует gate Shomer.
* **`admin.accessTree()` — read-only.** Не меняет права, только показывает.
* **Удаление пользователя (`admin.dropUser(client, username)`) — HMAC-gated**,
  как и все деструктивные операции (этаж 2).

**Флаг `replicator` и права на репозиторий.** Учётная запись с флагом
`replicator` и правом `r` на репозиторий получает весь поток изменений этого
репозитория: все таблицы, какие бы права у таблицы ни были. Публикация этого не
ограничивает. Давайте этот флаг только реплике, которой можно хранить все эти
данные.

## Куда дальше

| Упёрся в… | Поднимайся на |
|---|---|
| «логика переезжает в БД, нужны WASM-функции» | [Этаж 5 — Функции](../05-functions.md) |
| «нужен полнотекстовый или векторный поиск» | [Этаж 6 — Поиск](./06-search.md) |
