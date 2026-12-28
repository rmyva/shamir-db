# ShamirDB: активация сессии, подписанные запросы и переподключение

Сессия создаётся входом по паролю ([AUTH_PROTOCOL.md](AUTH_PROTOCOL.md)) или по
ключу Ed25519 (§3). Клиент получает не предъявительский токен, а **держательский
ключ** (holder key): каждый запрос и каждое переподключение подтверждаются им.
Знание идентификатора или handle сессии само по себе ничего не разрешает.

Билетов возобновления (resumption tickets) больше нет: сервер их не выдаёт и не
принимает. Поля `resumption_ticket` и `resumption_expires_at_ns` в `auth_ok`
остались на своих местах и всегда пусты (`bin(0)` и `0`).

## 1. Общие правила кадров

- Каждый кадр этого документа — позиционный массив MessagePack; первый элемент —
  тег кадра. Лишние байты, неверная длина массива и неверные типы отвергаются.
- Порядок полей ниже — порядок на проводе. `bin32` — ровно 32 байта, `nil` —
  отсутствие Origin.
- Транскрипт — доменный тег и поля с длинами в указанном порядке.
- `binding profile` = `listener_profile` (`tcp`, `ws`, `unix`, `quic`), `transport_kind`,
  `binding_mode`, `tls_exporter_or_zeros` (нули, если экспортера нет).
- `audience` — строка `shamir-db`.
- **Origin** — значение, принятое сервером при WebSocket upgrade браузерного
  профиля; на остальных транспортах `nil`.

| Тег | Кадр | Направление |
|---|---|---|
| `0x10` | key login hello | C → S |
| `0x11` | key login challenge | S → C |
| `0x12` | key login proofs | C → S |
| `0x13` | key login grant | S → C |
| `0x20` | activation challenge | S → C |
| `0x21` | activation confirm | C → S |
| `0x22` | activation grant | S → C |
| `0x30` | reconnect request | C → S |
| `0x31` | reconnect challenge | S → C |
| `0x32` | reconnect proof | C → S |
| `0x33` | reconnect grant | S → C |

### 1.1. Session grant

Восемь значений, которыми заканчивается каждый кадр grant:

`internal_identity bin32, handle bin32, generation u64, generation_nonce bin32,
connection_nonce bin32, expires_at_ns u64, query-version slot [min, max],
dictionaries`

Слот версии языка запросов — массив MessagePack из двух элементов `u8`:
наименьшая и наибольшая мажорные версии языка запросов, которые сервер
поддерживает. До введения диапазона слот был скаляром `u8` (только максимум);
такое чтение означает «сервер диапазон не объявил» — старый узел, и соединение
с ним не открывается. `nil` означает, что слота нет вовсе, — тот же отказ.
Клиент выбирает наибольший общий мажор из диапазона и шлёт его в
`query_version` каждого запроса; пересекающихся мажоров нет или диапазон не
объявлен — соединение закрывается до первого запроса с одной типизированной
ошибкой, называющей оба диапазона (Rust
`ClientError::QueryVersionIncompatible`, Node и TypeScript — код
`query_version_incompatible`).

`internal_identity` не меняется, пока жива сессия, и служит ключевым материалом
для HMAC административных операций. `handle`, `generation` и `generation_nonce`
меняются при каждом переподключении.

Словари имён полей приходят только здесь. В `auth_ok` их место всегда пусто:
кадры до входа ограничены 4 КиБ, а словарь растёт вместе с базой.

## 2. Активация после входа по паролю

Обмен обязателен и идёт сразу после `auth_ok`. До него сессии нет: `auth_ok`
доказывает только, что стороны знают пароль и ключ сервера.

1. `[0x20, challenge bin32, expires_at_ns, session_identity bin32]`.
   `session_identity` обязан совпасть с подписанным `auth_ok.session_id`.
   Срок ответа — 15 секунд.
2. Клиент выводит держательский ключ:
   `HKDF-SHA256(ikm = client_key, salt = SHA256(auth_message),
   info = "SHAMIR-SESSION-ACTIVATION-HOLDER-v1")`.
3. `[0x21, challenge bin32, mac bin32]`, где `mac = HMAC-SHA256(holder_key, T)`,
   `T` = `SHAMIR-SESSION-ACTIVATION-v1`, challenge, session_identity, audience,
   Origin, binding profile.
4. `[0x22, <session grant>]`.

Лимит активных сессий пользователя проверяется после активации. При отказе
соединение закрывается без кадра grant, сессия не создаётся.

## 3. Вход по ключу

1. `[0x10, username, kid, algorithm, client_nonce bin32, audience,
   session_signing_key bin32, authority]`. `session_signing_key` — свежий ключ
   Ed25519 этой сессии; он становится держательским. `authority` — то, что
   набрал клиент.
2. `[0x11, connection_nonce bin32, server_nonce bin32, challenge_id bin,
   expires_at_ns, server_identity_key bin32, server_identity_version,
   rotation|nil, challenge_sig bin64]`. Клиент сверяет ключ сервера с pin и
   проверяет подпись **до** отправки своих доказательств.
3. `[0x12, challenge_id bin, credential_proof bin64, session_key_proof bin,
   server_identity_key bin32, challenge_transcript_hash bin32]` — подписи
   зарегистрированным ключом и ключом сессии.
4. `[0x13, username, kid, session_signing_key bin32, audience,
   server_identity_key bin32, server_identity_version,
   challenge_transcript_hash bin32, receipt_sig bin64, <session grant>]`.

`kid` — от 1 до 64 символов: ASCII-буквы, цифры, `-`, `_`. Отдельной активации
нет: доказательство держательского ключа входит в шаг 3.

Подписанный транскрипт включает **authority** — канонический `host:port`
(нижний регистр, IPv6 в квадратных скобках), который клиент объявил в hello.
Сервер подписывает его, только если слушатель на него отвечает, иначе
закрывает соединение до вызова; клиент хеширует то же значение, что набрал,
поэтому подмена authority по пути ломает подпись. Настройка слушателя
`authority` задаёт единственное принимаемое значение. Без неё слушатель на
loopback принимает занятый им адрес и `localhost` с тем же портом, IPC — путь
или имя канала; на любом другом адресе вход по ключу отклоняется, а сервер
предупреждает об этом при старте. Клиент по умолчанию объявляет то, что набрал
пользователь: TypeScript, Node и shell — `host:port`; Rust SDK с пустым
`canonical_authority` — адрес, если он loopback, иначе `server_name:port`. Для
IPC — сам endpoint. Если клиенты набирают другое имя или адрес (DNS-имя,
прокси), задайте `authority`.

Срок ответа на вызов сверяется с часами сервера в момент получения ответа.

### 3.1. Регистрация ключа

Регистрацию ведёт уже открытая сессия: не старше 5 минут после первичного
входа, на native-канале или локальном IPC; чужой учётной записи ключ добавляет
только администратор. Отказ по каналу, давности входа или правам у любой
операции с ключами имеет код `permission_denied`. `BeginAuthKeyEnrollment` возвращает `challenge_id`,
`nonce` (ровно 32 байта) и `expires_at_ns`; challenge одноразовый, живёт
60 секунд, у одного пользователя не больше 4 незавершённых (всего на сервере
256). `AddAuthKey` несёт подпись **новым** ключом над транскриптом:

`SHAMIR-AUTH-KEY-ENROLL-v1`, `SHA256(server_identity_key)`, имя учётной
записи, отпечаток открытого ключа
(`SHA256("SHAMIR-AUTH-KEY-FINGERPRINT-v1" || public_key)`), `challenge_id`
(байты строки), `nonce`, `expires_at_ns` (u64).

Поля переменной длины идут с префиксом длины u32 big-endian.

- Ключ сервера клиент берёт из своей аутентифицированной сессии, никогда из
  ответа. Во время перекрытия ротации сервер принимает и предыдущий ключ.
- Имя учётной записи — каноническое (case-mapped): цель `for_user`, иначе
  учётная запись первичного входа.
- Клиент отказывается подписывать `nonce` другой длины. Один `nonce` клиент не
  подписывает никогда: доменный тег не даёт выдать подпись регистрации за
  доказательство входа и наоборот.

Векторы — `crates/net/shamir-connect/test-vectors/auth_key_enrollment_v1.json`.

Ключи переживают обычные изменения учётной записи (смена пароля и ролей,
включение и выключение входа по паролю): они переносятся на новую credential
epoch той же атомарной записью, а живые сессии завершаются. Карантин после
восстановления из backup отзывает ключи насовсем.

## 4. Подписанный запрос

Кадр: `[4, bin(envelope), bin(proof)]`. `envelope` — массив из семи полей:

`handle_digest bin32, generation u64, connection_nonce bin32,
generation_nonce bin32, sequence u64, request_id nil|u32, body bin`

`proof` — подпись Ed25519 или HMAC-SHA256 держательским ключом над
`SHAMIR-SESSION-REQUEST-v1`: handle_digest, generation, connection_nonce,
generation_nonce, direction (`0` — клиент → сервер), sequence, request_id,
`SHA256(envelope)`.

- `sequence` начинается с `0` на каждом соединении и растёт ровно на единицу.
  Повтор, пропуск и чужой `connection_nonce` отвергаются.
- `request_id` связывает ответ с запросом и от `sequence` не зависит.
- `handle_digest` — доменный хеш handle; сам handle в запросах не передаётся.

## 5. Переподключение

Быстрое продолжение живой сессии на новом соединении, без Argon2id.

1. `[0x30, handle bin32, client_nonce bin32, audience, origin|nil,
   listener_profile, transport_kind, binding_mode, tls_exporter_or_zeros bin32,
   server_identity_version]`.
2. `[0x31, handle_digest bin32, generation, generation_nonce bin32,
   client_nonce bin32, server_nonce bin32, new_connection_nonce bin32, audience,
   origin|nil, listener_profile, transport_kind, binding_mode,
   tls_exporter_or_zeros bin32, server_identity_key bin32,
   server_identity_version, expires_at_ns, challenge_sig bin64]`.
   Срок — 15 секунд. `server_identity_version` — версия ключа самого сервера;
   присланная клиентом не повторяется и не подписывается. `challenge_sig` —
   подпись ключом сервера над `SHAMIR-SESSION-RECONNECT-CHALLENGE-v1`,
   handle_digest, generation, generation_nonce, client_nonce, server_nonce,
   new_connection_nonce, audience, Origin, binding profile,
   server_identity_key, server_identity_version, expires_at_ns.
3. Клиент проверяет подпись, pin, срок, свой nonce, поколение и привязку к
   каналу. При любом расхождении доказательство не отправляется.
4. `[0x32, proof bin]` — подпись держательским ключом над
   `SHAMIR-SESSION-RECONNECT-PROOF-v1` и `SHA256` транскрипта шага 2.
5. `[0x33, <session grant>]` с новыми handle, поколением и nonce.

Правила сервера:

- **Одно поколение — одно переподключение.** Из параллельных попыток выигрывает
  одна; старый handle сразу перестаёт действовать.
- **Старое соединение закрывается:** его подписки прекращаются, а
  выполняющиеся запросы отменяются, не дожидаясь следующего кадра от клиента.
- **`binding_mode` не меняется** ни в сторону усиления, ни в сторону ослабления.
  TCP+TLS и native WSS (оба `0x01`) взаимозаменяемы, plain TCP и IPC (оба
  `0x00`) — тоже.
- **Origin не меняется.** Сессию одного сайта нельзя продолжить с другого.
- Пользователь перепроверяется по каталогу. Отключение, карантин, смена
  credential epoch или отзыв ключа завершают сессию.
- Время первичного входа сохраняется: переподключение не продлевает абсолютный
  срок и не считается свежим входом для управления ключами.

Если продолжить сессию нельзя, нужен обычный вход. Клиент Rust возвращает
`ClientError::PrimaryLoginRequired`.

## 6. Сроки и лимиты

| Параметр | Значение |
|---|---|
| Абсолютный срок сессии | 8 часов от первичного входа |
| Простой | 15 минут без принятых запросов |
| Challenge активации и переподключения | 15 секунд |
| Семейств сессий на пользователя | 16 |
| Семейств сессий на узел | 16 384 |
| Одновременных запросов на семейство | 64 |

Простой отсчитывается от последнего принятого запроса. `Ping` — тоже запрос:
так сессию держит клиент, который только слушает подписки; сами push-сообщения
простой не прерывают. REST-запрос считается, только когда проверена его
подпись. Handle и nonce поколения меняются только при переподключении, по
таймеру сервер их не меняет.

Когда сессия заканчивается по сроку или вытеснена лимитом, сервер закрывает её
соединение; вместе с сессией пропадают её подписки, курсоры и интерактивная
транзакция.

Сессии живут только в памяти сервера. После перезапуска или на другом узле
нужен обычный вход.

## 7. Хранение на клиенте

- Держательский ключ, handle и nonce держать только в памяти; не писать в лог,
  URL, `localStorage` и `sessionStorage`.
- Закрытие процесса или вкладки означает обычный вход заново.
- Зарегистрированный ключ пользователя (`kid`) — отдельный секрет; в браузере
  его создают неизвлекаемым.

## 8. См. также

- [AUTH_PROTOCOL.md](AUTH_PROTOCOL.md) — вход по паролю и отзыв сессий.
- [TRANSPORT_HTTP.md](TRANSPORT_HTTP.md) — запросы REST от имени живой сессии.
- [diagrams/02-resumption.md](diagrams/02-resumption.md) — схема обмена.
