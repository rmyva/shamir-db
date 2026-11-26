# Дизайн: проверка pinned-идентичности сервера ДО отправки client_proof (SCRAM-PIN-ORDER)

Задача: #1988. Дата: 2026-11-26. Раунд 2 (после ревью раунда 1, вердикт FAIL,
четыре P1 — исправлены здесь). Статус: дизайн, до кода; после независимого
ревью — реализация.

## 0. Резюме

Сегодня клиент отправляет SCRAM `client_proof` **раньше**, чем проверяет
pinned-идентичность сервера: pin (`SHA256(server_pub_key)`) проверяется только
в `process_auth_ok` после того, как proof ушёл в сеть
(`crates/net/shamir-connect/src/client/handshake.rs:262-277`), а публичный ключ
сервера физически появляется на проводе только в `auth_ok`
(`crates/net/shamir-connect/src/server/auth/handshake.rs:74-105`). Роуг-эндпоинт,
завершивший транспортный хендшейк и выдавший challenge, получает proof,
salt и KDF-параметры и получает возможность офлайн-атаки по словарю.

Решение (вариант A): сервер доказывает идентичность **в самом challenge** —
подписью Ed25519 текущего identity-ключа над транскриптом challenge (оба
nonce, salt, KDF, transport/binding, exporter); клиент проверяет pin и
подпись **до** запуска Argon2id и до вычисления proof. Ноль дополнительных
round trip. Раскладка challenge — **позиционный массив**, и раширение
идёт вместе с **бампом handshake-версии до 2** (§4.3): смешанная пара
«старый/новый» завершается типизированной ошибкой на обеих сторонах,
никогда — молчаливой полуработой. Прецедент «доказать идентичность до
раскрытия секрета» уже есть в коде: exporter-bound resume-путь
(`resume_proof_message`, `crates/net/shamir-connect/src/common/user/identity.rs:56-66`,
RV-CLIENT-DE75ADDD).

Тестируемая гарантия (точная формулировка — §2.3): **конечная точка, не
предъявившая в challenge Ed25519-подпись ключа, SHA256 которого равен
pin'у клиента, не получает ни одного байта, производного от пароля.**
Сопротивление live-relay — только там, где exporter связывает транспорт
(§2.5, таблица).

---

## 1. Текущий поток, сообщение за сообщением

### 1.1. Формат сообщений и общие поля

Полный SCRAM идёт четырьмя фреймами поверх транспортного фреймера
(`shamir_transport_tcp::framing::{read_frame, write_frame}`, вызовы в
`crates/client/shamir-client/src/client/handshake/scram.rs:71,76,129,134`).
Размер pre-auth фрейма ограничен `MAX_PRE_AUTH_FRAME` (использование:
`scram.rs:8`; серверный комментарий HIGH-1:
`crates/server/shamir-sync/src/sync/connection/handshake.rs:162-164`).

Wire-структуры клиента (`crates/client/shamir-client/src/client/handshake/wire.rs`):

- `WireAuthInit` (стр. 7-14): `user`, `client_nonce[32]`, `binding_mode u8`, `version u8`.
- `WireChallenge` (стр. 17-26): `salt[16]`, `memory_kb u32`, `time u32`,
  `parallelism u32`, `argon2_version u8`, `server_nonce[32]`.
  **Поля идентичности сервера в challenge НЕТ.**
- `WireClientProof` (стр. 29-32): `client_proof[32]`.
- `WireAuthOk` (стр. 80-105): `server_signature`, `server_pub_key`,
  `identity_sig`, `session_id`, `expires_at_ns` + опциональные поля.

**Раскладка challenge на проводе — позиционный массив, НЕ именованный map.**
Сервер кодирует `wire::Challenge` через `rmp_serde::to_vec`, что для
структуры даёт array из 6 элементов в порядке объявления полей:
`[salt, memory_kb, time, parallelism, argon2_version, server_nonce]`
(кодирование: `crates/server/shamir-sync/src/sync/connection/handshake.rs:264-283`).
TypeScript-клиент читает его **по индексам**:
`CH_SALT=0, CH_MEMORY_KB=1, CH_TIME=2, CH_PARALLELISM=3, CH_ARGON2_VERSION=4,
CH_SERVER_NONCE=5` (`crates/client/shamir-client-ts/src/core/protocol/protocol.ts:38-43,144-160`).
Это определяет выбор раскладки в §4.3.

Домен подписи идентичности (`crates/net/shamir-connect/src/common/user/identity.rs:26-54`):

```text
identity_input = "SHAMIR-IDENTITY-v1"      // IDENTITY_V1
              || SHA256(server_pub_key)
              || u8(transport_kind) || u8(binding_mode)
              || tls_exporter_or_zeros(32)
              || auth_message
              || session_id(32) || u64_be(expires_at_ns)
```

`auth_message` (`crates/net/shamir-connect/src/common/messages/auth_message.rs`;
TS-зеркало `crates/client/shamir-client-ts/src/core/protocol/scram.ts:129-170`)
конкатенирует username, оба nonce, salt, KDF, transport/binding, exporter и
версию протокола — оба nonce уже входят в `identity_input`, но `identity_sig`
вычисляется только для `auth_ok`.

### 1.2. Шаги полного SCRAM (все SCRAM-транспорты одинаковы)

| # | Кто → кому | Сообщение | Файл:строки (клиент) | Файл:строки (сервер) | Что клиент уже проверил |
|---|---|---|---|---|---|
| 0 | — | TCP/TLS-хендшейк, (WSS: upgrade), IPC-коннект | `dial_*` в `crates/client/shamir-client/src/client/transport/` | `accept_loops.rs:129,197,262,380,488` | TCP+TLS и browser-WSS: TLS-сертификат против `opts.trust` ДО SCRAM (`entry_ws.rs:183-190`); TLS-exporter/native-WSS SCRAM-пути: о сервере ничего; IPC/plain: ничего |
| 1 | клиент → сервер | `auth_init` | `scram.rs:63-73`; `handshake.rs:187-194` | decode `sync/handshake.rs:165-192`; версия `:172-179`; `ServerHandshake::new` `shamir-connect/server/auth/handshake.rs:123-173` | ничего (builder требует pin или `accept_new_host`, `handshake.rs:149-154`) |
| 2 | сервер → клиент | `challenge` (6-элементный массив) | чтение `scram.rs:76-102`; `process_challenge` `handshake.rs:203-242` | `hs.challenge()` `shamir-connect/server/auth/handshake.rs:186-196`; запись `sync/handshake.rs:264-283` | KDF-лимиты (`scram.rs:99-102`); **pin НЕ проверяется — ключа сервера ещё нет** |
| 3 | клиент (локально) | Argon2id + proof | `spawn_blocking` `scram.rs:104-123`; `common/primitives/scram.rs:51-77` | — | — |
| 4 | клиент → сервер | `client_proof` | `scram.rs:125-131` | чтение `sync/handshake.rs:285-310` | **proof уже на проводе** |
| 5 | сервер → клиент | `auth_ok` | чтение `scram.rs:133-138`; `verify_auth_ok` → `process_auth_ok` `handshake.rs:252-308` | `verify_proof` `shamir-connect/server/auth/handshake.rs:204-259`; ветки `sync/handshake.rs:349-412` | (1) SCRAM mutual auth `handshake.rs:262-266`; (2) **pin** `handshake.rs:268-277`; (3) Ed25519 strict `handshake.rs:279-295`; (4) TOFU-захват `handshake.rs:297-302` |

Ключевой факт, подтверждённый кодом: pin проверяется на шаге 5, **после**
отправки proof на шаге 4, на всех SCRAM-транспортах. Premise brief
подтверждается. Все SCRAM-пути клиента ведут в один обмен `run_scram`
(`scram.rs:43-145`; вызовы: `entry.rs:182,217`, `entry_ws.rs:120`).

### 1.3. Транспорты, несущие полный SCRAM

Перечисление путей приёма — `AcceptPath` в
`crates/server/shamir-server/src/engine/server/server_launcher/support/helpers.rs:109-122`:

1. **TCP + TLS, `binding_mode = 0x01` (tls_exporter)** — `AcceptPath::TcpTlsExporter`;
   exporter передаётся в `handle_connection` (`accept_loops.rs:129,380,488`).
2. **TCP plain (loopback-only), `binding_mode = 0x00`** — `AcceptPath::TcpPlain`;
   exporter = 32 нуля (`accept_loops.rs:197`). SCRAM выполняется, pin
   обязателен — «plain is not pin-less» (`docs/dev-artifacts/design/admin-shell.md:156`).
3. **IPC: Unix domain socket / Windows named pipe, `binding_mode = 0x00`** —
   `handle_connection(ctx, IPC_PEER_ADDR, framer, [0u8; 32])`
   (`accept_loops.rs:262`); один транспортный тег `TransportKind::Unix` на обе
   ОС (`scram.ts:28-31`). TLS нет вообще.
4. **WebSocket поверх TLS (нативный WSS), `binding_mode = 0x01`** —
   `AcceptPath::WsNative` (`accept_loops.rs:269,380`).
5. **WSS browser-профиль, `binding_mode = 0x02` (tls_no_export)** —
   `AcceptPath::WsBrowser` (`accept_loops.rs:488`); exporter принудительно
   нули (`BROWSER_CHANNEL_BINDING`, `accept_loops.rs:467-468`); до SCRAM
   клиент проверяет TLS-сертификат против обычных корней (`entry_ws.rs:183-190`).

Сопоставление клиентских точек входа: `connect`/`connect_host` (TCP+TLS),
`connect_plain`, `connect_local` (IPC), `connect_ws` (native WSS),
`connect_ws_browser` (`entry.rs`, `entry_ws.rs:191-221`).

### 1.4. Пути БЕЗ полного SCRAM-пина-до-proof и вне скоупа

- **HTTP password-to-token login** (`/shamir/v1/auth/{begin,finish}`) —
  это **отдельный протокол** со своим proof: клиент вычисляет
  password-derived `client_proof` и отправляет его в finish-запросе
  (`docs/guide-docs/client-server-protocol-spec/TOKEN_LOGIN_HTTP.md:50`,
  key schedule там же `:99`). Он вне скоупа этого документа не потому, что
  proof не существует, а потому что это другой wire-протокол с другой
  transcript-структурой. Его собственная pin-история: идентификация хоста —
  WebPKI TLS (cert/hostname), опциональный **out-of-band listener pin**
  обязан совпасть, если сконфигурирован; listener_id связывает transcript,
  но не идентичность; **live relay остаётся возможным** — это задокументированная
  позиция этого протокола (`TOKEN_LOGIN_HTTP.md:42,194`), здесь не меняется.
- **Native WSS-token** (`GET /shamir/v1/ws`) — тот же token-протокол.
- **Session resumption (ticket resume)** — не полный SCRAM, и **не все**
  resume-пути имеют identity-proof preamble. Preamble (`WireResumeProofInit`
  → `WireResumeProofOk`, подпись `RESUME_PROOF_V1 || client_nonce || exporter`,
  `crates/client/shamir-client/src/client/handshake/wire.rs:44-61`,
  `crates/net/shamir-connect/src/common/user/identity.rs:56-66`) есть только
  на exporter-bound путях: TCP+TLS resume (`resume.rs:136`) и native WSS
  resume (`resume_ws_secure` передаёт exporter, `entry_ws.rs:149-162`).
  **Browser-profile WSS resume, plain-TCP resume и IPC resume отправляют
  билет первым фреймом без preamble** (`entry_ws.rs:223-226`, `:270-288`
  `resume_plain` → `resume_wire_exchange_unbound`, `:310-314`). Это
  существующее состояние; настоящий документ его не меняет (§4.5).

### 1.5. Серверная сторона подключения

Полный поток — `run_handshake`
(`crates/server/shamir-sync/src/sync/connection/handshake.rs:154-…`):
decode `auth_init` (165-192), версия (172, `crate::version::check_handshake_proto`),
lockout pre-check (198-219), `ServerHandshake::new` (239-250), challenge write
(264-283), proof read (285-310), `verify_proof` (349-359), ветки (361-412).
`handle_connection` живёт в этом же крейте и переиспользуется всеми
accept-петлями shamir-server (`lib.rs:31,42`).

Identity-ключ сервера: `ServerIdentityState` + `Ed25519Keypair`, собирается в
`build_ctx` (`helpers.rs:143-189`, стр. 163). Подпись `identity_sig`
вычисляется в `verify_proof` безусловно, даже при неверном proof
(`shamir-connect/server/auth/handshake.rs:219-241`) — это сигнатура ДЛЯ
`auth_ok`; перенос её момента на challenge не отменяет её в `auth_ok`
(см. §3.1 про стоимость).

### 1.6. Rotation-инфраструктура сервера (для §3.2)

`crates/net/shamir-connect/src/server/ops/rotation.rs`:
`ServerIdentityState` хранит current + previous + `rotation_until_ns`
(`:203-228`, `try_finalize`), `RotationOutcome { old_pub, new_pub,
transition_until_ns, new_version }` (`:231-244`). Два существующих
подписанных конструкта от **previous**-ключа:
- `build_identity_rotation_event` (`:251-281`) — `signed_by_old` над
  `(old_pub, new_pub, transition_until_ns, recipient_session_id)`;
- `build_rotation_in_progress_payload` (`:301-320`) — `identity_sig_previous`
  над byte-exact `identity_input` и `rotation_proof` над
  `(previous_pub, current_pub, transition_until_ns)`
  (`build_rotation_proof_input`).
Wire-форма: `RotationInProgressPayload` /
`RotationInProgressWire` (`crates/net/shamir-connect/src/common/messages/wire.rs:133-200`).
Клиентская обработка: `verify_rotation_in_progress`
(`crates/net/shamir-connect/src/client/rotation.rs`) и путь
`ServerIdentityChanged` + `rotation_in_progress` →
`verify_rotation_recovery` → `ClientError::IdentityRotationPending`
(`crates/client/shamir-client/src/client/handshake/auth_ok.rs:67-91`).

---

## 2. Формулировка угрозы

### 2.1. Что роуг-эндпоинт узнаёт СЕГОДНЯ до какой-либо проверки идентичности

Завершив транспортный хендшейк и отправив challenge, атакующий получает:

- `client_proof[32]` — `client_key XOR HMAC(stored_key, auth_message)`
  (`common/primitives/scram.rs:70-77`) — **байты, производные от пароля**;
- `salt[16]` и полный набор KDF-параметров (реальных или fake-blob —
  неотличимо и неважно);
- оба nonce, username, transport/binding, exporter **своего** соединения —
  полный `auth_message`.

TLS-exporter binding привязывает украденный proof к этому соединению —
переиграть на другом канале нельзя. Но атакующий атакует **своё**
соединение: `auth_message` ему известен, проверка кандидата локальна.

### 2.2. Стоимость офлайн-атаки при параметрах, которые клиент принимает СЕГОДНЯ

Floor, который сегодня принимает клиент: `KDF_MIN_MEMORY_KB = 19_456` КиБ
(19 МиБ), `KDF_MIN_TIME = 2`, `KDF_MIN_PARALLELISM = 1`
(`crates/net/shamir-connect/src/common/model/types.rs:130-134`); те же
нижние границы в TS-валидаторе (`scram.ts:58-67`: memory 19456..262144,
time 2..8). Честные серверные дефолты выше — `131_072` КиБ / 4 / 1
(`kdf_params.rs:24-29`), но роуг-сервер не обязан их соблюдать: клиент
примет его challenge с floor-параметрами.

Проверка одного кандидата пароля: один Argon2id на 19 МиБ × 2 прохода →
HMAC → SHA256 → сравнение воспроизведённого proof с перехваченным.
Это на **два порядка дешевле** дефолтных 128 МиБ × 4; оценка
«~50ms-2s» в комментариях кода относится к дефолтам
(`shamir-connect/src/client/handshake.rs:235`, `scram.rs:104-105`) и на
floor не переносится. Атака полностью офлайн и параллелизуемо; никакие
утверждения о конкретном GPU/ASIC-ускорении здесь не делаются — они не
установлены чтением. Дополнительно: salt в текущем challenge ничем не
аутентифицирован, роуг-сервер может выдать один и тот же salt всем жертвам,
делая precomputation переиспользуемым; подпись в варианте A покрывает salt
и KDF (§3.1) и закрывает это бесплатно.

### 2.3. Что изменение обязано гарантировать (тестируемая формулировка)

> Конечная точка, которая не предъявила в challenge Ed25519-подпись
> (проверенную verify_strict) ключа `K`, такого что
> `SHA256(K) == pinned_hash` клиента, над транскриптом challenge этого
> соединения, не получает ни одного байта, производного от пароля:
> ни `client_proof`, ни иных производных, ни запуска Argon2id на
> материале, выданном этой точкой.

Это утверждение об **аутентификации конечной точки, владеющей pinned
ключом**. Оно не утверждает сопротивления relay — см. §2.5.

### 2.4. Честные границы: что изменение НЕ закрывает

- **TOFU (`accept_new_host = true`, pin ещё нет)** — по решению владельца
  новые поля обязательны и для TOFU-клиентов (§4.2): подпись проверяется
  всегда, pin предлагается к сохранению только из challenge-ключа.
  Роуг-сервер, отвечающий первым, всё равно станет «пин-ed» — это
  фундаментальное ограничение TOFU, не этого изменения.
- **HTTP-token и WSS-token пути** — отдельные протоколы, вне скоупа (§1.4).
- **Атакующий, который и есть настоящий сервер** — получает всё легитимно.
- **Компрометация `previous_priv` при rotation** — ограничения
  `AUTH_PROTOCOL.md §6.5` остаются; плановая rotation-цепочка в challenge
  (§3.2) наследует их же допущения.
- **Compromised client machine** — вне модели угроз транспорта.

### 2.5. Разделение гарантии по транспортам (НОРМАТИВНАЯ таблица)

Сигнатура в challenge доказывает (i): ответ получен от держателя pinned
ключа **над этим транскриптом**. Свежесть обеспечивают nonce. Но
сопротивление **live relay** — (ii), когда посредник просто пересылает
настоящему серверу auth_init, а клиенту — настоящий подписанный challenge —
даёт только **канально-специфичное поле транскрипта**. Где таким полем
является реальный TLS exporter (binding 0x01), relay даёт транскрипт с
чужим exporter → подпись настоящего сервера над таким транскриптом
невозможна (ключ у сервера, exporter у посредника). Где exporter нулевой
(0x00/0x02), транскрипт полностью воспроизводим посредником → relay
возможен.

| Транспорт | binding | exporter | (i) аутентификация держателя pin | (ii) relay-устойчивость | Что rogue/relaying peer всё ещё может |
|---|---|---|---|---|---|
| TCP+TLS | 0x01 | реальный | да | **да** | ничего от пароля; DoS |
| Native WSS | 0x01 | реальный | да | **да** | ничего от пароля; DoS |
| TCP plain | 0x00 | нули | да | **нет** | переслать настоящий challenge настоящему серверу и получить валидный proof (offline-атака против настоящих salt/KDF); доступ ограничен loopback-политикой |
| IPC (unix/pipe) | 0x00 | нули | да | **нет** | то же; доверие = OS-граница хоста (существующая модель, `TRANSPORT_UNIX.md`) |
| Browser WSS | 0x02 | нули | да | **нет** | то же; TLS-terminating proxy может ретранслировать; TLS-cert проверка против корней выполняется ДО SCRAM (`entry_ws.rs:183-190`) и остаётся отдельным слоем |
| HTTP/WSS token | — | — | вне скоупа | нет (задокументировано, `TOKEN_LOGIN_HTTP.md:42,194`) | как сегодня |

Документ НЕ утверждает ничего сверх этой таблицы: на 0x00/0x02 изменение
поднимает аутентификацию конечной точки до уровня proof-этапа, но
relay-модель этих транспортов остаётся прежней.

---

## 3. Варианты и выбор

### 3.1. Вариант A — сервер доказывает идентичность в challenge (ВЫБРАН)

**Сообщение.** Challenge v2 — позиционный массив из 8 элементов (§4.1):
к шести существующим добавляются `server_pub_key` (32 байта, raw Ed25519)
и `challenge_sig` (64 байта, Ed25519).

**Байт-раскладка подписи** (новый домен-тег `SHAMIR-CHALLENGE-ID-v1`):

```text
challenge_identity_input =
    "SHAMIR-CHALLENGE-ID-v1"
 || SHA256(server_pub_key)          // 32 — ключ в подпись входит хешем (зеркалит IDENTITY_V1)
 || client_nonce(32)                // привязка к соединению, anti-replay
 || server_nonce(32)
 || salt(16)                        // ПО РЕШЕНИЮ ВЛАДЕЛЬЦА: salt в транскрипте
 || u32_be(memory_kb) || u32_be(time) || u32_be(parallelism) || u8(argon2_version)
 || u8(transport_kind) || u8(binding_mode)
 || tls_exporter_or_zeros(32)
```

Сервер подписывает в `challenge()`/новом `challenge_signed()` (`shamir-connect/server/auth/handshake.rs:186-196`) через
`sign_identity` (`common/user/identity.rs:69-71`). **Стоимость**: это
ДОБАВЛЕННАЯ подпись, а не перенос существующей — `identity_sig` для
`auth_ok` остаётся и вычисляется в `verify_proof` безусловно
(`shamir-connect/server/auth/handshake.rs:227-241`). Итого +1 Ed25519
на полный хендшейк (µs-порядок на фоне Argon2id-этапа) и +0 round trips;
размер challenge растёт на 96 байт (внутри `MAX_PRE_AUTH_FRAME`).

**Проверка клиентом** — `verify_challenge_identity` рядом с
`process_challenge` (`shamir-connect/src/client/handshake.rs`), вызывается
из `run_scram` **между** чтением challenge (`scram.rs:76-102`) и созданием
`password_buf`/`spawn_blocking` (`scram.rs:109-112`): пароль ещё не
скопирован, Argon2id не начат. Шаги: (1) verify_strict подписи;
(2) `constant_time_eq(sha256(server_pub_key), pinned_hash)`; любая ошибка →
типизированный `Error::ServerIdentityChanged`, disconnect.

Для TOFU: подпись проверяется всегда; pin предлагается к сохранению только
из challenge-ключа; финальный захват в `process_auth_ok`
(`handshake.rs:297-302`) дополнительно сверяет `auth_ok.server_pub_key`
с challenge-ключом — расхождение фатально.

**В `auth_ok` ничего не убирается**: server_signature, identity_sig,
session-binding остаются (защита сессии, rotation, resume).

**Downgrade-попытки.** (a) роуг шлёт 6-элементный challenge — новый клиент
требует 8 элементов → типизированная ошибка декодирования/отсутствия
полей, до Argon2id; (b) чужой ключ — pin mismatch; (c) переигровка подписи
легитимного сервера — подпись покрывает оба nonce этого соединения;
(d) подпись своим ключом — ключ не равен pin; (e) принятие version=1 —
новый клиент шлёт только version=2 и не имеет fallback-ветки (§4.2);
(f) relay — см. §2.5, удерживается только на 0x01.

**Прецедент в коде**: exporter-bound resume доказывает идентичность до
раскрытия билета (`wire.rs:44-61`, `identity.rs:56-66`,
RV-CLIENT-DE75ADDD). Вариант A распространяет приём на полный SCRAM.

### 3.2. Плановая rotation: ин-банд recovery СОХРАНЯЕТСЯ (политика, выбор (a))

Проблема: ранний фатальный pin-mismatch в challenge убил бы существующий
ин-банд recovery — клиент со **старым** pin сегодня проходит proof, получает
`auth_ok.rotation_in_progress` и обрабатывает его через
`verify_rotation_recovery` → `IdentityRotationPending`
(`auth_ok.rs:67-91`, payload из `build_rotation_in_progress_payload`,
`ops/rotation.rs:301-320`).

**Выбранная политика (a) — переиспользование существующей цепочки.**
Во время окна rotation (state `previous.is_some()`,
`ops/rotation.rs:203-228`) сервер добавляет в challenge **третий новый
элемент** — chain-блоб:

```text
challenge_rotation = {
    previous_pub:        [u8;32],  // старый (pinned у orphan-клиента) ключ
    transition_until_ns: u64,
    rotation_proof:      [u8;64],  // Ed25519 by PREVIOUS priv over
                                   // build_rotation_proof_input(previous_pub, current_pub, transition_until_ns)
                                   // — РОВНО тот же конструкт, что в auth_ok-payload (ops/rotation.rs:318-320)
}
```

(На проводе — bin-сериализация; при отсутствии rotation элемент содержит
пустой bin, длина массива всегда 8.)

Клиент с pin `P`, видя `SHA256(challenge.server_pub_key) != P`:
1. пытается интерпретировать chain-блоб: проверяет
   `SHA256(previous_pub) == P` и `verify_strict(previous_pub, rotation_proof)`
   — оба примитива уже реализованы (`build_rotation_proof_input`,
   `client/rotation.rs::verify_rotation_in_progress` переиспользует их);
2. цепочка валидна И `now < transition_until_ns` → идентичность сервера
   **доказана до proof** ключом, авторизованным pinned-ключом; клиент
   продолжает полный поток (proof отправляется легитимному держателю
   previous-ключа) и в `auth_ok` получает `rotation_in_progress` как
   сегодня → `IdentityRotationPending` / политика обновления pin
   (`AUTH_PROTOCOL.md §6.5` стр. 389-398 — интерактивный prompt или
   `--accept-rotation`; non-interactive всегда fail-closed) — без изменений;
3. цепочка невалидна/истекла/отсутствует → `ServerIdentityChanged`, до
   Argon2id.

Последствия (честно): вне окна rotation orphan-клиент (пропустивший
окно) получает `ServerIdentityChanged` до proof и выполняет out-of-band
re-pin — это **уже** сегодняшнее поведение вне окна; изменение лишь
переносит момент обнаружения раньше proof, не сужая окно возможностей.
`identity_sig_previous` из auth_ok-payload в challenge не переносится —
он подписывает `identity_input`, содержащий `session_id`/`expires_at_ns`,
которые на шаге challenge ещё не существуют.

### 3.3. Вариант B — «ключ уже доступен раньше auth_ok, меняем только порядок»

Опровергнут кодом: `ChallengeView` содержит ровно `salt, kdf_params,
server_nonce` (`shamir-connect/server/auth/handshake.rs:64-72`), сервер
пишет challenge из них (`sync/handshake.rs:264-283`) — `server_pub_key` до
`auth_ok` не существует. «Изменить порядок» нечего; доставить ключ — это и
есть вариант A. Спецификация подтверждает: pin-check описан после proof
(`AUTH_PROTOCOL.md:333-338`, §11.2.4 стр. 602).

### 3.4. Вариант C — проверка на транспортном уровне (WebPKI/CA, fingerprint сертификата)

Отвергнут: (а) IPC и plain не имеют TLS — там pin приложения является
единственной проверкой идентичности (`helpers.rs:112-116`,
`docs/dev-artifacts/design/admin-shell.md:156`); (б) browser-профиль уже
совмещает CA-корни с pin (`admin-shell.md:190-192`) — дублирование на TLS-уровне
создаёт вторую систему доверия; (в) pin определён как
`SHA256(server_ed25519_pub)` в raw-кодировке (`AUTH_PROTOCOL.md:355`);
переопределение на сертификат ломает существующие профили оболочки
(`docs/guide-docs/guide/07-operations.md:3473-3475`).

### 3.5. Итог

Выбран A с rotation-цепочкой (§3.2): ноль round trips, прецедент в коде,
закрытие salt-подмены, сохранённый ин-банд recovery, единый механизм для
всех SCRAM-транспортов.

---

## 4. Совместимость и downgrade

### 4.1. Раскладка challenge: было и стало (байт-точно)

**Было (v1, сегодня)** — 6-элементный array:

| индекс | поле | тип/размер |
|---|---|---|
| 0 | salt | bin 16 |
| 1 | memory_kb | u32 |
| 2 | time | u32 |
| 3 | parallelism | u32 |
| 4 | argon2_version | u8 |
| 5 | server_nonce | bin 32 |

(кодирование `sync/handshake.rs:266-273`; TS-индексы `protocol.ts:38-43`.)

**Стало (v2)** — 8-элементный array:

| индекс | поле | тип/размер |
|---|---|---|
| 0-5 | как в v1 | — |
| 6 | server_pub_key | bin 32 |
| 7 | challenge_sig | bin 64 |
| 8 | challenge_rotation | bin: пустой (`len=0`) вне rotation-окна; иначе сериализованный `challenge_rotation` из §3.2 |

### 4.2. Политика (решения владельца, раунд 1)

Новые поля **обязательны безусловно**, TOFU включительно; **fallback на
старый поток отсутствует** — ни ветки, ни флага. Смешанная пара завершается
типизированной ошибкой на обеих сторонах. Salt и KDF входят в подписанный
транскрипт. TypeScript/browser путь садится в тот же релиз, что и Rust-ядро.

### 4.3. Переговоры: бамп handshake-версии до 2 (выбор из п.1)

Установленный факт: challenge — **позиционный массив**, не map. Поведение
декодеров на изменении длины массива:

- **Rust (`rmp-serde 1.3.1`)**, `src/decode.rs:566-574`: для array-маркеров
  после `visitor.visit_seq(&mut seq)?` выполняется
  `match seq.left { 0 => Ok(res), excess => Err(Error::LengthMismatch(len - excess)) }`
  — **лишние элементы массива при декодировании структуры — типизированная
  ошибка `LengthMismatch`, а не игнор** (`SeqAccess::next_element_seed`,
  `decode.rs:824-834`, отдаёт `None` только при `left == 0`). Короткий
  массив даёт ошибку invalid-length со стороны serde-derive. То есть
  текущий Rust-клиент против v2-байтов падает **детерминированно и
  типизированно**; мифа «serde-толерантности к лишним полям» здесь нет
  (он был верен только для map-форм).
- **TypeScript**: декодер читает по индексам (`protocol.ts:147-160`) и
  **молча игнорирует** лишние элементы — против «просто удлинённого»
  challenge старый TS-клиент работал бы дальше без проверки идентичности.

Именно поэтому **аппенд-элементы без переговоров неприемлемы** (старый TS
молча half-работает — нарушает п. (d)), а **отдельное сообщение** добавило
бы round trip. Выбрано: **бамп версии + аппенд в рамках v2**.

Механизм уже есть: `auth_init.version` проверяется сервером жёстко
(`shamir-connect/server/auth/handshake.rs:139-141`) и списком
`SUPPORTED_HANDSHAKE_PROTO_VERSIONS = &[1]`, `CURRENT_HANDSHAKE_PROTO_VERSION = 1`
(`crates/server/shamir-sync/src/version.rs:31-38`, reject-ветка
`sync/handshake.rs:172-179`). Изменение: обе константы → `2`; клиент шлёт
`ProtocolVersion::V2` (сегодня `V1`, `handshake.rs:192`); сервер принимает
только 2.

Матрица смешанных пар (все исходы — типизированные ошибки, никогда не
молчаливая полуработа):

| пара | что происходит | где ошибка |
|---|---|---|
| новый клиент → новый сервер | полный v2-поток | — |
| новый клиент → старый сервер | старый сервер отклоняет `version=2` | `UnsupportedVersion`, `shamir-connect/server/auth/handshake.rs:139-141` |
| старый клиент → новый сервер | сервер отклоняет `version=1` до всякого challenge | `HandshakeError::UnsupportedVersion`, `sync/handshake.rs:172-179` |
| роуг шлёт version-2-OK, затем 6-элементный challenge | новый клиент: отсутствие элементов 6-7 → `ServerIdentityChanged` (до Argon2id); никогда не fallback | клиент `run_scram` |
| роуг шлёт 8-элементный challenge с чужим ключом/битой подписью | `ServerIdentityChanged` до Argon2id | §3.1, оракулы §6 |

Pinned новый клиент **не имеет кодового пути** к старому потоку — требование
(d) выполнено конструктивно (один `version`, одна раскладка, одна ветка).

### 4.4. Session resumption

Полный SCRAM-поток меняется; resume-поток — нет. Preamble существует только
на exporter-bound путях (§1.4); на browser/plain/IPC resume билет и сегодня
идёт первым фреймом без identity-доказательства — это отдельная,
существующая дыра, зафиксированная как_known и не расширяемая этим
документом (кандидат на отдельный task; не входит в 7 шагов §7).

---

## 5. Список изменений по компонентам

| Файл | Изменение | Этап (§7) |
|---|---|---|
| `crates/net/shamir-connect/src/common/user/identity.rs` | домен-тег `CHALLENGE_ID_V1`, `build/verify_challenge_identity_input` | 1 |
| `crates/net/shamir-connect/src/common/domain_tags.rs` | константа `CHALLENGE_ID_V1` | 1 |
| `crates/net/shamir-connect/src/server/auth/handshake.rs` | `ChallengeView` += `server_pub_key`, `challenge_sig`, `challenge_rotation`; заполнение и подпись в `challenge()`; версия → V2 в `new()` (стр. 139-141) | 1 |
| `crates/net/shamir-connect/src/server/ops/rotation.rs` | экспорт chain-конструкта для challenge (переиспользование `build_rotation_proof_input`, стр. 318-320) | 1 |
| `crates/net/shamir-connect/src/client/handshake.rs` | `ServerChallenge` += поля; `verify_challenge_identity`; rotation-chain ветка §3.2; хранение challenge-ключа | 1 |
| `crates/net/shamir-connect/src/client/rotation.rs` | переиспользование примитивов chain-проверки (pub-видимость, без logic-дублей) | 1 |
| `crates/server/shamir-sync/src/version.rs` | `SUPPORTED_HANDSHAKE_PROTO_VERSIONS = &[2]`, `CURRENT = 2` (стр. 31-38) | 2 |
| `crates/server/shamir-sync/src/sync/connection/handshake.rs` | сериализация 8-элементного `wire::Challenge` (стр. 264-283) | 2 |
| `crates/net/shamir-transport-tcp/-ipc/-ws` | без изменений: транспорт носит фреймы; подтверждается тестами этапа 4 | 4 |
| `crates/client/shamir-client/src/client/handshake/scram.rs` | вызов проверки между стр. 102 и 109 (`password_buf` ещё не создан) | 3 |
| `crates/client/shamir-client/src/client/handshake/wire.rs` | `WireChallenge` v2 (стр. 17-26); типизированная ошибка challenge_identity | 3 |
| `crates/client/shamir-client/src/client/handshake/auth_ok.rs` | сверка `auth_ok.server_pub_key` с challenge-ключом; rotation-путь `:67-91` сохраняется | 3 |
| Node binding (`crates/client/shamir-client-node/src/connect_variants/*.rs`) | без изменений: pin уже течёт через `core_opts.trusted_pin` в `Client::connect*` | 4 |
| Admin shell (`crates/server/shamir-server/shell/connect/scram.rs`) | без изменений: pin валидируется в `prepare` (стр. 103-106) и идёт в `ConnectOptions` при dial (стр. 156-167); e2e-фикстура роуг-сервера | 4 |
| TS `core/protocol/protocol.ts` | **`runHandshake` (стр. 116-183) — единственная функция, декодирующая challenge и отправляющая proof**: параметры `trustedPin`/`acceptNewHost` (+rotation-callback) в сигнатуре; проверка между decode (стр. 147-160) и `computeClientProof` (стр. 174) | 5 |
| TS `core/protocol/scram.ts` | `verifyChallengeIdentity` (зеркало байт-раскладки §3.1), константа `CHALLENGE_ID_V1` | 5 |
| TS `core/protocol/session/open.ts` | `openSession` (стр. 199-227) передаёт `policy.trustedPin` **в** `runHandshake` (стр. 218), а не только в пост-верификацию `verifyAuthOkIdentity` (стр. 219-227) | 5 |
| TS прочие вызовы `runHandshake` | единственный production-вызов — `open.ts:218` (проверено grep по `src/`, без `__tests__`); тестовые вызовы обновляются в том же шаге | 5 |
| Rust-вызовы `run_scram` | `entry.rs:182,217`, `entry_ws.rs:120` — pin уже в `ScramRequest.trusted_pin` (`scram.rs:24-25` из `ConnectOptions.trusted_pin`, `session/options.rs:29-32`); проверка живёт внутри `run_scram`, call-site не меняются | 3 |
| `docs/guide-docs/client-server-protocol-spec/AUTH_PROTOCOL.md` | §5.2 challenge v2-раскладка §4.1, подпись §3.1; §5.3 порядок; §6.5 rotation-цепочка в challenge; §11.2.4 | 6 |
| `.../SECURITY_MODEL.md` | гарантия §2.3 + таблица §2.5 | 6 |
| `.../TRANSPORT_TCP.md`, `TRANSPORT_UNIX.md`, `TRANSPORT_WS.md` | диаграммы хендшейка v2 | 6 |
| `docs/guide-docs/guide/07-operations.md` | порядок pin-проверки (раздел «Профиль и проверка pin», стр. 3473-3475): pin сверяется до Argon2id; поведение при mismatch | 6 |
| `docs/dev-artifacts/design/admin-shell.md` | обновить `HANDSHAKE:252-301` (порядок: pin → Argon2id → proof) | 6 |

---

## 6. Тестовые оракулы (дизайн; пишутся на этапах реализации)

### 6.1. Роуг-сервер: ни байта приложения от пароля

Фикстура в `crates/net/shamir-connect/tests/auth/` (рядом с
`integration_full_auth.rs`, `rv_handshake_0fc58d93_tofu_pin_after_identity_verify.rs`):
роуг с чужим identity-ключом завершает транспорт честно и пишет challenge.
**Метрика — байты APPLICATION payload, полученные фикстурой после записи
challenge, частичные записи включительно** (фреймер-буфер фикстуры
регистрирует каждый прочитанный байт); транспортный трафик закрытия
(WS close frame, TCP FIN/RST) учитывается **отдельно** и не входит в
метрику. Ожидание: множество payload-байтов пусто; клиентская сторона —
`ServerIdentityChanged`, счётчик `DerivedKeys::derive == 0`.
**Дискриминирует**: регрессию порядка (проверка после proof); клиента,
шлющего proof при pin mismatch.

### 6.2. Четыре негативных пары challenge (каждая — свой типизированный исход)

| # | challenge роуга | ожидание нового клиента | что дискриминирует |
|---|---|---|---|
| N1 | чужой ключ + **валидная** подпись этого ключа | `ServerIdentityChanged` до Argon2id | **отсутствие сравнения pin** (подпись-то валидна) |
| N2 | **правильный** ключ + **испорченная** подпись | `ServerIdentityChanged` до Argon2id | **отсутствие проверки подписи** (pin-то совпадает) |
| N3 | 6-элементный (v1-байты) | ошибка декодирования/`ServerIdentityChanged` до Argon2id | fallback на старый поток |
| N4 | v2 без chain-блоба при заявленном клиентом-с-rotation-пином сценарии | `ServerIdentityChanged` | подмена rotation-ветки |

Позитивные векторы сами по себе strict-rejection НЕ доказывают — поэтому
пары N1/N2 обязательны и дополняют векторы §6.3.

### 6.3. Общие байт-векторы Rust ↔ TypeScript (существующий прецедент)

Прецедент: каталог `crates/net/shamir-connect/test-vectors/` — пары
`*.toml` (Rust, `include_str!` в
`src/common/tests/crypto_tests/test_vectors_tests.rs:113-122`) и `*.json`
(TS, `loadVector` в
`crates/client/shamir-client-ts/src/login/__tests__/login-success.test.ts:137,171`).
Новые `challenge_identity_v2.toml`/`.json` ложатся туда же: фиксированные
`{client_nonce, server_nonce, salt, kdf, transport, binding, exporter, pub, priv}`
→ `challenge_identity_input` и `challenge_sig` (§3.1), плюс chain-вектор из
`build_rotation_proof_input`. **Дискриминирует**: расхождение домен-тега,
порядка полей, endian между реализациями.

### 6.4. Смешанные пары на реальных байтах (замена старого «serde-оракула»)

- новый клиент против **v1-байтов challenge**: типизированная ошибка до
  Argon2id (N3);
- **старый Rust-декодер** против v2-байтов: `rmp_serde::Error::LengthMismatch`
  (установлено чтением `rmp-serde 1.3.1/src/decode.rs:566-574`) — фиксируется
  тестом на зафиксированной версии декодера;
- **старый TS-декодер** против v2-байтов: лишние элементы игнорируются
  молча (`protocol.ts:147-160`) — поэтому единственная защита старого TS —
  **версионный reject на сервере до challenge** (`sync/handshake.rs:172-179`),
  что и проверяет этот оракул (старый клиент с `version=1` против нового
  сервера → `HandshakeError::UnsupportedVersion`).

Каждый исход — именованный типизированный результат; «known incompatibility»
как исход отсутствует.

### 6.5. Round trips: 4 фрейма приложения

Интеграционный тест: подсчёт **application frames** полного хендшейка —
ровно 4 (`auth_init`, `challenge`, `proof`, `auth_ok`) до и после.
Формулировки «wall-clock latency не изменилась» и «существующие e2e
остались зелёными» оракулами НЕ являются и исключены.

### 6.6. TOFU-захват pin привязан к challenge-ключу

TOFU-клиент: pin из `pin_callback` равен `SHA256(challenge.server_pub_key)`;
сверка с `auth_ok.server_pub_key` обязательна. **Дискриминирует** рассинхрон
TOFU-пути с новым порядком.

---

## 7. Шаги реализации (по одному PR, по порядку)

| # | Содержание | Файлы | Приёмка | Размер |
|---|---|---|---|---|
| 1 | Ядро `shamir-connect`: домен-тег, sign/verify challenge-identity, `ChallengeView`/`ServerChallenge` += поля, rotation-chain в challenge (§3.2), версия V2 в `new()`; unit- и vector-тесты | `identity.rs`, `domain_tags.rs`, `server/auth/handshake.rs`, `server/ops/rotation.rs`, `client/handshake.rs`, `client/rotation.rs` | оракулы 6.1 (lib), 6.3 (Rust-сторона), N1-N2; `cargo clippy -p shamir-connect -D warnings` | M |
| 2 | Версия и серверный провод: `version.rs` → 2; 8-элементный `wire::Challenge`; e2e хендшейка | `crates/server/shamir-sync/src/{version.rs,sync/connection/handshake.rs}` | оракулы 6.4 (все три строки матрицы), 6.5 | S |
| 3 | Rust-клиент: проверка в `run_scram` между стр. 102 и 109; `WireChallenge` v2; сверка challenge/auth_ok ключей; rotation-ветка | `crates/client/shamir-client/src/client/handshake/{scram.rs,wire.rs,auth_ok.rs}` | оракулы 6.1, 6.2, 6.6; существующие `tests/auth/*`, `tests/wire/*` обновлены под v2 | M |
| 4 | Транспорты + admin shell + node: без изменений кода — e2e на TCP+TLS, plain, IPC, WSS | только тесты | существующие e2e (`handshake_e2e.rs`, `handshake_e2e_tests.rs`, shamir-e2e) переведены на v2 и зелёные | S |
| 5 | TypeScript: pin-политика в `runHandshake`, проверка до `computeClientProof`, `open.ts` передаёт policy внутрь; общие векторы (6.3) | `core/protocol/{protocol.ts,scram.ts}`, `core/protocol/session/open.ts`, `__tests__` | TS-векторные тесты + N1/N2-эквиваленты зелёные в CI | M |
| 6 | Спецификации и гайды (таблица §5) | docs | ревью владельца | S |

Правило: каждый шаг оставляет master с клиентом и сервером, которые
говорят друг с другом (внутри шага 1-2 сервер шлёт v2 только клиентам,
прошедшим version-гейт; смешанные пары за пределами шага завершаются
типизированными ошибками по матрице §4.3 — это и есть контракт).

---

## 8. Не сделано, риски, открытые вопросы

**Установлено чтением (раунд 2):** поведение `rmp-serde 1.3.1` на лишних
элементах массива — `LengthMismatch` (`decode.rs:566-574`); позиционность
challenge на обеих сторонах; TS-декодер игнорирует лишние индексы;
конструкты rotation-цепочки уже существуют (`ops/rotation.rs:318-320`).

**Остаётся INFERRED / вне досягаемости чтения:**

1. TS-декодер при **коротком** массиве: `asBytes(undefined)` бросает —
   точный текст ошибки не фиксировался; неважно при version-гейте.
2. Фактическая стенограмма стоимости Argon2id на floor-параметрах
   (19 МиБ × 2) не измерялась — бенчи локально запрещены; относительное
   сравнение с дефолтами арифметическое, не эмпирическое.
3. Поведение `@msgpack/msgpack` при декодировании — не изучалось; не
   входит в путь (version-гёт стоит раньше).

**Открытые вопросы владельцу:**

1. Подтвердить выбор rotation-политики (a) §3.2 — рекомендация: да,
   переиспользование цепочки, ин-банд recovery сохранён. Альтернатива (b)
   — удалить ин-банд recovery, rotation только out-of-band re-pin —
   отвергнута: ломает существующий UX без выигрыша в гарантии.
2. Подтвердить, что отсутствие chain-блоба при истёкшем окне обрабатывается
   как `ServerIdentityChanged` (рекомендация: да — вне окна todayшнее
   поведение и остаётся out-of-band).

## 9. Правки раунда 2 (traceability)

П.1 → §4.1-4.3, 6.4 (позиционные байты, rmp-serde-факт, version-бамп).
П.2 → §5 (protocol.ts и полный inventory call-site). П.3 → §3.2 (rotation
(a), переиспользование `build_rotation_proof_input`). П.4 → §2.3, 2.5
(таблица per-transport). П.5 → §1.4 (HTTP-token proof и его pin-история).
П.6 → §1.2 (строка 0), §1.4, §4.4 (резюме-пути без preamble; browser TLS-cert
до SCRAM). П.7 → §2.2 (floor 19 МиБ × 2, `types.rs:130-134`; hardware-claim
удалён). П.8 → §3.1 (добавленная подпись, не перенос). П.9 → §6 (метрика
payload-байтов, пары N1/N2, 4 фрейма; latency/e2e-формулировки удалены;
вектор-прецедент найден точно). П.10 → §3.3 (07-operations.md:3473-3475),
§5 (shell/connect/scram.rs); stray-фрагменты раунда 1 удалены. П.11 →
`wire-keyword-dictionary.md` на дереве отсутствует, ссылка снята.
