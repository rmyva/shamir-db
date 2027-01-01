בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Node.js-клиент (`@shamir/client-node`, napi)

Как подключиться к серверу из Node.js нативным биндингом `@shamir/client-node` (крейт `crates/client/shamir-client-node`). Какие способы входа и транспорты вообще есть — в [`client-matrix.md`](./client-matrix.md).

Батчи собираются билдерами из `@shamir/client` (`Batch`, `ddl`, `write`, `Query`, `filter`): `Batch.create(id).add(alias, операция)....build()`. С 0.1.0 `@shamir/client` покрывают обещанием совместимости; `@shamir/client-node` — экспериментальный и вне его. Объект `{ id, queries }` руками не пишется.

Схемные миграции приложения из Node идут через типизированный API `@shamir/client` (`ApplicationMigrationClient`, `ApplicationMigrationSet`) поверх этого же биндинга как транспорта — см. [`SCHEMA_MIGRATIONS.md`](../../../crates/client/shamir-client-ts/docs/SCHEMA_MIGRATIONS.md).

<!-- js-declare password: string -->
<!-- js-declare oldPassword: string -->
<!-- js-declare newPassword: string -->
<!-- js-declare host: string -->
<!-- js-declare port: number -->
<!-- js-declare serverName: string -->
<!-- js-declare username: string -->
<!-- js-declare kid: string -->
<!-- js-declare privateKey: Buffer -->
<!-- js-declare publicKey: Uint8Array -->
<!-- js-declare trustedPin: Buffer -->
<!-- js-declare keyService: { sign(message: Buffer): Promise<Uint8Array> } -->
<!-- js-declare confirmWithUser: (pin: string) => Promise<void> -->
<!-- js-declare admin: ShamirClient -->
<!-- js-declare sessionHandle: bigint -->
<!-- js-declare batch: object -->
<!-- js-declare resp: import('@shamir/client-node').BatchResponse -->
<!-- js-declare reread: () => Promise<void> -->
<!-- js-declare opId: string -->
<!-- js-declare requestExecId: bigint -->
<!-- js-declare txHandle: bigint -->
<!-- js-declare cursorId: bigint -->
<!-- js-declare source: string -->
<!-- js-declare caPem: string -->

```js
const { Batch, ddl, write, Query, filter } = require('@shamir/client');
```

`@shamir/client` — ES-модуль: `require` берёт его с Node 20.19 и 22.12, на более старых версиях используйте `await import('@shamir/client')`.

Перед установкой возьмите `deploy/VERIFY.md` из доверенного тега релиза, а не из папки со скачанными файлами. Сначала проверьте контрольные суммы `.sha256`, затем подписи `.bundle` для обоих архивов — `shamir-client-node-<target>-<tag>.tgz` и `shamir-client-ts-<tag>.tgz`. Для cosign укажите точный адрес workflow релиза с этим тегом и издателя `https://token.actions.githubusercontent.com`. Устанавливайте пакеты, только если прошли обе проверки. Контрольная сумма выявляет повреждение, но не подтверждает издателя; `.release-meta` содержит тег и ревизию исходников и не заменяет проверку подписи. Команды и пример для PowerShell — в [`deploy/VERIFY.md`](../../../deploy/VERIFY.md).

## `execute`: имена полей и `@shamir/client`

`execute(db, batch)` принимает объект из `Batch.build()` и возвращает результаты по алиасам, строки — с именами полей. По проводу идут только числа: имена в id и обратно переводит пакет `@shamir/client` (`@shamir/client/numeric`). У `@shamir/client-node` это необязательная peer-зависимость той же версии, поэтому ставятся оба архива:

```sh
npm install ./shamir-client-node-<target>-<tag>.tgz ./shamir-client-ts-<tag>.tgz
```

`db(name)`, квитанции и `Batch.execute(client, db)` тоже требуют его. Без `@shamir/client` работают вход и переподключение, `ping`, смена пароля, `logout`/`kickSessions`, `createScramUser`, `setSuperuser`, `setReplicator`, `repl` (байты) и `hmacTagHex`. Всё, где есть имена полей или билдеры (`execute`, транзакции, курсоры, подписки, `getRecord`, операторские вызовы, ключи входа, `execute` по REST), отклоняется с сообщением, что установить.

- Словари репозиториев приходят при входе (пароль, ключ, `reconnect`) и используются без запросов. Имя или репозиторий, которых в них нет, запрашиваются у сервера: это ещё один-два запроса, каждый со своим `requestTimeoutMs`. Словарь живёт вместе с объектом клиента.
- Каждое чтение и подписка объявляют словарь репозитория. Словаря нет или репозиторий заменён — сервер отвечает `dictionary_mismatch`, ничего не выполнив; клиент загружает словарь и повторяет батч один раз.
- Целое, точно представимое в `number`, приходит как `number`, иначе как `bigint`. `bigint` вне диапазона int64/uint64 и неточный `number` отклоняются (`RangeError`) до отправки. `Buffer`/`Uint8Array` передаются в обе стороны.
- `repl` принимает и возвращает байты: их строят и читают `encodeReplRequest` и `decodeReplResponse` из `@shamir/client/numeric`. Байты `events` ответа pull несут у события `dictionary` (инкарнация словаря, под которым записаны `value`), а у изменения `incarnation` (какая именно таблица этого имени записана); старый сервер их не присылает.

## Сессия (SCRAM): TCP+TLS

```js
const { ShamirClient } = require('@shamir/client-node');

const client = await ShamirClient.connect({
  host: '127.0.0.1',
  port: 7331,
  serverName: 'localhost',
  username: 'alice',
  password: 'secret',
  acceptNewHost: true, // TOFU: запомнить пин сервера при первом подключении
});

await client.execute('default', Batch.create('mk')
  .add('mk', ddl.createDb('shop'))
  .build());
await client.execute('shop', Batch.create('t')
  .add('mr', ddl.createRepo('main'))
  .add('tb', ddl.createTable('items', { repo: 'main' }))
  .build());
await client.execute('shop', Batch.create('w')
  .add('w', write.upsert('items', { id: 'a' }, { id: 'a', qty: 1 }))
  .build());
const resp = await client.execute('shop', Batch.create('r')
  .add('r', Query.from('items').where(filter.eq('id', 'a')))
  .build());
console.log(resp.results.r.records);

await client.close();
```

## WebSocket, QUIC, plain loopback, IPC

Параметры похожи на `connect` (`host`, `port`, `username`, `password`, `acceptNewHost`, таймауты), но не одинаковы: у `connectPlain` нет `serverName` (TLS нет), а `connectLocal` вместо `host`/`port` принимает `addr`. Точные имена опций — в `js/facade/options.d.ts`.

У нативного Node-биндинга таймауты те же, что в Rust: `0` — без ограничения. Без опции `connectTimeoutMs` — 10 000 мс, `handshakeTimeoutMs` — 30 000 мс, `requestTimeoutMs` — 35 000 мс; у [долгой операции](./client-matrix.md#дедлайны-и-исход-commit) (построение индекса, миграция, очистка истории) без заданного `requestTimeoutMs` дедлайна нет. Долгому ожиданию `mode: 'strict'` задайте `requestTimeoutMs` больше или `0`; REST-сессия берёт дедлайн соединения.

```js
const fs = require('fs');

// Сессия по WebSocket (слушатель ws, profile: tls_exporter).
const ws = await ShamirClient.connectWs({
  host: '127.0.0.1', port: 7333, serverName: 'localhost',
  username: 'alice', password: 'secret', acceptNewHost: true,
});

// Браузерный профиль WebSocket: слушатель ws, profile: tls_no_export,
// путь /shamir/v1/browser; Origin обязателен и должен быть в allowlist слушателя.
const browser = await ShamirClient.connectWsBrowser({
  host: '127.0.0.1', port: 7334, serverName: 'localhost',
  origin: 'https://app.example',           // пустая строка = заголовка нет, слушатель откажет
  username: 'alice', password: 'secret', acceptNewHost: true,
  caPem: fs.readFileSync('ca.pem', 'utf8'), // доверять этому сертификату; без него — WebPKI-корни
});

// QUIC поверх UDP (слушатель quic, profile: tls_exporter).
const quic = await ShamirClient.connectQuic({
  host: '127.0.0.1', port: 7335, serverName: 'localhost',
  username: 'alice', password: 'secret', acceptNewHost: true,
});

// TCP без TLS: только loopback.
const plain = await ShamirClient.connectPlain({
  host: '127.0.0.1', port: 7332,
  username: 'alice', password: 'secret', acceptNewHost: true,
});

// Локальный IPC: путь к Unix socket или имя Named Pipe.
const local = await ShamirClient.connectLocal({
  addr: process.platform === 'win32' ? '\\\\.\\pipe\\shamir' : '/run/shamir.sock',
  username: 'alice', password: 'secret', acceptNewHost: true,
});
```

- `connectPlain` **только для loopback**: для любого другого адреса он отвечает ошибкой, в тексте которой есть `loopback`, и не открывает сокет.
- `connectQuic` принимает те же параметры и даёт те же ошибки, что `connect`. `connectTimeoutMs` ограничивает рукопожатие QUIC: если UDP по пути заблокирован, приходит `ConnectTimeoutError`; перехода на TCP клиент сам не делает.
- `connectWs`, `connectQuic` и `connectPlain` подключаются к **первому** адресу, в который разрешилось имя хоста; перебора адресов нет.
- `connectWsBrowser` — браузерный профиль WebSocket: без Origin (или с Origin вне allowlist слушателя) upgrade отклоняется (400/403); `serverName` — имя, с которым сверяется сертификат; `caPem` — PEM доверенного CA, по умолчанию встроенные WebPKI-корни.

## Вход по ключу

Вместо пароля можно войти ключом Ed25519, открытая часть которого уже добавлена к учётной записи (см. «Ключи входа»). Пин сервера обязателен: клиент ничего не подписывает, пока сервер не докажет, что он тот самый.

```js
const client = await ShamirClient.connectKey({
  host: '127.0.0.1', port: 7331, serverName: 'localhost',
  username: 'admin',
  kid,                          // идентификатор ключа, выданный при добавлении
  privateKey,                   // Buffer, 32 байта (seed Ed25519)
  trustedPin,                   // Buffer, 32 байта
});
```

`authority` — необязательный параметр: по умолчанию клиент подписывает набранные `host:port`. Слушатель должен на это отвечать: настройка `authority` принимает только своё значение, а без неё (только loopback) — его адрес и `localhost` с тем же портом. Задайте параметр или настройку, если клиенты набирают другое имя.

Вместо `privateKey` можно дать свой подписант — ключ в HSM, агенте или службе ключей: `publicKey` (32 байта) и `sign(bytes)`, возвращающий 64-байтовую подпись Ed25519 или промис с ней.

```js
const client = await ShamirClient.connectKey({
  host, port, serverName, username, kid, trustedPin,
  publicKey,                       // Buffer, 32 байта
  sign: (message) => keyService.sign(message),
});
```

Библиотека проверяет подпись по `publicKey` до отправки; подписываемые байты те же, что и с `privateKey`. Ошибка `sign` приходит как `cause` отказа входа; молчащий `sign` обрывается по `handshakeTimeoutMs`.

Есть варианты `connectKeyWs` и `connectKeyQuic` (те же параметры), `connectKeyPlain` (только loopback, без `serverName`), `connectKeyLocal` (`addr` вместо `host` и `port`; `authority` по умолчанию равен `addr`) и `connectKeyWsBrowser` (браузерный профиль: к параметрам `connectKeyWs` добавляются `origin` и необязательный `caPem`).

## Незнакомый сервер

Без `trustedPin` и без `acceptNewHost: true` вход по паролю заканчивается ошибкой `UnknownServerError` до отправки чего-либо, производного от пароля. В `presentedPin` — отпечаток `SHA256(server_pub_key)`, который предъявил сервер: сверьте его по доверенному каналу и повторите вход с `trustedPin`.

```js
const { ShamirClient, UnknownServerError } = require('@shamir/client-node');

const options = { host: 'db.example.com', port: 7331, serverName: 'db.example.com', username: 'alice', password };
let client;
try {
  client = await ShamirClient.connect(options);
} catch (error) {
  if (!(error instanceof UnknownServerError)) throw error;
  await confirmWithUser(error.presentedPin.toString('hex')); // ваша проверка
  client = await ShamirClient.connect({ ...options, trustedPin: error.presentedPin });
}
const pin = client.serverPubKeyPin(); // тот же отпечаток: сохраните его
```

## Смена пароля

```js
await client.changePassword(oldPassword, newPassword, 'keep_active'); // или 'revoke_all'
```

- Третий аргумент обязателен, значения по умолчанию нет: `keep_active` оставляет ключи входа действующими, `revoke_all` отзывает все. Отсутствующее или другое значение — `TypeError`, ничего не отправляется.
- Новый пароль: от 12 до 1024 символов, не одни пробелы и не один повторённый символ.
- Неверный старый пароль — `ShamirDbError` с `code: 'access_denied'`.
- В сессии, открытой bootstrap-токеном, `oldPassword` — сам токен: так администратор один раз задаёт первый пароль.
- После успеха сервер завершает все сессии учётной записи, эту тоже: следующие вызовы бросают `PasswordChangedError`. Закройте клиента и войдите заново с новым паролем.
- Привязка канала сессии используется автоматически, на всех транспортах.

## Переподключение без пароля

Подключённый клиент может продолжить ту же сессию на новом соединении. Пароль и ключ входа не нужны: сессию доказывает её собственный ключ, который живёт только в памяти клиента.

```js
const next = await client.reconnect({ host: '127.0.0.1', port: 7331, serverName: 'localhost' });
await client.close();   // старое соединение запросы больше не обслуживает
await next.ping();
```

- `reconnectWs`, `reconnectQuic`, `reconnectPlain` и `reconnectLocal` делают то же через WebSocket, QUIC, TCP без TLS (только loopback) и локальный IPC.
- Привязка канала должна совпадать: TCP+TLS, обычный WebSocket и QUIC взаимозаменяемы, а сессию TLS нельзя продолжить по TCP без TLS, и наоборот.
- Для браузерного профиля — `reconnectWsBrowser({ host, port, serverName, caPem })`: `Origin` берётся тот, с которым открыта сессия.
- `client.reconnectState()` выгружает состояние сессии, чтобы продолжить её после `disconnect()`: `state.reconnect*()` с теми же параметрами. После выгрузки `close()` только закрывает соединение. Секреты остаются в нативной памяти: `toString` и JSON их не показывают. Состояние работает один раз (сервер меняет handle при каждом переподключении); использованное или старое, а также любое после `logout()` отклоняется.

```js
const state = client.reconnectState();
await client.disconnect();
const next = await state.reconnect({ host, port, serverName: 'localhost' });
```
- Подписки на новое соединение не переносятся: подпишитесь заново.
- После перезапуска сервера или истечения сессии нужен обычный вход. Закрытый клиент продолжить нельзя.

## Завершение сессии

```js
await client.logout();                          // эта сессия
await client.logout({ otherSessions: true });   // эта и все остальные сессии пользователя
await admin.kickSessions('bob');                // все сессии bob, только superuser
await admin.kickSessions('bob', sessionHandle); // одна: session_handle из списка активности
```

`logout()` завершает сессию на сервере, забывает её секреты и закрывает клиент; каждый вызов возвращает число завершённых сессий. `close()` тоже завершает сессию и сразу освобождает её место (на учётную запись их 16); клиент, который уже вызвал `reconnect`, только закрывает соединение — сессия перешла к преемнику. `disconnect()` всегда только закрывает соединение.

Соединение без запросов сервер рвёт через 10 минут, сессию без запросов завершает через 15. Клиент сам шлёт `ping` после трёх минут тишины; `setKeepalive(ms)` меняет период, `setKeepalive(null)` выключает. Процесс Node из-за этого не остаётся жить.

Сессия заканчивается также при смене пароля, отзыве ключа входа (все сессии этого пользователя), изменении флага superuser или replicator, перезапуске сервера, после 15 минут без запросов и через 8 часов после первичного входа.

## Транзакции

```js
const tx = await client.txBegin('shop', 'main', 'serializable'); // без третьего аргумента — snapshot
await client.txExecute('shop', tx.tx_handle, Batch.create('t')
  .add('w', write.upsert('items', { id: 'b' }, { id: 'b', qty: 2 }))
  .build());
const receipt = await client.txCommit('shop', tx.tx_handle, { mode: 'strict' }); // или txRollback
await client.waitForVisibility('shop', 'main', receipt.commit_version, { mode: 'strict' });
```

Отклонённый `txExecute`, успевший что-то накопить, оставляет транзакции только откат: следующие `txExecute` и `txCommit` отвечают `tx_rollback_only` (не повторяемо, действие `rollback_and_restart`) — вызовите `txRollback` и начните заново. `db.tx` откатывает сам.

`tx_id` транзакции — всегда `bigint`, и для малых значений (сравнивайте с `7n`; `JSON.stringify` без своего преобразования на нём падает). `abort_code` — всегда `number`. `snapshot_version`, `commit_version` и `commitVersion` пуша подписки — тоже всегда `bigint` (сравнивайте с `9n`, не с `9`), как и `visible_through` и `blocking_version` состояния `pending`. Квитанции внутри сырого `value` под-батча или `forEach` не преобразуются: там те же поля могут быть `number`.

`txCommit` делает одну попытку и разрешается только для закоммиченной транзакции: `aborted` и `indeterminate` — `ShamirDbError` с исходом в `error.transaction`. Если ответа нет (`RequestTimeoutError`, `ConnectionClosedError`), исход неизвестен: повторять вслепую нельзя.

## Объект базы `db(name)`

`client.db(name)` — это `Db` из `@shamir/client` поверх этого клиента: `run`, `rows`, `query`, `withRepo`, `batch`, `cursor`, `tx`, `runLive` и подписанные `dropTable` и прочие ведут себя так же.

В `db(name)` действует поведение TypeScript SDK: фильтры порядка (`gt`, `gte`, `lt`, `lte`) с положительным `bigint` выше `i64::MAX` отклоняются до отправки, потому что такое значение уходит десятичной строкой и не сравнимо по порядку с `Int`. Равенство сохраняет точное сравнение.

Для обычного пакета TypeScript SDK ставит клиентский дедлайн по эффективному `max_execution_time_secs` (от 1 до 3600 секунд) плюс 5 секунд. Явный `requestTimeoutMs` переопределяет его; `0` отключает дедлайн. Долгие операции остаются без дедлайна по умолчанию, если не задан `requestTimeoutMs`.

`@shamir/client` только читает имена из числового словаря репозитория; неизвестное имя, используемое только для чтения, считается отсутствующим и не регистрируется. Это сохраняется, даже если тот же пакет содержит запись. Имена, используемые записью, по-прежнему регистрируются при необходимости.

`runLive(batch, { maxQueuedEvents })` задаёт предел очереди каждой подписки от 1 до 65 536, по умолчанию 256. При переполнении итерация отклоняется с `SubscriptionOverflowError` после выдачи сохранённых событий. Нативный строгий буфер `runLive` независимо удерживает не более 256 пушей на подписку: его переполнение тоже сигнализируется и приводит к `SubscriptionOverflowError`, даже если `maxQueuedEvents` задан больше. Отдельный предварительный буфер хранит пуши, пришедшие до регистрации обработчика подписки; его независимые пределы — 256 кадров на id подписки, 1 024 кадра суммарно и 32 MiB данных. Потеря пушей в этом буфере также отклоняет итерацию с `SubscriptionOverflowError` после выдачи сохранённого префикса. Нативная подписка `client.subscribe` не меняется: у неё потерянные пуши учитываются в `missed`, а последующий `slow_consumer` выдаётся элементом итерации. Серверный конец `closed` или `slow_consumer` в `runLive` отклоняет итерацию с `SubscriptionEndedError` после выдачи уже поставленных в очередь событий. Локальный `return()` завершает итерацию без ошибки. После переполнения или серверного конца восстановите состояние по последней безопасной контрольной точке коммита/версии (`changesSince` или новая подписка с `fromVersion`), а не по транспортному `seq`: подписки не воспроизводят пропущенный хвост автоматически.

`Batch.returnAll(true)` пакет `@shamir/client` передаёт как `true`; если опция не задана, числовой wire передаёт `false`. Если тихий keepalive ping `@shamir/client` не получает ответа за 30 секунд, канал закрывается; ожидающие вызовы отклоняются с `ConnectionLostError`, исход уже отправленной записи неизвестен.

```js
const db = client.db('shop');
const rows = await db.query('items').where(filter.eq('id', 'a')).rows();

const done = await db.tx(async (tx) => {
  await tx.run(write.upsert('items', { id: 'c' }, { id: 'c', qty: 3 }));
}); // исключение из функции откатывает транзакцию

const { subs } = await db.runLive(
  db.batch('live').add('items', subscribe({ table: 'items' })),
  { maxQueuedEvents: 512 },
);
try {
  for await (const event of subs.items) {
    if (event.kind === 'event') console.log((await subs.items.nameData(event)).value);
    break;
  }
} finally {
  await subs.items.unsubscribe();
}
```

Выход из цикла по подписке `runLive` (`break`) только прекращает чтение в клиенте; на сервере её заканчивает `unsubscribe()`. Подписка самого `client`, описанная ниже, отписывается при выходе из цикла сама.

В TypeScript типы даёт `client.db<import('@shamir/client').Db>('shop')`.

## Отмена вызова

Каждый вызов принимает `{ signal }` последним аргументом (у `execute` — после `visibilityWait`, `undefined`, если ожидания нет), как в TypeScript:

```js
const controller = new AbortController();
const pending = client.execute('shop', batch, undefined, { signal: controller.signal });
controller.abort(); // pending отклоняется с ShamirAbortError (name: 'AbortError')
```

Сигнал, сработавший до вызова, ничего не отправляет. Отправленный запрос продолжает выполняться на сервере (останавливает его `cancelRequest`), а ответ отбрасывается; `error.unknownOutcome` — `true` только для записи.

## Квитанции

```js
const { reconcileReceipts } = require('@shamir/client-node');

const { receipts } = await client.executeWithReceipts('shop', batch); // нетранзакционный батч
const seen = await reconcileReceipts(receipts, (repo, version) =>
  client.waitForVisibility('shop', repo, version, { mode: 'strict' }));
```

`executeWithReceipts` и `reconcileReceipts` экспортирует и сам пакет `@shamir/client-node`.

## Курсоры

```js
for await (const row of await client.streamCursor('shop', Query.from('items'), 100)) {
  console.log(row); // выход из цикла отменяет курсор
}

const first = await client.createCursor('shop', Query.from('items'), 100);
const next = await client.fetchNext(first.cursor_id, 500); // свой размер страницы
await client.cancelCursor(first.cursor_id);
```

Курсор отдаёт все строки запроса. Запрос с `limit()`, `offset()`, `page()` или `after()` отклоняется до отправки; чтобы остановиться раньше, выйдите из цикла или вызовите `cancelCursor`. Если `next()` завершился ошибкой, вызовите `close()` в `finally`, чтобы освободить известный курсор; если отмена не удалась, `close()` отклоняется с этой ошибкой, и его можно вызвать снова. Если сервер такого курсора уже не знает или его срок истёк, `close()` завершается без ошибки. Требования к keyset-чтению и поведение курсоров см. в [Pages](../reference/OQL.md#pages).

## Подписки

```js
const { subscribe } = require('@shamir/client');

const subscription = await client.subscribe('shop', subscribe({ table: 'items' }));
for await (const push of subscription) {
  if (push.kind === 'event') console.log(push.data.op, push.data.value);
  if (push.missed > 0) await reread(); // ваша функция
}
```

- Выход из `for await` отписывается на сервере; то же делает `subscription.unsubscribe()`. Локальный `close()` или функция остановки `on()` серверную подписку не заканчивают: последующий `unsubscribe()` отправляет операцию отписки, одновременные вызовы объединяются в один запрос. После серверного конца (`closed`, `slow_consumer`) или подтверждённой отписки `unsubscribe()` ничего не отправляет; отказавший запрос (в том числе на потерянном соединении) отклоняется и его можно повторить.
- Таблицу источника, репозиторий или базу удалили либо переименовали: последнее событие несёт `push.data.variant === 'reactive-error'` и `push.data.code === 'unknown_table'`, затем цикл заканчивается. Ещё не доставленные изменения удалённой или переименованной таблицы получает только суперпользователь, остальные источники подписки дочитываются. `dictionary_mismatch` там же — под именем репозитория другой экземпляр. Правила общие для всех клиентов: `SUBSCRIPTIONS.md`, §1.
- `push.kind`: `ready` (живая доставка началась), `event`, `gap` (сервер пропустил версии начиная с `gapAt`), `slow_consumer` (сервер закрыл подписку, цикл заканчивается).
- **Медленный читатель нативной подписки.** В `client.subscribe` нативный Node-клиент хранит до 256 пушей локально; последующие он отбрасывает, не останавливая чтение соединения. Следующий доставленный пуш сообщает число потерь в `missed`; `slow_consumer` приходит как элемент итерации, после которого поток заканчивается. Эта нативная подписка не использует `SubscriptionOverflowError` или `SubscriptionEndedError` из TypeScript SDK.
- Разрыв соединения нативной подписки — отклонённый `next()` с `ConnectionClosedError`. Подписки `db(name).runLive` используют `@shamir/client` и отклоняют шаг с `SubscriptionEndedError` после серверного `closed` или `slow_consumer`, предварительно отдав очередь; локальный `return()` остаётся тихим. Потеря соединения у `runLive` даёт ошибку соединения. `close`, `disconnect` и `logout` заканчивают циклы без ошибки.

## Чтение записи и статус

```js
const row = await client.getRecord('shop', 'main', 'items', resp.results.r.records[0]._id);
const status = await client.operatorStatus();                        // superuser
const ddlStatus = await client.getDdlOpStatus('shop', 'main', 'items', opId); // null — сервер операцию не знает
```

Нет записи — `ShamirDbError` с `code: 'not_found'`.

## Superuser и подпись разрушающих операций

```js
await client.createScramUser('bob', password, []);
await client.setSuperuser('bob', true);
await client.setReplicator('bob', true);

// Клиент сам служит подписантом для билдеров.
await client.execute('shop', Batch.create('d').add('d', ddl.dropTable(client, 'shop', 'main', 'items')).build());

const page = await client.listActivity('shop', { scope: 'all', kind: 'all' });
await client.cancelRequest('shop', requestExecId);
await client.cancelTx('shop', txHandle);
await client.cancelCursorAdmin('shop', cursorId);
await client.listShapeStats('shop', { repo: 'main', limit: 50 });
await client.resetShapeStats('shop', { repo: 'main' });

// Лог сервера, журнал аудита и метрики этого узла (superuser).
const log = await client.readLog('shop', { min_level: 'warn', limit: 50 });
const newer = await client.readLog('shop', { min_level: 'warn', continuation: log.continuation });
const audit = await client.readAudit('shop', { user: 'bob' });
const metrics = await client.serverMetrics('shop', { name_prefix: 'shamir_' });

// Удержания журнала для первой загрузки реплик (superuser).
const holds = await client.listJournalHolds('shop', { repo: 'main' });
if (holds.length > 0) await client.cancelJournalHold('shop', { repo: 'main', id: holds[0].id });
```

У `list_activity`, отмен, статистики форм, чтения лога, аудита и метрик свой вид ответа: через `execute` они не идут, нужны методы выше.

`continuation` непрозрачен: его возвращают без изменений и с теми же фильтрами. Обход кончается только там, где его нет: пустая страница ещё может его иметь. `ShamirDbError` с `code: 'cursor_expired'` — продолжить с этого места нельзя, обход начинают заново без него. `seq`, `offset`, `time_ns` и `ring_id` — всегда `bigint`, счётчики — `number`, пока точны. Время в наносекундах задают как `bigint`. Остальные правила — в [руководстве по эксплуатации](./07-operations.md#лог-аудит-и-метрики-из-программы).

## Ключи входа

```js
const { Ed25519Keypair } = require('@shamir/client');

const seed = require('crypto').randomBytes(32);   // это privateKey для connectKey
const key = Ed25519Keypair.fromSeed(seed);
const publicKey = Buffer.from(key.publicKey);
const challenge = await client.beginAuthKeyEnrollment(publicKey, 'laptop');
const transcript = client.authKeyEnrollmentTranscript(publicKey, challenge);
const { kid } = await client.addAuthKey(challenge.challenge_id, publicKey, key.sign(transcript));

await client.listAuthKeys();
await client.revokeAuthKey(kid);
```

`{ forUser }` у каждого вызова — чужая учётная запись (superuser).

## Подсказки входа

`client.rotationInProgress()` — идущая смена ключа сервера, о которой сообщил успешный вход (`previousPub`, `transitionUntilNs`), или `null`; `client.kdfUpgradeRequired()` — сервер просит сменить пароль ради усиления KDF; `client.serverQueryVersion()` — согласованная при соединении мажорная версия языка запросов: наибольший общий мажор из диапазона `[min, max]`, который сервер объявил в grant. Если диапазоны не пересекаются или сервер диапазона не объявил, соединение не открывается: ошибка `QueryVersionIncompatibleError` (код `query_version_incompatible`) приходит до первого запроса и называет оба диапазона.

## Журнал изменений и пользователи

```js
const changes = await client.changesSince('shop', 'main', 0n, 100);        // события после версии 0
const tagged = await client.changesSince('shop', 'main', 0n, 100, true);   // с incarnation у изменения
const principal = await client.resolvePrincipal('bob');                    // bigint для chown и групп
```

Позиции в ответе `changesSince` — точные `bigint`; `key` и `value` — байты записи.

## Копии и экспорт (superuser)

```js
const started = await client.startBackup('shop', '/backups');   // путь на сервере
const status = await client.backupStatus('shop');
await client.cancelBackup('shop');

const { export_id } = await client.startExport('shop', { repo: 'main' });
const exported = await client.exportStatus('shop');
await client.cancelExport('shop');
```

Копия и экспорт идут фоновой задачей сервера; после потерянного ответа читайте статус, старт не повторяйте. Экспорт требует настроенного `security.export_root`, без него — `ShamirDbError` с `code: 'unsupported_operation'`.

## Подпись, словари, поколение сессии

```js
const unsigned = ddl.createFunction('f', { source }); // метки ещё нет
const signed = client.signOp('shop', unsigned);             // копия с меткой этой сессии
const fields = client.dictionaries.fieldMap('shop', 'main'); // getId(name), getName(id)
const pin = client.trustedPin();                            // то же, что serverPubKeyPin()
const generation = client.generation();                     // растёт при reconnect
```

`client.dictionaries` называет номера полей из `error.faults` и байтов `changesSince`. Секреты сессии наружу не выдаются (в TypeScript это `sessionHandle`, `holderSigner`): переподключают `client.reconnect*()` и `client.reconnectState()`.

## REST

Если на сервере включён `security.rest_listener`, запросы без состояния можно слать по HTTPS от имени уже открытой сессии:

```js
const rest = await client.openRestSession('db.example.com:7443', { caPem, requestTimeoutMs: 10000 });
await rest.ping();
const reply = await rest.execute('my_app', batch);         // тот же объект, что и для client.execute
const listed = await rest.request({ op: 'ping' });          // любой запрос без состояния, ответ по именам
```

- `requestTimeoutMs` (`0` — без ограничения) заменяет дедлайн соединения; у сессии есть `rest.authority` и `rest.expiresAtNs`.
- Каждый запрос берёт одноразовый nonce по соединению `client`, поэтому REST-сессия живёт, пока оно открыто; `logout` и kick завершают её.
- Имена полей `rest.execute` узнаёт у сервера тоже по REST, отдельными запросами.
- Без `caPem` клиент принимает только тот сертификат, отпечаток которого сервер назвал по этому соединению; `caPem` нужен, когда TLS завершается перед сервером.
- Транзакции, курсоры, подписки, репликацию и управление учётными данными REST не принимает (`RestHttpError`, `status: 403`).
- `RestUnknownOutcomeError` означает, что запрос ушёл, а ответ потерян: запись могла примениться, клиент её не повторяет; у чтения `unknownOutcome` — `false`.
- `RestHttpError` со статусом `408`, `429` или `503` — `retryable`, если ответил сам сервер (сессия без `caPem`) или это чтение. С `caPem` перед сервером прокси, который мог ответить после пересылки: у записи `unknownOutcome` — `true`, повтор запрещён. `RestNotSentError` — до слушателя не достучались, ничего не отправлено.

## Ошибки и секреты

- Ошибки уровня базы приходят как `ShamirDbError` с полями `.code`, `.retryable` и `.clientAction`; ошибки чтения по версии — его подкласс `VisibilityError` (у `as_of_visibility_timeout` есть `requested`, `visible_through`, `blocking_version`).
- Операции нетранзакционного пакета коммитятся по одной, а ошибка одна: отказ такого пакета с записью приходит с `unknownOutcome: true` и `retryable: false` — часть могла примениться, сверьтесь до повтора. Неизвестен исход и у одной административной операции, если код не доказывает, что ни один её шаг не выполнен. У доказанного отказа `unknownOutcome` — `false`; без пакета `@shamir/client` об этом говорит только код. Правило и исключения — в [`client-matrix.md`](./client-matrix.md#оставшиеся-различия-клиентов).
- Сессия и конверт: `ServerEnvelopeError` (`.code` от сервера), `ReconnectRequiredError`, `ConnectionClosedError` (`.cause`), `ServerIdentityChangedError`, `RequestTimeoutError`, `UnknownServerError`, `PasswordChangedError`. `retryable` — только `RequestTimeoutError` чтения и `ServerEnvelopeError` `rate_limited`; после потери ответа на запись исход неизвестен. После потери соединения каждый следующий вызов отклоняется `ConnectionClosedError` с `unknownOutcome: false`. `ConnectTimeoutError` (`.phase`: `connect` или `handshake`) — `retryable`: запрос ещё не отправлялся. Прочие ошибки транспорта и входа — обычный `Error`.
- Имена TypeScript для тех же случаев тоже экспортированы: `ConnectionLostError` (= `ConnectionClosedError`), `ShamirServerError` (= `ServerEnvelopeError`), `ShamirTimeoutError` (основа `RequestTimeoutError` и `ConnectTimeoutError`), `HandshakeVersionMismatchError` (= `LoginRefusedError`).
- Вход и REST: `LoginRefusedError` (сервер закрыл вход без ответа: лимит, блокировка, 16 сессий), `ChallengeLayoutError`, `SessionAuthError` (`.code`), `RestConfigError`. После `logout()` каждый вызов сервера отклоняется `LoggedOutError`, после `close()` и `disconnect()` — `ConnectionClosedError` с `unknownOutcome: false`.
- `isOutcomeUnknown(error)` — могла ли запись примениться (смысл тот же, что в TypeScript); `isVersionConflict(error)` — перечитайте запись и пишите с новым `expected_version`; `isCursorHandleLost(error)` — бросьте дескриптор курсора.
- `ServerIdentityChangedError` — ключ сервера не тот, что в пине, или подпись не сошлась (`.reason`: `pin_mismatch` или `identity_sig_invalid`; `presentedPin`, где он известен). Подписанная смена ключа лежит в `.rotation` (`previousPin`, `newPin`, `transitionUntilNs`); сама она не принимается — сверьте `newPin` по доверенному каналу.
- Текста от сервера в ошибке нет, только числовой код (и место отказа, когда сервер его назвал): разные серверные причины с одним кодом неразличимы. Например, `pagination_too_large` и `work_budget_exceeded` приходят как `validation`, а чужой дескриптор транзакции — как `access_denied`.
- Запись, не прошедшая схему, приходит с кодом нарушенного правила (`missing_required`, `type_mismatch`, …). `error.faults` — отказы по полям: код и путь из номеров полей.
- Батч, который нельзя записать (например, ссылка на неизвестный алиас), отклоняется до отправки как `ShamirDbError` с `code: 'validation'`.
- Тексты ошибок не содержат пароль, билет и пин.
- **Строку или `Buffer` в JavaScript нельзя гарантированно затереть**: пароль и билет остаются в памяти процесса, пока их не соберёт сборщик мусора, и могут попасть в дамп. Держите их как можно короче и не логируйте. Это ограничение среды JavaScript, а не биндинга.
