# ShamirDB Authentication Protocol v2

**Transport-agnostic** аутентификация. Только последовательность сообщений и crypto. Конверты (TCP/WS) — в TRANSPORT_*.md. Operational детали (метрики, логи, recovery) — в IMPLEMENTATION_GUIDE.md.

База: **SCRAM** (RFC 5802 idea), **Argon2id** для KDF, **Ed25519** для server identity, **HMAC-SHA256** для proof и transcript, **HKDF-SHA256** для key derivation.

---

## 1. Принципы

1.1. **Один auth flow**, один transport-agnostic протокол. Различия — только в конверте.

1.2. **При login и self-service смене пароля plain password не покидает клиент.** При login клиент отправляет proof; при смене пароля клиент локально выводит ключи для нового пароля и отправляет их вместе с proof старого пароля. Исключение: admin-создание пользователя — `createUser`/`CreateScramUser` (§12.1) передаёт серверу пароль-строку и HMAC-подтверждение; ключи выводит сервер.

1.3. **При login Argon2id выполняет клиент** для получения ключей, из которых строится login proof (§5.1). При self-service смене пароля клиент выполняет derivation и для старого proof, и для новых ключей (§13.4). В bootstrap wire exchange (§11.3.5; библиотечный API, а не режим запущенного сервера — §11.3) клиент выводит начальные ключи локально. При прямом admin-создании пользователя (§12.1) клиент передаёт пароль, а сервер выполняет Argon2id; это не клиентская derivation.

1.4. **Server identity** через Ed25519, независимо от транспортного TLS. Pinning по `SHA256(server_pub_key)`.

1.5. **Channel binding** включает: TLS exporter (если есть), transport_kind, binding_mode. Защита от UKS/triple-handshake/cross-transport downgrade.

1.6. **Constant-time discipline** для anti-enumeration.

1.7. **Browser-friendly** через WASM (см. CLIENT_BROWSER.md). Те же примитивы, ослабленный channel binding (явно объявлен).

---

## 2. Сообщения

Сериализация: **msgpack** (любая valid RFC compliant — `auth_message` имеет независимую canonical форму, см. §4). Поля типа `bytes(N)` → msgpack `bin`.

### 2.1. `auth_init` (Client → Server)

```
{
  "auth_init": {
    "user": String,                      // UTF-8 NFC + PRECIS UsernameCaseMapped
    "client_nonce": bytes(32),           // CSPRNG, не all-zeros
    "binding_mode": u8,                  // см. §4.2
    "version": 2
  }
}
```

### 2.2. `challenge` (Server → Client)

The current protocol accepts only handshake version 2. The exact v2 challenge
is a positional MessagePack array of nine elements, specified in §4.1. A v1
hello is rejected before user lookup or Argon2id work, then closed after
`auth_init` without challenge or application bytes. The client validates the
signed challenge and, when configured, its pin or an anchored rotation chain
before Argon2id and `client_proof`. On TOFU, it still verifies the challenge
signature before Argon2id and saves the pin only after final `auth_ok`
verification.

| Slot | Field | MessagePack value |
|---:|---|---|
| 0 | `salt` | `bin`, 16 bytes |
| 1 | `memory_kb` | unsigned integer (`u32`) |
| 2 | `time` | unsigned integer (`u32`) |
| 3 | `parallelism` | unsigned integer (`u32`) |
| 4 | `argon2_version` | unsigned integer (`u8`, `0x13`) |
| 5 | `server_nonce` | `bin`, 32 bytes |
| 6 | `server_pub_key` | `bin`, 32-byte Ed25519 public key |
| 7 | `challenge_sig` | `bin`, 64-byte Ed25519 signature over the complete challenge transcript |
| 8 | `challenge_rotation` | `bin`, empty outside the overlap window; otherwise exactly one encoded rotation-chain tuple |

The client requires an array of exactly 9 elements and validates shape,
signature, the configured pin or anchored rotation chain (when present), and KDF
bounds before Argon2id and proof. A v1 hello is rejected before user lookup or
Argon2id, then closed after `auth_init` without challenge or other application
bytes; the server sends no typed error.

### 2.3. `client_proof` (Client → Server)

```
{ "client_proof": bytes(32) }
```

### 2.4. `auth_ok` (Server → Client)

```
{
  "auth_ok": {
    "server_signature": bytes(32),       // SCRAM HMAC proof
    "server_pub_key": bytes(32),         // Ed25519 public — current
    "identity_sig": bytes(64),           // см. §6 — signed by current Ed25519 priv
    "session_id": bytes(32),             // CSPRNG
    "expires_at_ns": u64,                // unix nanos (унифицировано с tickets_invalid_before_ns)
    "resumption_ticket": bytes(0),           // всегда пусто: билеты не выдаются
    "resumption_expires_at_ns": 0,
    "kdf_upgrade_required": Optional<bool>,  // см. §13
    "rotation_in_progress": Optional<{       // Только когда server identity в overlap window
       "previous_pub": bytes(32),            // старый Ed25519 pub
       "identity_sig_previous": bytes(64),   // identity_input подписан previous_priv
       "transition_until_ns": u64,           // когда previous_priv будет zeroized
       "rotation_proof": bytes(64)           // sign(previous_priv, ROTATION_PROOF_PAYLOAD), см. §6.5
    }>
  }
}
```

`rotation_in_progress` — **присутствует** в auth_ok только когда `server_ed25519_priv_previous` ещё активен (в течение 7-day overlap после `rotateServerIdentity`). См. §6.5 для процедуры обработки клиентом.

The server always writes the positional MessagePack `auth_ok` with 11 fields: slots 0 to 6 are `server_signature` to `resumption_expires_at_ns` in the order above, slot 7 the query version of the server, slot 8 `rotation_in_progress` (payload or `nil`), slot 9 `kdf_upgrade_required` (`true` or `nil`) and slot 10 the field dictionaries, which are always empty here: they come with the activation grant (SESSION_RESUMPTION.md).

### 2.5. `error` (Server → Client)

```
{ "error": "authentication_failed" }                      // generic для auth/replay/lockout
{ "error": "rate_limited", "retry_after": u32 }           // wire-форма; живой native сервер не отдаёт (см. §8)
{ "error": "server_busy", "retry_after": u32 }            // wire-форма; у native auth-фазы нет источника (§14.3)
```

### 2.6. Unsupported SCRAM handshake versions

The server accepts only SCRAM handshake version 2. A version-1 `auth_init` is
rejected before user lookup or Argon2id work, then closed after `auth_init`
without a challenge or any other application bytes; no typed error is sent.
HTTP password login and API tokens are removed; only SCRAM-PIN v2 sessions
remain.

Auth rate limiting is silent: the server closes before reading the first
frame. Native SCRAM does not return `rate_limited` or `server_busy` in the auth
phase.

---

## 3. Регистрация

3.1. Доступна только через `bootstrap` (§11) или `createUser` admin command (§12.1).

3.2. Политику пароля проверяет клиент при bootstrap wire exchange (§11.3.5; библиотечный API, §11.3); при прямом admin-создании (§12.1) пароль получает сервер.
- `PASSWORD_MIN_LENGTH = 12 символов` UTF-8
- `PASSWORD_MAX_LENGTH = 1024 символа`
- Запрет: empty, only whitespace, single repeated char

3.3. В bootstrap wire exchange (§11.3.5; библиотечный API, §11.3) клиент локально выводит ключи из пароля и серверных параметров KDF:
```
salt           = random(16)
salted_password = Argon2id(password, salt, server_kdf_params)
client_key     = HMAC-SHA256(salted_password, "Client Key")
stored_key     = SHA256(client_key)
server_key     = HMAC-SHA256(salted_password, "Server Key")
zeroize: password, salted_password, client_key
```
Это описание bootstrap exchange, а не self-service смены пароля: при ней ключи выводятся локально из нового пароля с параметрами, возвращёнными в change-password challenge (§13.4).

3.4. В bootstrap wire exchange (§11.3.5; библиотечный API, §11.3) на сервер передаются `{salt, stored_key, server_key, kdf_params}`; plain password и `password_length` не передаются. Этот контракт не относится к прямому admin-созданию `createUser` (§12.1), где сервер получает пароль и сам выводит ключи. Self-service смена пароля использует отдельный challenge/verify flow (§13.4).

3.5. Сервер сохраняет в `__system__/users/{user_id}`:
```
{
  name: String,                         // PRECIS UsernameCaseMapped + NFC, ≤ 255 байт
  salt: bytes(16),
  stored_key: bytes(32),
  server_key: bytes(32),
  memory_kb: u32,
  time: u32,
  parallelism: u32,
  argon2_version: u8,                   // 0x13
  roles: Vec<String>,
  tickets_invalid_before_ns: u64,       // unix nanos. INITIAL VALUE = 0 при createUser/bootstrap.
                                         // Любой новый ticket будет иметь original_auth_at_ns >> 0 → check passes.
                                         // См. SESSION_RESUMPTION.md
  created_at_ns: u64,
  updated_at_ns: u64
}
```

**Username length validation:** длина в **байтах** (после NFC + UsernameCaseMapped) ≤ 255 проверяется **до** сериализации. Отказ: прямой admin-путь `createUser` возвращает `invalid_username` (PRECIS-нормализация проверяет длину в байтах до записи), bootstrap-обмен — `bootstrap_failed`. Soft recommendation: ≤ 64 байт для UX и audit log compactness.

3.6. Сервер **никогда** не хранит: `password`, `salted_password`, `client_key`.

3.7. Argon2id default параметры:
```
memory_kb = 131072    (128 MB)
time = 4
parallelism = 1       (см. §3.7.1)
argon2_version = 0x13
```

3.7.1. **Обоснование `parallelism=1`:** OWASP 2024 рекомендует p=1 для serverside memory-hard KDF. Memory cost (`m=128 MB`) превышает OWASP minimum (19 MiB) в 6.7×. p=1 даёт predictable per-handshake CPU cost вместо параллельных lane'ов; атакующий с GPU всё равно parallelize'ит между попытками, не внутри одной.

3.7.2. **Hard floor (server config):**
- `KDF_MIN_MEMORY_KB = 19456` (19 MiB OWASP min)
- `KDF_MIN_TIME = 2`
- `KDF_MIN_PARALLELISM = 1`

Server при старте reject config ниже floor. Защита от misconfigured admin.

---

## 4. Канонический auth_message

Используется для подписей и proof. **Все** имплементации обязаны байт-в-байт идентичный результат.

### 4.1. Формат

```
auth_message =
    "SHAMIR-AUTH-v1"                        (14 bytes ASCII fixed header)
 || u16_be(byte_len(username_nfc)) || username_nfc
 || client_nonce(32)
 || server_nonce(32)
 || salt(16)
 || u32_be(memory_kb)                       // raw kdf params
 || u32_be(time)
 || u32_be(parallelism)
 || u8(argon2_version)                      // 0x13
 || u8(transport_kind)                      // см. §4.2
 || u8(binding_mode)                        // см. §4.2
 || tls_exporter_or_zeros(32)               // см. §4.2
 || u8(supported_version)                   // = 2
```

**`byte_len(username_nfc)`:** длина в **байтах** (не Unicode code points) после NFC + UsernameCaseMapped, max 255. JS reference: `new TextEncoder().encode(username.normalize('NFC').toLowerCase()).byteLength`.

KDF параметры включены **raw bytes** (не hash). Любое изменение → другой auth_message → SCRAM proof не совпадёт → защита от downgrade.

### 4.2. transport_kind, binding_mode, tls_exporter

```
transport_kind:
  0x01 = tcp
  0x02 = ws
  0x03 = unix           (локальный IPC, см. TRANSPORT_UNIX.md)
  0x04 = quic           (оба профиля, см. TRANSPORT_QUIC.md)
  0x05 — занято сервером для сессий слушателя mcp-jack; в кадрах не бывает, получатель отклоняет
  (другие — резерв для future TRANSPORT_*.md)

binding_mode:
  0x00 = none           (plain transport, нет TLS)
  0x01 = tls_exporter   (есть TLS, exporter извлечён клиентом и сервером)
  0x02 = tls_no_export  (есть TLS, но клиент не имеет API для exporter — browser path)
```

Значение `tls_exporter_or_zeros`:
```
binding_mode == 0x01 → TLS-Exporter(label="EXPORTER-ShamirDB-AUTH-v1", context="", L=32)
binding_mode == 0x00 → bytes(32) all zeros
binding_mode == 0x02 → bytes(32) all zeros (browser; ослабленный режим)
```

**Enum extension rule:** unknown enum values → fail-closed (reject auth_init / reject session / reject ticket). Adding new enum value = AUTH minor bump; downstream documents должны bump compatibility matrix entry (см. IMPLEMENTATION_GUIDE §9).

### 4.3. Server policy для `binding_mode` (NORMATIVE)

Сервер для каждого listener конфигурирует **разрешённые** `binding_mode`:
- TCP+TLS listener: `binding_mode == 0x01` (требует exporter)
- TCP plain listener: `binding_mode == 0x00`
- WSS native listener: `binding_mode == 0x01`
- WSS browser listener: `binding_mode == 0x02` (отдельный endpoint, см. TRANSPORT_WS.md)
- QUIC listener, профиль `tls_exporter`: `binding_mode == 0x01` (см. TRANSPORT_QUIC.md)

**MUST:** Server **обязан** reject `auth_init` где `binding_mode` не входит в listener policy **до challenge**. Login proof-verify не выполняет server-side Argon2id; этот порядок проверок не является запуском или защитой от server-side login KDF.

Reject = silent close без error message (анти-fingerprinting listener policy).

### 4.4. Anti-downgrade свойство

Любое расхождение между сторонами → различные `auth_message` → различные `client_proof` → SCRAM verify fail → reject.

Per-listener policy (§4.3) исключает MITM подмену `binding_mode` в `auth_init`.

---

## 5. SCRAM Verification

### 5.1. Client computes

Before Argon2id, the client validates the v2 challenge's exact layout, signature,
and KDF bounds. If a pin is configured, it verifies the signer against that pin
or an anchored, in-window rotation chain. With TOFU, it verifies signature and
layout but holds the challenge key for final verification. Any challenge identity
failure closes before Argon2id and `client_proof`, sending no password-derived
application bytes.

5.1.1. **Pre-Argon2id validation** challenge.kdf_params:
```
memory_kb >= 19456 (19 MiB) AND memory_kb <= 262144 (256 MiB)
time >= 2 iterations AND time <= 8
parallelism >= 1 lane AND parallelism <= 8
argon2_version == 0x13
```
Значение ниже минимума, выше максимума или неподдерживаемая версия → disconnect до Argon2, локально `kdf_params_rejected`. `time` — iterations, не seconds; оба конца каждого диапазона принимаются. Client MUST отклонить значения вне этих bounds или неподдерживаемую version локально до Argon2.

5.1.2. **Self-validation**: клиент использует **те же params что прислал сервер** в auth_message. SCRAM proof на mismatched params не сойдётся.

5.1.3. Derive:
```
salted_password  = Argon2id(password, salt, kdf_params)
client_key       = HMAC-SHA256(salted_password, "Client Key")
server_key       = HMAC-SHA256(salted_password, "Server Key")
zeroize: password, salted_password

stored_key       = SHA256(client_key)
client_signature = HMAC-SHA256(stored_key, auth_message)         // RFC 5802 §3
client_proof     = client_key XOR client_signature
zeroize: client_key
```

### 5.2. Server verifies

5.2.1. **Anti-enumeration через HKDF** — для несуществующего user сервер генерирует детерминистический fake блок:
```
fake_blob = HKDF-SHA256(
    ikm  = server_secret,
    salt = "SHAMIR-FAKE-SALT-v1",                // 19 bytes ASCII (domain separation)
    info = username_nfc,
    L    = 80
)
fake_salt        = fake_blob[0..16]
fake_stored_key  = fake_blob[16..48]
fake_server_key  = fake_blob[48..80]
```
`server_secret = random(32)` хранится в SystemStore (`__system__/server_meta`), **ротируется каждые 30 дней** с overlap-окном (см. IMPLEMENTATION_GUIDE.md).

**Rotation behavior для fake path** [NORMATIVE]: во время overlap window для fake_blob используется **только current** `server_secret` (не previous). Иначе атакующий, наблюдающий timing changes между sessions, мог бы detect факт ротации через subtle differences в HKDF cache patterns. `server_secret_previous` используется **только** для backward-compat decrypt существующих state (если требуется), но не для генерации новых fake values.

5.2.2. Server использует либо real (`stored_key, server_key, salt`) либо fake — **constant-time** branch. Те же библиотечные вызовы.

5.2.3. Verify:
```
client_signature     = HMAC-SHA256(stored_key, auth_message)     // или fake_stored_key
recovered_client_key = client_proof XOR client_signature
ok = ConstantTimeEq(SHA256(recovered_client_key), stored_key)
```

5.2.4. **Все три криптографические аутентификации сервера** вычисляются ВСЕГДА до accept/reject (constant-time discipline):

```
server_signature = HMAC-SHA256(server_key, auth_message)
session_id       = random(32)               // discarded if auth fails — no timing oracle
expires_at_ns    = now_ns + SESSION_MAX_AGE_NS    // 24h в nanos

identity_input = "SHAMIR-IDENTITY-v1"
              || SHA256(server_pub_key)     // включён в подпись (защита от key-substitution)
              || u8(transport_kind)
              || u8(binding_mode)
              || tls_exporter_or_zeros(32)
              || auth_message
              || session_id(32)
              || u64_be(expires_at_ns)
identity_sig = Ed25519::sign(server_ed25519_priv, identity_input)
```

The separate final `identity_sig` remains in `auth_ok`; it binds the auth
transcript, session id, and expiry and is verified after proof. The challenge
signature is an additional pre-Argon2id identity check, not a replacement.

5.2.5. На fail → `{"error": "authentication_failed"}`. Backoff per `(client_ip_subnet, username_hash)` где subnet = `/24 IPv4` или `/64 IPv6`. Backoff: `100ms × 2^N` (N = count-1, begins at count 1), cap 30s, reset 5 мин неактивности.

For the proposed shared bounded LockoutStore, retain the native pair digest exactly as `HMAC-SHA256(lockout_secret, canonical_username)[..16]` (no domain prefix), combined with normalized IPv4 /24 or IPv6 /64. The store has 8,192 charged 128-byte pair slots (1 MiB), at most 64 pairs per base prefix and 512 per parent. Pair curve is 100 ms × 2^(count-1) from count 1, capped 30 seconds; failure 50 locks one hour; idle reset after five minutes. Native active-pair pre-challenge rejection and post-proof padding remain unchanged. IPv4-mapped IPv6 is normalized to IPv4. No parent states exist.

Accounting is per pair only. On quota exhaustion, evict the lowest-count then oldest unlocked pre-threshold pair within every exhausted owner; active pair count is charged against the 64-per-base-prefix and 512-per-parent quotas. At globally full table without exhausted source quota, evict globally lowest-count then oldest unlocked pre-threshold pair. Active locks never evicted. If none eligible, drop new-pair accounting. `unlockUser` clears the user's pair failures and locks across all subnets. Untracked-pair brute force is limited by admission rate limits.

**Reset on success** [NORMATIVE]: при **успешной** аутентификации server **немедленно удаляет** запись `FailureState` для `(subnet, username_hash)`. Иначе legitimate user после нескольких typo получит persistent backoff даже после успешного login. Aналогично `lockout_state` для пары (если pre-threshold) — clear at success.

`username_hash = HMAC-SHA256(lockout_secret, username_nfc)[..16]`. См. IMPLEMENTATION_GUIDE §1.3 — `lockout_secret` отдельный от `server_secret`, **не ротируется** (защита lockout state от orphan на ротации anti-enumeration secret).

5.3. **Client verifies final `auth_ok`**

After the client verifies the challenge, it runs Argon2id and sends
`client_proof`. It then verifies `server_signature`, requires
`auth_ok.server_pub_key` to equal the already-verified challenge key, and
strictly verifies the final Ed25519 `identity_sig`. A TOFU pin is published
only after all final checks pass. Rotation recovery, if needed, follows §6.5;
a mismatch or incomplete handshake never accepts or saves a replacement pin.

```
// 1. SCRAM mutual auth
expected = HMAC-SHA256(server_key, auth_message)
ConstantTimeEq(expected, server_signature)
zeroize: server_key

// 2. Key continuity + pin check (TOFU или out-of-band)
require auth_ok.server_pub_key == the challenge key already verified in §5.1
pinned_hash = load_pin_or_known_hosts(host)
received_hash = SHA256(server_pub_key)
if pinned_hash is None:
    require explicit user consent OR --accept-new-host flag
    save_known_hosts(host, received_hash)
elif !ConstantTimeEq(pinned_hash, received_hash):
    disconnect("server_identity_changed")

// 3. Ed25519 signature (RFC 8032 strict — small-subgroup rejection)
Ed25519::verify_strict(server_pub_key, identity_input, identity_sig)
```

Любой fail → disconnect.

---

## 6. Server Identity (Ed25519)

The server accepts only SCRAM handshake version 2. An unsupported version,
including v1, is rejected before user lookup or Argon2id work and closed after
`auth_init`; no challenge or other application bytes are sent, and there is no
typed server error.

6.1. Генерируется при первом запуске. `ed25519-dalek::SigningKey::generate()`.

6.2. **Хранение priv:** `server_meta` внутри `data_dir`; новый каталог данных создаётся с правами `0700`. Сервер не вызывает `mlock` и сам не отключает дампы памяти: в `deploy/shamir-db.service` это делает `LimitCORE=0`, файл подкачки шифрует или отключает оператор. Backup — encrypted-at-rest **отдельно** от users data.

6.3. **Pinning model.** Pin = `SHA256(server_pub_key)` 32 байта, где `server_pub_key` — **raw 32-byte Ed25519 public key encoding** (RFC 8032 §5.1.5 compressed Y coordinate). НЕ SPKI/DER wrapping. Эта же raw form используется во всех `SHA256(server_pub_key)` operations (§5.2.4 identity_sig, §11.3.3 bootstrap, §12.2 rotation).

Источник:
- (a) URI param: `shamir+tcp://alice@host?pin=base64url(SHA256(pub))` (recommended for prod, native клиенты)
- (b) pin, сохранённый приложением после предыдущего подключения (TOFU, native клиенты; файла `known_hosts` клиенты не ведут)
- (c) **Embedded constant в JS bundle** (только browser-клиент — см. CLIENT_BROWSER §4.2; известные limitations browser path docs там же + SECURITY_MODEL §4.9)

Для (a) и (b): если ни тот, ни другой not set И `--accept-new-host` не задан → клиент refuses подключение. Отказ происходит после проверки подписи challenge и до отправки чего-либо, производного от пароля, и называет предъявленный `SHA256(server_pub_key)` (`ClientError::UnknownServer`, `UnknownServerError`; административная оболочка печатает его в stderr), чтобы его можно было сверить и указать как pin.

Файла `known_hosts` с integrity tag у клиентов нет: см. IMPLEMENTATION_GUIDE §7.

6.4. **Server identity rotation.** Плановая смена (admin command `rotateServerIdentity`, §12.2, overlap-окно 7 дней с подписью старым ключом) **не реализована**. Для украденного ключа есть офлайн-команда `shamir-server replace-server-key` (сервер остановлен): новый ключ без прежнего, без окна и без `rotation_proof`, версия ключа на единицу больше. Клиенты получают новый pin по отдельному каналу (IMPLEMENTATION_GUIDE §5.3).

### 6.5. Challenge rotation chain

`challenge_rotation` carries `previous_pub`, `transition_until_ns`, and
`rotation_proof` in the v2 challenge. The previous key signs
`"SHAMIR-ROTATE-PROOF-v1" || SHA256(previous_pub) || current_pub ||
u64_be(transition_until_ns)`.

**Client rule.** After verifying the challenge signature, the client accepts
either a direct pin match or a chain whose previous key hashes to the configured
pin, whose proof is valid, and whose deadline is within the existing transition
window. Otherwise it returns `ServerIdentityChanged` before Argon2id and proof.
The chain authenticates the challenge signer but does not update the pin or
complete rotation recovery. After proof, the existing
`auth_ok.rotation_in_progress` handling remains; clients do not silently update
the pin. A compromised previous private key can forge an otherwise valid chain,
so suspected compromise requires emergency rotation and out-of-band re-pinning.

**Security caveat.** `rotation_proof` proves only possession of `previous_priv`,
not server legitimacy if that key was compromised. Suspected compromise
requires emergency rotation and out-of-band re-pinning; operators must verify a
planned key change through an independent trusted channel.

---

## 7. Session

7.1. `session_id = random(32)` выдаётся при `auth_ok` и действует только для
обязательной активации (SESSION_RESUMPTION.md §2). Рабочая сессия открывается
кадром activation grant; ключ строки сессии — её `internal_identity`.

7.1.1. Каждый кадр grant (вход по паролю, вход по ключу, activation,
reconnect) и REST-открытие сессии несут объявленный сервером диапазон
поддерживаемых мажорных версий языка запросов: слот grant — массив MessagePack
из двух элементов `u8` `[min, max]` (SESSION_RESUMPTION.md §1.1). Скаляр в
слоте — прежнее, до-диапазонное чтение: сервер диапазон не объявил, это старый
узел. `nil` — слота нет, читается так же. Клиент выбирает наибольший общий
мажор из диапазона и шлёт его в `query_version` каждого запроса; пересекающихся
мажоров нет или диапазон не объявлен — соединение не открывается: клиент даёт
одну типизированную ошибку, называющую оба диапазона, до первого запроса
(Rust `ClientError::QueryVersionIncompatible`, Node и TypeScript — код
`query_version_incompatible`).

7.2. Server in-memory state:
```
struct Session {
    user_id: bytes(16),
    username: String,
    permissions: SessionPermissions,        // см. §7.3 — snapshot at auth
    created_at_ns: u64,                     // unix nanos — для validity check (§7.5)
    last_activity: AtomicU64,
    transport_kind: u8,                     // tcp=0x01, ws=0x02, unix=0x03, quic=0x04
    binding_mode: u8,                       // см. §4.2
    channel_binding_at_auth: bytes(32),     // снят с auth
}
```

(Nonces `client_nonce`/`server_nonce` НЕ хранятся в Session после handshake.)

7.3. **SessionPermissions** — snapshot ролей в момент auth:
```
struct SessionPermissions {
    is_superuser: bool,
    roles: Vec<String>,
    // имплементация может добавлять precomputed bitmasks
}
```
Изменение ролей админом (`updateUser`, §12.5) автоматически invalidates все existing sessions затронутого юзера.

7.4. Лимиты:
| Параметр | Значение |
|---|---|
| Абсолютный срок сессии | 8 часов |
| Простой | 15 минут |
| `MAX_SESSIONS_PER_USER` | 16 |
| `PER_SESSION_MEM` | 64 MB |

**Overflow behavior** для `MAX_SESSIONS_PER_USER`:
- При попытке 17-й сессии: oldest idle session evicted (LRU по `last_activity`).
- Если **все 16 active** (last_activity < 1 минуты назад) → reject: соединение закрывается без activation grant, сессия не открывается. Проверка идёт после подтверждённого пароля и активации.
- Сессия с закрытым соединением — обычная сессия: клиент вправе вернуться к ней (§7.8), поэтому её место освобождается по тем же правилам, через минуту без запросов. `Logout` освобождает место сразу. Настройки для этого правила нет.
- Audit event `session_evicted{reason="max_sessions_lru"}` или `auth_failed{reason="max_sessions"}` (только во внутренний log, наружу generic).

**Вытесненная и истёкшая сессия** завершается сразу: сервер закрывает её соединение, не дожидаясь следующего запроса, подписки, курсоры и интерактивная транзакция пропадают. Простой считается от последнего принятого запроса; `Ping` — тоже запрос.

7.5. **Per-request session validity check** [NORMATIVE]:

**На каждом** request в активной сессии (после auth_ok) сервер проверяет **до** обработки запроса:

```
if session.created_at_ns <= user.tickets_invalid_before_ns:
    close session with error "session_invalidated"
    audit event session_evicted{reason="invalidated"}
    return
```

Если отзыв уже успел удалить сессию, опоздавший запрос получает `session_expired`; для клиента оба кода значат одно: войти заново.

Это закрывает race между `updateUser` и in-flight requests. Переподключение сохраняет `created_at_ns` первичного входа, поэтому отозванную сессию оно не оживляет:
- Если updateUser обновил `tickets_invalid_before_ns = now_ns_later` после создания этой сессии — следующий request от неё detected как invalid → kicked
- Без этой проверки сессия escape'нула updateUser snapshot и жила до idle TTL

Cost: один `u64 <=` compare per request — тривиально.

7.6. После активации каждый запрос подписан держательским ключом сессии и несёт порядковый номер (SESSION_RESUMPTION.md §4).

7.7. Session не персистентна. Restart сервера → re-auth.

7.8. После disconnect сессию можно продолжить переподключением, пока не истёк простой или абсолютный срок (SESSION_RESUMPTION.md §5).

---

## 8. Лимиты и DoS защита

| Параметр | Значение | Назначение |
|---|---|---|
| `MAX_PRE_AUTH_FRAME` | 4 KB | До auth_ok (включая admin commands ~4KB) |
| `MAX_FRAME_SIZE_DATA` | 16 MB | Query/response, server tunable |
| `USERNAME_MAX_BYTES` | 255 (после NFC + UsernameCaseMapped) |
| `RATE_LIMIT_AUTH_INIT_PER_SUBNET` | 10/sec по умолчанию, token bucket | `/24 IPv4` или `/64 IPv6` (унифицировано с backoff) |
| `BACKOFF_BASE` | `100 ms × 2^(count-1)`, beginning at failure count 1 | per (subnet, username_hash), cap 30s |
| `BACKOFF_RESET` | 5 минут неактивности |
| `LOCKOUT_THRESHOLD` | 50 failures before one-hour active lock per retained (subnet, username_hash) pair; not a rolling hourly window |
| `LOCKOUT_AUTO_RESET` | One-hour active pair lock; pair failure count resets after five minutes idle |
| `KDF_MAX_MEMORY` | 256 MB |
| `KDF_MAX_TIME` | 8 |
| `KDF_MAX_PARALLEL` | 8 |
| `HANDSHAKE_TIMEOUT` | max(15s, kdf_time × 5) |
| `ARGON2_CONCURRENT_MAX` | configured `argon2_concurrent_max` (default 6, valid 1..=1024) — caps **server-side user-creation KDF** only; login handshakes take no permit |
| `MAX_CONNECTIONS_PER_IP` | 100 |

8.1. **Argon2id semaphore** (`argon2_concurrent_max`) не применяется к login handshakes: proof-verify не выполняет server-side Argon2id и не берёт permit (burst ограничен connection cap + per-subnet `auth_init` rate limit). Permit берут только privileged server-side derivations — SCRAM-запись при user creation (admin `createUser`/`CreateScramUser`). Gate admission происходит до blocking pool: допускается не более `2 × capacity` derivations одновременно (работающие или ожидающие permit); сверх этого запрос немедленно получает `server_busy`, и работа в blocking pool не отправляется. Допущенный запрос ждёт permit до 3 секунд с момента admission, включая время в очереди blocking pool; это deadline ожидания permit, не жёсткий срок ответа или запроса. Бюджет фиксируется один раз при admission, но двумя отдельными пробами часов: одно чтение wall-clock даёт `admitted` и сам deadline (`admitted + 3 с`), и на этом же шаге проверяются переполнение и коллизия с сентинелом `u64::MAX` (`crates/server/shamir-server-security/src/security/user_directory/scram_gate.rs`), а монотонный якорь — это отдельный `Instant::now()` внутри `Argon2PermitBudget::at_admission`, снятый сразу после этого расчёта и перед CAS-резервированием слота (`scram_gate.rs:132,141-156`; `crates/net/shamir-connect/src/server/limits/argon2_semaphore.rs`). Эти два отсчёта — два соседних, а не один и тот же момент; сбой чтения часов или расчёта deadline на первом шаге отклоняет запрос до резервирования слота. При получении permit картина другая: часы читаются заново перед каждой попыткой (включая первую) и после успешной попытки, и по обоим остаткам от момента admission проверяется, не истёк ли бюджет — сбой чтения часов или истечение бюджета на этом шаге тоже даёт отказ (`argon2_semaphore.rs:220-297,336-354`). Каждый отказ увеличивает `shamir_argon2_busy_refusals_total` ровно один раз. Бюджет привязан к admission на обоих часах: вместе с wall-clock deadline при admission фиксируется монотонный `Instant`, и остаток ожидания равен меньшему из wall-clock остатка и монотонного остатка от момента admission, поэтому шаг wall-clock назад, пока задача стоит в очереди blocking pool, не восстанавливает истёкший бюджет, а шаг вперёд может только сократить ожидание. Bootstrap-создание superuser (explicit-password или random-token режим) и ротация bootstrap-token при первом token login — exceptional ungated derivations. Pre-state до proof занимает 1KB слот, не permit. Post-auth DB-отказ `server_busy` из-за занятого per-session in-flight slot — отдельный путь и Argon2 counter не трогает.

8.2. **Pre-handshake state GC** каждые 5 секунд: state без proof в течение `HANDSHAKE_TIMEOUT` (= `max(15s, kdf_time × 5)`) → drop.

**Важно**: GC timeout **MUST** быть ≥ `HANDSHAKE_TIMEOUT`. Иначе legitimate mobile/slow-network клиенты с медленным Argon2id (~3-5s) + network latency теряют state до прихода `client_proof` → cryptic auth_failed без real cause. Раньше spec указывал hardcoded 10s — fixed на ≥ HANDSHAKE_TIMEOUT (выровнено с §8 table).

8.3. **Один TCP/WS connection** = один активный handshake state. Повторный `auth_init` в том же connection → close.

8.4. **Lockout silent**: response identical с `authentication_failed`. Внутреннее состояние не раскрывается. Lockout remains silent for every transport; HTTP login and token gates are removed.

8.5. **Latency padding** применяется к **всем** ответам сервера в auth flow (challenge response И negative-path responses). Цель — устранить timing oracle между real-vs-fake user paths (fake уходит в HKDF, real — в DashMap lookup; на microsecond уровне это различимо). Реализация: задержка до `target_constant_time_ms = fixed_floor_ms + uniform[0, jitter_max_ms]` где `fixed_floor_ms = 50` (защищает от LAN/loopback нанo-timing) и `jitter_max_ms = 25` (статистический шум). Эффективный диапазон: `[50, 75]` ms — соответствует диаграмме 01 шаг 14 ("50ms floor + uniform[0,25] jitter").

Trade-off: добавляет ~50ms latency per handshake. Acceptable — Argon2id уже занимает ~2с.

8.6. **Restart warmup window**: первые 60 секунд после старта скорость для каждой подсети равна `max(1, floor(auth_init_rate_per_second / 4))`, по умолчанию 2/с. При работе и восстановлении из снимка лимитер хранит до 8 192 подсетей суммарно и до 512 IPv6 `/64` на один `/48`. В IPv4 `/16` всего 256 разных `/24`. При превышении любого из лимитов новая подсеть получает обычный отказ `rate_limited` (native: закрытие до первого кадра без ответа); известные подсети сохраняют свои счётчики.

8.7. **Server clock requirements**: server MUST использовать synchronized clock (NTP с smoothed time источниками или PTP). Большие clock jumps (>5 секунд назад) могут invalidate live tickets; jumps вперёд могут expire active sessions. При detection clock anomaly (`abs(now - last_observed) > 5s`) — log warning event + рекомендуется manual `revokeAllTickets`.

---

## 9. Constant-time Discipline

Защита состоит из **двух независимых слоёв**:

### 9.1. Branch-equivalent code paths

Одинаковые библиотечные вызовы на real-vs-fake путях. Применяется к:
- §5.2.1—5.2.4 SCRAM verify (real / fake path)
- §11 Bootstrap token check — `ConstantTimeEq(SHA256(token), stored_hash)`
- §5.3 Client mutual auth — все compare через `subtle::ConstantTimeEq` / `@noble/equalBytes`

**Ed25519 verify** — variable-time на public inputs (RFC 8032 §6). OK криптографически — нет remote oracle.

### 9.2. Wall-clock padding (см. §8.5)

Branch-equivalent **недостаточно** для anti-enumeration на microsecond уровне. Конкретно: real path делает DashMap lookup, fake path — HKDF derivation. Эти операции занимают разное время даже при идентичной структуре кода.

Защита: **latency padding** перед отправкой challenge response и negative-path responses (§8.5). Это устраняет timing oracle на сетевом уровне.

### 9.3. Что НЕ покрывается

- **Cache side-channels** (Argon2id internals, HMAC implementations vary by CPU)
- **Cross-VM timing** на shared host
- **Spectre/Meltdown classes** — out of scope (A8 в SECURITY_MODEL §1)

Mitigation для этих случаев = generic errors + generic latency + не запускать на shared host без isolation.

---

## 10. Хранение

См. IMPLEMENTATION_GUIDE.md §1 (нормативные SystemStore схемы, file locations, file permissions).

Краткая структура:
- `__system__/users/{user_id}` — см. §3.5
- `__system__/server_meta` — server_secret + lockout_secret + ed25519 keypair + ticket_key + audit_chain_key + bootstrap state
- In-memory: handshake states, auth_failures, lockout state, consumed_counters
- **Lockout state и consumed_counters** persisted in SystemStore с **батчингом** (NORMATIVE: flush ≤ 5 секунд OR при достижении threshold, синхронный flush на graceful shutdown)

---

## 11. Bootstrap

### 11.1. Trigger

При первом запуске сервера если выполнено **всё**:
- `__system__/users` пуст
- `__system__/server_meta.bootstrap_token_hash IS NULL`
- `__system__/server_meta.superuser_ever_existed == false`

Защита от silent re-bootstrap при corrupted backup: после первого успешного bootstrap флаг `superuser_ever_existed = true` навсегда (даже после deletion всех юзеров).

### 11.2. Token issuance

11.2.0. Режимы первого администратора: кроме random-token режима ниже существует **explicit-password boot** — оператор передаёт пароль при первом запуске (`ensure_superuser`, server-side ungated derivation, §8.1). Повторный boot с тем же паролем — no-op; с другим — существующую запись **не** ротирует (ротация пароля — отдельный flow). В обоих режимах имя хранится в форме входа (NFC + UsernameCaseMapped), а учётная запись и её флаг суперпользователя — одна запись на диск. Если учётная запись с этим именем есть, а суперпользователя нет ни одного, сервер ничего не меняет и пишет WARN: выход — один запуск с другим `--bootstrap-user`.

11.2.1. `bootstrap_token = random(32)`, prefix `shbst1_` для git-secret-scanners — это заголовочная форма спецификации; запущенный сервер пишет и использует токен **без префикса**, только base64url (§11.2.3).
11.2.2. The running server records in `server_meta` (`set_bootstrap_token`, `crates/server/shamir-server/src/engine/server_meta.rs`) the SHA-256 of the base64url text in the token file, its expiry, username and tracked file path. In random-token mode it writes the file first, then commits this lifecycle record, and only then inserts the account; a failed record write removes only the matching token file. If the account write reports a durability failure, the file and record are retained when the token may already be the account's usable password. On a later boot an active record whose account is absent is an orphan: bootstrap may retire it only if the tracked path is the default token path and the file still matches the recorded digest. An unrelated or changed file is left untouched and bootstrap refuses instead of overwriting it.

TTL фиксирован. Поля `bootstrap_token_ttl` в конфигурации сервера нет (grep по `crates/server/` находит только константу): random-token boot прибавляет к `now_ns` константу `BOOTSTRAP_TOKEN_TTL_NS = 24 часа` в наносекундах (`crates/server/shamir-server/src/boot/bootstrap.rs`; `durable_stores.rs:287`). Библиотечный API принимает TTL параметром в наносекундах — `issue_token(ttl_ns, now_ns)` (`crates/net/shamir-connect/src/server/auth/bootstrap.rs`). Диапазона «5 минут … 24 часа» с проверкой в коде нет; 24 часа — значение единственной используемой константы.

Air-gapped deployments форму max задают только значением константы при сборке. По записи `server_meta` login отклоняет просроченный токен (§11.2.3), а следующий boot подметает файл (best-effort, §11.2.3).

11.2.3. **Token output**. Запущенный сервер (`shamir-server`): если не задан `--skip-bootstrap`, нет ни `--bootstrap-password`, ни `--bootstrap-password-stdin`, а пользователя с настроенным именем (`--bootstrap-user`, по умолчанию `admin`) ещё нет и в каталоге нет ни одного суперпользователя, сервер генерирует 32 случайных байта и пишет в файл их base64url **без padding и без префикса** (`crates/server/shamir-server/src/boot/bootstrap.rs`) — по умолчанию `data_dir/bootstrap_token.txt`, путь меняет `--bootstrap-token-path <path>` (`main.rs:72-77`); на Unix права 0o600 выставляются best-effort (`bootstrap.rs:166-172`). Один раз на уровне WARN печатаются **username** (`user`) и **путь** к файлу (`token_path`), но не токен и не fingerprint (`crates/server/shamir-server/src/engine/server/server_launcher/support/helpers.rs`). Файл удаляется best-effort после успешного входа под bootstrap-пользователем, пока строка токена активна (`shamir-sync/src/sync/connection/handshake.rs:580-617`); предикат здесь — незакрытая запись метаданных плюс совпадение username, отдельного wire-режима «token login» нет (`handshake.rs:580-581`). Ротация меняет только verifier: ни credential epoch, ни граница недействительности сессий не двигаются, поэтому сессия, открытая токеном, продолжает работать: через неё заводят постоянного администратора или регистрируют ключ. Эта сессия может один раз задать пароль самой bootstrap-записи (§11.2.5). «Ротирует только первый вход» не гарантируется: два одновременных успешных входа могут оба войти в ротацию, гарантия — токен перестаёт работать после завершения ротации (`crates/server/shamir-server/src/boot/bootstrap.rs`). Неиспользованный файл подметает **следующий boot** после истечения срока: подметание выполняется при любом режиме bootstrap, включая `--skip-bootstrap`, но удаляет файл только после успешной ротации credential и само best-effort (`durable_stores.rs:188-250`); фонового GC по таймеру нет. Просроченный токен login отклоняет сам, до засчитывания успеха, с аудит-причиной `bootstrap_token_expired` (`handshake.rs:446-465`). Токен не генерируется и файл не пишется, если существует пользователь с настроенным именем или любой суперпользователь (тогда сервер пишет в WARN их имена и ничего не создаёт — это относится и к explicit-password boot), или задан `--skip-bootstrap`. `--bootstrap-password-stdin` разбирает foreground CLI (`main.rs:568-576`), а не парсер Windows-службы: тот понимает только `--skip-bootstrap`, `--bootstrap-user` и `--bootstrap-token-path`, а с `--bootstrap-password` служба не запускается (`boot/policy/windows_service.rs`). Флагов `--bootstrap-token-tty` и `--bootstrap-token-file` нет ни у запущенного сервера, ни у библиотеки: библиотека (§11.3) возвращает байты токена и оставляет вывод вызывающему коду (`shamir-connect/src/server/auth/bootstrap.rs:115-131`). Описание ниже — спецификационный контракт вывода, в коде не реализованный ни в одном из двух режимов:
- `--bootstrap-token-tty` (default): печать в stdout **только** если `isatty(stdout)`. Иначе server fails с инструкцией.
- `--bootstrap-token-file <path>`: атомарно создать `chmod 600` файл, записать токен. Server **MUST** удалять файл (a) при `bootstrap_used` event AND (b) фоновым GC при `now_ns > bootstrap_token_expires_at_ns`. На startup server проверяет file existence vs `bootstrap_token_hash IS NULL` и удаляет orphan файл (audit event `bootstrap_token_file_orphan_cleaned`).
- **Запрещено** логирование через `tracing!` / `log!` (требование spec-режима; запущенный сервер печатает на уровне WARN username и путь к файлу токена, но не токен и не fingerprint, см. выше).

11.2.4. Fingerprint рядом с bootstrap token не печатается. Для обычного full SCRAM клиент вычисляет `base64url(SHA256(server_pub_key))` из подписанного server key в v2 challenge, сверяет configured pin (или проверяет допустимую цепочку от него) ДО Argon2id и proof; затем проверяет непрерывность ключа и финальную подпись в `auth_ok`. На mismatch клиент закрывает handshake без `client_proof`; pin не меняется автоматически. TOFU pin, если используется, публикуется только после успешной финальной проверки идентичности. См. §5.1, §5.3 и §6.5.

11.2.5. **Первый пароль администратора.** Отдельной wire-операции нет: в сессии, открытой bootstrap-токеном, `ChangePasswordChallenge` возвращает salt и KDF-параметры verifier-а, против которого прошёл этот вход, а `ChangePasswordVerify` проверяет `client_proof_old` по нему, то есть «старый пароль» — сам токен (сервер держит этот verifier только в памяти сессии; в каталоге он уже заменён случайным). Условия:

- только сессия, созданная входом по токену: reconnect по family, key login и любая другая сессия проверяют действующий пароль;
- только пока учётной записи не задавали пароль (ни разу или после `recover-superuser`, §11.4): признак `password_chosen` в записи пользователя проверяется и ставится под write lock в одной атомарной записи с новым verifier-ом, поэтому из конкурентных попыток проходит одна, в том числе после перезапуска; отказ — `auth_failed`;
- `active_keys` обязателен, все сессии учётной записи завершаются (как §12.5);
- аудит ключей: `set_initial_password_kept_keys` / `set_initial_password_revoked_keys`; аудит сервера: событие `bootstrap_password_set`.

Заданный пароль ротация токена (на login и на boot) не заменяет, а оставшаяся после неудачной ротации строка токена не блокирует вход по этому паролю.

### 11.3. Bootstrap connection

**LIBRARY-ONLY.** Обмен `bootstrap_hello` → `bootstrap_challenge` → `bootstrap`, описанный ниже, не обслуживается запущенным сервером: native dispatch выбирает resume или SCRAM, bootstrap-кадров в живом listener нет. Живые режимы первого администратора перечислены в §11.2.0 — explicit-password boot и random-token boot; в random-token режиме сервер сам выводит verifier (`ensure_superuser` → `DerivedKeys::derive`), пишет token-файл и применяет фиксированный TTL 24 часа, а первый вход выполняется обычным SCRAM с токеном в роли пароля. Клиент, реализующий §11.3 против запущенного сервера, не получит `bootstrap_challenge`.

Bootstrap **обязан** работать только на **native client** с TLS exporter (`binding_mode == 0x01`). Browser bootstrap is not supported by this bootstrap flow.

11.3.1. URI: `shamir+tcp://host:port?bootstrap=1&pin=base64url(...)`. Без `pin` — refuse слать token.

11.3.2. Клиент → server: `{ "bootstrap_hello": { "client_nonce": bytes(32) } }` (≤ 256 байт). Client_nonce включается в подписываемый payload — защита от replay challenge другому клиенту.

11.3.3. Server → client:
```
{ "bootstrap_challenge": {
    "server_pub_key": bytes(32),
    "server_time": u64,                    // unix nanos, передаётся на проводе для verify
    "identity_sig_bootstrap": bytes(64)
}}
```
где
```
identity_sig_bootstrap = Ed25519::sign(priv,
    "SHAMIR-BOOTSTRAP-v1"
    || SHA256(server_pub_key)              // защита от key-substitution; SHA-256 от raw 32-byte Ed25519 encoding (RFC 8032 §5.1.5)
    || u8(transport_kind)
    || tls_exporter(32)
    || client_nonce(32)                    // anti-replay binding к этому клиенту
    || u64_be(server_time)
)
```

**Все** поля подписываемого payload передаются клиенту явно (`server_pub_key`, `server_time` на wire; `transport_kind`, `tls_exporter`, `client_nonce` известны клиенту локально). Без этого клиент не может воссоздать payload для verify.

11.3.4. Клиент **MUST** валидировать **в указанном порядке** (любой fail → disconnect, plain password не уходит):
- (a) `ConstantTimeEq(SHA256(server_pub_key), pinned_hash)` — pin check
- (b) Ed25519 verify_strict(server_pub_key, identity_input, identity_sig_bootstrap) — подпись valid
- (c) **`ConstantTimeEq(client_nonce_in_signed_payload, client_nonce_отправленный_в_bootstrap_hello)`** — anti-replay challenge другому клиенту
- (d) `abs(now - server_time) ≤ 60 секунд` — clock anomaly detection

11.3.5. Клиент локально вычисляет derived материал (как §3.3) с **серверными default params**, шлёт:
```
{
  "bootstrap": {
    "token": bytes(32),
    "user": String,
    "salt": bytes(16),
    "stored_key": bytes(32),
    "server_key": bytes(32),
    "memory_kb": u32,
    "time": u32,
    "parallelism": u32,
    "argon2_version": u8
  }
}
```

11.3.6. Server атомарно (mutex + CAS):
- Validate `bootstrap_token_expires_at_ns > now_ns` AND `ConstantTimeEq(SHA256(token), bootstrap_token_hash)`
- Validate `kdf_params == server_defaults` (защита от malicious client'а)
- Validate username:
  - PRECIS UsernameCaseMapped + NFC
  - **Если username уже существует** → `bootstrap_failed` (no overwrite). Operator должен сначала удалить collision через `--list-users` / `--delete-user` CLI.
- Создаёт user с ролью `superuser`
- Set `bootstrap_token_hash = NULL`, `bootstrap_token_expires_at_ns = NULL`, `superuser_ever_existed = true`
- Invariant: после успеха `bootstrap_token_hash IS NULL AND superuser EXISTS`

11.3.7. На fail → `{"error": "bootstrap_failed"}` (generic).

### 11.4. Recovery

Lost admin password: пока есть хоть один superuser, перезапуск не создаёт новых
учётных записей, и запущенный сервер нового bootstrap-токена не выпускает. Офлайн
это делает `recover-superuser`: только root / повышенный Administrator и только
при остановленном сервере. Названный superuser получает новый одноразовый токен
(24 часа, печатается один раз), его ключи входа и сессии отзываются, признак
`password_chosen` сбрасывается (§11.2.5 снова действует), остальные учётные
записи не меняются. Действие пишется в аудит ключей и в аудит сервера
(`recover_superuser`). Условия и ограничения — IMPLEMENTATION_GUIDE.md §5.6.

---

## 12. Admin Commands

Все выполняются внутри активной auth-сессии. Authorization — `is_superuser` в `SessionPermissions`. Audit event на каждое выполнение.

### 12.1. `createUser` (`create_scram_user`)

A `createUser` request is sent by a superuser in an active authentication session. The client sends the password string; the server runs Argon2id and writes the account and roles together. It normalizes the account name to the lower-case common Unicode form used by login, and the reply contains the stored name. The request HMAC confirms the signed session request but does not encrypt it; use TLS. `server_busy` is refused before writing. If storage returns `internal`, check the account list before retrying because the account may already have been stored. Batch `create_user` uses the same name normalization.

For account requests, the server checks exact stored spelling first, then the normalized login form; replies use the stored spelling. This applies to role grants/revokes, account flags, key administration and session kicking. `drop_user` is the exception: it requires exact stored spelling. Another spelling returns `not_found`, or `existed: false` with `if_exists: true`. In the interactive shell, `user drop` resolves the account and asks for its actual stored name; scripted `user drop NAME --yes` sends only `NAME` and does not resolve aliases locally. Use the spelling shown by `user list` or a startup warning to drop a legacy account.

An account created with a one-time bootstrap token may still use that token as its password. Before promoting it, log in with the token and set a known password, or drop it by its exact stored name and create it again. `recover-superuser` only resets access for an existing, enabled superuser whose stored name is in login form; it does not promote an ordinary account or rename a legacy `Admin`. If an active token record points to a changed or mismatching file, recovery refuses and leaves it and the account untouched. A missing tracked file is not deleted. Recovery may retire an orphan token record whose account no longer exists, and removes an existing file only when it matches the recorded digest. Bootstrap can create a separate account only when no superuser exists and the bootstrap name is free; it does not repair an existing account. If no usable superuser remains, keep a verified offline backup and do not reinitialize the existing data.

Для запросов об учётной записи сервер сначала проверяет точное сохранённое имя, затем нормализованную форму входа; ответы используют сохранённое написание. Это также относится к выдаче/отзыву ролей, флагам учётной записи, управлению ключами и завершению сессий. Исключение — `drop_user`: требуется точное сохранённое имя. Другое написание даёт `not_found`, либо `existed: false` с `if_exists: true`. В интерактивной оболочке `user drop` сначала находит учётную запись и просит ввести её фактическое сохранённое имя; пакетная команда `user drop NAME --yes` передаёт только `NAME` и не разрешает псевдонимы локально. Для удаления legacy-учётной записи используйте имя из `user list` или предупреждения при запуске.

Учётная запись, созданная с одноразовым bootstrap-токеном, может всё ещё использовать его как пароль. Перед повышением войдите по токену и задайте известный пароль либо удалите учётную запись по точному сохранённому имени и создайте заново. `recover-superuser` сбрасывает доступ только существующему включённому суперпользователю с именем в форме входа; оно не повышает обычную учётную запись и не переименовывает legacy-`Admin`. При изменённом или несовпадающем tracked-файле активного токена восстановление отказывает и не трогает файл и аккаунт; отсутствующий файл оно не удаляет. Осиротевшую запись токена можно убрать, если её владелец удалён; существующий файл удаляется только при совпадении с digest. Bootstrap создаёт отдельную учётную запись лишь если суперпользователя нет и имя свободно; старую запись он не чинит. Если доступного суперпользователя больше нет, сохраните проверенную офлайн-копию и не переинициализируйте данные.

### 12.2. `rotateServerIdentity`

> **Не реализовано.** Этой операции и флага `--identity-revoked` в сервере нет;
> раздел описывает задуманный протокол. При утечке ключа есть другая, офлайн-
> команда `replace-server-key` без окна перекрытия — IMPLEMENTATION_GUIDE §5.3.

```
Request:  { "rotateServerIdentity": {} }                  // нет параметров; window фиксировано 7 дней
Response: { "ok": { "new_pub": bytes(32), "transition_until_ns": u64 } }
```

Процедура:
1. **Pre-condition check** (NORMATIVE — HIGH-5 fix): server **отклоняет** rotateServerIdentity если `now_ns < server_ed25519_rotation_until_ns` (т.е. previous rotation overlap window ещё не закончился). Error: `rotation_in_progress_already`.
   - The server refuses a second planned rotation during the overlap window: overwriting `previous_pub` would leave clients pinned to the original key without a supported chain longer than one transition.
   - Operator workflow: ждать 7 дней между rotations OR использовать emergency rotation (`--identity-revoked`) для immediate revoke.
2. Server генерит новый keypair, atomic store: `previous_pub = current_pub; previous_priv = current_priv; current_pub = new_pub; current_priv = new_priv; rotation_until_ns = now_ns + 7 days`.
3. **Per-recipient signing:** для каждой активной сессии server вычисляет **отдельную** `Ed25519::sign(...)`. Кэширование подписей запрещено — payload уникален per-recipient.
4. Broadcast event:
```
{ "identity_rotation": {
    "old_pub": bytes(32),
    "new_pub": bytes(32),
    "transition_until_ns": u64,
    "recipient_session_id": bytes(32),         // полный sid (не prefix), уникален per recipient
    "signed_by_old": bytes(64)
}}
where signed_by_old = Ed25519::sign(old_priv,
    "SHAMIR-ROTATE-v1"
    || SHA256(old_pub)                         // domain binding to current key (anti-stale-pin attack)
    || new_pub
    || u64_be(transition_until_ns)
    || recipient_session_id(32)                // anti-replay between recipients
)
```
5. Клиент: проверяет **в указанном порядке** (любой fail → close connection без обновления pin, audit event `identity_rotation_invalid`):
   - (a) `ConstantTimeEq(SHA256(old_pub), pinned_hash)` — old_pub matches currently pinned
   - (b) `ConstantTimeEq(recipient_session_id, my_session_id)` — message не для другого recipient
   - (c) Ed25519 verify_strict(old_pub, signed_by_old payload, signed_by_old signature) — подпись valid
   - (d) `transition_until_ns > now_ns + 60_000_000_000` (60s в nanos) — overlap window реалистичен
   - (e) **`transition_until_ns ≤ now_ns + 7 days + 1 hour clock_skew`** — upper bound (HIGH-2 fix)
   
   На success: обновляет pin (interactive prompt mandatory для interactive clients, или explicit `--accept-rotation` flag для non-interactive). См. §6.5 client handling — те же правила.
6. Через `transition_until_ns` server zeroize old priv. После этой точки `rotateServerIdentity` снова доступен.

**Двойная rotation:** запрещена в течение overlap window (см. step 1 pre-condition). Operator должен:
- Ждать `transition_until_ns` истечения, затем повторно вызвать `rotateServerIdentity` (если нужно ещё раз ротировать)
- ИЛИ использовать emergency rotation (`--identity-revoked`) для immediate revoke без orphan client recovery

**Emergency rotation (без grace окна):** server config `--identity-revoked` flag (см. IMPLEMENTATION_GUIDE §5.2). Active sessions terminate, new sessions reject пока operator не выполнит rotation properly.

**Переподключение:** challenge подписан текущим ключом сервера. Если он не совпадает с pin сессии, клиент отказывается и нужен обычный вход.

### 12.3. `unlockUser`

```
Request:  { "unlockUser": { "user": String } }
Response: { "ok": {} }
```
Сбрасывает **И** `lockout_state` **И** `auth_failures` для всех subnet ключей данного user. Иначе пользователь застревает в высоком backoff после unlock.

### 12.4. Завершение сессии

Две операции завершают сессию по запросу. Сессия здесь — всё семейство: handle и все его поколения, соединение, подписки, курсоры и интерактивная транзакция.

```
DbRequest::Logout       { other_sessions: bool }
DbRequest::KickSessions { user: String, session: Option<u64>, hmac: Option<String> }
Response: DbResponse::SessionsEnded { count: u32, user: Option<String> }
```

The appended `user` is the stored name of the account whose sessions ended, for `KickSessions` and for the caller's own `Logout` alike. It is numeric member `1`; an older server leaves it out, and clients accept such a reply.

- `Logout` завершает собственную сессию, а с `other_sessions: true` — и все остальные сессии того же пользователя. Прав не требует. Ответ приходит до закрытия соединения сервером.
- `KickSessions` — только superuser, HMAC-тег обязателен (tag `0x0024`; канонические поля: `user`, затем `session` как `0` или `1 || u64`). `session` — `session_handle` из `ListActivity` (`kind: sessions`); без него завершаются все сессии пользователя, включая потерявшие соединение (в списке их не видно). Неизвестный пользователь или `session` — `not_found`.
- Уже принятые запросы завершаемой сессии получают до 5 секунд на ответ, новые не принимаются. Зафиксированная запись не отменяется: начавшаяся фиксация идёт до конца, открытая транзакция откатывается.
- Переподключение завершённой сессии отклоняется, в том числе уже начатое.
- Оба события пишутся в audit log (`logout`, `kick_sessions`).
- Через REST-слушатель обе операции запрещены; выданные семейству REST nonce перестают действовать вместе с ним.

Закрытие соединения без `Logout` закрывает только соединение: сессию можно продолжить переподключением (SESSION_RESUMPTION.md). Помимо этих двух операций сессия заканчивается:

- при смене пароля пользователя (все его сессии, при любом `active_keys`);
- при отзыве ключа входа (только сессии, открытые этим ключом);
- при изменении флага superuser или replicator;
- при выдаче или отзыве роли (`grant_role`/`revoke_role`);
- при удалении пользователя;
- при перезапуске сервера (в том числе после восстановления, которое помещает все учётные данные в карантин);
- после 15 минут без запросов (idle) и через 8 часов после первичного входа (absolute);
- при вытеснении простаивающей сессии по лимиту сессий пользователя.

Права доступа к данным (`chmod`, `chown`, `chgrp`, исключение из группы, удаление группы) сессию не завершают: каждый запрос проверяет их заново. Живая подписка перепроверяет их перед доставкой, если с прошлой проверки каталог менялся; потерявшая право на чтение хотя бы одного источника получает `closed` и заканчивается, не доставив ни одного события, записанного после изменения. Остальные подписки и сама сессия продолжаются. Пакет реактивной доставки с административными операциями от не-superuser отклоняется (`permission_denied`), как и в `Execute`.

Отзыв действует так же, как `Logout`: соединение перестаёт читать, подписки, курсоры и открытая транзакция отменяются, переподключение отклоняется, а уже принятые запросы получают до 5 секунд на ответ. Запрос, сделавший изменение, получает свой ответ, даже если вместе с ним кончается и его сессия. Изменение, которое ничего не меняет (повторная установка флага, отзыв отсутствующей роли), сессий не трогает.

Ответив на принятые запросы завершённой сессии, сервер ждёт до 1 секунды, чтобы клиент закрыл соединение первым; всё, что клиент присылает в это время, отбрасывается.

### 12.5. `updateUser` (admin)

```
Request:  { "updateUser": {
              "user": String,
              "roles": Option<Vec<String>>
           }}
Response: { "ok": { "changes_applied": bool } }
```

**No-op semantic:** если `roles == None` AND ничего не меняется реально → server возвращает `{ok: {changes_applied: false}}` **без** обновления `tickets_invalid_before_ns` и **без** kill sessions. Защита от silent DoS через repeated `updateUser(alice)` без аргументов (иначе атакующий-admin или buggy script могли бы forced full SCRAM каждую минуту).

**Если есть реальные изменения** — атомарная процедура (single transaction, persist barrier):

```
1. Update user record (roles → new value) → persist (durable)
2. Set user.tickets_invalid_before_ns = now_ns → persist (durable)
3. (Persist barrier — все subsequent reads видят новое значение)
4. Optional: snapshot active sessions matching user_id, close connections (best-effort eviction)
5. Audit event roles_changed
6. Response { changes_applied: true }
```

**Race protection — двухуровневая:**
- (a) **Переподключение** перечитывает пользователя из каталога и сохраняет время первичного входа, поэтому после step 2 сессия отвергается
- (b) **Sessions созданные между step 2 и step 4** (concurrent login): покрываются **per-request session validity check** (§7.5) — на следующем request session detected as invalidated и kicked
- Step 4 = best-effort eager eviction для immediate kill TCP connection. Без §7.5 step 4 был бы insufficient race window.

Self-service password change uses `ChangePasswordChallenge` / `ChangePasswordVerify` arms. The client derives keys from the old and new passwords; the server checks the old proof and stores the new keys. Details: §13.4.

`ChangePasswordVerify` carries a **mandatory** member `active_keys` that says what happens to the user's login keys (the enrolled authentication keys). There is no default and no compatibility form:

| Value | Numeric id | Effect |
|---|---|---|
| `keep_active` | `0` | Every active key stays usable: it moves to the new credential epoch. |
| `revoke_all` | `1` | Every active key is revoked. A revoked key never comes back; a new one has to be enrolled. |

On the numeric wire it is member `4` of the `ChangePasswordVerify` payload (`DbRequest` id `10`), after the four byte members. A request without it, or with another value, is refused as malformed (`invalid_request`) and changes nothing.

The new password, the key choice and its audit record are one atomic write: a failure leaves the old password and the keys as they were. With either value every session of the user ends, the one that asked included, whether it logged in with the password or with a key. The key audit records the choice and, for `revoke_all`, the number of keys revoked.

Every client sends this choice as a mandatory argument: `change_password` (Rust SDK), `changePassword` (TypeScript and Node), `password change --active-keys` (admin shell). After `ChangePasswordOk` each of them reports that the session has ended.

Advice: after a suspected break-in choose `revoke_all`, because a key that was added with a stolen session would otherwise survive the new password. For a routine change choose `keep_active` and look at the key list (`ListAuthKeys`, `key list` in the admin shell) for keys you do not recognise.

Authentication-key administration replies (`AuthKeysListed`, `AuthKeyEnrollmentChallenge`, `AuthKeyAdded`, `AuthKeyRevoked`) carry an optional `user` too, the stored name of the account: numeric member `3` in the enrollment challenge and `1` in the others. An older server leaves it out, and clients accept such a reply.

### 12.5.1. `setSuperuser` (admin)

```
Request:  { "setSuperuser": {
              "user": String,
              "on": bool,
              "hmac": Option<String>           // hex HMAC-SHA256 tag — UNCONDITIONAL
           }}
Response: { "superuser_set": { "user": String, "on": bool } }
```

Grant (`on=true`) or revoke (`on=false`) the superuser flag on an existing
SCRAM-directory account. Requires an already-superuser session. The HMAC
tag is **unconditional** — every call must supply it (the canonical form is
`b"set_superuser\0<user>\0<on>"` with `<on>` as the literal `"true"`/`"false"`).

This is a **top-level `DbRequest`** (not a `BatchOp`): it dispatches through
the server's connection layer, which has direct access to the user directory
— the batch engine does not. It mirrors `createUser`'s (§12.1) top-level
shape for the same reason. After success the target's outstanding tickets
are invalidated via `tickets_invalid_before_ns` so a stale ticket can never
serve the old privilege state.

**Note (task #557):** the literal `"superuser"` string is RESERVED at the
directory write boundary. In `roles` of `createUser` and `create_user`, in
`grant_role` and in `revoke_role` it is refused with `invalid_request`, and
nothing changes. Use this op (`setSuperuser`) to grant and to take away admin
powers; ordinary role strings are attached via `updateUser` (§12.5) or the
RBAC `grant_role`/`revoke_role` batch ops ("role" is a plain string label,
task #549 — there is no "role object" to create/drop/rename/list).

### 12.5.2. `setReplicator` (admin)

```
Request:  { "setReplicator": {
              "user": String,
              "on": bool,
              "hmac": Option<String>           // hex HMAC-SHA256 tag — UNCONDITIONAL
           }}
Response: { "replicator_set": { "user": String, "on": bool } }
```

Grant (`on=true`) or revoke (`on=false`) the replication-API capability flag
on an existing SCRAM-directory account (task #621). Mirrors `setSuperuser`
(§12.5.1) exactly — same authorization gate order (caller must already be
superuser, checked before the HMAC gate), same unconditional HMAC tag (the
canonical form is `b"set_replicator\0<user>\0<on>"` with `<on>` as the
literal `"true"`/`"false"`), same top-level `DbRequest` shape (not a
`BatchOp`), same `tickets_invalid_before_ns` bump on success so an
outstanding ticket can never serve the stale privilege state.

**Unlike `superuser`, there is no last-remaining guard:** the server does
not track "how many replicators are left" — zero replicators is a normal
resting state (unlike zero superusers, which would lock the system out of
admin), so revoking the last one is never rejected.

**Note (task #621):** the literal `"replicator"` string is RESERVED at the
same directory write boundary as `"superuser"`: `roles`, `grant_role` and
`revoke_role` refuse it in the same way. To make an account for a replica,
create the user and then send `setReplicator`; only this op grants and revokes
replication access.

### 12.6. Информационные команды

`whoami`, `listSessions`, `serverInfo` — schemas и поведение в IMPLEMENTATION_GUIDE.md §13. Не security-критичны, не требуют superuser (кроме `listSessions` всех юзеров).

---

## 13. Argon2id Parameter Migration

13.1. KDF params хранятся per-user в user record (§3.5).

13.2. Параметры KDF хранятся в записи пользователя и возвращаются в change-password challenge. `kdf_defaults` — параметры для создания новых пользователей; соответствующая запись получает выбранные сервером при создании параметры.

13.3. При login proof проверяется по сохранённым `stored_key` и `server_key`; сервер не выводит парольные ключи и не запускает KDF. В challenge смены пароля сервер возвращает сохранённый набор `kdf_params`.

13.4. При `ChangePasswordVerify` клиент уже вывел новые ключи из нового пароля и передаёт их с proof старого пароля. Сервер проверяет старый proof и записывает новые ключи в ту же запись вместе с неизменённым `record.kdf_params` из challenge. Это обычная смена пароля, не миграция KDF: сервер не выполняет ни одну из derivations и self-service KDF upgrade не происходит. `kdf_upgrade_required`, если присутствует, является информационным hint, а не обещанием автоматической миграции. Для обычной смены пароля удалять и заново создавать пользователя не требуется.

13.5. Anti-enumeration: для unknown user сервер возвращает **current** kdf_params. Старые юзеры с устаревшими params видны атакующему — known trade-off.

---

## 14. Errors

14.1. Server-side auth: `{"error": "authentication_failed"}` (generic — unknown user / bad password / bad proof / bad binding / lockout).

14.2. Local client failures:
- `server_authentication_failed` — server proof mismatch
- `server_signature_invalid` — Ed25519 verification failed
- `server_identity_changed` — configured pin or rotation-chain mismatch
- `kdf_params_rejected` — params exceed local limits
- `known_hosts_integrity_failed` — known-hosts MAC mismatch

14.3. Server-side прочие:
- `rate_limited` (с retry_after) — wire-форма auth-фазы, живой native сервер её не отдаёт. Native throttling выполняется в `handle_connection` на принятом соединении, **до чтения первого кадра** (не только на разобранном `auth_init`): пишет `tracing::info!` (`ip_subnet`, `retry_after_secs`), пытается дописать audit-событие `rate_limited`, инкрементирует `auth_attempts_total{result="rate_limited"}` и только затем закрывает соединение без тела ответа; см. §8. Audit-запись best-effort: сбой чтения audit-часов или отказанный append не пропускает ни инкремент счётчика, ни закрытие соединения.
- `server_busy` — два разных контекста: (a) wire-форма auth-фазы с `retry_after`, живого native-источника нет; (b) post-auth DB-отказ с кодом и сообщением, без `retry_after`: gate при создании пользователя (§8.1) или отказ в получении per-session in-flight slot. Эти DB-отказы не являются auth-ответом; in-flight slot отказ не увеличивает Argon2 counter.
- `unsupported_version` — internal auth-attempt classification for the closed handshake; not a live full-SCRAM handshake error response
- `bootstrap_failed`

14.4. **Никогда не раскрывается:** существование юзера, причина auth_failed, lockout state. Lockout remains silent for every transport; HTTP login and token gates are removed.

---

## 15. Encoding

15.1. **Wire format:** msgpack (любая RFC compliant имплементация). Поля типа `bytes(N)` → msgpack `bin`. Map ordering, integer encoding — **не ограничены**.

15.2. **`auth_message` (§4) имеет независимую canonical форму** — explicit byte concatenation. Это единственная структура, требующая bit-exact реализации между сторонами.

15.3. **Username нормализация** (RFC 8265 **UsernameCaseMapped** profile):
- NFC normalization
- Case-folded (lowercase) — защита от homograph атак
- Запрещены: control chars (Cc), bidi-format chars (Cf вне allow-list), private-use plane
- Pinned **Unicode version 15.1** (test vectors depend on this version — see §16)

Lookup и хранение — **после** нормализации. Длина измеряется в **байтах** UTF-8 (после NFC), max 255.

**Forbidden character handling** [NORMATIVE]: при detection запрещённого символа в `auth_init.user` сервер **MUST**:
1. НЕ запускать Argon2id (constant-time discipline)
2. Возвращать generic `{"error": "authentication_failed"}` (без раскрытия причины)
3. Закрыть connection
4. Audit event `auth_failed{reason="invalid_username_chars"}` (только во внутренний log)

**Cross-language consistency** требование: Rust impl (через `unicode-normalization` + `precis-profiles`) и JS impl (через `String.prototype.normalize("NFC").toLowerCase()` + custom blacklist) должны pass одинаковые test vectors. Mismatch → release blocker.

15.4. **Password не нормализуется** (NIST SP 800-63B §5.1.1.2). UTF-8 bytes как есть.

15.5. **Timestamp convention** [NORMATIVE]: **все** wire-level и persisted timestamps используют **unix nanoseconds** (`u64`) с суффиксом `_ns` в именах полей. Никаких `_secs` / `_at` без суффикса в protocol-level fields.

Применяется к: `expires_at_ns`, `tickets_invalid_before_ns`, `created_at_ns`, `updated_at_ns`, `original_auth_at_ns`, `bootstrap_token_expires_at_ns`, `transition_until_ns`, `last_audit_checkpoint_at_ns`, `audit log ts_ns`, и т.д.

Server clock drift acceptable если `< 5s` (см. §8.7). Implementations **MUST** use monotonic-corrected unix nanos (NTP-disciplined) — наивный `gettimeofday` уязвим к user-space clock manipulation на host.

---

## 16. Test Vectors

**Release blocker for test vectors.** All vectors are fixed, byte-exact, computed
запуском РЕАЛЬНЫХ crypto-функций Rust-имплементации с фиксированными входами
(не hand-computed). Каждая имплементация (Rust native, browser SDK) обязана
воспроизвести pinned hex побайтово.

### 16.1. Расположение и формат

Векторы живут в `crates/net/shamir-connect/test-vectors/` в виде **per-vector
JSON+TOML пар** (git-diffable, human-readable, по одному файлу на категорию):

- `.json` — canonical cross-language source of truth (browser/TS SDK грузит эти
  файлы напрямую).
- `.toml` — тот же вектор; потребляется Rust-тестами через `include_str!` +
  `toml::from_str` (см. `common/tests/test_vectors_tests.rs`).

> Исторически §16 требовала единый `test-vectors/auth_v1.msgpack`. Такой файл
> в репозитории **никогда не существовал**; per-vector JSON+TOML пары — реально
> установленная, работающая конвенция (см. `README.md` в той же папке).
> Msgpack использовался бы только как *derived* экспорт из JSON, если потребуется
> — но не как отдельный source of truth. Схема каждого файла:
> `{ "name", "spec_section", "inputs": {...}, "expected": {...} }`.

The existing v1 transcript fixture is retained as historical test data; it
does not represent an active handshake compatibility path. The v2 transcript
example below is the current SCRAM handshake form.

### 16.2. Inline example: auth_message hex dump

```
Inputs:
  username = "alice"          (5 bytes UTF-8 NFC casemapped)
  client_nonce = 00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff
  server_nonce = 20212223...3e3f   (32 bytes 0x20..0x3f)
  salt         = 5051...5e5f       (16 bytes 0x50..0x5f)
  memory_kb=131072 (0x00020000), time=4, parallelism=1, argon2_version=0x13
  transport_kind=0x01 (tcp), binding_mode=0x01 (tls_exporter)
  tls_exporter = aabbccdd...  (32 bytes 0xaa..0xc9)
  supported_version = 2

auth_message bytes:
  5348414d 49522d41 5554482d 7631      # "SHAMIR-AUTH-v1" (14)
  0005                                  # u16_be(5) length
  616c6963 65                          # "alice"
  00112233 44556677 8899aabb ccddeeff
  00112233 44556677 8899aabb ccddeeff  # client_nonce(32)
  20212223 24252627 28292a2b 2c2d2e2f
  30313233 34353637 38393a3b 3c3d3e3f  # server_nonce(32)
  50515253 54555657 58595a5b 5c5d5e5f  # salt(16)
  00020000                              # memory_kb=131072 (BE)
  00000004                              # time=4 (BE)
  00000001                              # parallelism=1 (BE)
  13                                    # argon2_version
  01                                    # transport_kind=tcp
  01                                    # binding_mode=tls_exporter
  aabbccdd ... (32 bytes)               # tls_exporter
  02                                    # supported_version

Total auth_message length: 14 + 2 + 5 + 32 + 32 + 16 + 4+4+4+1 + 1+1+32 + 1 = 149 bytes
```

The committed `auth_message_default` and `scram_flow_default` fixtures retain
v1 transcript bytes as historical test data; they do not define a v1 handshake
compatibility path. The inline v2 transcript above is the current handshake
form.

| Файл | Категория | Что pinned |
|---|---|---|
| `auth_message_default.{json,toml}` | historical auth_message fixture | Retains fixed v1 transcript bytes for test-vector coverage only |
| `kdf_canonical_string_default.{json,toml}` | kdf_canonical_string | 13-byte BE-serialization of KdfParams |
| `argon2id_default.{json,toml}` | Argon2id | `Argon2id("hello world!1", fixed salt, DEFAULT)` → 32-byte salted_password |
| `scram_flow_default.{json,toml}` | historical SCRAM vector | Retains fixed v1 transcript bytes for test-vector coverage only |
| `identity_sig_default.{json,toml}` | identity_sig | Ed25519 (fixed seed) → identity_input + 64-byte signature |
| `fake_blob_default.{json,toml}` | fake_blob | HKDF(server_secret, "alice") → 80-byte blob (salt‖stored_key‖server_key) |
| `resumption_ticket_roundtrip.{json,toml}` | resumption ticket | AES-256-GCM encrypt/decrypt над realistic TicketPlain (msgpack) |
| `identity_rotation_signed_by_old.{json,toml}` | identity rotation | Ed25519 old→new rotation event signature (signed_by_old) |

Each vector is checked against fixed expected data by Rust tests. These fixed
v1 transcript vectors are not an active handshake compatibility path.

---

## 17. Domain Separation Tags

| Tag | Использование |
|---|---|
| `"Client Key"` | HMAC(salted_password) → client_key |
| `"Server Key"` | HMAC(salted_password) → server_key |
| `"SHAMIR-FAKE-SALT-v1"` | HKDF salt для fake values |
| `"SHAMIR-AUTH-v1"` | Header auth_message; message-format tag independent of handshake version |
| `"SHAMIR-IDENTITY-v1"` | Prefix for final identity signature format |
| `"SHAMIR-BOOTSTRAP-v1"` | Bootstrap challenge sig |
| `"SHAMIR-ROTATE-v1"` | Identity rotation event sig (active session broadcast) |
| `"SHAMIR-ROTATE-PROOF-v1"` | Challenge rotation-chain proof (§6.5); `auth_ok.rotation_in_progress` remains post-proof recovery data |
| `"EXPORTER-ShamirDB-AUTH-v1"` | TLS exporter label |
| `"SHAMIR-TICKET-v1"` | См. SESSION_RESUMPTION.md |
| `"SHAMIR-AUTH-KEY-ENROLL-v1"` | Транскрипт регистрации ключа (SESSION_RESUMPTION.md §3.1) |

---

## 18. Versioning

18.1. `auth_init.version: u8` is the SCRAM handshake version accepted by the live server: only **2** is supported. Version 1 is closed after `auth_init`, without a challenge or application bytes.

18.2. Each document has its own version in the header; minor revisions are backward-compatible, wire-breaking changes require a major revision.

18.3. Domain tags привязаны к **формату соответствующего сообщения**, не к текущей версии handshake; например, существующие `SHAMIR-AUTH-v1` и `SHAMIR-IDENTITY-v1` остаются метками формата.

18.4. Compatibility matrix — IMPLEMENTATION_GUIDE.md §9.

---

## 19. См. также

- **SECURITY_MODEL.md** — adversary model, threat coverage, non-guarantees, recovery overview
- **IMPLEMENTATION_GUIDE.md** — operational details (storage, observability, audit log, log redaction, dependencies, recovery runbooks, admin command schemas)
- **SESSION_RESUMPTION.md** — активация, вход по ключу, подписанные запросы, переподключение
- **TRANSPORT_TCP.md, TRANSPORT_WS.md** — конкретные transport bindings
- **ADMIN_UI_HOSTING.md** — removal notice (no HTTP admin UI)
- **CLIENT_BROWSER.md** — browser SDK guidelines
- **../roadmap/ROADMAP.md** — v1.1+ planned features
