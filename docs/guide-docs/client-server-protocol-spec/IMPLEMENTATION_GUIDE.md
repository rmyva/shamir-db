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
  lockout_secret: bytes(32),                      // НЕ ротируется (lockout state survives)
  
  // Server identity
  server_ed25519_priv: bytes(32),
  server_ed25519_pub: bytes(32),
  server_ed25519_priv_previous: Option<bytes(32)>,    // zeroized после rotation_until_ns
  server_ed25519_pub_previous: Option<bytes(32)>,
  server_ed25519_rotation_until_ns: Option<u64>,      // overlap window end (HIGH-5: блокирует повторный rotateServerIdentity)
  
  // Resumption
  ticket_key: bytes(32),
  ticket_key_previous: Option<bytes(32)>,
  ticket_key_rotated_at_ns: u64,

  // API tokens (TOKEN_API.md §3)
  token_key: bytes(32),                           // HMAC key MAC-ов API-токенов; НЕ ротируется в v1 (§5.8)
  token_key_id: u8,                               // 1 в v1; входит в MAC-вход токена
  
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
- Shared LockoutStore cap: 8,192 pair slots including active locks, 64 per IPv4 /24 or IPv6 /64, 512 per IPv4 /16 or IPv6 /48. Evict unlocked pre-threshold pairs lowest-count then oldest: within each exhausted owner quota, or globally when only the table is full. Never evict active locks; if no candidate exists, drop new-pair accounting (TOKEN_LOGIN_HTTP §3).
- **[NORMATIVE] Reset on success**: при успешной auth соответствующая `(subnet, username_hash)` entry **немедленно удаляется** из `auth_failures` И `lockout_state` (если pre-threshold). Иначе legitimate user видит persistent backoff после typo. См. AUTH §5.2.5.

#### `lockout_state: DashMap<(subnet, username_hash), LockoutState>` [NORMATIVE]
```
struct LockoutState {
    locked_until: u64,
    fail_count_in_window: u32,
}
```
The shared bounded LockoutStore snapshots pair failures and active locks using `LockoutSnapshot { failures, lockouts, ... }` and rehydrates at boot. The existing native mechanism snapshots about every 60 seconds (`lockout.rs` snapshot persistence); this source description does not claim that the runtime already implements immediate threshold flush, nor weaken the durability requirements below. On load discard stale entries, enforce the same 8,192-global, 64-base-prefix and 512-parent caps, loading active locks first, then highest-count failure pairs; drop overflow. A failure and active lock with the same pair key occupy one charged slot. HTTP pending handshakes are volatile and are not restored.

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

#### `consumed_counters: DashMap<(user_id, ticket_family_id), u64>` [NORMATIVE]
last_consumed `family_counter` per ticket lineage (см. SESSION_RESUMPTION §6.2).

**SYNCHRONOUS DURABLE persist** перед `resume_ok` reply — **не** batched. "Durable" =:
- POSIX `fsync` после write
- SQLite backend: `PRAGMA synchronous=FULL` + WAL + checkpoint OR `PRAGMA synchronous=EXTRA`
- sled/redb/fjall: equivalent flush-and-sync
- ext4: mount option `barrier=1` (default modern, проверять)
- xfs/btrfs: equivalent write barriers
- **Power-fail testing required** для valid implementation (release blocker per IMPLEMENTATION_GUIDE §11)

См. SESSION_RESUMPTION §10.2 для motivation. **Not batched** потому что batched flush откатывает counter при crash → ticket replay window.

#### `bootstrap_token_files: DashMap<path, expires_at_ns>`
Tracking outstanding bootstrap token files для GC (см. §1.4).

#### `sessions: DashMap<session_id, Arc<Session>>`
Session state — AUTH_PROTOCOL §7.2. Не персистентны. GC каждую минуту.

### 1.4. Restart warmup [NORMATIVE]

В первые 60 секунд после старта server applies глобальный rate limit `RATE_LIMIT_AUTH_INIT_PER_SUBNET / 4 = 2.5/sec` пока in-memory state warmup'ится из persisted snapshots. Закрывает restart-replay window для distributed attackers.

### 1.5. Memory quotas [NORMATIVE]

Помимо `PER_SESSION_MEM = 64 MB` (AUTH §7.4):

- `MAX_TOTAL_SESSION_MEM_PER_SUBNET = 256 MB` — здесь описан **проектный** cap на (input + output буферы + parsed query state) для всех sessions от одного subnet (/24 IPv4, /64 IPv6). В коде его нет: ни настройки, ни учёта памяти по подсетям, ни native-обработчика, который отклонял бы новые sessions из подсети с `server_busy`. Не рассчитывайте на этот путь.
- Backpressure policy «при 75% от cap отклонять non-critical operations и слать `Retry-After` header» также **не реализована**: такого живого поведения нет ни на одном listener.
- `argon2_concurrent_max` (semaphore capacity) рекомендуется derive from RAM: `floor(available_ram_mb / (kdf_defaults.memory_kb / 1024 × 2.5))`. Valid range 1..=1024, default 64 (configured, not a hardcoded auth cap). Он ограничивает **только server-side SCRAM derivations при user creation** — login proof-verify не берёт permit.

### 1.6. known_hosts.bin fallback encryption (NORMATIVE для headless deploy)

Когда OS keychain недоступен (headless server, embedded), `local_key.bin` fallback (см. §7) хранится в `~/.shamir/local_key.bin` chmod 600. **Encryption обязательна:**

- Default: encrypted с пользовательской passphrase через `scrypt` (N=2^17, r=8, p=1) → AES-256-GCM. Passphrase запрашивается интерактивно при первом запуске; хранится в memory keyring/agent для последующих.
- Alternative: `--local-key-file <path>` injected via env var or external secrets manager (Vault, Doppler).
- Plain `local_key.bin` (без encryption) — **только** с `--insecure-local-key` flag и audit warning при каждом запуске.

---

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
bootstrap_token_ttl_ns = 3_600_000_000_000     # default 1 час (60·60·1e9 nanos), min 300s=3e11, max 24h=8.64e13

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
allow_browser_ticket_upgrade = true     # false = browser ticket НЕ может быть resumed в native
disable_tofu_in_production = false      # true = клиенты MUST использовать out-of-band pin

# Memory budgets [NORMATIVE]
[limits]
per_session_mem_mb = 64
max_total_session_mem_per_subnet_mb = 256
max_connections_per_ip = 100

# Resumption behavior
[resumption]
disable_plain_ticket_upgrade = false    # true = plain ticket НЕ может resume в TLS transport
                                         # (мнемоника: plain → stronger transport blocked)
                                         # false (default) = embedded handoff OK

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

[admin_ui]
enabled = true
addr = "0.0.0.0:7335"
allowed_origins = ["https://admin.example.com"]
```

#### Bootstrap token output options

> **Status legend** (same as §11 below): **✅ DONE** — implemented and
> wired into the live boot path. **🔵 ROADMAP** — not implemented; only
> the mode(s) marked DONE exist in the tree today.

- `file:<path>` — **✅ DONE.** The only output mode implemented today.
  `shamir-server` (`crates/server/shamir-server/src/bootstrap.rs`,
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
- (b) Использовать `--regen-bootstrap` flag через CLI с предзаготовленными credentials, ИЛИ
- (c) Pre-provision admin user через CLI tool (не через wire protocol)

Operational note: pure-plain embedded deployments — это explicit limitation v1. v1.1+ может добавить unix-socket-based bootstrap с file-permission-based authority.

### 2.3. Browser-only deployment warning

Если `[admin_ui].enabled = true` AND нет ни одного `[[listener]]` с `profile = "tls"` (native) — server warning при старте: "browser endpoint без native peer — admin клиенты forced на binding_mode=0x02 (ослабленный режим)". Не блокер, но привлекает внимание.

### 2.4. Token listeners (`kind: http`) [NORMATIVE]

Один listener обслуживает токен-REST и токен-WebSocket (TOKEN_API.md §1). Он **не** имеет `profile`/`binding_mode` (SCRAM на нём нет): `profile` обязателен для `tcp|ws|unix` и отсутствует для `http`; `tls` обязателен для `http` и отвергается для остальных видов. Каналы — произведение `tls` и `endpoints`:

```
listeners: [
    {
        kind: http
        addr: 127.0.0.1:7340
        tls: false                        # каналы 1 и 2, только loopback
        endpoints: [rest, ws]             # по умолчанию оба
    }
    {
        kind: http
        addr: 0.0.0.0:7341
        tls: true                         # каналы 3 и 4; верхнеуровневый tls: { cert_path, key_path }
        endpoints: [rest, ws]
        max_request_body_bytes: 16777216
        browser_origin_allowlist: []      # существующее поле: проверка Origin при WS upgrade
        allow_self_signed: false          # не-loopback TLS без CA-сертификата: только true, SPKI-pin печатается при старте
        allow_plaintext_remote: false     # только tls: false
        allow_plaintext_write: false      # только tls: false
        trusted_proxies: []               # CIDR прокси, чей X-Forwarded-For учитывается
    }
]
tokens: {
    max_ttl_days: 365
    default_ttl_days: 30
    max_per_user: 20
    allow_self_service: true              # false: токены выдают только superuser
    max_sockets_per_token: 8
    max_sockets_per_owner: 32
    session_max_age_hours: 24
}
```

Server при старте **проверяет** и fails если: `tls: false` AND `addr` не loopback AND `allow_plaintext_remote != true`; `allow_plaintext_*` при `tls: true`; `tls: true` AND `addr` не loopback AND сертификат автосгенерирован AND `allow_self_signed != true`; `0.0.0.0`/`::` с `tls: false` без `allow_plaintext_remote`. Точные имена ключей уточняются в задаче TOKEN-T6 вместе с `deploy/server.example.ktav`; семантика фиксируется здесь и в TOKEN_API.md §11.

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

> **Состояние реализации:** набор ниже — целевой v1-минимум. На сегодня в durable HMAC-chained audit-лог (`AuditChainWriter`) wired **только категория Auth lifecycle** (единственный append call site — `crates/server/shamir-server/src/connection/handshake.rs`). Остальные категории (Bootstrap, Lockout, User management, Sessions, Resumption, Rotation, Revocation) durable-аудит пока не попадают — для них существует только эфемерный `log`/`tracing` и in-memory `AuditSink` (`InMemoryAuditSink`, используется в тестах). Мост `AuditSink` → `AuditChainWriter` и append call sites для этих категорий — planned improvement (P1); см. release-audit report 03 (capability-matrix row 1b).

**Auth lifecycle:** `auth_success` (sampled), `auth_failed` (rate-limited 1/мин per (subnet, user)), `auth_aborted` (sampled).

**Bootstrap:** `bootstrap_used`, `bootstrap_regen`, `bootstrap_token_file_orphan_cleaned`.

**Lockout:** `lockout_triggered`, `lockout_released`, `revoke_all_lockouts`.

**User management:** `user_created`, `user_deleted`, `roles_changed`, `password_changed`, `kdf_params_upgraded`.

**Sessions:** `kick_session`, `session_evicted{reason}`.

**Resumption:** `resumption_used` (sampled), `resumption_replay_detected` (always), `resumption_downgrade_blocked` (always).

**Rotation:** `rotate_server_identity`, `rotate_server_secret`, `rotate_ticket_key`, `rotate_audit_chain_key`.

**Audit integrity:** `audit_chain_verify_failed` (startup truncation/tamper detection).

**Revocation:** `revoke_user_tickets`, `revoke_all_tickets`.

**API tokens (TOKEN_API.md §13):** `api_token_created`, `api_token_revoked`, `api_token_user_revoked`, `api_token_auth_failed`, `api_token_exposed`. Запись содержит `id` токена (если известен), владельца (только после успешной проверки MAC), канал и подсеть, **никогда** секрет или MAC; пишется вне пути ответа. Добавляется `api_token_exposed` (`read_write` токен отвергнут на удалённом plaintext listener-е). `api_token_auth_failed` для malformed и unknown-id **агрегируется по подсети и сэмплируется** (запись без аутентификации иначе усиливает запись на диск); неудачи с известным `id` пишутся по правилам rate limit.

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

`rotateAuditChainKey` admin command:
1. `audit_chain_key_previous = current; current = random(32); audit_chain_key_rotated_at = now`
2. Через 30 дней background task: `audit_chain_key_previous = NULL`
3. Verify legacy entries (issued под previous): tooling пробует current, потом previous
4. Audit event `rotate_audit_chain_key`

#### Verify tooling

Out-of-band binary `shamir-audit-verify` читает `__system__/server_meta` (`audit_chain_key{,_previous}`, `last_audit_*`) + `audit_log` файл, replays HMAC chain entry-by-entry, reports first mismatch и truncation status.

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
- `ticket` plain или wire format
- API-токен целиком (`shk1.<id>.<secret>`), его `secret`, `mac` и значение заголовка `Authorization` (допустим только `id`)
- `token_key`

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

### 5.1. server_secret leaked

1. Generate new: `new_secret = random(32)`
2. Atomic update: `server_secret_previous = current; server_secret = new; server_secret_rotated_at = now`
3. Через 7 дней background task: `server_secret_previous = NULL`
4. Audit event `rotate_server_secret`

### 5.2. server_ed25519_priv leaked (TIME-CRITICAL)

1. **Kill switch:** server config `--identity-revoked` → server отвечает только generic auth failures. Active sessions terminate.
2. Generate new keypair.
3. Set `previous = current; current = new; rotation_until = now + 7 days`.
4. Restart server (`--identity-revoked` → off).
5. Через активные сессии broadcast `identity_rotation` (см. AUTH §12.2).
6. **Force out-of-band re-pin** для всех клиентов (announcement через email / pager).
7. Через 7 дней `previous = NULL`.

### 5.3. lockout_secret leaked

`lockout_secret` ротация **не делается обычно** (lockout state ключи зависят от него, ротация = orphan state). При compromise:
1. `revokeAllLockouts` admin command (clears in-memory + persisted lockout state)
2. Generate new `lockout_secret`
3. Restart (новые fail counts с новыми ключами)

Trade-off: атакующий получает clean slate (50 attempts заново). Acceptable если лучше чем продолжать с compromised secret.

### 5.4. DB users snapshot leaked

1. Force re-auth всем: `revokeAllUserSessions` + `revokeAllTickets` (закрывает existing sessions, форсит SCRAM на всех)
2. Out-of-band notification всем: смените пароль (через self-service §12.5 AUTH)
3. Audit для potential data exfil
4. Rate-limit increased temporarily
5. Не trigger полного teardown (Argon2id offline brute = годы для 12+ char паролей)

(`expire_password_now` flag в `updateUser` запланирован v1.1 — требует поля `password_must_change` в user record + handling в auth_ok flow. Сейчас mass session revocation + user notification.)

### 5.5. Full SystemStore compromised — полный teardown

1. Stop server
2. Generate fresh `server_meta`: новые secrets, ed25519, ticket_key, audit_chain_key, `superuser_ever_existed = false`
3. Backup users (если хочется сохранить usernames + stored_keys для force change); опционально wipe
4. Restart → bootstrap re-enable
5. Out-of-band announcement
6. Audit forensics

### 5.6. Lost admin password

`shamir-server --regen-bootstrap --confirm` (требует stop сервера + физический доступ + флаг + stdin confirmation phrase):

1. Generate новый `bootstrap_token`, `superuser_ever_existed` остаётся `true`
2. Output token per `bootstrap_token_output` config
3. Audit event `bootstrap_regen`
4. Restart → operator делает re-bootstrap для нового admin
5. Operator manually удаляет старого locked-out admin (если есть)

### 5.7. Backup restore (counter rollback prevention) — MANDATORY

При restore SystemStore из backup `consumed_counters` могут откатываться → ticket replay window. **Mandatory recovery step:**

1. Restore SystemStore из backup
2. **Перед** start сервера: `shamir-server --revoke-all-tickets-on-start` flag
3. Server при старте инвалидирует `ticket_key` (rotates без overlap, `ticket_key_previous = NULL`)
4. Audit event `revoke_all_tickets{reason="backup_restore"}` записан
5. Все клиенты делают full re-auth (~2с Argon2id, acceptable для recovery scenario)
6. После — нормальная работа

Документировать в operations runbook: **"Любой backup restore SystemStore = mandatory revokeAllTickets"**.

Аналогично — при disk corruption suspected, replication failover, OS reinstall с restored data dir.

**API-токены при restore.** `shamir-server restore` вызывает `invalidate_all_tickets` (`sync/durability/restore.rs`): `tickets_invalid_before_ns` каждого пользователя повышается до `now`. Проверка токенов использует тот же порог (TOKEN_API.md §5), поэтому токены, созданные до восстановления, перестают действовать, отозванные токены не воскресают. При restore из недоверенной копии дополнительно выполняется `shamir-server token revoke-all` (§5.8).

### 5.8. `token_key` или резервная копия `server_meta` утекла

`token_key` в v1 **не ротируется** (ротация потребовала бы схемы нескольких ключей; `key_id` и `format_version` уже входят в MAC-вход, поэтому такая схема добавится без смены формата токена).

1. Остановить сервер, выполнить `shamir-server token revoke-all`: команда отзывает все токены (аудит `api_token_user_revoked` на каждого владельца) и **генерирует новый `token_key`** (единственный способ смены ключа; старые токены всё равно отозваны).
2. Запустить сервер, владельцы выпускают токены заново (`CreateApiToken`).
3. Если утёк весь `server_meta`, применяется §5.5.

Для подделки токена одного `token_key` недостаточно: нужна ещё запись в хранилище токенов, потому что проверка ищет `id` в хранилище.

### 5.9. Утёк один токен

1. Владелец (или superuser) вызывает `RevokeApiToken`; без доступа к серверу — офлайн `shamir-server token revoke <id>`.
2. Отзыв эффективен для следующего запроса, закрывает живые WebSocket-сокеты токена (close `4011`) и снимает подписки (TOKEN_API.md §10).
3. Если утечка вероятно коснулась нескольких токенов пользователя: `RevokeUserTokens` или `token revoke-user`.
4. Смена пароля владельца также отзывает все его токены.

---

## 6. Observability — Metrics

Prometheus-style. Фактически отдаётся observability-listener-ом (`observability.addr`, по умолчанию `127.0.0.1:9090`, маршрут `/metrics`; не-loopback требует `allow_public_metrics`). Маршрут `/admin/metrics` с `Bearer <admin_session>` относится к нереализованному admin-эскизу (ADMIN_UI_HOSTING). Токен-listener метрик не отдаёт.

### 6.1. Counters

- `shamir_auth_init_total{result, transport}`
- `shamir_auth_complete_total{result, transport}`
- `shamir_lockouts_total`
- `shamir_bootstrap_attempts_total{result}`
- `shamir_session_created_total{transport}`
- `shamir_session_evicted_total{reason, transport}` (logout|idle|max_age|kicked|max_sessions_lru|disconnect)
  - **Note:** `disconnect` reason — после 5s grace окна без resumption (AUTH §7.7)
- `shamir_resumption_used_total{result}` (ok|expired|invalid|downgrade_blocked|replay)
- `shamir_frame_oversized_total{transport}`
- `shamir_admin_command_total{command, result}`
- `shamir_audit_chain_verify_failures_total`
- `shamir_token_auth_total{channel, result}` (`channel`: `rest`|`ws`; `result`: ok|invalid|expired|revoked|owner_invalid|channel_denied|plaintext_denied|rate_limited; `invalid` объединяет malformed, unknown id и неверный MAC). Меток с токеном или владельцем нет.
- `shamir_argon2_busy_refusals_total` — **counter** (не gauge): по одному отказу user-creation derivation на admission сверх `2 × capacity`, истечение permit-wait deadline (3 s от admission), сбой чтения часов или невозможность вычислить deadline при admission (fail closed). Счётчик отмечает отказ, даже если клиент не получил ответ.

### 6.2. Histograms

- `shamir_auth_duration_seconds{transport}`
- `shamir_handshake_state_lifetime_seconds`
- `shamir_resumption_fsync_latency_seconds` — alert если p99 > 100ms (recommend NVMe или WAL group-commit)
- `shamir_audit_log_append_latency_seconds`
- `shamir_token_request_duration_seconds{endpoint}` (`endpoint`: `rest`|`ws`)

### 6.3. Gauges

- `shamir_active_sessions{transport}`
- `shamir_argon2_permits_available` — число свободных permits на момент scrape; значения могут кратковременно быть оценочными из-за optimistic acquire и клампинга. `capacity − available` — оценка числа работающих derivations, не точный holder count (optimistic decrement может временно скрыть свободный permit до восстановления инкрементом).
- `shamir_argon2_permits_capacity` — configured `argon2_concurrent_max`
- `shamir_auth_failures_tracked_keys`
- `shamir_token_active_ws` — активные токен-сокеты
- `shamir_token_listener_plaintext_remote` — 1, если есть токен-listener с `allow_plaintext_remote`

### 6.4. Suggested Alerts

- Lockout rate spike: `rate(shamir_lockouts_total[5m]) > baseline × 3`
- Argon2 creation-gate refusals: `increase(shamir_argon2_busy_refusals_total[5m]) > 0` (user-creation derivations refused by the admission cap, permit-wait deadline, clock read failure or deadline-calculation failure; **ordinary login (proof verification) takes no Argon2 permit at all** — it runs no server-side password KDF; only the first bootstrap-token login rotates the credential (`handshake.rs:580-589`), and that rotation is ungated. Post-auth per-session in-flight-slot `server_busy` is not counted)
- Identity rotation: `increase(shamir_admin_command_total{command="rotateServerIdentity"}[1h]) > 0`
- Bootstrap usage anomaly: `shamir_bootstrap_attempts_total > 1`
- Resumption downgrade: `rate(shamir_resumption_used_total{result="downgrade_blocked"}[5m]) > 0`
- Audit chain corruption: `shamir_audit_chain_verify_failures_total > 0`
- Resumption fsync slow: `histogram_quantile(0.99, shamir_resumption_fsync_latency_seconds) > 0.1` — рекомендация мигрировать на NVMe или включить WAL group-commit
- TOFU consent usage in production: `rate(shamir_admin_command_total{command="accept_new_host"}[1h]) > 0` — если `disable_tofu_in_production = true`, должно быть 0
- Clock skew: `abs(time() - shamir_last_observed_time) > 5` — manual `revokeAllTickets` recommended

---

## 7. known_hosts (Native Client) [NORMATIVE]

Клиент: `~/.shamir/known_hosts` + `~/.shamir/known_hosts.mac`.

Format `known_hosts`:
```
host:port  base64url(SHA256(server_pub_key))  added_at_ns
```

`known_hosts.mac` = HMAC-SHA256(`local_key`, file_content).

`local_key` хранится в (priority order):
- macOS: Keychain (Service: "ShamirDB", Account: "known-hosts-mac")
- Linux: freedesktop secret-service (D-Bus)
- Windows: Credential Manager
- Headless: `~/.shamir/local_key.bin` encrypted (см. §1.6)

При чтении:
1. Если `local_key` недоступен → **fail-closed**, требовать out-of-band pin
2. Verify `MAC == HMAC(local_key, file_content)` — constant-time
3. Mismatch → **fail-closed**
4. При file replace (rotation): atomic rename + новый MAC

При несовпадении owner / permissions → **fail-closed**.

### 7.1. Server Identity Rotation — известные клиенты

Когда сервер выполняет `rotateServerIdentity` (AUTH §12.2), клиенты получают `identity_rotation` event в активной сессии. Procedure:

1. Клиент проверяет `signed_by_old` против currently pinned `old_pub`
2. Если valid: client SHOULD prompt user (interactive CLI) с информацией:
   - Old pin: `base64url(SHA256(old_pub))`
   - New pin: `base64url(SHA256(new_pub))`
   - Transition until: `<timestamp>`
3. На user confirmation: atomic update known_hosts entry для host:port
4. Recompute MAC, persist
5. Если non-interactive (CLI script): **fail-closed**, требовать manual `--pin <new>` для следующего подключения

Audit event `client_known_hosts_updated` (если client logging включён).

### 7.2. TOFU production hardening

Server config `[strict] disable_tofu_in_production = true`:
- Server возвращает `tofu_disabled` warning в auth_ok если клиент использовал `--accept-new-host` (по протоколу: client SHOULD signal но это honor-system)
- Audit event `tofu_consent_used` записан с user, ip, timestamp
- Operators могут alert на любое появление этого event

Client side: `--accept-new-host` flag всегда печатает loud stderr warning + audit-grade log entry даже без server hint.

---

## 8. SystemStore Atomicity Requirements [NORMATIVE]

8.1. Все записи `__system__/*` — single-record atomic (rename-into-place / sqlite WAL / engine txn).

8.2. Cross-record updates — single transaction:
- bootstrap (create admin + invalidate token + set superuser_ever_existed)
- updateUser (update record + tickets_invalid_before + kick sessions)
- rotateServerIdentity (update keypair + start transition window + audit)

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

TOKEN_API.md версионируется независимо (v1, `format_version = 1`) и **не расширяет** эти enum: токен-сессии различаются серверным полем `origin`, которое не попадает в `auth_message` и на wire; аудит и метрики сами отображают `origin` в строки.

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
- Full WS native auth + resume
- Browser path (binding_mode=0x02) auth + resume в same tier
- Cross-transport same-tier resumption (TCP↔WS)
- Anti-downgrade resumption rejection
- Bootstrap: **✅ DONE** for `file:<path>` mode — token TTL (24h boot-time
  sweep) and file/record cleanup on first successful login are covered by
  `crates/server/shamir-server/tests/bootstrap_token_lifecycle_e2e.rs` (e2e) plus
  `crates/server/shamir-server/src/tests/server_meta_tests.rs` and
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
- Anti-downgrade invariants: random ticket params + random session params, assert downgrade always rejected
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
- Resume → kill -9 server во время fsync → restart → assert ticket cannot replay
- Test на target storage backend (SQLite/sled/redb/fjall)

**Why deferred:** this requires a subprocess-kill harness (spawn a real server
process, SIGKILL at random points during fsync, restart, verify recovery) — a
substantial testing-infrastructure investment, not a documentation or
vector-generation task. `crates/engine/shamir-engine/src/tx/tests/recovery_tests.rs:364`
already documents this as a Stage-7.rest TODO for the existing crash-recovery
test. Explicitly out of scope; tracked as dedicated follow-up.

11.9. **Unicode normalization test vectors** — 🟡 **PARTIAL (representative
coverage done; full conformance roadmap).**
- Pin Unicode version (15.1 для v1)
- Representative edge cases: ✅ covered — `tests/integration_username_precis.rs`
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

Schemas очевидны из имени; semantic см. в AUTH_PROTOCOL §12, SECURITY_MODEL §3, IMPLEMENTATION_GUIDE §5.

---

## 14. Get-or-create: insert with on_conflict select

`InsertOp` gains one **optional** field:

```json
"on_conflict": { "target": ["name"], "action": "select" }
```

`target` is an array of field names, `action` currently has the single value
`"select"`. The field is
`#[serde(default, skip_serializing_if = "Option::is_none")]` — **absent =
today's insert, byte-for-byte**. Builders: Rust
`write::insert(...).on_conflict_select(["name"])`, TypeScript
`write.insert(...).onConflictSelect(['name'])`.

### 14.1. Validation [NORMATIVE]

- `target` MUST be **exactly** the field set of a unique index (or a unique
  schema field) of the table; otherwise the server rejects the op.
- Every record in the op MUST carry the target fields.
- `on_conflict` together with pass-through `records_idmsgpack` is
  **rejected**; clients MUST keep an `on_conflict` insert on the `values`
  channel.

### 14.2. Semantics [NORMATIVE]

- A record whose target already exists returns the **EXISTING** row and
  writes nothing (no data, no index, no WAL).
- Otherwise the record is inserted as by a plain insert.
- Duplicates of one target value inside one op resolve to the **first**
  record's row.
- `affected` counts only inserted rows.
- Returned rows keep **input order**.
- Non-interactive (implicit) execution: a concurrent insert of the same new
  target is closed by a **bounded server-side retry**, so every caller gets
  the **same id**. The same retry also makes a concurrent `upsert` of one
  new key on a unique index succeed for every caller.
- Explicit interactive transaction: a concurrent winner makes this
  transaction's commit fail with `unique_violation`.

### 14.3. Comparison with `upsert`

| | `upsert` (SET op) | `insert … on_conflict select` |
|---|---|---|
| SQL analogue | `ON CONFLICT … DO UPDATE` | `ON CONFLICT … DO SELECT` (return existing) |
| Conflict resolution | overwrite with the new value | return the existing row, write nothing |
| Key model | key field (`SetOp.key`) | unique-index field set (`target`) |

---

## 15. См. также

- **AUTH_PROTOCOL.md** — нормативный протокол
- **SECURITY_MODEL.md** — adversary model + threat coverage
- **SESSION_RESUMPTION.md** — ticket protocol
- **TRANSPORT_TCP.md / TRANSPORT_WS.md** — transport bindings
- **ADMIN_UI_HOSTING.md** — admin UI delivery
- **TOKEN_API.md** — REST и WebSocket по API-токену
- **CLIENT_BROWSER.md** — browser SDK
- **../roadmap/ROADMAP.md** — future hardening
