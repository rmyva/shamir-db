# Transport: WebSocket

Только SCRAM WebSocket требует `wss://`; plain SCRAM WS удалён в v1.

## 1. Профили

| Профиль | URI | binding_mode | Endpoint |
|---|---|---|---|
| `ws+tls` (native) | `shamir+ws://...` over `wss://` | `0x01` (tls_exporter) | `/shamir/v1` |
| `ws+tls_browser` | `shamir+ws://...` over `wss://` | `0x02` (tls_no_export) | `/shamir/v1/browser` |

Server **two listeners на разных endpoints/портах**: native клиенты подключаются к `/shamir/v1`, browser-клиент — к `/shamir/v1/browser`. Endpoint определяет policy `binding_mode`. **Никакого UA-detection.**

Native клиент пытающийся `/shamir/v1/browser` → допустим (но downgrade), browser пытающийся `/shamir/v1` → fail на handshake (нет TLS exporter API).

## 2. WebSocket Setup

2.1. WS subprotocol negotiation: клиент шлёт `Sec-WebSocket-Protocol: shamir-v1`. Сервер confirm same. Mismatch → 400.

2.2. WS binary frames только. Text frames → close 1003 (`unsupported data`).

2.3. **Только msgpack** wire encoding. Legacy text-encoding canonical удалён в v1.

2.4. **TLS 1.3 0-RTT запрещён** для WSS (сервер не должен принимать early data). Same as TCP+TLS (TRANSPORT_TCP §3.5) — защита от replay 0-RTT данных + forward secrecy.

## 3. Channel Binding

| Endpoint | binding_mode | tls_exporter_or_zeros |
|---|---|---|
| `/shamir/v1` | `0x01` | TLS-Exporter `EXPORTER-ShamirDB-AUTH-v1` (32 bytes) |
| `/shamir/v1/browser` | `0x02` | bytes(32) zeros |

`binding_mode = 0x02` явно сигнализирует "TLS присутствует, но клиент не имеет API для exporter — browser path". Это **policy decision**, embedded в auth_message → MITM не может switch без поломки proof.

Browser-mode security trade-offs — см. SECURITY_MODEL §4.9 + CLIENT_BROWSER.md §4.

## 4. Connection Lifecycle (SCRAM handshake v2 only)

For full SCRAM, the server accepts only `auth_init.version = 2`. A v1 hello
is rejected before user lookup or Argon2id; the connection closes after
`auth_init` without application bytes or a typed error. The v2 client requires
an exact 9-element challenge and validates its shape, signature, and KDF bounds
before Argon2id. A configured pin or valid anchored rotation chain is checked
before proof; without a pin, TOFU pin capture waits until final `auth_ok`
verification. Any challenge identity mismatch closes without password-derived
application bytes. After proof, it verifies `server_signature`, requires
`auth_ok.server_pub_key` to match the verified challenge key, and verifies the
final `identity_sig`.


```
HTTP GET /shamir/v1{,/browser} + Upgrade: websocket + Sec-WebSocket-Protocol: shamir-v1
  ▼
WS open (binary)
  ▼
auth_init (binary message 1, version=2)
  ▼
challenge (binary message 2, exact 9-element v2 array)
  ▼
client checks challenge signature and KDF bounds; configured pin / chain (if any) before Argon2id
  ▼
client_proof (binary message 3)
  ▼
auth_ok (binary message 4): verify server_signature, key continuity, and final identity_sig
  ▼
[active session]
  ▼
WS close 1000
```

## 5. Session Frame Format

Идентично TRANSPORT_TCP §6: подписанный запрос (SESSION_RESUMPTION §4) и кадры сервера, каждый в
одном binary WS message.

## 6. Close Codes

| Code | Meaning |
|---|---|
| 1000 | Normal closure (client close / session ended) |
| 1002 | Protocol error (malformed binary message) |
| 1003 | Unsupported data (text frame received) |
| 1008 | Policy violation (rate limit, lockout) |
| 1009 | Message too large |
| 1011 | Server error |
| 4000 | `authentication_failed` |
| 4001 | Reserved for unsupported SCRAM handshake versions; not sent. V1 is rejected before user lookup or Argon2id, then closed after `auth_init` without application bytes. |
| 4002 | `server_busy` (reserved; no live native SCRAM handshake producer today — the Argon2 gate refuses only post-auth at user creation) |
| 4003 | `heartbeat_timeout` |

## 7. Heartbeat

The server sends a Ping with an opaque 8-byte payload every 30 seconds. A Pong counts only when its payload matches the latest Ping; the 10-second deadline begins after that Ping has been written. If no matching Pong arrives while the reader is reading the socket, the server sends Close 4003 (`heartbeat_timeout`) and drops the socket. Pongs do not reset the authenticated idle timer. This does not change the v2-only SCRAM handshake.



Не заменяет SESSION_IDLE_TTL (30 минут) — это для detection мёртвого TCP без RST.

## 8. Frame Size Limits

Для SCRAM WS пределы как TCP: pre-auth `≤ 4 KB`, data `≤ 16 MB`, превышение → `1009`.

## 9. Origin Header

9.1. Browser ВСЕГДА шлёт `Origin` (per WS spec). Native клиенты обычно НЕ шлют.

9.2. Server policy per endpoint:

**`/shamir/v1/browser` (browser endpoint):**
- `Origin` **REQUIRED**. Отсутствие → 400.
- Mismatch с `allowed_origins` → 403.
- Защита от downgrade: native клиент без Origin **не может** случайно/злонамеренно попасть в browser-mode endpoint. (Browser всегда шлёт Origin per spec, поэтому требование не блокирует legitimate browsers.)

**`/shamir/v1` (native endpoint):**
- `Origin` optional.
- Если присутствует — match с `allowed_origins` (deployment браузерного клиента может share origin).
- Если отсутствует — допустим (native client).

Никакого `--no-origin-check` flag.

9.3. Записи allowlist проверяются при старте.

| Запись | Решение | Причина |
|---|---|---|
| `https://host[:port]` | принимается | — |
| `http://` с не-loopback хостом, в том числе wildcard | отказ, сервер не стартует | страницу, отданную по plain HTTP, переписывает любой участник сети, и она говорит с сервером от имени разрешённого Origin |
| `https://*.<одна метка>` (`https://*.com`) | отказ | wildcard над доменом верхнего уровня совпадает с чужими сайтами; исключения — частные суффиксы `localhost`, `local`, `internal`, `test` |
| `http://` с loopback-хостом (`localhost`, `*.localhost`, `127.0.0.0/8`, `[::1]`) | принимается, одно предупреждение при старте | безопасно только для страницы, отданной на самой машине клиента |
| `https://*.example.com` | принимается, одно предупреждение при старте | доверяет каждому поддомену, включая захваченный |

Многосоставные публичные суффиксы (`*.co.uk`) не распознаются: списка публичных суффиксов в сервере нет.

## 10. Test Checklist

- A v1 SCRAM hello is rejected before user lookup or Argon2id, then closed after `auth_init` without WebSocket application bytes or a typed error.
- WS upgrade + auth round-trip native (`/shamir/v1`)
- WS upgrade + auth round-trip browser (`/shamir/v1/browser`)
- Text frame на binary endpoint → close 1003
- Origin missing на browser endpoint → 400 (browsers всегда шлют Origin)
- Origin mismatch → 403
- Heartbeat dead detection
- Reconnect: tcp+tls ↔ native ws works; browser ↔ native is refused; another Origin is refused
- Audit event содержит `transport: "ws"`
