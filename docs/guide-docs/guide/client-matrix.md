בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Матрица «рукопожатие × транспорт»

Какие способы войти (рукопожатия) на каких каналах связи (транспортах) поддерживает **сервер** и какие из них реализованы в каждом **клиенте**. С 0.1.0 обещание совместимости покрывает `@shamir/client`; `@shamir/client-node` — экспериментальный и вне обещания. Это единственное место с таблицей: остальные документы ссылаются сюда. Дизайн и обоснование: [`T9 design`](../../dev-artifacts/audits/2026-11-04-t9-client-matrix/DESIGN.md).

Принцип: сервер знает только протокол, а не клиента. «Браузерные» варианты — профили протокола под ограничения среды (нет TLS exporter, нет своих заголовков у WebSocket); ими может пользоваться любой клиент. Каждый клиент должен поддерживать каждую ячейку, которую допускает протокол, кроме физически невозможных на его платформе.

## Две оси

**Рукопожатия**
- **Сессия** — SCRAM + Argon2id, подпись сервера Ed25519, привязка к TLS. Вместо пароля можно войти по ключу Ed25519. Живую сессию продолжает **reconnect** на новом соединении, без пароля.

**Транспорты:** TCP+TLS, TCP без TLS (только loopback), WebSocket (native и браузерный профиль), QUIC, локальный IPC (Unix socket на Linux/macOS, Named Pipe на Windows). Сессионный HTTPS REST — отдельный необязательный слушатель (раздел «REST»). mTLS в коде отсутствует.

## Что поддерживает сервер

| Слушатель | binding_mode | Рукопожатие |
|---|---|---|
| `tcp`, `profile: tls_exporter` | 0x01 | сессия, reconnect |
| `tcp`, `profile: plain` (только loopback) | 0x00 | сессия, reconnect |
| `ws`, `profile: tls_exporter`, путь `/shamir/v1` | 0x01 | сессия, reconnect |
| `ws`, `profile: tls_no_export`, путь `/shamir/v1/browser`, Origin обязателен | 0x02 | сессия, reconnect |
| `unix`, `profile: plain` | 0x00 | сессия, reconnect |
| `quic`, `profile: tls_exporter` ([TRANSPORT_QUIC.md](../client-server-protocol-spec/TRANSPORT_QUIC.md)) | 0x01 | сессия, reconnect |
| `quic`, `profile: tls_no_export` (WebTransport), путь `/shamir/v1/browser`, Origin обязателен | 0x02 | сессия, reconnect |

Профиль принадлежит слушателю: клиент обязан прислать `binding_mode` своего слушателя.

Экспериментальный слушатель [mcp-jack](../client-server-protocol-spec/TRANSPORT_JACK.md) — не ячейка этой матрицы: рукопожатия и соединения у него нет, каждый запрос подписан ключом входа, а клиент — пакет mcp-jack. `@shamir/client` и `@shamir/client-node` только собирают для него запросы и читают ответы ([руководство](./mcp-jack.md)).

**Вне протокола намеренно:** вход по HTTP (SCRAM — дуплексный обмен, привязанный к соединению). mTLS не реализован.

## Что умеют клиенты

Статусы: **да** — реализовано и доказано тестом; **да (без e2e)** — реализовано, сквозного теста на клетку нет; **нет** — пробел, не запланирован; **не требуется** — причина в примечании; **невозможно** — физическая причина платформы.

| # | Рукопожатие × транспорт | Rust `shamir-client` | napi `shamir-client-node` | TS в Node | TS в браузере |
|---|---|---|---|---|---|
| 1 | сессия × TCP+TLS | да | да | да (тест: crates/client/shamir-client-ts/src/__tests__/connection/session/e2e-native-transports.test.ts) | невозможно: нет TCP |
| 1b | сессия × TCP без TLS (loopback) | да (тест: crates/devtools/shamir-e2e/tests/matrix/session/plain_session.rs) | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/connection/session/e2e-plain-ipc.test.ts) | невозможно |
| 2 | сессия × WS native (`tls_exporter`) | да (тест: crates/devtools/shamir-e2e/tests/matrix/session/ws_session.rs) | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/connection/session/e2e-native-transports.test.ts) | невозможно: нет exporter |
| 3 | сессия × WS, браузерный профиль (`tls_no_export`) | да (тест: crates/devtools/shamir-e2e/tests/matrix/browser/ws_browser_session.rs) | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | да | да |
| 4 | сессия × IPC | да | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | да (смена пароля по IPC: исправление S4) | невозможно |
| 5a | вход по ключу × TCP+TLS | да (тест: crates/server/shamir-server/tests/admin/identity/change_password_keys_e2e.rs) | да (тест: tests/e2e/tests/23-key-login.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/auth/e2e-key-login.test.ts) | невозможно: нет TCP |
| 5b | вход по ключу × TCP без TLS (loopback) | да (тест: crates/server/shamir-server/tests/e2e/key_login_e2e.rs) | да (тест: tests/e2e/tests/23-key-login.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/auth/e2e-key-login.test.ts) | невозможно |
| 5c | вход по ключу × WS native | да (тест: crates/server/shamir-server/tests/e2e/key_login_e2e.rs) | да (тест: tests/e2e/tests/23-key-login.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/auth/e2e-key-login.test.ts) | невозможно: нет exporter |
| 5d | вход по ключу × WS, браузерный профиль | да (тест: crates/devtools/shamir-e2e/tests/matrix/browser/ws_browser_key_login.rs) | да (тест: tests/e2e/tests/26-node-parity.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/auth/e2e-key-login.test.ts) | да (тест: crates/client/shamir-client-ts/src/platform/__tests__/live-browser/live-browser.test.ts) |
| 5e | вход по ключу × IPC | да (тест: crates/server/shamir-server/tests/e2e/key_login_e2e.rs) | да (тест: tests/e2e/tests/23-key-login.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/auth/e2e-key-login.test.ts) | невозможно |
| 6a | reconnect × TCP+TLS | да | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/connection/session/e2e-native-transports.test.ts) | невозможно |
| 6b | reconnect × WS native | да (тест: crates/devtools/shamir-e2e/tests/matrix/session/ws_resume.rs) | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/connection/session/e2e-native-transports.test.ts) | невозможно |
| 6c | reconnect × WS, браузерный профиль | да (тест: crates/devtools/shamir-e2e/tests/matrix/browser/ws_browser_resume.rs) | да (тест: tests/e2e/tests/26-node-parity.test.js) | да | да (тест: crates/client/shamir-client-ts/src/__tests__/connection/session/e2e-browser-resume.test.ts) |
| 6d | reconnect × TCP без TLS | да (тест: crates/devtools/shamir-e2e/tests/matrix/session/plain_resume.rs) | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/connection/session/e2e-plain-ipc.test.ts) | невозможно |
| 6e | reconnect × IPC | да (тест: crates/devtools/shamir-e2e/tests/smoke_local.rs) | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | да (тест: crates/client/shamir-client-ts/src/__tests__/connection/session/e2e-plain-ipc.test.ts) | невозможно |
| Q1 | сессия × QUIC (`tls_exporter`) | да (тест: crates/devtools/shamir-e2e/tests/matrix/session/quic/session.rs) | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | невозможно: в Node нет WebTransport | невозможно: нет exporter |
| Q2 | вход по ключу × QUIC (`tls_exporter`) | да (тест: crates/devtools/shamir-e2e/tests/matrix/session/quic/session.rs) | да (тест: tests/e2e/tests/23-key-login.test.js) | невозможно: в Node нет WebTransport | невозможно: нет exporter |
| Q3 | reconnect × QUIC (`tls_exporter`) | да (тест: crates/devtools/shamir-e2e/tests/matrix/session/quic/resume.rs) | да (тест: tests/e2e/tests/21-connection-matrix.test.js) | невозможно: в Node нет WebTransport | невозможно: нет exporter |
| Q4 | сессия × QUIC / WebTransport, браузерный профиль | нет | нет | невозможно: в Node нет WebTransport | да (тест: crates/client/shamir-client-ts/src/platform/__tests__/live-browser/webtransport.test.ts) |
| Q5 | вход по ключу × QUIC / WebTransport, браузерный профиль | нет | нет | невозможно: в Node нет WebTransport | да (без e2e) |
| Q6 | reconnect × QUIC / WebTransport, браузерный профиль | нет | нет | невозможно: в Node нет WebTransport | да (тест: crates/client/shamir-client-ts/src/platform/__tests__/live-browser/webtransport.test.ts) |

Из Node по QUIC: пакет `shamir-client` (napi), `connectQuic`, `connectKeyQuic` и `reconnectQuic`.

Строки 7–10 (токен × REST, токен × WS native, токен × WS браузерный, вход по паролю → токен) удалены вместе с API-токенами.

Примечания:
- Ячейка меняет статус на **да** только в PR, где лежит e2e, который её доказывает.
- Во всех сессиях TS-клиент проверяет личность сервера: подпись `identity_sig` (Ed25519) и пин `SHA256(pub_key)`. Передайте `trustedPin` — пин из доверенного источника или с прошлого соединения (`client.trustedPin()`). Несовпадение — одна типизированная ошибка во всех клиентах (Rust `ClientError::ServerIdentityChanged`, Node и TypeScript `ServerIdentityChangedError`), в том числе при подписанной ротации ключа сервера. Проверенная подписанная смена ключа лежит в `rotation` этой ошибки (прежний и новый пин, конец окна перехода) и сама собой не принимается. Незнакомый сервер по умолчанию не принимается ни одним клиентом: вход по паролю без пина требует явного `acceptNewHost: true` (trust-on-first-use), вход по ключу и переподключение требуют пин всегда. Отказ называет предъявленный пин — см. таблицу ниже. Транспортное доверие (`rejectUnauthorized` по умолчанию true и опция `tls.ca`) остаётся без изменений, кроме транспорта `ws-browser` клиента TypeScript в Node: там `tls.ca` принимается, а `rejectUnauthorized: false` — только для loopback-адресов.

## Пароль и личность сервера

| Возможность | Rust `shamir-client` | napi `shamir-client-node` | TS в Node и в браузере | Оболочка `shamir-server shell` |
|---|---|---|---|---|
| Смена пароля; выбор `keep_active`/`revoke_all` обязателен | да: `change_password` (тест: crates/server/shamir-server/tests/admin/identity/change_password_keys_e2e.rs) | да: `changePassword` (тест: tests/e2e/tests/24-password-change.test.js) | да: `changePassword` (тест: crates/client/shamir-client-ts/src/__tests__/auth/e2e-change-password.test.ts) | да: `password change` (тест: crates/server/shamir-server/tests/admin/shell/secure/password_change.rs) |
| Сообщение о завершённых сессиях после смены | `CloseCause::PasswordChanged` | `PasswordChangedError` | `PasswordChangedError` | `sessions_ended`, затем `primary_login_required` |
| Пин сервера — отпечаток `SHA256(pub_key)`, годный для следующего соединения | `server_pub_key_pin()` | `serverPubKeyPin()` | `serverPubKeyPin()`, `trustedPin()` | поле `pin` профиля |
| Незнакомый сервер: отказ с предъявленным пином | `ClientError::UnknownServer { presented_pin }` | `UnknownServerError.presentedPin` (тест: tests/e2e/tests/24-password-change.test.js) | `UnknownServerError.presentedPin` (тест: crates/client/shamir-client-ts/src/__tests__/engine/surface/e2e-operator.test.ts) | stderr `server presented pin: …` |
| Изменившийся ключ сервера, в том числе подписанная ротация | `ClientError::ServerIdentityChanged` (тест: crates/server/shamir-server/tests/admin/identity/auth_ok_hints_e2e.rs) | `ServerIdentityChangedError` (тест: tests/e2e/tests/26-node-parity.test.js; ротация — без e2e) | `ServerIdentityChangedError` (тест: crates/client/shamir-client-ts/src/__tests__/engine/surface/e2e-operator.test.ts; ротация — без e2e) | `pin_mismatch` |
| Несовместимая версия языка запросов: диапазон мажоров не пересекается или сервер его не объявил | `ClientError::QueryVersionIncompatible` | `QueryVersionIncompatibleError` (код `query_version_incompatible`) | `QueryVersionIncompatibleError` (код `query_version_incompatible`) | отказ соединения до первого запроса, ошибка называет оба диапазона |
| Имя учётной записи сохраняется после reconnect | да | да (ядро Rust) | да (`reconnectState()`) | не требуется: оболочка не переподключает |
| Свой подписант ключа входа | да: `CredentialKey::from_signer` (тест: crates/devtools/shamir-e2e/tests/matrix/ops/session/own_signer.rs) | да: `publicKey`, `sign` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `credentialKey` | не требуется: ключ из файла |
| Выгрузка состояния и продолжение сессии после `disconnect` | да: `reconnect_state` (тест: crates/devtools/shamir-e2e/tests/matrix/ops/session/exported_state.rs) | да: `reconnectState` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `reconnectState` | не требуется: оболочка не переподключает |
| Ключи входа: список, регистрация, добавление, отзыв | да | да: `listAuthKeys`, `beginAuthKeyEnrollment`, `addAuthKey`, `revokeAuthKey` (тест: tests/e2e/tests/26-node-parity.test.js) | да | да: `key enroll` |
| Подсказки входа по паролю: смена ключа сервера и обновление KDF | да: `rotation_in_progress()`, `kdf_upgrade_required()` | да: `rotationInProgress()`, `kdfUpgradeRequired()` | да: `rotationInProgress()`, `kdfUpgradeRequired()` (тест: crates/client/shamir-client-ts/src/core/protocol/session/__tests__/identity.test.ts) | нет |
| Выход: `logout`, с выбором «все сессии пользователя» | да: `logout` (тест: crates/devtools/shamir-e2e/tests/matrix/ops/session/session_end.rs) | да: `logout` (тест: tests/e2e/tests/25-logout.test.js) | да: `logout` (тест: crates/client/shamir-client-ts/src/__tests__/auth/session/e2e-logout.test.ts) | да: `logout [--others]` (тест: crates/server/shamir-server/tests/admin/shell/secure/logout.rs) |
| Завершение чужих сессий (superuser) | да: `kick_sessions` (тест: crates/devtools/shamir-e2e/tests/matrix/ops/session/session_end.rs) | да: `kickSessions` (тест: tests/e2e/tests/25-logout.test.js) | да: `kickSessions` (тест: crates/client/shamir-client-ts/src/__tests__/auth/session/e2e-logout.test.ts) | да: `kick` (тест: crates/server/shamir-server/tests/admin/shell/secure/logout.rs) |

## Операции сервера и настройки вызова в TS-клиенте

Таблица описывает только `shamir-client-ts` (Node и браузер). Тесты с настоящим сервером идут в ночном прогоне CI (`.github/workflows/ts-e2e-nightly.yml`), остальные — в CI каждого PR.

| Возможность | Как вызвать | Тест |
|---|---|---|
| Отмена запроса, транзакции, чужого курсора | `cancelRequest`, `cancelTx`, `cancelCursorAdmin` | `__tests__/engine/surface/e2e-operator.test.ts` |
| Статистика форм запросов | `listShapeStats`, `resetShapeStats` | там же |
| Удержания журнала (superuser) | `listJournalHolds`, `cancelJournalHold` | там же; `core/client/__tests__/parity/operator-calls.test.ts` |
| Состояние сервера, чтение строки по `_id`, репликация | `operatorStatus`, `getRecord`, `repl(replHello(..) / replPull(..))` | там же |
| Онлайн-бэкап и логический экспорт | `startBackup`, `backupStatus`, `cancelBackup`, `startExport`, `exportStatus`, `cancelExport` | там же (экспорт с настоящими квитанциями — `core/client/__tests__/parity/operator-calls.test.ts`) |
| DDL репликации | `publication`, `subscription` (в том числе `paused`), `replicationProfile`, `drop*` с подписью | `__tests__/engine/surface/e2e-options.test.ts` |
| Подпись опасных операций | `client.signOp(db, op)`; у `dropFunction`, `dropValidator`, `createFunction`, `createValidator` — `signer: client`; `canonicalBatchOp` для особых случаев | `core/client/__tests__/parity/signing.test.ts` |
| Get-or-create | `write.insert(..).onConflictSelect([..])` | `__tests__/engine/surface/e2e-options.test.ts` |
| Все поля `limits` пакета | `Batch.limits({...})` | там же |
| Значения u64 без потерь | `tx_handle` и `asOfVersion` принимают `bigint` | `core/client/__tests__/parity/lost-replies.test.ts`, `core/builders/write/__tests__/options-on-wire.test.ts` |
| Отмена ожидания вызова | `{ signal: AbortSignal }` | `core/client/__tests__/parity/lost-replies.test.ts` |
| Размер страницы курсора на каждую выборку | `cursor.setPageSize(n)` | там же |
| Типизированные ошибки; потерянный ответ на запись — неизвестный исход, не повторяется | `ShamirServerError`, `ConnectionLostError`, `ShamirTimeoutError`, `ShamirAbortError`, `isOutcomeUnknown` | там же |

Пути тестов — относительно `crates/client/shamir-client-ts/src/`.

Использование из Node: [`node-client.md`](./node-client.md), из Rust: [`rust-client.md`](./rust-client.md).

## Возможности сервера в оболочке

Оболочка `shamir-server shell` — клиент оператора на Rust SDK. Порядок работы, формы документов и подтверждения — в [руководстве по эксплуатации](./07-operations.md#административный-шелл-рабочий-маршрут-оператора).

| Возможность сервера | Команды оболочки | Статус |
|---|---|---|
| Проверка связи, состояние, версия | `ping`, `status`, `version show`/`stamp` | да (тест: crates/server/shamir-server/tests/admin/shell/state_data/goldens.rs) |
| Точечное чтение, подсчёт, первые строки | `data get`/`count`/`head` | да (тест: crates/server/shamir-server/tests/admin/shell/state_data/goldens.rs) |
| Запросы: фильтр, порядок, лимит, агрегаты; чтение курсором | `data query [--page-size N]` | да (тест: crates/server/shamir-server/tests/admin/shell/state_data/data_ops.rs) |
| Запись: вставка, изменение, удаление, upsert, пакет и транзакция пакетом | `data insert`/`update`/`delete`/`upsert`/`apply` | да (тест: crates/server/shamir-server/tests/admin/shell/state_data/data_ops.rs) |
| Интерактивные транзакции | `tx begin`/`commit`/`rollback` (только интерактивный режим) | да (тест: crates/server/shamir-server/tests/admin/shell/state_data/data_ops.rs) |
| Подписка на изменения таблицы, журнал изменений, ожидание видимости | `data watch`, `changes`, `wait` | да (тест: crates/server/shamir-server/tests/admin/shell/state_data/data_ops.rs) |
| Базы, хранилища, таблицы, индексы: создание, переименование, удаление | `db`, `repo`, `table`, `index` | да (тест: crates/server/shamir-server/tests/admin/shell/state_data/catalogue_ops.rs) |
| Схема таблицы, буфер, хранение истории и её очистка | `schema set`, `table buffer`/`buffer-set`/`buffer-alter`/`retention`/`purge` | да (тест: crates/server/shamir-server/tests/admin/shell/state_data/catalogue_ops.rs); `schema add`/`remove`, `repo alter` — без e2e |
| Функции, папки функций, валидаторы: из файла, проверка, замена, экспорт функции, удаление | `function`, `validator` | да (тест: crates/server/shamir-server/tests/admin/shell/state_data/catalogue_ops.rs) |
| Учётные записи, роли, группы, superuser и replicator | `user`, `role`, `group` | да (тест: crates/server/shamir-server/tests/admin/shell/secure/operator/accounts.rs) |
| Права на ресурсы | `rights show`, `chmod`, `chown`, `chgrp`, `user list`, `group tree`/`members` | да (тест: crates/server/shamir-server/tests/admin/shell/access_activity/mutations.rs) |
| Ключи входа, смена пароля, завершение сессий | `key`, `password change`, `logout`, `kick` | да (тест: crates/server/shamir-server/tests/admin/shell/secure/logout.rs) |
| Активность и отмена запроса | `activity sessions`/`requests`/`cancel` | да (тест: crates/server/shamir-server/tests/admin/shell/access_activity/activity.rs) |
| Транзакции и курсоры узла, их отмена | `activity transactions`/`cursors`/`cancel-tx`/`cancel-cursor` | да (тест: crates/server/shamir-server/tests/admin/shell/secure/operator/operate.rs); отмена — без e2e |
| Лог, журнал аудита и метрики сервера (superuser) | `log`, `audit`, `metrics` | да (тест: crates/server/shamir-server/tests/admin/shell/secure/operator/observe.rs) |
| Статистика форм запросов, статус DDL-операции | `shapes list`/`reset`, `ddl status` | да (тест: crates/server/shamir-server/tests/admin/shell/secure/operator/operate.rs) |
| Миграции схемы приложения из файла | `schema-migration status`/`plan`/`apply --file` | да (тест: crates/server/shamir-server/tests/admin/shell/secure/operator/operate.rs) |
| Репликация: профили, публикации, статус | `replication publications`/`status`/`publication-*`/`profile-*` | да (тест: crates/server/shamir-server/tests/admin/shell/secure/operator/operate.rs) |
| Репликация: подписки, hello, pull | `replication subscription-*`/`hello`/`pull` | да (без e2e); список подписок — тест: crates/server/shamir-server/tests/admin/shell/state_data/subscriptions.rs |
| Копии и онлайн-экспорт | `backup`, `export online` | да (тест: crates/server/shamir-server/tests/admin/shell/maintenance/backup.rs); экспорт — тест: crates/server/shamir-server/tests/admin/shell/maintenance/export_online.rs |

Чего оболочка не предлагает:

- под-пакеты, `for_each`, условия `when`/`after` и ссылки `$query` между операциями одного пакета;
- `on_conflict` и `returning_fields` у записи; keyset-пагинацию `after`; вычисляемые фильтры и параметры векторного поиска;
- у подписки — фильтры, маски событий, несколько источников, реактивный пакет или вызов, `from_version`;
- экспорт валидатора: такой операции нет в протоколе сервера (`ExportFunction` есть только у функций).

## Возможности сервера по клиентам

Строки — запросы (`DbRequest`) и операции с отдельным ответом; все остальные `BatchOp` идут через `execute` у каждого клиента. Оболочка описана в своём руководстве.

| Возможность | Rust `shamir-client` | napi `shamir-client-node` | TS `@shamir/client` |
|---|---|---|---|
| `ping`, батч (`execute`) | да | да | да |
| Интерактивные транзакции: begin, execute, commit (с ожиданием видимости), rollback | да | да (тест: tests/e2e/tests/26-node-parity.test.js) | да |
| Ожидание видимости версии | да (тест: crates/devtools/shamir-e2e/tests/matrix/ops/admin/operator_calls.rs) | да: `waitForVisibility` (тест: tests/e2e/tests/26-node-parity.test.js) | да (тест: `__tests__/engine/surface/e2e-operator.test.ts`) |
| Курсоры: размер страницы, свой размер на следующие выборки, отмена | да: `CursorStream::set_page_size` | да: `streamCursor` (`setPageSize`), `createCursor`, `fetchNext`, `cancelCursor` | да: `setPageSize` |
| Подписки с доставкой по именам | да: `named_subscription` | да: `subscribe` | да: `runLive` + `nameData` |
| Значения события в пакете или вызове доставки (таблица, операция, ключ, версия коммита) | да: `val::event` (тест: crates/devtools/shamir-e2e/tests/interner/named_rows.rs) | да: `filter.event` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `filter.event` (тест: `__tests__/connection/e2e-subscriptions.test.ts`) |
| Точечное чтение по id | да: `get_record` | да: `getRecord` | да: `getRecord` |
| Статус оператора | да: `operator_status` | да: `operatorStatus` | да: `operatorStatus` |
| Статус DDL-операции | да (тест: crates/devtools/shamir-e2e/tests/matrix/ops/admin/operator_calls.rs) | да: `getDdlOpStatus` (тест: tests/e2e/tests/26-node-parity.test.js) | да (тест: `__tests__/engine/surface/e2e-operator.test.ts`) |
| Активность | да: `list_activity` | да: `listActivity` | да |
| Лог, журнал аудита и метрики сервера (superuser) | да: `read_log`, `read_audit`, `server_metrics` (тест: crates/devtools/shamir-e2e/tests/matrix/ops/admin/observe.rs) | да: `readLog`, `readAudit`, `serverMetrics` (без e2e) | да: `readLog`, `readAudit`, `serverMetrics` (без e2e) |
| Отмена запроса, транзакции, курсора; статистика форм запросов | да (курсор и статистика — тест: crates/devtools/shamir-e2e/tests/matrix/ops/admin/operator_calls.rs) | да: `cancelRequest`, `cancelTx`, `cancelCursorAdmin`, `listShapeStats`, `resetShapeStats` | да |
| Пользователи: создать, superuser, replicator | да | да | да |
| Метка HMAC разрушающих операций | `sign_op`, `hmac_tag_hex` | `signOp`, `hmacTagHex` (билдеры берут клиента как подписанта) | `signOp`, `hmacTagHex` |
| Журнал изменений (`changes_since`), с инкарнациями таблиц | да: `changes_since`, `changes_since_with_incarnations` | да: `changesSince` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `changesSince` |
| `principal64` по имени пользователя | да: `list_users` | да: `resolvePrincipal` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `resolvePrincipal` |
| Онлайн-бэкап и логический экспорт (superuser) | да: `start_backup`, `backup_status`, `cancel_backup`, `start_export`, `export_status`, `cancel_export` | да: `startBackup`, `backupStatus`, `cancelBackup`, `startExport`, `exportStatus`, `cancelExport` (тест: tests/e2e/tests/26-node-parity.test.js; успешный экспорт из Node — без e2e) | да: те же имена, что в Node |
| Словари имён полей этого клиента | да: `dictionary_snapshots`, `interner_cache` | да: `dictionaries` | да: `dictionaries` |
| Поколение сессии (растёт при reconnect) | да: `generation` (тест: crates/devtools/shamir-e2e/tests/matrix/ops/rest/sdk.rs) | да: `generation()` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `generation()` |
| Репликация (`repl`) | да | да: `repl` | да: `repl` |
| Удержания журнала (superuser) | да: `list_journal_holds`, `cancel_journal_hold` (тест: crates/devtools/shamir-e2e/tests/matrix/ops/admin/operator_calls.rs) | да: `listJournalHolds`, `cancelJournalHold` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `listJournalHolds`, `cancelJournalHold` |
| Подсказки входа: ротация ключа сервера, обновление KDF, версия языка запросов | да | да: `rotationInProgress`, `kdfUpgradeRequired`, `serverQueryVersion` | да: `rotationInProgress`, `kdfUpgradeRequired`, `serverQueryVersion` |
| Объект базы: `tx` с откатом, живые подписки | да: `transaction`, `named_subscription` | да: `db(name)` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `db(name)` |
| Отмена вызова | да: уронить future | да: `{ signal }` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `{ signal }` |
| Квитанции коммитов по алиасам | да: `execute_with_receipts`, `reconcile_receipts` | да: `executeWithReceipts`, `reconcileReceipts` (тест: tests/e2e/tests/26-node-parity.test.js) | да: `executeWithReceipts`, `reconcileReceipts` |

Публичные методы и экспорты TypeScript-клиента и пакета Node сверяет тест по объявлениям типов: `crates/client/shamir-client-ts/src/core/client/__tests__/parity/node-surface.test.ts`. Каждое различие там перечислено с причиной.

## Дедлайны и исход `commit`

Правило одно для всех SDK.

| Что | По умолчанию | `0` | Rust | Node и TypeScript |
|---|---|---|---|---|
| Подключение | 10 с | без ограничения | `connect_timeout` | `connectTimeoutMs` |
| Всё рукопожатие, включая локальный IPC | 30 с | без ограничения | `handshake_timeout` | `handshakeTimeoutMs` |
| Запрос | 35 с; у долгой операции — без ограничения | без ограничения | `request_timeout` | `requestTimeoutMs` |

REST-сессия берёт дедлайн запроса своего соединения, если ей не задан свой (Rust `RestSession::with_request_timeout`; Node и TypeScript `openRestSession(authority, { requestTimeoutMs })`), `reconnect` — прежнего соединения. Ушедшая запись после дедлайна имеет неизвестный исход.

**Долгие операции.** Сервер выполняет их до конца, сколько бы это ни заняло, поэтому без заданного вызывающим дедлайна запрос с такой операцией ждёт ответа: создание индекса (построение и перестроение), переименование индекса и таблицы, изменение схемы (`set_table_schema`, `add_schema_rule`, `remove_schema_rule`), применение миграции схемы приложения, очистка истории, создание, изменение и проверка функций, создание валидаторов. То же для такой операции внутри вложенного пакета или `for_each`. Заданный дедлайн действует на них так же, как на остальные запросы. Копия и экспорт стартуют фоновой задачей и отвечают сразу; всё прочее, в том числе ожидание видимости `strict` и удаление таблицы или базы, получает обычный дедлайн. Оболочка ограничивает команду 60 с, а долгую операцию ждёт до ответа или Ctrl+C.

Отклонённый пакет интерактивной транзакции, успевший что-то накопить, оставляет только откат: следующие пакеты и `commit` во всех клиентах отвечают `tx_rollback_only` (не повторяемо, действие `rollback_and_restart`, «откатите и начните заново»); оболочка называет тот же код и сохраняет транзакцию для `tx rollback`. REST транзакций не имеет.

`commit` успешен только для закоммиченной транзакции: `aborted` и `indeterminate` — ошибка (Rust `ClientError::TransactionOutcome`; Node и TypeScript — `ShamirDbError` с `transaction`). Оболочка сообщает их как `transaction_aborted` и `timeout_outcome_unknown`. Транзакционный пакет через `execute` разрешается с `transaction.status`.

## Оставшиеся различия клиентов

Возможности у клиентов одни и те же; различается то, что следует из языка.

| Что | Rust | Node и TypeScript |
|---|---|---|
| Отмена вызова | уронить future | `{ signal: AbortSignal }` у вызова |
| Транзакция с откатом | `client.transaction(..)`: откат при `drop` | `client.db(name).tx(fn)`: откат при исключении |
| Батч по именам и живые подписки | `execute_named` и `named_subscription`: имена переводятся по замыканию билдера | `client.db(name)`: `run`, `query`, `batch`, `runLive` (билдеры несут имена полей) |
| Вопросы об ошибке | методы `ClientError`: `is_outcome_unknown`, `is_retryable`, `client_action` | `isOutcomeUnknown(error)`, свойства `retryable`, `clientAction` |
| Переподключение | `client.reconnect(..)`; после `disconnect` — `client.reconnect_state()` и `state.reconnect(..)` | Node: `client.reconnect*()` и `client.reconnectState()` с `state.reconnect*()`; TypeScript: `reconnect(client.reconnectState())` |
| Свой подписант ключа входа | `CredentialSigner` и `CredentialKey::from_signer` | Node: `publicKey` и `sign`; TypeScript: `credentialKey.sign` |

Классы ошибок: пакет Node экспортирует свои имена и имена TypeScript для тех же случаев, `instanceof` работает с любым: `ConnectionClosedError` = `ConnectionLostError`, `ServerEnvelopeError` = `ShamirServerError`, `LoginRefusedError` = `HandshakeVersionMismatchError`, `RequestTimeoutError` и `ConnectTimeoutError` — подклассы `ShamirTimeoutError`.

Свой подписант и состояние переподключения есть у всех трёх клиентов. Состояние нигде не печатается и живёт только в памяти; оно работает один раз, а использованное, старое и любое после `logout` отклоняется.

Вопросы об ошибке и ответы на них общие: `is_outcome_unknown`, `is_retryable`, `is_version_conflict`, `is_cursor_handle_lost` у `ClientError` в Rust; `isOutcomeUnknown`, `isRetryableCode`, `isVersionConflict`, `isCursorHandleLost` в Node и TypeScript. У `ServerIdentityChanged` во всех трёх есть `reason`: `pin_mismatch` или `identity_sig_invalid`.

Правило потерянного ответа тоже одно:

- Исход неизвестен только у записи, которая ушла. Чтение, идемпотентное закрытие (отмена, `rollback` транзакции, закрытие курсора) и вызов, который не был отправлен, исход не оставляют неизвестным. То, что отклонил сам клиент, в Rust — `ClientError::NotSent`.
- Таймаут такого чтения — `retryable`; таймаут записи — нет.
- После потери соединения каждый следующий вызов называет потерянное соединение, ничего не отправляет и не считается неизвестным.
- `408`, `429` и `503` REST-слушатель даёт до исполнения, но доказывает это только ответ самого сервера. Сессия, принимающая лишь названный соединением сертификат, считает такой отказ повторяемым; за прокси (`with_trust`, `caPem`, свой `fetch`, браузер) прокси мог ответить после пересылки, и запись с таким статусом имеет неизвестный исход. `500` не доказывает, что запись не применена.
- Отказ базы на нетранзакционный пакет: операции коммитятся по одной, а ошибка одна на весь пакет. Если в пакете есть запись и это не одна простая операция (в том числе `for_each`, вложенный пакет из нескольких операций, вызов функции, применение миграции), исход неизвестен и повтор запрещён. Исключения — коды, которые сервер даёт только до первой операции: `unsupported_query_version`, `read_only_replica`, `online_backup_follower_read_only`, `visibility_wait_invalid`, `unknown_repo_scope` с названной операцией; `dictionary_mismatch`, если в пакете нет вызова функции: её собственный запрос может получить тот же отказ уже после записи; у пакета без миграции схемы ещё `permission_denied`, `hmac_required`, `hmac_mismatch`; `unknown_db`, `schema_migration_in_progress` и `schema_migration_in_doubt` — только если в пакете нет ни административной записи, ни вызова функции: их сервер может отклонить этими кодами в свою очередь. Транзакционный пакет остаётся «всё или ничего», если в нём нет административных записей: они коммитятся вне транзакции, и откат их не отменяет. То же с пакетом `txExecute` интерактивной транзакции: операции над данными только накапливаются, а административные записи коммитятся сразу, поэтому отказ такого пакета из нескольких операций имеет неизвестный исход.
- `result_too_large`, `cancelled`, `wal_durability`, `wal_requires_reopen` и `internal` сервер даёт и после исполнения: у записи исход неизвестен при любой форме пакета. Если рядом с записью стоит `subscribe`, то же верно для `unknown_table` и `server_busy`: подписки начинаются после коммита. После `timeout` от одной операции над записями и от транзакции ничего не остаётся: срок проверяется в последний раз до коммита. Оболочка сообщает неизвестный исход как `outcome_unknown` (кроме `cancelled`).
- Одна административная операция — это несколько шагов, и коммитится она сама. Её отказ доказывает, что ничего не сделано, только если код даётся до первого шага: нет прав, имя занято или его нет, версия схемы другая. Иначе исход неизвестен: `rename_index` может оставить оба индекса, `create_scram_user` — пользователя без ролей. `tx_commit` с `tx_not_found` тоже неизвестен: транзакцию мог завершить прежний коммит, ответ на который потерян.
- Правило одно на все клиенты и на `outcome` именованной формы: [`TRANSACTION_OUTCOMES.md`](../client-server-protocol-spec/TRANSACTION_OUTCOMES.md#what-a-refusal-leaves-one-rule-for-all-clients).
- DDL, снимающий репозиторий или базу, сбрасывает их словари, каким бы путём ни ушёл: `execute`, готовый запрос (`send_request`, `request` REST-сессии), транзакция.
- Номера полей репозитория без его словаря не уходят: Rust-клиент отказывает до отправки (`unknown_repo_scope`), если словарь этого репозитория у него есть; иначе отказывает сервер. Node и TypeScript переводят имена сами и объявляют словарь всегда.

Что клиент не выполняет молча и чем кончается подписка:

- Один алиас называет одну операцию. TypeScript и Node отказывают в `add`, `subBatch` и `forEach` ошибкой `BatchAliasError` с именем алиаса (`a` и `@a` — один алиас), а два таких ключа в готовом объекте пакета — при отправке. Rust отказывает в `try_build` (`BuildError::DuplicateAlias`; так же отклоняется `return_only` с незнакомым алиасом); `build()` пакет не проверяет и оставляет первую операцию.
- Неизвестный лишний член рядом с `$param`, `$fn`, `$ref`, `$expr`, `$cond`, `$event` (`path` допустим только у `$query`), `bind` без `handle` и способ доставки, не названный у одного из нескольких источников (пропуск равен `records`), — отказ до отправки. В Rust такие формы не выразимы типами.
- Целое уходит точно или не уходит: в TypeScript и Node `number` вне безопасного диапазона отклоняется, `bigint` и `litU64` сохраняют значение (выше `i64::MAX` `litU64` в фильтре уходит десятичным текстом, в записываемом значении — числом, а вычисленным в записываемое значение отклоняется); оболочка отклоняет целое в документе, не помещающееся в 64 бита.
- `NaN` и бесконечности не записываются, не фильтруются и не передаются параметрами вызова: TypeScript и Node отклоняют их до отправки, Rust — `NonFiniteFloat` из `Doc::build`, `Query::build`, `Update`/`Delete::build` и `try_build`, а сервер отказывает с `validation` записи и значениям `set`, в том числе вычисленным им самим.
- Результат `subscribe`/`unsubscribe`, который не возвращён (`returnResult: false`, `returnOnly` без него, пропуск по `when`), не ошибка: подписки для него нет, остальной пакет читается.
- Потеря соединения кончает подписку: Rust — `next()` даёт `None`, причина в `termination()`; TypeScript и пакет Node (`client.subscribe` и `db(name).runLive`) — `next()` отклоняется ошибкой соединения; оболочка `data watch` заканчивается ошибкой `connection_lost`. `close`, `logout` и `unsubscribe` заканчивают цикл без ошибки. Переподключённый клиент старые подписки не продолжает: подпишитесь заново.

## REST

Слушатель `security.rest_listener` отдаёт только `ping` и запросы без состояния. REST-сессию открывают по уже аутентифицированному соединению, и она живёт, пока открыто это соединение. Интерактивные транзакции, курсоры, подписки, репликация и управление учётными данными идут только через сессионный WebSocket/TCP/IPC. Контракт: [TRANSPORT_HTTP.md](../client-server-protocol-spec/TRANSPORT_HTTP.md).

| Клиент | Открыть | Отправить |
|---|---|---|
| Rust `shamir-client` | `open_rest_session(authority)` | `ping`, `request`, `execute` |
| napi `shamir-client-node` | `openRestSession(authority, { caPem, requestTimeoutMs })` (тест: tests/e2e/tests/26-node-parity.test.js) | `ping`, `request`, `execute` |
| TS в Node и в браузере | `openRestSession(authority, options)` | `ping`, `request`, `execute` |
| Оболочка `shamir-server shell` | на каждую команду | `rest ping`, `rest count` |

Потерянный ответ на отправленный запрос клиенты не повторяют; исход неизвестен, если это запись. CORS сервер не поддерживает, поэтому из браузера REST доступен только со страницы того же origin.
