# Дизайн: проверка pinned-идентичности сервера ДО отправки client_proof (SCRAM-PIN-ORDER)

Задача: #1988. Дата: 2026-11-26. Статус: дизайн, до кода; после независимого ревью — реализация.

## 0. Резюме

Сегодня клиент отправляет SCRAM `client_proof` **раньше**, чем проверяет
pinned-идентичность сервера: pin (`SHA256(server_pub_key)`) проверяется только
в `process_auth_ok` после того, как proof ушёл в сеть
(`crates/net/shamir-connect/src/client/handshake.rs:268-277`), а публичный ключ
сервера физически появляется на проводе только в `auth_ok`
(`crates/net/shamir-connect/src/server/auth/handshake.rs:85-105`). Роуг-эндпоинт,
завершивший TLS/WS-upgrade и выдавший валидный challenge, получает proof,
salt и KDF-параметры и получает возможность офлайн-атаки по словарю.

Решение (вариант A, см. §3): сервер доказывает идентичность **в самом
challenge** — подписью Ed25519 текущего identity-ключа над транскриптом
challenge (оба nonce, salt, KDF, transport/binding, exporter); клиент
проверяет pin и подпись **до** запуска Argon2id и до вычисления proof.
Ноль дополнительных round trip. Прецедент уже есть в коде: resume-путь
делает ровно это перед раскрытием билета (`WireResumeProofInit` /
`resume_proof_message`, RV-CLIENT-DE75ADDD).

Тестируемая гарантия после изменения: **сервер, не доказавший pinned-идентичность,
не получает ни одного байта, производного от пароля.**

---

## 1. Текущий поток, сообщение за сообщением

### 1.1. Формат сообщений и общие поля

Полный SCRAM идёт четырьмя фреймами поверх транспортного фреймера
(`shamir_transport_tcp::framing::{read_frame, write_frame}`, вызовы в
`crates/client/shamir-client/src/client/handshake/scram.rs:71,76,129,134`).
Размер pre-auth фрейма ограничен `MAX_PRE_AUTH_FRAME` (4 КиБ,
`crates/net/shamir-connect/src/common/types/limits`,
использование: `scram.rs:8` и серверный комментарий HIGH-1 в
`crates/server/shamir-sync/src/sync/connection/handshake.rs:162-164`).

Wire-структуры клиента (`crates/client/shamir-client/src/client/handshake/wire.rs`):

- `WireAuthInit` (стр. 7-14): `user`, `client_nonce[32]`, `binding_mode u8`, `version u8`.
- `WireChallenge` (стр. 17-26): `salt[16]`, `memory_kb u32`, `time u32`,
  `parallelism u32`, `argon2_version u8`, `server_nonce[32]`.
  **Поля идентичности сервера в challenge НЕТ.**
- `WireClientProof` (стр. 29-32): `client_proof[32]`.
- `WireAuthOk` (стр. 80-105): `server_signature`, `server_pub_key`,
  `identity_sig`, `session_id`, `expires_at_ns`, опциональные
  `resumption_ticket`, `server_query_version`, `rotation_in_progress`,
  `kdf_upgrade_required`.

Серверные mirror-структуры: `wire::AuthInit` / `wire::Challenge` /
`wire::ClientProof` в `crates/server/shamir-sync/src/sync/connection/handshake.rs`
(сериализация challenge: стр. 266-276).

Домен подписи идентичности (`crates/net/shamir-connect/src/common/user/identity.rs:26-54`):

```text
identity_input = "SHAMIR-IDENTITY-v1"      // IDENTITY_V1, 18 байт
              || SHA256(server_pub_key)    // 32
              || u8(transport_kind) || u8(binding_mode)
              || tls_exporter_or_zeros(32)
              || auth_message              // канонический SCRAM-транскрипт
              || session_id(32) || u64_be(expires_at_ns)
```

`auth_message` (`crates/net/shamir-connect/src/common/messages/auth_message.rs`,
TS-зеркало `crates/client/shamir-client-ts/src/core/protocol/scram.ts:129-170`)
конкатенирует username, оба nonce, salt, KDF, transport/binding, exporter и
версию протокола — то есть оба nonce уже входят в `identity_input`, но
`identity_sig` вычисляется только для `auth_ok`.

### 1.2. Шаги полного SCRAM (все SCRAM-транспорты одинаковы)

Шаги ниже — фактический порядок в коде; транспорт влияет только на то, что
находится *под* фреймером (TLS, WS-upgrade, IPC-сокет) и на значение
`tls_exporter_or_zeros` / `binding_mode`.

| # | Кто → кому | Сообщение | Файл:строки (клиент) | Файл:строки (сервер) | Что клиент уже проверил |
|---|---|---|---|---|---|
| 0 | — | TCP/TLS-хендшейк, (WSS: upgrade), IPC-коннект | `shamir-client` transport | `accept_loops.rs:129,197,262,380,488` | (TLS-сертификат — только для token/WebPKI-путей; для SCRAM с pin — ничего о сервере) |
| 1 | клиент → сервер | `auth_init` | `scram.rs:63-73`; `handshake.rs:187-194` | decode `handshake.rs (sync):165-192`; `ServerHandshake::new` `shamir-connect/server/auth/handshake.rs:123-173` | ничего (только локальные ограничения builder: pin или `accept_new_host`, `handshake.rs:149-154`) |
| 2 | сервер → клиент | `challenge {salt, kdf, server_nonce}` | чтение `scram.rs:76-102`; `process_challenge` `handshake.rs:203-242` | `hs.challenge()` `shamir-connect/server/auth/handshake.rs:186-196`; запись `sync/handshake.rs:264-283` | KDF-лимиты (`validate_client_limits`, `scram.rs:99-102`); **pin НЕ проверяется — ключа сервера ещё нет** |
| 3 | клиент (локально) | Argon2id + proof | `spawn_blocking` `scram.rs:104-123`; `DerivedKeys::derive`, `build_client_proof` `common/primitives/scram.rs:51-77` | — | — |
| 4 | клиент → сервер | `client_proof` | `scram.rs:125-131` | чтение `sync/handshake.rs:285-310` | **proof уже на проводе** |
| 5 | сервер → клиент | `auth_ok` | чтение `scram.rs:133-138`; `verify_auth_ok` → `process_auth_ok` `handshake.rs:252-308` | `verify_proof` `shamir-connect/server/auth/handshake.rs:204-259`; `HandshakeError`-ветки `sync/handshake.rs:349-412` | (1) SCRAM mutual auth `handshake.rs:262-266`; (2) **pin** `handshake.rs:268-277`; (3) Ed25519 strict `handshake.rs:279-295`; (4) TOFU-захват pin `handshake.rs:297-302` |

Ключевой факт, подтверждённый кодом: проверка pin (шаг 5.2) выполняется
**после** отправки proof (шаг 4) на всех SCRAM-транспортах. Premise brief
подтверждается.

### 1.3. Транспорты, несущие полный SCRAM

Перечисление путей приёма — `AcceptPath` в
`crates/server/shamir-server/src/engine/server/server_launcher/support/helpers.rs:109-122`:

1. **TCP + TLS, `binding_mode = 0x01` (tls_exporter)** — `AcceptPath::TcpTlsExporter`;
   exporter передаётся в `handle_connection` (`accept_loops.rs:129,380,488`).
   Клиент: `shamir-client` `connect`/`connect_host` (админ-оболочка,
   `docs/dev-artifacts/design/admin-shell.md:155`, `ENTRY:68-163`).
2. **TCP plain (loopback-only), `binding_mode = 0x00`** — `AcceptPath::TcpPlain`;
   exporter = 32 нуля (`accept_loops.rs:197`). SCRAM всё равно выполняется,
   pin обязателен — «plain is not pin-less» (`admin-shell.md:156`, `ENTRY_WS:86-109`).
3. **IPC: Unix domain socket / Windows named pipe, `binding_mode = 0x00`** —
   `handle_connection(ctx, IPC_PEER_ADDR, framer, [0u8; 32])`
   (`accept_loops.rs:262`); один wire-транспортный тег `TransportKind::Unix`
   на оба ОС-варианта (`scram.ts:28-31`). TLS нет вообще — единственная
   защита идентичности сервера на этом транспорте это pin.
4. **WebSocket поверх TLS (нативный WSS), `binding_mode = 0x01`** —
   `AcceptPath::WsNative` (`accept_loops.rs:269`, `:380`); путь
   `tcp → tls → ws upgrade → handle_connection`.
5. **WSS browser-профиль, `binding_mode = 0x02` (tls_no_export)** —
   `AcceptPath::WsBrowser` (`accept_loops.rs:488`), exporter недоступен в
   браузере → нули; Origin-allowlist обязателен (`helpers.rs:119-121`).

Клиентский Rust-код: один общий обмен `run_scram` для TCP+TLS и IPC
(`crates/client/shamir-client/src/client/handshake/scram.rs:42-145`,
док-строка 42); WSS использует тот же обмен (admin-shell `ENTRY_WS:56-84`).

### 1.4. Транспорты и пути БЕЗ SCRAM (вне скоупа)

- **Token login по HTTPS REST** `/shamir/v1/auth/{begin,finish}` и native
  WSS-token (`GET /shamir/v1/ws`) — bearer-токен поверх WebPKI/CA-TLS,
  пароль в хендшейке не участвует (`admin-shell.md:157,159,191`;
  `docs/guide-docs/client-server-protocol-spec/TOKEN_LOGIN_HTTP.md`). Нет
  proof — нет атаки из этого brief.
- **Browser WSS first-frame token** (`admin-shell.md:161`, `TSDOC_T:15-19`) — токен, не SCRAM.
- **Session resumption (ticket resume)** — это не полный SCRAM: клиент
  раскрывает билет, но уже сегодня сервер **сначала** доказывает
  pinned-идентичность: `WireResumeProofInit` → `WireResumeProofOk`
  (`crates/client/shamir-client/src/client/handshake/wire.rs:47-61`),
  подпись `RESUME_PROOF_V1 || client_nonce || exporter`
  (`crates/net/shamir-connect/src/common/user/identity.rs:60-66`,
  комментарий «BEFORE the bearer ticket is disclosed», стр. 57-59).
  Изменение из этого документа resume-путь **не затрагивает** (см. §4).

### 1.5. Серверная сторона подключения

Фреймы читает `handle_connection` (определение в `crates/server/shamir-sync`,
re-export `crates/server/shamir-server/src/lib.rs:31,42`); полный поток —
`run_handshake` (`crates/server/shamir-sync/src/sync/connection/handshake.rs:154-…`):
decode `auth_init` (165-192), версия (172, `crate::version::check_handshake_proto`),
lockout pre-check (198-219), `ServerHandshake::new` (239-250), challenge write
(264-283), proof read (285-310), `verify_proof` (349-359), ветка Accepted/Rejected
(361-412). Первая инструкция `ServerHandshake::new` — pre-Argon2id проверка
`binding_mode` и версии (`shamir-connect/server/auth/handshake.rs:135-144`).

Identity-ключ сервера: `ServerIdentityState` + `Ed25519Keypair`,
собирается в `build_ctx` (`helpers.rs:143-189`, ключpair из `identity_seed`,
стр. 163). Подпись `identity_sig` вычисляется **всегда**, даже при
заведомо неверном proof (constant-time discipline,
`shamir-connect/server/auth/handshake.rs:219-241`) — то есть сервер уже
несёт стоимость подписи на challenge-этапе; перенос её на шаг 2 новых
расходов не создаёт.

---

## 2. Формулировка угрозы

### 2.1. Что роуг-эндпоинт узнаёт СЕГОДНЯ до какой-либо проверки идентичности

Завершив транспортный хендшейк (для TLS-exporter профилей — собственный
самоподписанный TLS-сертификат: pin приложения, а не WebPKI, является
гарантом; для IPC и plain — TLS нет вовсе) и отправив `challenge`, атакующий
получает:

- `client_proof[32]` — `client_key XOR HMAC(stored_key, auth_message)`
  (`common/primitives/scram.rs:70-77`) — **производная пароля байта**;
- `salt[16]` и полный набор KDF-параметров пользователя (реальных или
  fake-blob — атакующему неотличимо и неважно);
- оба nonce, username (нормализованный), transport/binding, значение
  exporter **своего** соединения — то есть полный `auth_message`.

TLS-exporter binding (поле в `auth_message`) привязывает украденный proof к
именно этому соединению — переиграть его на другом канале нельзя. Но
атакующий атакует **своё** соединение: `auth_message` ему полностью
известен, проверка кандидата в пароли локальна.

### 2.2. Стоимость офлайн-атаки при реальных параметрах

Дефолтные KDF сервера: `memory_kb = 131_072` (128 МиБ), `time = 4`,
`parallelism = 1`, Argon2id v1.3
(`crates/net/shamir-connect/src/common/primitives/kdf_params.rs:25-27,3-4`).
Клиентские ceiling'ы допускают до `262144` КиБ и `time ≤ 8`
(`crates/client/shamir-client-ts/src/core/protocol/scram.ts:58-67`);
оценка стоимости одного Argon2id в клиентском коде — «~2s» и «~50ms-2s»
(`shamir-connect/src/client/handshake.rs:235`, `scram.rs:104-105`).

Проверка одного кандидата: `Argon2id(pw, salt, kdf)` → HMAC → SHA256 →
сравнение с `stored_key`… которого атакующий **не знает**; проверяемым
значением служит воспроизведение `client_proof`:
`client_key XOR HMAC(SHA256(client_key), auth_message) == перехваченный proof`.
Итого ~один Argon2id (128 МиБ × 4 прохода) на кандидата — порядка секунд
на ядро на эквивалентном железе, но **полностью офлайн и параллелизуемо**:
GPU/ASIC-кластер со специализированной памятью снижает стоимость на
порядки. Worse: атакующий может собирать proofs многократно (rate-limit
единственная преграда) и строить предвычисления под конкретный salt,
которым он **управляет**, если повторно подключается как сам к себе…

— нет: salt выдаёт сервер. Но роуг-сервер волен выдать **любой** salt
(в текущем протоколе поле challenge не аутентифицировано ничем), в том
числе один и тот же salt всем жертвам, делая precomputation переиспользуемым
между пользователями. Это отдельное усиление, которое даёт вариант A
бесплатно: подпись покрывает salt и KDF (§3.1), и роуг-сервер больше не
может выбирать их по своему вкусу, сохраняя вид легитимности транскрипта.

### 2.3. Что изменение обязано гарантировать (тестируемая формулировка)

> Сервер (в том числе роуг-эндпоинт, завершивший транспортный хендшейк),
> который не предъявил Ed25519-подпись текущего identity-ключа,
> SHA256 которого равен configured pin'у клиента, над транскриптом
> challenge этого соединения, **не получает ни одного байта,
> производного от пароля**: ни `client_proof`, ни `salted_password`-
> производных, ни Argon2id-запуска на материале, выданном этим сервером.

Формулировка проверяется фикстурой «роуг-сервер» (§6.1): фиксируем байты,
**отправленные** клиентом после challenge — множество пусто.

### 2.4. Честные границы: что изменение НЕ закрывает

- **Клиент без pin (`accept_new_host = true`, TOFU)** — доверие первому
  использованию (`handshake.rs:141-146,297-302`): роуг-сервер, отвечающий
  первым, станет «пин-ed». Это документированная модель TOFU; изменение
  гарантирует лишь, что pin, захваченный при TOFU, теперь привязан к
  ключу, доказавшему контроль над challenge-транскриптом, а не просто
  заявленному в `auth_ok`.
- **HTTP-token и browser-token пути** — вне скоупа (§1.4).
- **Атакующий, который и есть настоящий сервер** (compromised host) —
  получает всё легитимно; это не угроза транспорта.
- **Компрометация `previous_priv` при rotation** — существующие ограничения
  `AUTH_PROTOCOL.md §6.5` (строки 402-422) остаются в силе.
- **Пин-менее plain-loopback** — см. `admin-shell.md:156`: SCRAM и pin
  применяются и там, поэтому изменение покрывает и plain (экспортер — нули,
  подпись это отражает).

---

## 3. Варианты и выбор

### 3.1. Вариант A — сервер доказывает идентичность в challenge (ВЫБРАН)

**Сообщение.** `Challenge` расширяется двумя полями (additive, serde):

```rust
// wire::Challenge (server) / WireChallenge (client), новые поля:
pub server_pub_key: Vec<u8>,      // 32 байта, raw Ed25519
pub challenge_sig: Vec<u8>,       // 64 байта, Ed25519
```

**Байт-раскладка подписи** (новый домен-тег `SHAMIR-CHALLENGE-ID-v1`):

```text
challenge_identity_input =
    "SHAMIR-CHALLENGE-ID-v1"
 || SHA256(server_pub_key)          // 32 — сам ключ не подписываем, хеш (зеркалит IDENTITY_V1)
 || client_nonce(32)                // привязка к соединению, anti-replay
 || server_nonce(32)
 || salt(16)
 || u32_be(memory_kb) || u32_be(time) || u32_be(parallelism) || u8(argon2_version)
 || u8(transport_kind) || u8(binding_mode)
 || tls_exporter_or_zeros(32)
```

Сервер подписывает в `ServerHandshake::challenge()` (или новом
`challenge_signed()`, `shamir-connect/server/auth/handshake.rs:186-196`)
через `sign_identity` (`common/user/identity.rs:69-71`); все входные
компоненты уже лежат в структуре. Стоимость — одна Ed25519-подпись,
которая и сегодня безусловно вычисляется на шаге `verify_proof`
(`handshake.rs:236`) — суммарная нагрузка не растёт, момент переносится.

**Проверка клиентом** — новая функция `verify_challenge_identity` рядом с
`process_challenge` (`shamir-connect/src/client/handshake.rs`), вызывается из
`run_scram` **между** чтением challenge (стр. 76-102) и `spawn_blocking`
Argon2id (стр. 104-123):

1. `challenge_sig` проверяется `verify_identity(server_pub_key, input, sig)`
   (strict Ed25519, `identity.rs:75-81`);
2. `constant_time_eq(sha256(server_pub_key), pinned_hash)` — pin;
3. любая ошибка → типизированный `Error::ServerIdentityChanged`, disconnect,
   **до** любого обращение к паролю (`password_buf` ещё не создан —
   `scram.rs:109`).

Для TOFU (`accept_new_host`, pin ещё нет): проверяется только подпись
(ключ контролирует транскрипт), pin предлагается к сохранению из
challenge-ключа; финальный pin-захват в `process_auth_ok` (стр. 297-302)
дополнительно сверяет `auth_ok.server_pub_key` с challenge-ключом
(новое поле в `ClientHandshake`) — расхождение невозможно у честного
сервера и фатально иначе.

**В `auth_ok` ничего не убирается**: server_signature, identity_sig,
session-binding остаются как есть (защита сессии, rotation, resume).

**Round trips: 0.** Размер challenge растёт на 96 байт (внутри
`MAX_PRE_AUTH_FRAME = 4 КиБ`).

**Downgrade-попытка выглядит так:** роуг-сервер (a) не присылает поля —
клиент с pin получает `ServerIdentityChanged` до Argon2id (fail closed);
(b) присылает чужой ключ — pin mismatch, то же; (c) переигрывает подпись
легитимного сервера — не может: подпись покрывает `client_nonce` и
`server_nonce` этого соединения; (d) подписывает сам — не имеет
identity-ключа, чей хеш равен pin. Поле `version` в `auth_init` не
меняется — см. §4.

**Прецедент в коде:** resume-путь решает ровно эту задачу ровно этим
приёмом — `WireResumeProofInit`/`WireResumeProofOk` до раскрытия билета,
«asks the server to prove its pinned Ed25519 identity before … disclosed»
(`crates/client/shamir-client/src/client/handshake/wire.rs:44-61`,
`identity.rs:56-66`, RV-CLIENT-DE75ADDD). Вариант A — распространение
уже принятого в кодовой базе паттерна на полный SCRAM.

### 3.2. Вариант B — «ключ уже доступен раньше auth_ok, меняем только порядок»

**Опровергнут кодом.** Единственный носитель `server_pub_key` до `auth_ok`
отсутствует: `ChallengeView` содержит ровно `salt, kdf_params, server_nonce`
(`shamir-connect/server/auth/handshake.rs:64-72`), сервер пишет challenge из
них же (`sync/handshake.rs:266-273`). «Изменить порядок проверки» буквальho
нечего — сначала ключ надо доставить, а это и есть вариант A. Подтверждение
из документа-спецификации: pin-check описан на шаге после proof
(`AUTH_PROTOCOL.md:333-338`, §5.3, §11.2.4, стр. 602).

### 3.3. Вариант C — проверка на транспортном уровне (WebPKI/CA, fingerprint сертификата)

Отвергнут: (а) IPC и plain-loopback не имеют TLS вообще — там pin
приложения является единственной проверкой идентичности
(`helpers.rs:112-116`, `admin-shell.md:156`); (б) browser-профиль
использует обычные корни + pin одновременно (`admin-shell.md:190-192`):
приложение уже владеет pin-моделью, дублировать её на уровне TLS
означает вторую систему доверия с другим распределением ответственности;
(в) TLS-сертификат и Ed25519 identity — разные ключи; pin сейчас
определяется как `SHA256(server_ed25519_pub)` в raw-кодировке
(`AUTH_PROTOCOL.md:355`), переопределение ломает существующие профили
админ-оболочки (`admin-shell.md:3473-3475`).

### 3.4. Итог

Выбран A: нулевая цена round trips, прецедент в коде, бесплатное
закрытие salt-подмены, единый механизм для всех пяти SCRAM-транспортов.

---

## 4. Совместимость и downgrade

Релиза ещё нет (решение владельца 2026-11-26: менять протокол до релиза),
окно короткое, но правила фиксируются явно.

- **Новый клиент → новый сервер**: основной путь (§3.1).
- **Новый клиент → старый сервер** (challenge без `server_pub_key` /
  `challenge_sig`): клиент с pin — `Error::ServerIdentityChanged`
  (типизированная ошибка, fail closed). Клиент в режиме TOFU —
  разрешён старый поток? **Рекомендация: нет.** Так как релиза нет и
  старых серверов в дикой природе не будет, новый клиент требует поля
  безусловно; для отладки оставляем opt-in флаг dev-сборки (не в
  публичном API). Это устраняет класс «роуг заставил OLD flow» полностью:
  роуг-сервер не может заставить новый клиент работать по старому потоку
  ни при pin, ни при TOFU.
- **Старый клиент → новый сервер**: `rmp_serde` декодер структуры
  `WireChallenge` у старого клиента читает map-поля по именам; вопрос,
  игнорирует ли текущая версия `rmp-serde` неизвестные ключи при
  декодировании именованной структуры из map, — **проверяемый тестом**
  (см. §6.4, вектор совместимости). Если игнорирует — старый клиент
  работает с новым сервером без изменений; если нет — это ровно та
  причина, по которой решение принято до релиза.
- **Переговоры версии.** Существующий механизм: `auth_init.version`
  проверяется сервером жёстко (`shamir-connect/server/auth/handshake.rs:139-141`,
  `ServerHandshake::new`) и списком
  `SUPPORTED_HANDSHAKE_PROTO_VERSIONS = &[1]`,
  `CURRENT_HANDSHAKE_PROTO_VERSION = 1`
  (`crates/server/shamir-sync/src/version.rs:31-38`), клиент шлёт
  `ProtocolVersion::V1` (`handshake.rs:192`). Так как изменение
  **аддитивное** (сервер всегда шлёт новые поля, клиент всегда требует),
  бамп версии **не нужен**; `version.rs` остаётся `1`. Бамп до `2`
  потребуется только если владелец решит сделать поля
  version-gated (рекомендация: не делать — меньше состояний, меньше
  surface для downgrade). Механизма feature-flags в хендшейке нет
  (`grep` по `shamir-connect` не находит переговорных флагов); механизм
  `server_query_version` (стр. 95-98 wire.rs) — это версия языка запросов
  (`CURRENT_QUERY_LANG_VERSION = 4`, `scram.ts:41-48`) и к хендшейку не
  относится. Дизайн-документ `docs/dev-artifacts/design/wire-keyword-dictionary.md`
  в этом дереве **отсутствует** — механизм `query_version` здесь не
  применим и не описан.
- **Session resumption tickets** — не затрагиваются: resume уже имеет
  identity-proof preamble ДО раскрытия билета (`wire.rs:44-61`;
  `SESSION_RESUMPTION.md §5.7` описывает rotation-случай), порядок
  resume-сообщений не меняется. Единственное сопутствующее изменение —
  после полного re-auth ticket выдаётся как и раньше в `auth_ok`.

---

## 5. Список изменений по компонентам

| Файл | Изменение | Этап (§7) |
|---|---|---|
| `crates/net/shamir-connect/src/common/user/identity.rs` | новый домен-тег `CHALLENGE_ID_V1` + `build_challenge_identity_input` + `verify_challenge_identity` | 1 |
| `crates/net/shamir-connect/src/common/domain_tags.rs` | константа `CHALLENGE_ID_V1` | 1 |
| `crates/net/shamir-connect/src/server/auth/handshake.rs` | `ChallengeView` += `server_pub_key`, `challenge_sig`; заполнение в `challenge()` | 1 |
| `crates/net/shamir-connect/src/client/handshake.rs` | `ServerChallenge` += поля; `verify_challenge_identity`-проверка в новом методе/в начале `process_challenge`; хранение challenge-ключа для сверки с `auth_ok` | 1 |
| `crates/net/shamir-connect/src/server/mod.rs`, re-exports | видимость новых типов (только re-export, без logic) | 1 |
| `crates/server/shamir-sync/src/sync/connection/handshake.rs` | сериализация `wire::Challenge` += два поля (заполнение из `ChallengeView`) | 2 |
| `crates/net/shamir-transport-tcp`, `-ipc`, `-ws` | без изменений кода: транспорт лишь носит фреймы; подтверждается тестом на каждом транспорте | 2 |
| `crates/client/shamir-client/src/client/handshake/scram.rs` | вызов проверки между чтением challenge и `spawn_blocking`; прокидывание `trusted_pin`/`accept_new_host` (уже в `ScramRequest`, стр. 21-28) | 3 |
| `crates/client/shamir-client/src/client/handshake/wire.rs` | `WireChallenge` += `#[serde(default)]`-поля; типизированная ошибка «challenge_identity» | 3 |
| `crates/client/shamir-client/src/client/handshake/auth_ok.rs` | сверка `auth_ok.server_pub_key` с challenge-ключом | 3 |
| admin shell (`crates/server/shamir-server`, пути `ENTRY*`/`HANDSHAKE` из `admin-shell.md`) | без изменений кода: работает через `shamir-client`; проверяется e2e-фикстурой роуг-сервера | 4 |
| `crates/client/shamir-client-node` | без изменений (обёртка над `shamir-client`); пересборка/типизация не меняются | 4 |
| `crates/client/shamir-client-ts/src/core/protocol/scram.ts` | `verifyChallengeIdentity` (зеркало байт-раскладки), константа `CHALLENGE_ID_V1` | 5 |
| `crates/client/shamir-client-ts/src/core/protocol/session/open.ts` (+`endpoint.ts`) | вызов проверки до Argon2id; `trustedPin` уже опция (`endpoint.ts:15`) | 5 |
| `crates/client/shamir-client-ts/src/core/protocol/session/resume.ts` | без изменений | — |
| `docs/guide-docs/client-server-protocol-spec/AUTH_PROTOCOL.md` | §5.2 challenge: новые поля, байт-раскладка подписи; §5.3: pin-проверка переносится на шаг 2; §11.2.4 обновить порядок | 6 |
| `docs/guide-docs/client-server-protocol-spec/SECURITY_MODEL.md` | гарантия «no password-derived byte before pin proof», границы TOFU | 6 |
| `docs/guide-docs/client-server-protocol-spec/TRANSPORT_TCP.md`, `TRANSPORT_UNIX.md`, `TRANSPORT_WS.md` | диаграммы хендшейка: challenge += identity | 6 |
| `docs/guide-docs/guide/07-operations.md` | порядок проверок pin (раздел «Профиль и проверка pin», стр. 3473-3475) — фиксация: pin сверяется до Argon2id; поведение при mismatch | 6 |
| `docs/dev-artifacts/design/admin-shell.md` | обновить ссылки `HANDSHAKE:252-301` (порядок: pin → Argon2id → proof) | 6 |

Правило: шаг никогда не оставляет master с клиентом и сервером, которые
не могут поговорить (§7).

---

## 6. Тестовые оракулы (дизайн; пишутся на этапах реализации)

### 6.1. Роуг-сервер: ни байта от пароля

Фикстура в `crates/net/shamir-connect/tests/auth/` (рядом с существующими
`integration_full_auth.rs`, `rv_handshake_0fc58d93_tofu_pin_after_identity_verify.rs`):
поднимается сервер с **чужим** identity-ключом, транспортный хендшейк
завершается честно, `challenge` выдаётся с неверным `server_pub_key` +
корректной подписью этого неверного ключа. Оракул — то, что фиксура
**получила**: после записи challenge сервер читает фрейм… и должен получить
**EOF/закрытие соединения**; регистрируется множество байтов, полученных
сервером после challenge — множество пусто. Клиентская сторона: тип
ошибки `ServerIdentityChanged`, `password`-буфер не создан
(инструментируется счётчиком вызовов `DerivedKeys::derive` = 0 —
подключение через test-util хук или подсчёт через mock-транспорт).
**Дискриминирует**: регрессию, при которой проверка снова уехала после
proof; реализацию, проверяющую pin после Argon2id; клиента, шлющего proof
при несоответствии pin.

### 6.2. Downgrade-попытка

Тот же сервер, но challenge **без** новых полей (старые байты). Оракул:
клиент с pin — `ServerIdentityChanged` до Argon2id (derive = 0); клиент
TOFU — отказ (если принято решение «безусловно требовать», §4).
**Дискриминирует**: молчаливый fallback на старый поток; частичную
реализацию, где отсутствие полей обрабатывается как «просто пропустить
проверку».

### 6.3. Общие байт-векторы Rust ↔ TypeScript

Прецедент: TS-зеркала уже сверяются байт-в-байт с Rust-референсом
(`scram.ts:4-6`, `session/open.ts:55-58`; тесты
`core/protocol/session/__tests__/identity.test.ts`, `resume-proof.test.ts`).
Новый вектор: фиксированные `{client_nonce, server_nonce, salt, kdf,
transport, binding, exporter, pub_key, priv_key}` →
`challenge_identity_input` и `challenge_sig` — один JSON-файл (или
общий fixture-модуль по образцу существующих), потребляется
`shamir-connect/src/common/tests/crypto_tests/test_vectors_tests.rs`
и TS-тестом. **Дискриминирует**: расхождение домен-тега/порядка полей/
endian между реализациями; нестрогую Ed25519-верификацию.

### 6.4. Совместимость: старый декодер читает новый challenge

Вектор: серверные байты challenge с новыми map-полями декодируются
структурой **без** новых полей (фиксируем текущее поведение `rmp-serde`
тестом ДО изменения). Если декодер падает на неизвестных ключах —
фиксируется как known-incompatible и подтверждает решение «до релиза».
**Дискриминирует**: предположение §4 о serde-толерантности (сейчас это
INFERRED, не OBSERVED — см. §8).

### 6.5. Happy path не изменился, round trips = 0

Интеграционный тест поверх фреймера: считается число фреймов полного
хендшейка — ровно 4 (`auth_init`, `challenge`, `proof`, `auth_ok`) до и
после изменения; время до первого байта proof не увеличено. Существующие
e2e (`crates/net/shamir-transport-tcp/tests/handshake_e2e.rs`,
`crates/server/shamir-server/src/tests/engine/connection/handshake_e2e_tests.rs`)
остаются зелёными без правок — это и есть оракул «стоимость не выросла».
**Дискриминирует**: реализацию, добавившую пятый фрейм (отдельный
identity-запрос) вместо расширения challenge.

### 6.6. TOFU-захват pin привязан к challenge-ключу

TOFU-клиент: pin, предложенный `pin_callback`, обязан равняться
`SHA256(challenge.server_pub_key)`; последующая сверка с
`auth_ok.server_pub_key` обязательна. **Дискриминирует**: рассинхрон
TOFU-пути с новым порядком (pin из auth_ok при проверке из challenge).

---

## 7. Шаги реализации (по одному PR, по порядку)

| # | Содержание | Файлы | Приёмка | Размер |
|---|---|---|---|---|
| 1 | Ядро `shamir-connect`: домен-тег, `build/verify challenge_identity_input`, `ChallengeView`/`ServerChallenge` += поля, серверная подпись в `challenge()`, клиентская проверка в `handshake.rs`; unit- и crypto-вектор тесты внутри крейта | `common/user/identity.rs`, `common/domain_tags.rs`, `server/auth/handshake.rs`, `client/handshake.rs` | новые unit-тесты оракулов 6.1 (lib-уровень), 6.3 (Rust-сторона); `cargo clippy -p shamir-connect -D warnings`; библиотечные API консистентны, сервер и клиент крейта проходят полный хендшейк в существующих тестах | M |
| 2 | Серверный провод: `wire::Challenge` (shamir-sync) += поля; e2e-тесты хендшейка сервера | `crates/server/shamir-sync/src/sync/connection/handshake.rs`, wire-структуры | e2e хендшейк зелёный; оракул 6.5 (4 фрейма); тест-вектор 6.4 (совместимость декодера) | S |
| 3 | Rust-клиент: `shamir-client` — вызов проверки до Argon2id, `WireChallenge` += `#[serde(default)]`, сверка challenge/auth_ok ключей, типизированная ошибка | `crates/client/shamir-client/src/client/handshake/{scram.rs,wire.rs,auth_ok.rs}` | оракулы 6.1, 6.2, 6.6 на клиентском уровне; существующие `tests/auth/*`, `tests/wire/*` зелёные | M |
| 4 | Транспорты + admin shell + node-биндинг: проверка без изменений кода — e2e на TCP+TLS, plain, IPC, WSS | только тесты | существующие e2e (`handshake_e2e.rs`, `handshake_e2e_tests.rs`, e2e-набор shamir-e2e) зелёные; CI-матрица по затронутым крейтам | S |
| 5 | TypeScript-клиент: `verifyChallengeIdentity` + константа + вызов до Argon2id; общие векторы с Rust (6.3) | `core/protocol/scram.ts`, `core/protocol/session/{open.ts,endpoint.ts}`, `__tests__` | TS-векторные тесты зелёные (в CI npm-задачей); e2e browser-resume не задет | M |
| 6 | Спецификации и гайды: AUTH_PROTOCOL, SECURITY_MODEL, TRANSPORT_*, 07-operations, admin-shell | docs | ревью владельца; разделы соответствуют коду шагов 1-5 | S |

Порядок гарантирует: после шага 2 сервер шлёт поля, которые текущий
клиент ещё не читает (additive — совместимо в обоих направлениях в
пределах одного PR-дерева); после шага 3 клиент и сервер снова
полностью совместимы; шаги 4-6 ничего не ломают.

---

## 8. Не сделано, риски, открытые вопросы

**Не установлено чтением (INFERRED, требует теста/подтверждения):**

1. Игнорирует ли текущая версия `rmp-serde` неизвестные map-ключи при
   декодировании именованной структуры — от этого зависит формулировка
   совместимости «старый клиент → новый сервер» (§4, оракул 6.4).
   Шаг 2 включает этот тест.
2. Точная производственная оценка «~2s Argon2id» взята из комментариев
   в коде, не измерена здесь (бенчи локально запрещены политикой).
   Для документа угроз этого достаточно; для threat-model ревью можно
   запросить отдельную оценку.

**Открытые вопросы владельцу (с рекомендациями):**

1. **TOFU-клиенты: требовать ли новые поля безусловно** (рекомендация:
   да, §4) или разрешить dev-only fallback на старый поток?
   Контекст: безусловное требование полностью исключает downgrade,
   но делает невозможным соединение нового клиента со «старым» сервером
   в смешанных dev-деревьях. Релиза нет — риск принимаем.
2. **salt/KDF в подписи** (рекомендация: включать, §3.1). Контекст:
   подпись, покрывающая salt и KDF, лишает роуг-сервер возможности
   выдавать всем жертвам одинаковый salt для precomputation —
   бесплатное усиление;代价 — сервер обязан подписывать реальные
   salt/KDF пользователя (он их и так знает на шаге challenge).
3. **Бамп handshake-версии до 2** (рекомендация: не делать, §4).
   Контекст: аддитивное изменение не требует; бамп добавляет состояние
   «клиент v2 / сервер v1» и surface для принудительного downgrade
   через версию.
4. **Покрытие browser-профиля (binding 0x02)**: подтверждается ли, что
   браузерный path (TS-клиент) обязан реализовать проверку в том же
   релизе (рекомендация: да, шаг 5), или допустим отстающий шаг?
