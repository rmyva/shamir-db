# Transport: Unix / Named Pipe (Local IPC)

Local-machine transport — Unix domain socket on POSIX, Windows Named Pipe
on Windows. One protocol section covers both: the wire-level handshake is
byte-identical on both OS primitives (`shamir-transport-ipc` exposes them
behind the same `IpcListener`/`IpcStream` API — callers, including this
spec, never need to distinguish which OS primitive is live).

## 1. Profile

| Профиль | URI | transport_kind | binding_mode | Использование |
|---|---|---|---|---|
| `unix` | `shamir+unix://...` | `0x03` | `0x00` (none) | Same-host embedded / sidecar deployments. |

Единственный профиль — нет `tls`/`plain` развилки, как у TCP: local IPC
никогда не несёт TLS (см. §5 Access control — OS-level boundary заменяет
transport encryption).

## 2. Framing

Идентично TRANSPORT_TCP.md §2 — length-prefixed msgpack:
```
[length: u32 BE][msgpack: length bytes]
```
Переиспользуется буквально: `shamir_transport_tcp::framing::{read_frame,
write_frame, ...}` работает над `IpcStream` без изменений (`UnixStream` и
`NamedPipeServer` оба реализуют `AsyncRead + AsyncWrite`).

До `auth_ok` разрешена длина кадра `≤ MAX_PRE_AUTH_FRAME = 4 KB`; после него
— `≤ MAX_FRAME_SIZE_DATA = 16 MB`. Пустой кадр закрывает соединение без
прикладной ошибки; кадр больше лимита закрывает канал без ответа.

## 3. Нет TLS

Ни TLS 1.3, ни TLS 1.2 — эта развилка не существует для local IPC.
`binding_mode` всегда `0x00`, `tls_exporter_or_zeros` всегда
`bytes(32)` all-zeros (та же семантика, что у `tcp+plain`, см.
TRANSPORT_TCP.md §4).

## 4. Channel Binding в auth_message

| Profile | `binding_mode` | `tls_exporter_or_zeros` |
|---|---|---|
| `unix` | `0x00` | 32 zero bytes |

## 5. Access control [NORMATIVE]

Отсутствие TLS компенсируется OS-level access boundary на сам канал — кто
может открыть сокет или pipe, — а не заменой SCRAM-аутентификации. SCRAM
аутентифицирует конкретного DB-пользователя после открытия канала; OS boundary
ограничивает, кто может дойти до `auth_init`.

### 5.1. Unix domain socket
Владелец сокет-файла — процесс сервера. `IpcListener::bind` выставляет
`0600` (owner read/write only) СРАЗУ после `bind`, до принятия первого
соединения — сервер отказывает в старте, если `chmod` не удался.

Принятый условный риск: имя сокета публикуется при `bind` до `chmod`;
если другой локальный пользователь способен пройти к родительскому каталогу,
он может подключиться в этом интервале. Последующий `chmod` не закрывает уже
установленные соединения. Проверка владельца и отсутствия чужой записи в
родительском каталоге не гарантирует запрет traversal. Рекомендуется каталог
сокета, принадлежащий effective user сервера, с правами `0700`.

### 5.2. Windows Named Pipe
Каждый pipe instance создаётся с явным DACL, ограничивающим доступ SID-у
текущего процесса-сервера (`D:P(A;;GA;;;<sid>)` — protected DACL,
Generic-All единственному principal). `PIPE_REJECT_REMOTE_CLIENTS`
явно установлен в `true` через tokio `ServerOptions` — pipe недостижим по SMB с
удалённого хоста независимо от DACL.

### 5.3. What this does not mean
Access control ограничивает **транспортный** доступ (кто может открыть
канал), не то же самое что DB-level авторизация — тот же SCRAM
username/password обмен, что и на TCP/WS, всё ещё аутентифицирует
конкретного DB-пользователя после того, как канал открыт.

### 5.4. Unix socket directory ownership

The parent directory of a Unix socket endpoint must already exist. The
operator owns and must restrict that directory; the server neither creates
nor chmods it. The socket itself is restricted to owner-only permissions.

## 6. Session resumption through IPC

Ticket-based resume (SESSION_RESUMPTION.md) работает над `unix`
транспортом без изменений: `binding_mode_at_auth = 0x00` — та же
strength-0 категория, что и `tcp+plain`. Cross-transport матрица
(SESSION_RESUMPTION.md §6.4) расширяется на `unix` идентично строке
`plain`:

| at_auth | now | Allowed? |
|---|---|---|
| unix | unix | ✓ same tier |
| unix | tcp+tls / ws | ✓ upgrade |
| plain (tcp) | unix | ✓ same tier (strength 0 → strength 0) |
| tcp+tls / ws | unix | ✗ DOWNGRADE — reject |

`disable_plain_ticket_upgrade` (SESSION_RESUMPTION.md §6.4) applies to `unix`
the same way as `tcp+plain`; both have `binding_strength = 0`.

## 7. Full SCRAM handshake (version 2 only)

The server accepts only SCRAM handshake version 2. A v1 hello is rejected
before user lookup or Argon2id, then closed after `auth_init` without
application bytes or a typed error. Before Argon2id, the client checks
challenge shape, signature, and KDF bounds. A configured pin or valid anchored
rotation chain is checked before proof; with TOFU, the signature is checked
pre-KDF and the pin is captured only after final `auth_ok` verification. A
challenge identity mismatch closes without password-derived application bytes.
After proof, the client verifies `server_signature`, `auth_ok` key continuity,
and final `identity_sig`.

```
Unix socket connect / Named Pipe opened
  ▼
auth_init (frame 1, version=2) -- no TLS stage
  ▼
challenge (frame 2, exact 9-element v2 array)
  ▼
client checks challenge signature and KDF bounds; configured pin / chain (if any) before Argon2id
  ▼
client_proof (frame 3)
  ▼
auth_ok (frame 4): verify server_signature, key continuity, and final identity_sig
  ▼
[active session — {sid, req} ↔ {rid, res}]
  ▼
close / logout / idle timeout
```

One channel carries one active session. A repeated `auth_init` closes the
connection, as on TCP.

## 7. Session Frame Format

Идентично TRANSPORT_TCP.md §6 — без изменений (транспорт-независимый
слой):
```
{
  "sid": bytes(32),
  "req": { ... }
}
```
Response:
```
{
  "rid": Optional<u32>,
  "res": { ... } | "error": "..."
}
```


## 8. Endpoint addressing

An IPC endpoint is a **raw platform address**; there are no logical names,
resolution rules, or automatic prefixing. An address valid on one operating
system may be invalid on another.

- Unix: absolute filesystem path; no `..` component or NUL; encoded byte
  length below the platform `sockaddr_un.sun_path` bound (108 bytes on
  Linux/Android, 104 bytes on Apple/BSD/DragonFly systems).
- Windows: `\\.\pipe\` prefix (ASCII case-insensitive), followed by one
  non-empty pipe-name component, no NUL, and at most 256 UTF-16 code units.

`shamir+unix://user@<addr>` is notation only. The address is passed unchanged
to the platform IPC implementation; `shamir+unix` is not a supported scheme
or a name-resolution service. A relative Unix path or a bare Windows name is
rejected as invalid input.


## 9. Bootstrap / first-admin provisioning

IMPLEMENTATION_GUIDE.md §2.2 documents that WIRE-PROTOCOL bootstrap (§11
AUTH_PROTOCOL.md) requires `binding_mode == 0x01` — a `unix` listener
(`binding_mode = 0x00`) is in the same position as `tcp+plain` here: no
runtime "first client to connect over this channel becomes admin" flow.

This is not a gap in practice: the server's existing OUT-OF-BAND
provisioning path — `BootstrapMode::Password` / `BootstrapMode::RandomToken`
(`--bootstrap-password-stdin` / default random-token-to-file first; argv `--bootstrap-password` remains supported for compatibility) — runs
during `ServerLauncher::launch()` **before any listener's accept loop
starts**, entirely independent of transport or `binding_mode`. It writes
the admin account directly into the user directory, not through the wire
protocol at all. This already matches IMPLEMENTATION_GUIDE §2.2's option
(c) ("Pre-provision admin user через CLI tool, не через wire protocol") —
and, per `crates/devtools/shamir-e2e/tests/smoke_local.rs` and this spec's own
`connectLocal` e2e coverage, it works over the `unix` transport unmodified:
no new provisioning code was needed for this transport.

## 10. Test Checklist

- Endpoint-validation tests for each platform's raw-address rules and boundaries
- Windows owner-DACL and competing first-instance bind tests
- Round-trip auth through Unix socket / Named Pipe; frame too large closes without a reply
- Raw v1 hello → rejected before user lookup or Argon2id; server closes after `auth_init` with zero application payload bytes, then serves a v2 login on the same listener
- Empty frame → graceful close
- Повторный auth_init → close
- Socket file создаётся с правами `0600` (Unix); DACL ограничен SID
  текущего пользователя (Windows) — сторонний OS-принципал получает отказ
- `PIPE_REJECT_REMOTE_CLIENTS` активен — pipe недостижим удалённо (Windows)
- Ticket issue + resume через `unix` транспорт; `unix → unix`,
  `unix → tcp+tls`, `plain → unix` разрешены; `tcp+tls → unix` отвергнут
  (downgrade)
- Второй клиент обслуживается после отключения первого (проверяет
  instance-rotation у Named Pipe listener — у Unix socket не требуется,
  `accept()` тривиально повторно входит)
- Audit event `auth_success` содержит `transport: "unix"`

The socket is published before its permissions are changed to `0600`. If the
initial mode permits access, another user able to traverse the parent can
connect in that interval; chmod does not revoke an established connection.
This conditional exposure is accepted. Use a socket parent owned by the
effective user with mode `0700` to prevent other users traversing it. The
existing parent checks require ownership and no group/world write, not `0700`.
