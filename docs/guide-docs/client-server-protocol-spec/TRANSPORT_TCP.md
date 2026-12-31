# Transport: TCP

## 1. Профили

| Профиль | URI | binding_mode | Использование |
|---|---|---|---|
| `tcp+tls` | `shamir+tcp://...` | `0x01` (tls_exporter) | Default, prod |
| `tcp+plain` | `shamir+tcp://...?plain=1` | `0x00` (none) | **Только** in-process embedded mode и dev-loopback. Production deployments — TLS only. |

`tcp+plain` требует (см. IMPLEMENTATION_GUIDE §2.2):
- Server config `profile = "plain"` AND `allow_plain = true`
- Server bind addr в strict whitelist:
  - IPv4: `127.0.0.0/8`
  - IPv6: `::1` (single, не subnet)
  - Unix domain socket
- `0.0.0.0` или `::` (any-bind) → **NEVER allowed**, server fails старт
- Клиент явно `?plain=1` в URI

**Embedded mode рекомендация:** Unix domain socket / Windows Named Pipe (path-based file permissions = auth boundary) предпочтительнее plain TCP. См. [`TRANSPORT_UNIX.md`](TRANSPORT_UNIX.md).

## 2. Framing

Length-prefixed msgpack:
```
[length: u32 BE][msgpack: length bytes]
```

- Empty frame (length=0) — graceful close
- До активации сессии сервер принимает `length ≤ MAX_PRE_AUTH_FRAME = 4 KB`, после неё
  `length ≤ MAX_FRAME_SIZE_DATA = 16 MB`
- Ответ с session grant — первый кадр сервера, который может быть больше 4 KB; до него
  клиенту стоит держать предел 4 KB
- Frame too large → TCP close без reply. Это о кадре клиента. Ответ или событие, которое не
  помещается в кадр, сервер не отправляет, и соединение работает дальше: запрос получает
  `result_too_large`, страница курсора — `cursor_page_too_large`
  ([CURSORS.md](CURSORS.md) §6), подписка — см. [SUBSCRIPTIONS.md](SUBSCRIPTIONS.md) §9.
  Конверт ответа занимает до 12 байт кадра. То же для WebSocket, QUIC, WebTransport и
  локальных сокетов

## 3. TLS (tcp+tls)

3.1. **TLS 1.3 only.** TLS 1.2 и earlier reject.

3.2. **Cipher suites:** rustls defaults.

3.3. **Certificate verification на клиенте:** НЕ через CA. Identity = Ed25519 pin.

3.4. **TLS exporter:** `EXPORTER-ShamirDB-AUTH-v1`, контекст пустой, длина 32 байта. Это проектно-специфичный экспортер: он использует механизм TLS-экспортеров по RFC 8446 §7.5 в реализации rustls, но НЕ является `tls-exporter`-меткой/регистрацией RFC 9266 — метка своя, байты на проводе не меняются (см. SECURITY_MODEL.md и `crates/net/shamir-transport-tcp/src/tls.rs`).

3.5. **TLS 1.3 0-RTT:** запрещён.

## 4. Channel Binding в auth_message

| Профиль | binding_mode | tls_exporter_or_zeros |
|---|---|---|
| tcp+tls | `0x01` | TLS-Exporter (32 bytes) |
| tcp+plain | `0x00` | bytes(32) zeros |

Несовпадение клиент/сервер policy → handshake fail (auth_message не совпадает).

## 5. SCRAM Handshake (version 2 only)

The server accepts only `auth_init.version = 2`. A v1 hello is rejected before
user lookup or Argon2id, then closed after `auth_init` without application bytes
or a typed error. The v2 challenge is a positional MessagePack array of exactly
9 elements (§4.1 of AUTH_PROTOCOL.md), with `server_pub_key`, `challenge_sig`,
and optional `challenge_rotation`. The client checks KDF bounds and challenge
signature before Argon2id. A configured pin or valid rotation chain is checked
at that point; without a pin, TOFU pin capture waits until final `auth_ok`
verification. A challenge identity mismatch closes without password-derived
application bytes. After proof, the client verifies `server_signature`, checks
that the `auth_ok` key matches the challenge key, and verifies final
`identity_sig`.



```text
TCP connect
  ▼
[tcp+tls only] TLS 1.3 handshake (rustls)
  ▼
auth_init (frame 1, version=2)
  ▼
challenge (frame 2, exact 9-element v2 array)
  ▼
client checks challenge signature and KDF bounds; configured pin / chain (if any) before Argon2id
  ▼
client_proof (frame 3)
  ▼
auth_ok (frame 4): verify server_signature, key continuity, and final identity_sig
  ▼
[active session — signed requests ↔ replies, pushes]
  ▼
TCP close ИЛИ idle timeout
```

Один TCP = одна active session. Повторный auth_init → close.

The transport diagram stops at `auth_ok`. The mandatory activation exchange,
key login and reconnect are described in SESSION_RESUMPTION.md.

## 6. Session Frame Format

После активации сессии сервер принимает только подписанные запросы, кадр
`[4, bin(envelope), bin(proof)]`. Его поля, подпись и счётчик описаны в
SESSION_RESUMPTION.md §4. Тело запроса лежит в `body` конверта как
MessagePack-байты, `request_id` — необязательный номер (`u32`), по которому
клиент узнаёт ответ.

Кадры сервера — массивы MessagePack; первым стоит номер роли, `rid` есть всегда (`nil`,
если запрос был без номера):

| Кадр | Значение |
|---|---|
| `[1, rid, bin]` | ответ: MessagePack-байты тела |
| `[2, rid, str]` | ошибка сессии одним словом, например `session_invalidated` |
| `[3, push]` | сообщение подписки (SUBSCRIPTIONS.md) |

Отказ внутри запроса (например `DbResponse::Error`) приходит в теле ответа `[1, …]`, а не
кадром `[2, …]`.

Тело `CreateScramUser` (AUTH_PROTOCOL §12.1) кодируется ЦЕЛИКОМ в поле `body` как MessagePack-байты:
его `op`/`kind`, строка пароля, тег подтверждения, а в ответе — `user_created` или busy-тело, — это поля
внутреннего объекта, а не поля конверта. Аналогично `res` несёт только байты, а поля ответа лежат внутри них.

## 7. Connection String Examples

```
shamir+tcp://alice@db.example.com:7331?pin=base64url(SHA256(server_pub))
shamir+tcp://alice@127.0.0.1:7334?plain=1
shamir+tcp://alice@10.0.0.5:7331?pin=...&accept_new_host=1   # TOFU first time
```

## 8. Test Checklist

- Round-trip auth with TLS, plain (loopback), TOFU pin, and out-of-band pin
- v1 hello → rejected before user lookup or Argon2id; then connection closes after `auth_init` with zero application payload bytes; a subsequent v2 login can proceed
- `auth_init.version = 2` → v2 challenge and the v2 full SCRAM flow
- Frame too large → TCP close
- Empty frame → graceful close
- Повторный auth_init → close
- TLS 1.2 client → reject
- TLS 0-RTT → reject
- Plain профиль на non-loopback → server fails to start
- Audit event `auth_success` содержит `transport: "tcp"`
