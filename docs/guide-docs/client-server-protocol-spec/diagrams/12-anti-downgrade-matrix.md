# 12 — Anti-Downgrade Decision Matrix

Decision tables для reconnect + listener policy. Сюда же — compromise recovery actions.

## Reconnect matrix (SESSION_RESUMPTION §5)

`binding_mode` и Origin сессии неизменны.

| Сессия открыта | Новое соединение | Решение |
|---|---|---|
| `0x01` (TCP+TLS, native WSS) | `0x01` | ✅ |
| `0x02` (browser) | `0x02`, тот же Origin | ✅ |
| `0x02` (browser) | `0x02`, другой Origin | ❌ full login |
| `0x00` (plain TCP, IPC) | `0x00` | ✅ |
| любая | другой `binding_mode` | ❌ full login |

## Listener policy → binding_mode enforcement

| Listener config | Server requires `auth_init.binding_mode` | Channel binding value |
|---|---|---|
| `transport=tcp, profile=tls` | `0x01` | TLS exporter (32 bytes) |
| `transport=tcp, profile=plain` (loopback only) | `0x00` | bytes(32) zeros |
| `transport=ws, profile=tls` (endpoint /shamir/v1) | `0x01` | TLS exporter |
| `transport=ws, profile=tls_browser` (endpoint /shamir/v1/browser) | `0x02` | bytes(32) zeros |

**MUST:** Server rejects auth_init с `binding_mode` не в listener policy before challenge. Login proof verification не выполняет server-side password KDF. Reject = silent close.

**Browser endpoint protection:** `/shamir/v1/browser` requires `Origin` header (browser always sends per WS spec, native typically не шлёт). Native client случайно/злонамеренно подключающийся к browser endpoint → 400.

## Compromise Recovery Decision Matrix (SECURITY_MODEL §3 + IMPL §5)

| Что утекло | Severity | Действие |
|---|---|---|
| `server_secret` | 🟡 Medium | Rotate с overlap 7d (`server_secret_previous`) |
| `lockout_secret` (не реализовано) | 🟡 Medium | `revokeAllLockouts` + restart с new lockout_secret (clean slate trade-off) |
| `server_ed25519_priv` (не реализовано) | 🔴 Critical | (1) Kill switch `--identity-revoked` (2) Generate new keypair (3) **Force out-of-band re-pin all clients** (4) Audit forensics |
| `audit_chain_key` | 🟠 High | Rotate с overlap 30d. Compromised entries marked stale. Verify legacy через previous key. |
| Audit log truncation | 🟠 High | `last_audit_*` checkpoint detects при startup → operator интервенция |
| DB users snapshot (не реализовано) | 🟠 High | `revokeAllUserSessions` + force password rotation всем (out-of-band notification) |
| **Полный SystemStore** | 🔴 Critical | Полный teardown: новый server_meta, fresh keys, `superuser_ever_existed = false`, force re-bootstrap |
| Client password | 🟡 User-level | User меняет пароль (через self-service §12.5) |
| Client `known_hosts` | 🟡 Medium | Integrity MAC спасает; иначе re-pin out-of-band |
| Bootstrap token (в TTL) | 🟠 High (если activated) | TTL 1h спасает; alert на `bootstrap_used` event если source unexpected |
| Состояние браузерной сессии (XSS) | 🟡 Medium | Смена пароля или отзыв ключа (§12.4) |
| `previous_ed25519_priv` (during overlap) | 🟠 High | Emergency rotation (`--identity-revoked`), НЕ planned. Без emergency: orphan recovery (§6.5) даёт MITM окно |

## Bootstrap state invariants

```
PRE-BOOTSTRAP STATE:
  bootstrap_token_hash IS NULL
  superuser_ever_existed == false
  __system__/users пуст
  → ALLOWS first bootstrap

POST-BOOTSTRAP STATE:
  bootstrap_token_hash IS NULL  (consumed)
  superuser_ever_existed == true (PERSISTENT, never reset)
  superuser EXISTS in __system__/users
  → BLOCKS bootstrap (any future call → bootstrap_failed)

INVARIANT (always):
  superuser_ever_existed == true ⇔ bootstrap was successfully used at least once
  (corruption recovery: never auto-bootstrap if this flag is true,
   even if users пуст — manual investigate required)

LOST ADMIN:
  повторного bootstrap нет; POST-BOOTSTRAP STATE не меняется
  → офлайн recover-superuser (root / Administrator): новый токен одной
    учётной записи superuser, IMPLEMENTATION_GUIDE §5.6
```

## Identity rotation invariants

> Задуманный порядок. Команд отзыва и смены ключей из этой страницы
> (`revokeAll*`, `rotateServerIdentity`, `--identity-revoked`) нет; что есть —
> IMPLEMENTATION_GUIDE.md §5.

```
NORMAL STATE:
  current_priv, current_pub set
  previous_priv = NULL, previous_pub = NULL
  rotation_until_ns = NULL
  → rotateServerIdentity ALLOWED

ROTATION OVERLAP:
  current_priv, current_pub = NEW
  previous_priv, previous_pub = OLD  (kept for 7 days)
  rotation_until_ns = now + 7 days  (set at rotation time)
  → rotateServerIdentity REJECTED (rotation_in_progress_already)
  → auth_ok includes rotation_in_progress payload (orphan recovery)

POST-OVERLAP:
  Background task at rotation_until_ns:
  - zeroize previous_priv
  - previous_pub = NULL
  - rotation_until_ns = NULL
  → BACK TO NORMAL

EMERGENCY:
  --identity-revoked flag
  → kill switch (active sessions terminate)
  → no rotation_in_progress payload (orphan recovery DISABLED)
  → orphan clients see server_signature_invalid → manual re-pin out-of-band
```
