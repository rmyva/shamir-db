# ShamirDB Implementation Guide

Operational details для имплементаторов сервера и клиентов.

**Mixed normativity.** Sections marked **[NORMATIVE]** — обязательны для security claims из SECURITY_MODEL.md. Альтернативная имплементация может расходиться в **non-normative** разделах без потери wire-compatibility, но ДОЛЖНА соблюдать [NORMATIVE].

---

## 1. SystemStore Layout

### 1.1. `__system__/users/{user_id}` — см. AUTH_PROTOCOL §3.5.

### 1.2. `__system__/server_meta` [NORMATIVE schema]

```
{
  // Anti-enumeration
  server_secret: bytes(32),                       // ротируется (§5.1)
  server_secret_previous: Option<bytes(32)>,
  server_secret_rotated_at_ns: u64,
  
  // Lockout state derivation key — отдельный от server_secret
  lockout_secret: bytes(32),                      // меняется только replace-server-key (§5.3)
  
  // Server identity
  server_ed25519_priv: bytes(32),
  server_ed25519_pub: bytes(32),
  server_ed25519_priv_previous: Option<bytes(32)>,    // zeroized после rotation_until_ns
  server_ed25519_pub_previous: Option<bytes(32)>,
  server_ed25519_rotation_until_ns: Option<u64>,      // overlap window end (HIGH-5: блокирует повторный rotateServerIdentity)
  
  // Ключ прежних билетов: хранится ради формата, билеты не выдаются и не принимаются
  ticket_key: bytes(32),
  ticket_key_previous: Option<bytes(32)>,
  ticket_key_rotated_at_ns: u64,
  
  // Audit log integrity
  audit_chain_key: bytes(32),                     // HMAC key для chained log (см. §3.3)
  audit_chain_key_previous: Option<bytes(32)>,    // overlap при ротации
  audit_chain_key_rotated_at_ns: u64,
  
  // Audit truncation defence (см. §3.3)
  last_audit_hmac: bytes(32),                     // checkpoint предыдущей записи
  last_audit_seq: u64,                            // монотонная sequence
  last_audit_checkpoint_at_ns: u64,
  
  // Bootstrap state
  bootstrap_token_hash: Option<bytes(32)>,
  bootstrap_token_expires_at_ns: Option<u64>,
  superuser_ever_existed: bool,
  
  created_at_ns: u64
}
```

**Все timestamps unix nanoseconds** (см. AUTH §15.5). NTP-disciplined источник обязателен.

POSIX: `chmod 600`, owned by server user. Windows: ACL только owner SID. Backup encrypted-at-rest **отдельно** от users data (например, `age` с recipient key оператора).

### 1.3. In-memory state [NORMATIVE]

#### `auth_failures: DashMap<(subnet, username_hash), FailureState>`
```
struct FailureState {
    fail_count: u32,
    last_fail: Instant,
    next_allowed: Instant,
}
```
- subnet = `/24 IPv4` или `/64 IPv6`
- `username_hash = HMAC-SHA256(lockout_secret, username_nfc)[..16]` — anti-enumeration через отдельный, неротируемый `lockout_secret` (см. §1.2)
- Background GC каждые 60s: удалять entries с `now - last_fail > BACKOFF_RESET`; для bounded LockoutStore GC может удалять только unlocked pre-threshold failure pairs и никогда active locks.
- Shared LockoutStore cap: 8,192 pair slots including active locks, 64 per IPv4 /24 or IPv6 /64, 512 per IPv4 /16 or IPv6 /48. Evict unlocked pre-threshold pairs lowest-count then oldest: within each exhausted owner quota, or globally when only the table is full. Never evict active locks; if no candidate exists, drop new-pair accounting.
- **[NORMATIVE] Reset on success**: при успешной auth соответствующая `(subnet, username_hash)` entry **немедленно удаляется** из `auth_failures` И `lockout_state` (если pre-threshold). Иначе legitimate user видит persistent backoff после typo. См. AUTH §5.2.5.

#### `lockout_state: DashMap<(subnet, username_hash), LockoutState>` [NORMATIVE]
```
struct LockoutState {
    locked_until: u64,
    fail_count_in_window: u32,
}
```
The shared bounded LockoutStore snapshots pair failures and active locks using `LockoutSnapshot { failures, lockouts, ... }` and rehydrates at boot. The existing native mechanism snapshots about every 60 seconds (`lockout.rs` snapshot persistence); this source description does not claim that the runtime already implements immediate threshold flush, nor weaken the durability requirements below. On load discard stale entries, enforce the same 8,192-global, 64-base-prefix and 512-parent caps, loading active locks first, then highest-count failure pairs; drop overflow. A failure and active lock with the same pair key occupy one charged slot.

**Persistent в SystemStore** с **батчингом** (NORMATIVE):
- RECOMMENDED flush interval: 5 секунд
- MUST: ≤ 60 секунд
- Flush немедленно при достижении `LOCKOUT_THRESHOLD`
- **Graceful shutdown (SIGTERM/SIGINT) MUST synchronously flush** перед exit
- Crash (SIGKILL/power loss) → до 5с rollback acceptable (sub-threshold counters); pre-threshold counters могут быть потеряны, но threshold-crossing flush защищает от обхода через restart

#### `handshake_states: DashMap<connection_id, HandshakeState>`
```
struct HandshakeState {
    username_nfc: String,
    client_nonce: [u8; 32],
    server_nonce: [u8; 32],
    salt: [u8; 16],
    is_real_user: bool,
    stored_key_or_fake: [u8; 32],
    server_key_or_fake: [u8; 32],
    transport_kind: u8,
    binding_mode: u8,
    channel_binding: [u8; 32],
    started_at: Instant,
}
```
GC каждые 5s: drop без proof в течение `HANDSHAKE_TIMEOUT` (typically 15-20s, см. AUTH §8 table). **NOT** hardcoded 10s — раньше было misaligned с handshake timeout, что dropping legitimate slow mobile клиентов до прихода proof.

#### `bootstrap_token_files: DashMap<path, expires_at_ns>`
Tracking outstanding bootstrap token files для GC (см. §1.4).

#### `sessions: DashMap<session_id, Arc<Session>>`
Session state — AUTH_PROTOCOL §7.2. Не персистентны. GC каждую минуту.

### 1.4. Restart warmup [NORMATIVE]

Первые 60 секунд для каждой подсети действует `max(1, floor(auth_init_rate_per_second / 4))` (по умолчанию 2/с). GC удаляет записи при простое более 5 минут. При восстановлении учитывается простой на момент снимка. И при загрузке, и при работе допускается до 8 192 подсетей суммарно и до 512 IPv6 `/64` на один `/48`. В IPv4 `/16` не более 256 разных `/24`. Если новая подсеть превысит любой из лимитов, она получает обычный отказ (AUTH_PROTOCOL §8.6).

### 1.5. Memory quotas [NORMATIVE]

Помимо `PER_SESSION_MEM = 64 MB` (AUTH §7.4):

- `MAX_TOTAL_SESSION_MEM_PER_SUBNET = 256 MB` — здесь описан **проектный** cap на (input + output буферы + parsed query state) для всех sessions от одного subnet (/24 IPv4, /64 IPv6). В коде его нет: ни настройки, ни учёта памяти по подсетям, ни native-обработчика, который отклонял бы новые sessions из подсети с `server_busy`. Не рассчитывайте на этот путь.
- Backpressure policy «при 75% от cap отклонять non-critical operations и слать `Retry-After` header» также **не реализована**: такого живого поведения нет ни на одном listener.
- `argon2_concurrent_max` (1..=1024) по умолчанию равен 6; явное значение не меняется. Для матриц при `memory_kb: 131072` нужно до 6 × 128 МиБ = 768 МиБ до накладных расходов; это не предел RSS. Лимит действует только при создании пользователей на сервере; проверка proof при входе не занимает разрешение.

## 2. Server Configuration

### 2.1. Listeners [NORMATIVE listener_policy_mapping]

Эскиз ниже — **для чтения**, а не deployable конфиг: сервер читает формат KTAV, и ни имена ключей (например `[limits]`), ни набор секций здесь с файлом сервера не совпадают. Действующая конфигурация — `deploy/server.example.ktav` и профили `deploy/server.{small,medium,large}.example.ktav`; сверяйтесь с ними, а не с этим блоком.

```toml
# Эскиз: реальный deploy — KTAV (deploy/server*.example.ktav), не TOML.
argon2_concurrent_max = 32

[server]
data_dir = "./data"

# Bootstrap token output — варианты, выбрать один
bootstrap_token_output = "tty"          # tty | file:<path> | command:<cmd>

# Argon2id defaults (must satisfy floor §3.7.2 AUTH)
[kdf_defaults]
memory_kb = 131072
time = 4
parallelism = 1

# Recommended RAM sizing uses the configured KDF defaults:
#   floor(available_ram_mb / (kdf_defaults.memory_kb / 1024 * 2.5))
# Valid 1..=1024; gates server-side user-creation KDF only (login takes no permit).
# Actual deploy configuration is KTAV; deploy/server.example.ktav is the
# production example and has the top-level key argon2_concurrent_max: 6.

# Strict mode hardening (defaults для backward compat, для prod рекомендуется true)
[strict]
disable_tofu_in_production = false      # true = клиенты MUST использовать out-of-band pin

# Memory budgets [NORMATIVE]
[limits]
per_session_mem_mb = 64
max_total_session_mem_per_subnet_mb = 256
max_connections_per_ip = 100

# Listeners — каждый со своим binding_mode policy
[[listener]]
addr = "0.0.0.0:7331"
transport = "tcp"
profile = "tls"                         # → binding_mode = 0x01 ENFORCED

[[listener]]
addr = "0.0.0.0:7332"
transport = "ws"
profile = "tls"                         # → binding_mode = 0x01 ENFORCED, endpoint /shamir/v1

[[listener]]
addr = "0.0.0.0:7333"
transport = "ws"
profile = "tls_browser"                 # → binding_mode = 0x02 ENFORCED, endpoint /shamir/v1/browser

[[listener]]
addr = "127.0.0.1:7334"                 # MUST be loopback (см. §2.2)
transport = "tcp"
profile = "plain"                       # → binding_mode = 0x00 ENFORCED
allow_plain = true                      # explicit opt-in mandatory
```

#### Bootstrap token output options

> **Status legend** (same as §11 below): **✅ DONE** — implemented and
> wired into the live boot path. **🔵 ROADMAP** — not implemented; only
> the mode(s) marked DONE exist in the tree today.

- `file:<path>` — **✅ DONE.** The only output mode implemented today.
  `shamir-server` (`crates/server/shamir-server/src/boot/bootstrap.rs`,
  `server_launcher.rs`) writes the token to `data_dir/bootstrap_token.txt`
  by default, `chmod 600` on Unix. The path is configurable via the CLI
  flag `--bootstrap-token-path <PATH>` (recommend a tmpfs path, e.g.
  `/run/shamir/bootstrap_token.txt`, so a `backup --to` snapshot of
  `data_dir` never captures it — see `deploy/README.md`). The token now
  **auto-deletes**: the server removes the file and consumes the
  durable `ServerMetaStore` token record on the FIRST successful SCRAM
  login for the bootstrap username (primary path,
  `connection/handshake.rs`), or via a 24h TTL boot-time sweep for any
  token nobody ever used (backstop, `server_launcher.rs`,
  `BOOTSTRAP_TOKEN_TTL_NS`). Both paths are best-effort/non-fatal — an
  I/O failure deleting the file is logged and never aborts a login or
  boot. Manual deletion right after reading the token remains a safe,
  optional belt-and-braces step; it is no longer the only cleanup
  mechanism.
- `tty` (stdout-only-if-`isatty(stdout)` AND not systemd-managed, checked
  via `INVOCATION_ID`) — **🔵 ROADMAP.** Not implemented. The server
  always uses `file:<path>` mode; there is no stdout-only output path
  today.
- `command:<cmd>` (pipe token to an external command, e.g. `pass insert`,
  `age -e`, `gpg -e`) — **🔵 ROADMAP.** Not implemented.

**WARNING:** systemd / journald / docker logs / k8s log shippers **захватывают stdout** даже при `isatty` check (через TTY emulation). Пред-deployment проверять `journalctl -u shamirdb` после bootstrap — токен не должен присутствовать. (This applies to the `tty` mode once/if it is implemented — today's `file:<path>` mode already logs only the token *path* at WARN, never the token itself, precisely to avoid this leak — see `server_launcher.rs::log_bootstrap_outcome`.)

#### Bootstrap wire protocol (`bootstrap_hello` / `bootstrap_challenge` / `bootstrap`) — 🔵 ROADMAP

The full challenge-response bootstrap wire protocol described elsewhere in
this spec (`bootstrap_hello` → `bootstrap_challenge` → `bootstrap`; see
AUTH_PROTOCOL.md §11.3 and `diagrams/03-bootstrap.md`) exists as
**library code only** — `shamir_connect::server::bootstrap::BootstrapState`
/ `make_bootstrap_challenge` / `BootstrapRequest` (server side) and
`shamir_connect::client::bootstrap::{build_hello, verify_challenge,
build_request, run_local_bootstrap_with}` (client side) are fully
implemented and unit-tested in `shamir-connect`, but **neither side is
wired into any live dispatch path**: zero references to
`BootstrapState`/`BootstrapHello`/`BootstrapChallenge`/
`make_bootstrap_challenge` exist in `crates/server/shamir-server` or
`shamir-query-types`'s wire-message enum, and no client connection path
ever calls the client-side helpers. The operationally-reachable bootstrap
flow today is entirely CLI-flag + local-file-based
(`--bootstrap-password-stdin` / default random-token file first; argv `--bootstrap-password` remains supported for compatibility, described above) —
**not** the wire protocol this subsection and the AUTH spec describe.
Wiring the wire protocol up (new pre-auth wire message types, a new
server dispatch branch, client-side integration in both the Rust and
TypeScript clients) is a materially larger follow-up feature, tracked
separately — not part of the bootstrap-token-lifecycle work that landed
the `file:<path>` improvements above.

**MUST:** profile→binding_mode mapping enforced server-side. Server rejects auth_init с `binding_mode` не в listener policy до challenge (см. AUTH §4.3); login proof verification не выполняет server-side password KDF.

### 2.2. Plain TCP listener constraints [NORMATIVE]

Server при старте **проверяет** и fails если:
- `profile = "plain"` AND `allow_plain != true`
- `profile = "plain"` AND `addr` НЕ в whitelist:
  - IPv4: `127.0.0.0/8`
  - IPv6: `::1` (single address, не subnet)
  - Unix domain socket (path-based)
- `profile = "plain"` AND `0.0.0.0` или `::` (любой "any-bind") → **NEVER allowed**
- `addr` resolves to multiple addresses вне whitelist

**Bootstrap on plain loopback не поддерживается в v1.** Bootstrap (§11 AUTH) требует `binding_mode == 0x01` (TLS exporter). Embedded deployment с plain TCP loopback должен:
- (a) Поднять TLS listener временно для первого bootstrap, потом switch к plain, ИЛИ
- (b) При первом старте передать пароль администратора через `--bootstrap-password-stdin`: учётная запись создаётся локально, без обмена по сети

Operational note: pure-plain embedded deployments — это explicit limitation v1. v1.1+ может добавить unix-socket-based bootstrap с file-permission-based authority.

---

## 3. Audit Log [NORMATIVE]

### 3.1. Format

Append-only structured log в `__system__/audit_log` (или structured tracing с file backend).

Audit-line (одна запись на строку, no inner whitespace в production):
```text
{"seq":42,"ts_ns":1717000000000000000,"event":"auth_success","transport":"tcp","user":"alice","ip_subnet":"192.0.2.0/24","session_id_prefix":"a1b2c3d4","result":"ok","details":{},"prev_hmac":"base64url(32)","hmac":"base64url(32)"}
```

**Поля:**
- `seq: u64` — монотонная sequence (защита от truncation, см. §3.3)
- `ts_ns: u64` — unix nanos
- `event: String` — event type (см. §3.2)
- `transport: String` — обязательно для всех events
- `user`, `ip_subnet`, `session_id_prefix`, `result`, `details` — context
- `prev_hmac: base64url(32)` — chain link
- `hmac: base64url(32)` — entry integrity

`ip_subnet` = текущего connection.

### 3.2. Минимум v1 events

> **Состояние реализации:** набор ниже — целевой v1-минимум. На сегодня в durable HMAC-chained audit-лог (`AuditChainWriter`) wired **только категория Auth lifecycle** (единственный append call site — `crates/server/shamir-sync/src/sync/connection/handshake.rs`). Остальные категории (Bootstrap, Lockout, User management, Sessions, Resumption, Rotation, Revocation) durable-аудит пока не попадают — для них существует только эфемерный `log`/`tracing` и in-memory `AuditSink` (`InMemoryAuditSink`, используется в тестах). Мост `AuditSink` → `AuditChainWriter` и append call sites для этих категорий — planned improvement (P1); см. release-audit report 03 (capability-matrix row 1b).

**Auth lifecycle:** `auth_success` (sampled), `auth_failed`, `rate_limited` (не чаще раза в минуту на подсеть и listener), `auth_aborted` (sampled).

**Bootstrap:** `bootstrap_used`, `bootstrap_token_file_orphan_cleaned`.

**Lockout:** `lockout_triggered`, `lockout_released`, `revoke_all_lockouts`.

**User management:** `user_created`, `user_deleted`, `roles_changed`, `password_changed`, `kdf_params_upgraded`.

**Sessions:** `session_evicted{reason}`.

**Вход и переподключение:** `auth_success` и `auth_failed`; для входа по ключу и переподключения результат равен `key_login` и `reconnect`. Открытие сессии ключа на слушателе mcp-jack записывается так же (transport `jack`, в `details` — `kid` ключа). С удалением учётной записи сервер забывает все её ключи: запросы с ними дальше считаются запросами с неизвестным ключом и в аудит не пишутся. Сессия у ключа одна, поэтому первый запрос из другой сети в той же сессии — ещё одна запись `auth_success` с `result: new_network`, не более 16 сетей на сессию. `auth_failed` там — запрос с верной подписью, не получивший сессии: в `details` — `key_id` и `reason` (`key_not_active`, `not_admitted`, `session_limit`; при `key_not_active` ещё `revoked_accounts` — у скольких учётных записей этот ключ отозван, из тех, что сервер помнит), не чаще раза в минуту на ключ. Отказы до проверки подписи видны только в метриках.

**Потерянный ответ:** `jack_reply_lost` — запись (write) через mcp-jack могла выполниться, а вызвавший ответа не получил: `result: lost` (не дождался) или `not_shown` (ответ не поместился), в `details` — `kid`, `request_id`, `operation` и `outcome` — что осталось на сервере: `applied`, `not_applied` или `unknown`, как в ответах; `ended: transaction` значит, что транзакция отменена. После отправки записи любой неподписанный ответ, включая HTTP 503, означает `unknown`; статус и тело не доказывают, что запись не выполнялась. После записи с неизвестным исходом не читайте и не повторяйте, пока от момента подписи не прошло 30 секунд на приём подписи + 30 секунд на расхождение часов + `security.query_limits.max_execution_time_secs` + 30 секунд запаса (150 секунд при пределе выполнения 60 секунд по умолчанию). Затем сверьте изменённые данные и отправьте только недостающее. Подписанный `not_applied` — отдельное доказательство, что изменений нет; повторять тот же запрос можно только при `retryable: true`. Предпочитать безопасную идемпотентную запись или `expected_version`.

**Rotation** (не реализовано: команд нет): `rotate_server_identity`, `rotate_server_secret`, `rotate_audit_chain_key`.

**Офлайн-команды** (сервер остановлен, transport `offline`, записываются в `audit.log`): `recover_superuser`, `release_quarantine`, `restore`. Первые две пишут запись с `result: intent` до первого изменения и `result: ok` после.

**Audit integrity:** `audit_chain_verify_failed` (startup truncation/tamper detection).

### 3.3. HMAC chaining + truncation defence (NORMATIVE v1)

#### Chain construction

```
hmac = HMAC-SHA256(audit_chain_key, canonical(entry_without_hmac))
```

`canonical(...)` завершает сериализацию 32 байтами `prev_hmac`; поэтому ссылка на предыдущую запись уже аутентифицирована. Реализации MUST NOT добавлять отдельный префикс `prev_hmac`: это дублирует те же байты и меняет существующие HMAC без выигрыша в безопасности. Это исправление текста спецификации, а не изменение формата или миграция.

`audit_chain_key` хранится в `server_meta` (§1.2). Первая запись использует `prev_hmac = bytes(32) zeros`, `seq = 1`. Каждая последующая — `prev_hmac` предыдущей записи, `seq = prev_seq + 1`.

**`canonical(entry_without_hmac)`** — детерминистическая байт-сериализация полей (без `hmac`):
```
canonical = u64_be(seq)
         || u64_be(ts_ns)
         || u16_be(byte_len(event)) || event_utf8
         || u8(byte_len(transport))  || transport_utf8
         || u8(byte_len(user))       || user_utf8        // empty string если null
         || u8(byte_len(ip_subnet))  || ip_subnet_utf8
         || bytes(8) session_id_prefix                    // zeros если null
         || u8(byte_len(result))     || result_utf8
         || u32_be(byte_len(details_msgpack)) || details_canonical_msgpack
         || prev_hmac(32)
```

`details_canonical_msgpack` — msgpack с lex-sorted map keys, smallest int encoding (как ticket_plain в SESSION_RESUMPTION §2.1). Гарантирует bit-exact reproducibility между имплементациями.

#### RU4 independent test vectors

The fixed key is the full 32-byte value `0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b`. V1 fields: `seq=1`, `ts_ns=0`, `event="e"`, `transport="t"`, empty user and IP, session prefix `0000000000000000`, `result="ok"`, empty details, zero predecessor. V1 canonical hex groups, in order:

```text
0000000000000001 0000000000000000 0001 65 01 74 00 00 0000000000000000 02 6f6b 00000000 0000000000000000000000000000000000000000000000000000000000000000
```

V2 fields: `seq=2`, `ts_ns=1`, `event="e"`, `transport="t"`, UTF-8 user `é` (`c3a9`), empty IP, session prefix `0102030405060708`, `result="ok"`, details `80`; the final 32 bytes are V1's expected HMAC. V2 canonical prefix groups:

```text
0000000000000002 0000000000000001 0001 65 01 74 02 c3a9 00 0102030405060708 02 6f6b 00000001 80 <RU4_V1_EXPECTED_HMAC: 64 hex characters>
```

Canonical layout method **a** is pinned independently for V1 and V2; V2's standalone layout test uses a documented fixed `11` × 32-byte predecessor and does not serve as a chained HMAC vector. HMAC fallback method **c** is used for both vectors: the Rust constants `RU4_V1_EXPECTED_HMAC` and `RU4_V2_EXPECTED_HMAC` hold the outputs of the standalone Python recipe below (V1 `e19384884a5e7ae49c2937b2a5201172a7c0d0ba2141ab12c627547a5c2f3fc2`, V2 `bc7ac9783498c88914bfe945503dfa0050cd0a29a1e5c380ef8faa678dd30818`); the test helper fails loudly if either is absent. No method **b** is claimed.

Run this standalone Python standard-library recipe; it constructs the bytes from the field groups above, never calls code under test, prints both constant assignments, and does not derive input from the implementation:

```python
import hashlib, hmac
key = bytes.fromhex("0b" * 32)
v1_prefix = bytes.fromhex("0000000000000001 0000000000000000 0001 65 01 74 00 00 0000000000000000 02 6f6b 00000000".replace(" ", ""))
v1 = v1_prefix + bytes(32)
v1_hmac = hmac.new(key, v1, hashlib.sha256).digest()
v2_prefix = bytes.fromhex("0000000000000002 0000000000000001 0001 65 01 74 02 c3a9 00 0102030405060708 02 6f6b 00000001 80".replace(" ", ""))
v2 = v2_prefix + v1_hmac
v2_hmac = hmac.new(key, v2, hashlib.sha256).digest()
print(f'RU4_V1_EXPECTED_HMAC = Some("{v1_hmac.hex()}")')
print(f'RU4_V2_EXPECTED_HMAC = Some("{v2_hmac.hex()}")')
```

This pins the existing canonical-bytes HMAC formula; it is not a production regression claim.

#### Tamper detection

- Per-entry: `hmac` не сходится → entry corrupted/forged
- Chain: `prev_hmac` поля цепочки → разрыв = compromised в этой точке

#### Truncation defence

Атакующий offline удалил последние N entries. Без checkpoint защиты — недетектируемо.

**Защита (NORMATIVE):**
- Каждые 60 секунд OR каждые 1000 entries (whichever first) server атомарно persist'ит в `server_meta` поля `last_audit_hmac`, `last_audit_seq`, `last_audit_checkpoint_at`.
- Также — на graceful shutdown (SIGTERM/SIGINT).
- На startup server verify: парсит audit_log хвост → находит самую последнюю запись → если её `seq < last_audit_seq` ИЛИ её `hmac != last_audit_hmac` → **alert** (`shamir_audit_chain_verify_failures_total` increments + log warning + opt-in operator интервенция).

#### Key rotation

**Не реализовано** (команды нет). Задуманный порядок `rotateAuditChainKey`:
1. `audit_chain_key_previous = current; current = random(32); audit_chain_key_rotated_at = now`
2. Через 30 дней background task: `audit_chain_key_previous = NULL`
3. Verify legacy entries (issued под previous): tooling пробует current, потом previous
4. Audit event `rotate_audit_chain_key`

#### Verify tooling

**Не реализовано:** отдельной программы `shamir-audit-verify` нет, цепочку проверяет сам сервер при старте. Задумано: программа читает `__system__/server_meta` (`audit_chain_key{,_previous}`, `last_audit_*`) + `audit_log` файл, replays HMAC chain entry-by-entry, reports first mismatch и truncation status.

---

## 4. Log Redaction Policy [NORMATIVE]

### 4.1. Запретный список — НИКОГДА в log/tracing/error messages

- `password` (любой формы)
- `salted_password`, `client_key`, `server_key` (full)
- `stored_key` (full — допустим `prefix(4 bytes hex)` для correlation)
- `server_secret`, `lockout_secret`, `server_ed25519_priv`, `ticket_key`, `audit_chain_key`, `audit_chain_key_previous`
- `session_id` (full — допустим `prefix(8 bytes hex)`)
- `client_proof`, `server_signature`, `identity_sig`
- `client_nonce`, `server_nonce`
- `bootstrap_token`
- держательский ключ и handle сессии

### 4.2. Allow-list

- Username (NFC) — subject to GDPR/PII per jurisdiction
- IP subnet (/24 или /64)
- Timestamp
- Error code
- Session prefix (8 hex)
- Stored_key prefix (4 hex)

### 4.3. CI test (mandatory) [NORMATIVE]

```rust
#[test]
fn test_no_secret_leak_in_logs() {
    let password = "uniquetestpass1234567890";
    let captured = capture_tracing(|| run_full_auth(password));
    assert!(!captured.contains("uniquetestpass"));
    // повторить для всех secrets из 4.1 с magic patterns
}
```

### 4.4. Type-level enforcement (Rust)

Все типы containing secrets → custom `Debug` → `<REDACTED>`. Marker trait `Sensitive`. `Display` запрещён.

---

## 5. Compromise Recovery — Detailed Runbooks

Здесь только то, что оператор может сделать сегодня. Для украденного ключа
личности сервера есть офлайн-команда `replace-server-key` (§5.3). Смены
`audit_chain_key`, плановой смены ключа с окном перекрытия, флага отключения
личности и массового отзыва одной командой **нет**. Команды оболочки — `shamir-server shell`
([guide/07-operations.md](../guide/07-operations.md)), они требуют superuser.
Сессии живут только в памяти: остановка сервера завершает их все.

Сначала в любом случае: ограничить сетевой доступ к серверу или остановить его
и сохранить копию `data_dir` и `audit.log` для разбора.

### 5.1. Украден пароль, ключ входа или сессия пользователя

1. `kick <user>` — завершает все сессии учётной записи.
2. `key list --user <user>`, затем `key revoke <kid> --user <user>` для каждого
   ключа, который не подтверждён владельцем.
3. Пароль меняет владелец: `password change --active-keys revoke_all`. Сбросить
   пароль обычной учётной записи за владельца нельзя. Если владелец этого
   сделать не может — `user drop <user>` и `user create <user>`; новая запись
   получает новый идентификатор, поэтому владение объектами (`chown`) и группы
   назначаются заново.
4. `user list`: удалить незнакомые учётные записи (`user drop`), снять лишние
   флаги (`user superuser <name> off`, `user replicator <name> off`).

Для superuser, в учётную запись которого больше нельзя войти, — §5.6
(`recover-superuser`): команда отзывает ключи и сессии и выдаёт новый токен.

Утёк неиспользованный bootstrap-токен: войти им первым и задать пароль, либо
выпустить новый через `recover-superuser`.

### 5.2. Утёк приватный ключ TLS

Заменить файлы сертификата и ключа, названные в `tls` конфигурации, и
перезапустить сервер (файлы читаются при старте). Ключ личности сервера, который
клиенты закрепляют как pin, это не меняет.

### 5.3. Утёк ключ личности сервера или `server_meta`

1. Остановить сервер и не открывать к нему доступ. Сохранить копию `audit.log`
   на другом хосте.
2. `shamir-server --config <конфиг> replace-server-key --actor <кто>` (спросит
   подтверждение; без терминала нужен `--yes`). Команда берёт блокировку
   `data_dir` и отказывает, пока сервер работает. Одним атомарным пакетом она
   записывает новый ключ личности (версия на единицу больше, без прежнего ключа,
   без окна перекрытия и без подписи старым), новые `server_secret`,
   `lockout_secret` и `ticket_key`. После сбоя остаётся либо прежнее состояние,
   либо новое целиком. Команда печатает новый pin и пишет `replace_server_key` в
   аудит сервера (`intent` и `ok`).
3. Запустить сервер. Новый pin передать по отдельному каналу в `trusted_pin`
   клиентов (Rust, TypeScript, Node), в `pin` профилей оболочки и в
   `[replication].upstream_pins` реплик; реплики перезапустить. Реплика без
   заданного pin после перезапуска поверит первому увиденному ключу.
4. Клиент со старым pin получает отказ `pin_mismatch` до отправки чего-либо,
   производного от пароля. Пароли, ключи входа и данные не меняются. Сессии
   кончились с остановкой. Счётчики неудачных входов и блокировки учётных
   записей начинаются заново (их ключ зависит от `lockout_secret`).

Что команда **не** меняет:

- `audit_chain_key`: сохранённый журнал проверяется только им. У кого есть копия,
  тот может переписать журнал так, что он пройдёт проверку. Считать доверенной
  лишь копию журнала, снятую туда, куда вор не имел доступа. Новый
  `audit_chain_key` даёт только новый каталог данных (`logical-export` /
  `logical-import`, см. [guide/07-operations.md](../guide/07-operations.md)).
- резервные копии, снятые раньше: в них прежний ключ. После любого `restore`
  повторить команду; старые копии удалить или закрыть.

Если утекло больше, чем `server_meta`: §5.2 (ключ TLS), §5.4 (каталог
пользователей).

### 5.4. Утекла копия каталога пользователей

Все пароли считать подлежащими смене (§5.1, шаги 1–4 для каждой учётной
записи). Остановка сервера завершает все сессии.

### 5.5. Скомпрометирован весь `data_dir`

Действовать по §5.3 и §5.4 вместе. Перенесённые данные проверить отдельно:
логический дамп копирует и то, что злоумышленник успел изменить. Если есть
заведомо чистая резервная копия, начинать с неё (`restore`; учётные данные из
копии не становятся рабочими, см. §5.7) — ключ сервера в ней прежний, поэтому
после восстановления нужен §5.3.

### 5.6. Lost admin password

Перезапуск с `--bootstrap-password-stdin` ничего не меняет: пока в каталоге есть
хоть один superuser, bootstrap не создаёт и не переписывает учётные записи.

**Пока на сервере можно войти superuser'ом** (другая учётная запись или ключ
входа самой этой учётной записи), остановка не нужна:

- superuser создаёт новую учётную запись (`create_scram_user`) и выдаёт ей права
  (`SetSuperuser`);
- другой superuser может зарегистрировать ключ входа для учётной записи с
  забытым паролем (вход не старше 5 минут, подпись новым ключом —
  SESSION_RESUMPTION.md §3.1). Владелец снова входит по ключу, но забытый пароль
  так не заменить: `changePassword` требует старый.

**Иначе — офлайн-команда `recover-superuser`** на машине с `data_dir`:

```
# сервер остановлен; Unix — от root, Windows — из консоли с повышенными правами
shamir-server --config <config> recover-superuser --user <name> [--actor <кто>]
```

Условия, каждое проверяется до изменения учётной записи:

- процесс работает от root (Unix, effective uid 0) или повышенного Administrator
  (Windows); иначе отказ, и `data_dir` не меняется ни на байт;
- сервер остановлен (та же instance-блокировка `data_dir`, что у сервера);
- названная учётная запись существует, это superuser, и это не отключённая
  импортированная запись.

**С чьими правами идёт работа.** Каталог данных принадлежит служебной учётной
записи, и она управляет всеми именами в нём, поэтому с правами root команда в
нём не работает:

- Unix: сразу после проверки прав и до открытия или создания чего-либо процесс
  безвозвратно переходит на владельца `users/` — его uid, основную и
  дополнительные группы (для uid без записи в passwd — группа каталога). Если
  `data_dir` и все каталоги в нём принадлежат root и изменить их может только
  root, переходить не на кого. Отказ: `users/` — симлинк; `data_dir` и `users/`
  принадлежат разным не-root учётным записям; `users/` принадлежит root, а
  `data_dir` или любой каталог в нём принадлежит не root либо открыт на запись
  не только root; каталог над `data_dir` принадлежит не root и не той учётной
  записи. Путь разбирается один раз, команда работает по разрешённому пути.
  Файлы, оставшиеся от root
  (`.shamir.lock` или файлы хранилищ после офлайн-команд, запущенных от root),
  дают «permission denied»: сначала `chown -R` на служебную учётную запись;
- Windows: права не понижаются. Отказ, если reparse point (симлинк, junction)
  — сам `data_dir` или есть где угодно внутри `users/`, `server_meta/` или `audit_checkpoint/`, или
  это `.shamir.lock` либо файл `audit.log`; на время работы каталоги внутри
  этих трёх нельзя переименовать или заменить. Ссылку, добавленную уже после
  проверки, это не исключает.

Остальные офлайн-команды с правами root / Administrator ведут себя так же:
guide/07-operations.md, «Офлайн-команды, запущенные от root или Administrator».

Что делает команда:

- выпускает новый одноразовый bootstrap-токен и **один раз** печатает его в
  stdout; в лог и в файл он не пишется, срок — 24 часа;
- ставит токен паролем этой учётной записи, включает вход по паролю и снимает
  карантин;
- отзывает все ключи входа этой учётной записи и завершает её сессии;
- не меняет остальные учётные записи;
- пишет событие `recover_superuser` в аудит ключей каталога пользователей
  (actor — значение `--actor`, по умолчанию `operator`) и в аудит сервера
  `audit.log` (transport `offline`; actor и число отозванных ключей — в
  details): запись `intent` до первого изменения, `ok` после. Цепочка аудита
  проверяется раньше, чем команда трогает запись токена: не прошла — отказ.

Дальше: запустить сервер и войти обычным SCRAM с токеном в роли пароля. Эта
сессия может один раз задать собственный пароль (`changePassword`, старый пароль —
токен; AUTH_PROTOCOL.md §11.2.5) или зарегистрировать ключ. Как и bootstrap-токен,
новый токен перестаёт действовать после первого входа. Потерянный или
просроченный токен выпускается повторным запуском команды.

Ограничения:

- запись о токене на сервере одна. Если неиспользованный и ещё не просроченный
  токен принадлежит другой учётной записи, команда отказывает: войдите им или
  дождитесь истечения срока. Просроченный чужой токен команда гасит так же, как
  погасил бы следующий запуск сервера;
- счётчики неудачных входов не сбрасываются: пара (подсеть, имя),
  заблокированная после 50 отказов за час, остаётся заблокированной до часа.

`.shamir.lock` — для сервера и всех офлайн-команд: только обычный файл. Симлинк
или reparse point на его месте приводит к отказу; если у файла есть второе имя
(hard link), блокировка берётся, но содержимое не переписывается.

**Восстановить нельзя:** сам забытый пароль (сервер хранит только verifier) и
отозванные ключи. Доступа нет совсем, если нет ни другого superuser'а, ни ключа,
ни root/Administrator на машине с `data_dir`.

### 5.7. Backup restore

Сессии живут только в памяти, поэтому восстановление завершает их все и
отдельного отзыва не требует. Учётные данные из backup попадают в карантин и
**не становятся рабочими снова**: снятие карантина задаёт новый пароль, а ключи
отзываются и регистрируются заново
(`docs/guide-docs/guide/07-operations.md`).

Аналогично — при disk corruption suspected, replication failover, OS reinstall с restored data dir.

---

## 6. Observability — Metrics

Prometheus-style, observability-listener (`observability.addr`, по умолчанию
`127.0.0.1:9090`, маршрут `/metrics`; не-loopback требует
`allow_public_metrics`). Полный список метрик —
[guide/07-operations.md](../guide/07-operations.md).

Относящиеся к входу: `shamir_active_sessions`, `shamir_argon2_permits_available`,
`shamir_argon2_permits_capacity`, `shamir_argon2_busy_refusals_total`,
`shamir_post_auth_rate_limit_rejected_total`, `shamir_audit_events_lost_total`.

Счётчиков входов, блокировок, admin-команд, выдачи и вытеснения сессий и проверки
цепочки аудита **нет**: такие события видны только в логе и, для входа, в
`audit.log`.

Алерт, который можно построить: `increase(shamir_argon2_busy_refusals_total[5m]) > 0`
(отказы при создании пользователей; обычный вход Argon2 permit не берёт) и
`increase(shamir_audit_events_lost_total[5m]) > 0`. Готовые правила —
`deploy/alerts/`.

---

## 7. Pin сервера на стороне клиента [NORMATIVE]

Клиенты **не хранят** файл `known_hosts` и не ведут MAC над ним: pin
(`SHA256(server_pub_key)`) передаёт приложение (параметр клиента, профиль
административной оболочки), а при доверии первому соединению (TOFU) приложение
само сохраняет полученное значение. Смены ключа сервера нет (§5.3), поэтому
новый pin получают вне протокола.

---

## 8. SystemStore Atomicity Requirements [NORMATIVE]

8.1. Все записи `__system__/*` — single-record atomic (rename-into-place / sqlite WAL / engine txn).

8.2. Cross-record updates — single transaction:
- bootstrap (create admin + invalidate token + set superuser_ever_existed)
- updateUser (update record + tickets_invalid_before + kick sessions)

8.3. Crash recovery checks при старте:
- `superuser_ever_existed AND no superuser users` → log warning (manual investigate, не auto-bootstrap)
- `bootstrap_token_hash present AND superuser_ever_existed = true` → cleanup token (стале)
- Lockout state vs persisted: replay batched in-memory state

---

## 9. Versioning Compatibility Matrix

| AUTH | SESSION_RESUMPTION | TRANSPORT_TCP | TRANSPORT_WS | Compatible? |
|---|---|---|---|---|
| v1 | v1 | v1 | v1 | ✓ |
| v1 | v1.1 (new optional field) | v1 | v1 | ✓ backward compat |
| v1 | v2 | v1 | v1 | ✗ wire-breaking |
| v2 | v1 | v1 | v1 | ✗ auth_message changed |

`auth_init.version` отражает только AUTH_PROTOCOL.md major.

**Enum extension rule** (NORMATIVE): `binding_mode`, `transport_kind`, `version` — owned by AUTH. SESSION_RESUMPTION и TRANSPORT_*.md MUST treat unknown enum values as fail-closed. Adding new enum value = AUTH minor bump.

---

## 10. Deployment

10.1. **v1 supports single-instance only.** SystemStore — single-writer (file lock рекомендуется).

10.2. **Embedded mode:** process-local DB. Plain TCP loopback OR Unix socket (предпочтительно).

10.3. **Multi-node clustering:** out of scope v1. См. ROADMAP.

---

## 11. Test Plan (release blockers)

> **Status legend.** Items below were originally all marked "release blocker".
> This section now records the REAL state of the repo as of this writing so the
> doc does not promise more than the code delivers. Items are tagged:
> - **✅ DONE** — exists in the tree and is wired into CI.
> - **🟡 PARTIAL** — meaningful coverage exists; fuller/standardized coverage is roadmap.
> - **🔵 ROADMAP** — not yet implemented; one-line reason each. These are no
>   longer v1 release blockers — they are tracked as follow-up work.

11.1. **Test vectors** — ✅ **DONE.** The full fixed, byte-exact, cross-language
vector suite lives in `crates/net/shamir-connect/test-vectors/` as per-vector
JSON+TOML pairs (NOT the historically-referenced `auth_v1.msgpack`, which never
existed — see AUTH §16 for the real location/format). Seven categories are
pinned: `kdf_canonical_string`, `argon2id`, `scram_flow` (client_proof +
server_signature), `identity_sig`, `fake_blob`, `resumption_ticket` round-trip,
and `identity_rotation` (`signed_by_old`). Each is asserted byte-for-byte by
`common/tests/test_vectors_tests.rs`, which re-runs the real production
function with the fixed inputs. Every `expected` was captured from an actual
run of the real crypto code, not hand-computed.

11.2. **Integration tests:** — ✅ covered by the `shamir-server` / `shamir-connect`
integration suites (`tests/` dirs). The list below is the intended coverage;
individual entries exist as dedicated integration tests where applicable:
- Full TCP+TLS auth round-trip
- Full WS native auth + reconnect
- Browser path (binding_mode=0x02) auth + reconnect
- Reconnect между TCP+TLS и native WS
- Отказ в reconnect при другом `binding_mode` или Origin
- Bootstrap: **✅ DONE** for `file:<path>` mode — token TTL (24h boot-time
  sweep) and file/record cleanup on first successful login are covered by
  `crates/server/shamir-server/tests/admin/ops/bootstrap_token_lifecycle_e2e.rs` (e2e) plus
  `crates/server/shamir-server/src/tests/registry/server_meta_tests.rs` and
  `bootstrap_tests.rs` (unit). CAS race under parallel bootstrap attempts,
  and `command:<cmd>` output mode: **🔵 ROADMAP** — no `command:<cmd>` mode
  exists to race against (see §2.1), and no test exercises concurrent
  `ensure_superuser` calls racing the same username.
- Identity rotation (broadcast, signed_by_old, transition_until, per-recipient signing)
- Lockout (threshold, silent error, backoff)
- Channel binding mismatch detection
- Argon2id semaphore exhaustion at user creation (`derive_scram_record_gated` busy refusal — bounded admission or 3s permit wait measured from admission, at configured `argon2_concurrent_max`; login proof-verify is ungated)
- `binding_mode` rejection before the challenge (ordered before the challenge; it is a listener-policy guard, not a KDF guard — an ordinary login whose proof matches still runs no server-side password KDF; the one exception is the first bootstrap-token login, which rotates the credential ungated (`handshake.rs:580-589`))
- updateUser → ticket invalidation (всех families)
- Restart warmup window
- **Multi-device family isolation:** device A refresh не invalidates device B
- **Race attack:** strict `>` comparison при tickets_invalid_before_ns

11.3. **Log redaction tests** (§4.3) — ✅ mandatory CI gate.

11.4. **Audit chain integrity tests** — ✅ verify chain HMAC across N entries + truncation detection.

11.5. **Constant-time tests** (best-effort) — ✅ synthetic timing для real-vs-fake user paths.

11.6. **Property-based tests (proptest)** — 🔵 **ROADMAP** (auth/resumption area).
The three invariants below (anti-downgrade, family isolation, AAD tampering) are
NOT yet implemented in `shamir-connect`/`shamir-server` — `proptest` is currently
a dev-dependency only of `shamir-tx`. Adding them is bounded scope (each is one
proptest strategy) but out of scope for the test-vector task that produced this
status update. Tracked as follow-up.
- Anti-downgrade invariants: random session bindings, assert смена `binding_mode` always rejected
- Family isolation: random multi-device scenarios, assert no cross-family interference
- AAD tampering: random byte mutations always rejected by GCM

11.7. **Pre-auth fuzzing (cargo-fuzz / AFL)** — 🔵 **ROADMAP.**
- Frame parsing на pre-auth path (≤ 4 KB)
- msgpack deserialization для auth_init, bootstrap_hello
- Должен быть memory-safe + reject all malformed inputs without panic

**Why deferred:** a real fuzz harness for the named target spans three crates
(`shamir-transport-tcp` framing + `shamir-server` handshake dispatch +
`shamir-connect` normalization) — it is not a single contained function.
`cargo-fuzz`/libFuzzer requires the **nightly** toolchain + address sanitizer,
but this workspace is deliberately pinned to **stable 1.93.0**
(`rust-toolchain.toml`) so the `clippy --workspace -D warnings` CI gate stays
deterministic; a nightly-only fuzz job is a new CI subsystem with toolchain-
divergence risk. Finally, a bounded 60-second smoke run without corpus seeding
and sanitizer instrumentation is decorative rather than a real fuzzing campaign.
Coverage that DOES exist today: RFC test vectors for the primitives
(`crypto_tests.rs`), the byte-exact vector suite (§11.1), and the integration
handshake flows (§11.2).

11.8. **Power-fail testing** для durability — 🔵 **ROADMAP.**
- Test на target storage backend (SQLite/sled/redb/fjall)

**Why deferred:** this requires a subprocess-kill harness (spawn a real server
process, SIGKILL at random points during fsync, restart, verify recovery) — a
substantial testing-infrastructure investment, not a documentation or
vector-generation task. `crates/engine/shamir-engine-tx/src/tests/recovery/recovery_tests`
already documents this as a Stage-7.rest TODO for the existing crash-recovery
test. Explicitly out of scope; tracked as dedicated follow-up.

11.9. **Unicode normalization test vectors** — 🟡 **PARTIAL (representative
coverage done; full conformance roadmap).**
- Pin Unicode version (15.1 для v1)
- Representative edge cases: ✅ covered — `crates/net/shamir-connect/tests/identity/integration_username_precis.rs`
  has 15 RFC-8265 cross-language vectors (width mapping, case-fold of ß/Σ, NFC
  composition, bidi/control/PUA/ZWJ rejection) PLUS 7 canonical NFC edge cases
  from Unicode `NormalizationTest.txt` categories (Hangul stability, Angstrom
  singleton rejection, partial composition with surviving mark, canonical
  ordering + composition, casefold-before-NFC, compatibility-char rejection).
- Cross-language consistency: Rust output == JS output for the representative
  set (the pinned bytes let a JS `String.normalize("NFC").toLowerCase()` impl
  check itself).
- **Full UTS46/PRECIS conformance test suite** — 🔵 ROADMAP: importing the
  upstream PRECIS/NormalizationTest corpus is a larger data-ingestion task;
  the representative set above is the pragmatic v1 middle ground.

---

## 12. Зависимости (Rust имплементация)

```toml
argon2 = "0.5"               # подтверждённая версия на момент v1 freeze
hmac = "0.12"
hkdf = "0.12"
sha2 = "0.10"
ed25519-dalek = { version = "2.1", features = ["zeroize"] }   # use verify_strict
subtle = "2.5"
zeroize = { version = "1.7", features = ["derive"] }
rmp-serde = "1.3"
unicode-normalization = "0.1"
precis-profiles = "0.1"
aes-gcm = "0.10"             # для resumption ticket
```

Browser deps — см. CLIENT_BROWSER.md §2.

Версии могут обновляться; spec обновляется только при breaking compat changes в библиотеках.

---

## 13. Optional Admin Command Schemas

Не security-критичны, поэтому не в AUTH_PROTOCOL.

### 13.1. `whoami`
```
Request:  { "whoami": {} }
Response: {
  "ok": {
    "user_id": bytes(16),
    "username": String,
    "roles": Vec<String>,
    "is_superuser": bool,
    "session_expires_at_ns": u64
  }
}
```

### 13.2. `listSessions`
```
Request:  { "listSessions": { "user": Option<String> } }   // None = own sessions; superuser может смотреть все
Response: {
  "ok": {
    "sessions": [
      {
        "session_id_prefix": bytes(8),
        "user": String,
        "transport": "tcp" | "ws",
        "binding_mode": u8,
        "ip_subnet": String,
        "created_at_ns": u64,
        "last_activity": u64
      }
    ]
  }
}
```

### 13.3. `serverInfo`
```
Request:  { "serverInfo": {} }
Response: {
  "ok": {
    "version": "1.0.0",
    "protocol_version": 1,
    "kdf_params_current": { ... },
    "supported_transports": ["tcp", "ws"]
  }
}
```

### 13.4. `revokeUserTickets`, `revokeAllTickets`, `revokeAllLockouts`, `rotateAuditChainKey`

**Не реализованы:** таких операций нет. Что есть вместо них — §5.

---

## 14. См. также

- **AUTH_PROTOCOL.md** — нормативный протокол
- **SECURITY_MODEL.md** — adversary model + threat coverage
- **SESSION_RESUMPTION.md** — активация, подписанные запросы, переподключение
- **TRANSPORT_TCP.md / TRANSPORT_WS.md** — transport bindings
- **ADMIN_UI_HOSTING.md** — removal notice: no HTTP admin UI (observability listener and native clients instead)
- **CLIENT_BROWSER.md** — browser SDK
- **../roadmap/ROADMAP.md** — future hardening
