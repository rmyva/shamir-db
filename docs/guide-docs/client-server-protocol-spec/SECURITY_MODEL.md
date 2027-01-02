# ShamirDB Security Model v2

Adversary model, threat coverage, non-guarantees, compromise recovery overview.

Operational детали (метрики, audit log, log redaction, recovery runbooks) — **IMPLEMENTATION_GUIDE.md**.
Future hardening — **../roadmap/ROADMAP.md**.

---

## 1. Adversary Model

This is the current security model. SCRAM handshake version 2 is the only
supported full-SCRAM version; unrelated implementation/version references below
retain their own meanings.

| ID | Adversary | In scope? |
|---|---|---|
| A1 | Passive network observer | Yes |
| A2 | Active network MITM (включая corporate proxy с rogue CA) | Yes |
| A3 | Offline DB snapshot (`__system__/*`) | Yes |
| A4 | Live host RAM read | Partial — defence-in-depth |
| A5 | Malicious admin | Out of scope |
| A6 | Compromised client device | Partial — no client priv; хранение pin на стороне приложения не защищается |
| A7 | Supply chain | Out of scope |
| A8 | Cache-timing / Spectre | Out of scope (acknowledged) |
| A9 | Hardware tampering / cold boot | Out of scope |
| A10 | DoS — botnets, amplification | In scope |
| A11 | Single-process RCE → all secrets | **Acknowledged limitation** (см. §4.13) |
| A12 | Compromised browser-client origin (CDN hijack, malicious deploy) | Partial — для browser path documented limitation |

---

## 2. Threat Coverage

| Угроза | Adv | Защита |
|---|---|---|
| Passive eavesdropping | A1 | Транспортный TLS |
| Active MITM | A2 | Signed v2 challenge signature and challenge layout are verified before Argon2id; with a configured Ed25519 pin, the signer or anchored rotation chain must match before proof. TLS exporter binding authenticates the direct TLS peer only for mode `0x01`. |
| Password sniffing | A1, A2 | SCRAM keeps the password client-side; the v2 challenge signature and configured pin/chain (when present) are checked before Argon2id and proof. |
| Server impersonation после DB leak | A3 | Ed25519 priv в server_meta отдельно от users |
| User enumeration via timing | A1, A2 | Constant-time fake values via HKDF, generic errors, padded latency |
| User enumeration via channel binding | A2 | binding_mode embedded в auth_message → MITM detection |
| KDF param downgrade | A2 | Raw kdf_params в auth_message; server-side floor |
| Mid-session downgrade через admin user update | A5 | Server игнорирует client kdf_params в `createUser`, всегда defaults |
| Online brute-force | A2 | Backoff + rate limit per (subnet, user_hash), silent lockout |
| Distributed brute-force через ботнет | A2, A10 | Per-source pair backoff/lockout; bounded pair retention may drop accounting under pressure. No per-account cap across subnets; see AUTH_PROTOCOL §5.2.5 |
| Offline brute-force после DB leak | A3 | Argon2id 128 MB / time=4 — memory-hard |
| Replay handshake | A2 | TLS prevents within session; channel_binding per-connection |
| Bootstrap MITM | A2 | Out-of-band pin обязателен; client_nonce в подписи; native-only |
| Bootstrap token leak via logs | A6 | TTY-only OR file mode; no logging; configurable TTL |
| Bootstrap CAS race | A2, A10 | Mutex + CAS. Invariant `bootstrap_token_hash NULL ⇔ superuser_ever_existed` |
| Silent re-bootstrap при corrupted backup | A6 | `superuser_ever_existed` flag персистентен |
| Подмена или удаление сохранённого pin | A6 | Не защищается: pin хранит приложение |
| Session theft via file read | A6 | Session не persist'ится; держательский ключ только в memory |
| Reconnect downgrade | A2, A6 | `binding_mode` и Origin сессии неизменны |
| Replay запроса или переподключения | A2, A6 | Подпись держательским ключом, строгий sequence, одноразовое поколение |
| Старая сессия после revoke ролей | A5 (mitigated) | Каталог перечитывается на каждом запросе и переподключении |
| Identity rotation event replay | A2 | Per-recipient `session_id` (32 байта) в подписи |
| Identity rotation chain attack (stale pin) | A2 | `SHA256(old_pub)` в подписи |
| KCI (Key Compromise Impersonation) | A3 | Ed25519 priv независим от пароля |
| DoS — Argon2id flood | A10 | Login proof-verify выполняет NO server-side Argon2id (нет permit; burst ограничен connection cap + per-subnet rate limit). Проверка `binding_mode` идёт ДО challenge, но она не является защитой от password KDF: даже при совпавшем login сервер не запускает KDF. Semaphore (`argon2_concurrent_max`, configured) применяется только к privileged user-creation derivation |
| DoS — slowloris pre-proof | A10 | Pre-state GC через 10s |
| DoS — frame flood after auth | A10 | PER_SESSION_MEM=64 MB |
| DoS — admin lockout | A10 | Lockout per (subnet, user), истекает сам. Потерянный пароль администратора: IMPLEMENTATION_GUIDE §5.6 |
| Restart-replay window | A2 | Warmup rate limit `/4` первые 60s |
| Audit log truncation | A3 | Periodic `last_audit_hmac` checkpoint в server_meta + startup verify |
| **Browser TLS MITM** | A2, A12 | Без TLS exporter сервер не отличает соединение через посредника от прямого: посредник читает и может искажать ответы. Подмена самого браузерного клиента отдаёт ему всё, что есть у пользователя, включая пароль. См. §4.9; для административных операций — native client. |

---

### 2.1. Full SCRAM identity guarantees (handshake v2 only)

The current SCRAM server accepts version 2 only. A version-1 hello is rejected
before user lookup or Argon2id, then closed after `auth_init` with no challenge
or other application bytes and no typed server error. These guarantees apply to
the v2 full-SCRAM challenge. API tokens and HTTP password login are removed;
only session authentication remains (SCRAM-PIN v2 on TCP/TCP+TLS/WS/IPC and
the browser WSS `/shamir/v1/browser` session endpoint).

**G1 — signer authentication.** With a configured pin, the client verifies the
signed v2 challenge and either matches its signer directly to that pin or
validates a rotation chain anchored by it, before Argon2id and before sending
`client_proof`. Any challenge layout, signature, pin, or chain failure closes
the handshake without password-derived application bytes. TOFU verifies the
challenge signature before Argon2id but captures the key only after successful
final identity verification; first contact does not provide G1.

**G2 — peer authentication.** Only for binding mode `0x01`, when the transcript
contains the real TLS exporter, does the signed identity also bind the
immediate TLS peer. Plain TCP and IPC (`0x00`), and browser WSS (`0x02`) do
not provide G2; a live relay may forward a genuine signed challenge through and
obtain a proof. This relay does not defeat G1 when a pin is configured.

The signed challenge includes the authentication transcript inputs, client
nonce, and server nonce; therefore the signed identity binds this handshake to
the client challenge before password-derived bytes are sent. On transports
without TLS-exporter binding, that authenticated exchange can still be relayed.

### 2.2. Guarantees by transport

The G1 and G2 results below apply to full SCRAM v2. A v1 hello is rejected
before user lookup or Argon2id and closed before any application bytes.

| Transport | Binding | G1 with configured pin | G2 |
|---|---|---|---|
| TCP+TLS | `0x01` | Yes | Yes (real TLS exporter) |
| Native WSS | `0x01` | Yes | Yes (real TLS exporter) |
| Plain TCP | `0x00` | Yes | No; live relay remains possible |
| IPC (Unix socket / named pipe) | `0x00` | Yes | No; OS boundary is separate |
| Browser WSS | `0x02` | Yes | No; a live relay can still exploit the weaker TLS binding and compromise the session. |

---

**QUIC and WebTransport.** A `kind: quic` listener gives the same guarantees as
TCP+TLS (`tls_exporter`) or browser WSS (`tls_no_export`), see
[TRANSPORT_QUIC.md](TRANSPORT_QUIC.md). Only QUIC v1 and no 0-RTT are served; an
address is validated (Retry) before it takes a connection slot. Before login a
peer can have at most 64 KiB wait unread. Connection slots are counted per host
(IPv6: `/64`).

**mcp-jack** (experimental, off by default, never audited independently). There is
no TLS and no login: every request is signed with a login key of the account and
encrypted by mcp-jack. What the server answers to a verified request is signed with a
separate key that the caller has pinned; refusals before that check are unsigned, and
an unsigned status is never proof of a database outcome after a write. Whoever holds the key file
acts as the account and can enroll further login keys for it, so revoking the known key
does not lock out a thief. Dropping the account does. Revoking its keys one by one works
only after the thief is cut off from the server: he can enroll another key between two
revocations.
A request cannot be replayed, also not after a restart; the exception is an unencrypted
request of `encryption: optional`, when the clock of the server was ahead and was set
back before a restart. After a write, every unsigned answer—including HTTP 503—leaves the
outcome unknown; its status or body is not proof that the write did not run. After an uncertain write outcome, do not read or retry until 30 seconds for signature acceptance + 30 seconds for clock skew + `security.query_limits.max_execution_time_secs` + 30 seconds of margin have elapsed from signing (150 seconds with the default 60-second execution limit).
A verified signed `not_applied` is distinct: it proves no change, and the request may be
retried only when `retryable` is true. Prefer safe idempotent writes or `expected_version`
to make recovery safer. Details and the limits of these promises:
[TRANSPORT_JACK.md](TRANSPORT_JACK.md).

## 3. Compromise Recovery (overview)

Detailed runbooks — IMPLEMENTATION_GUIDE.md §5.

| Утечка | Что атакующий получает | Высокоуровневое действие |
|---|---|---|
| `server_secret` | Possible enumeration precompute | `replace-server-key` (IMPL §5.3) |
| `lockout_secret` | Может вычислять lockout state keys offline (tracking attempts not modifying) | `replace-server-key` (IMPL §5.3) |
| `server_ed25519_priv` | Server impersonation | `replace-server-key` и новый pin клиентам (IMPL §5.3) |
| `audit_chain_key` | Может forge log entries | Команды смены нет: IMPL §5.3; записи с этим ключом считать недостоверными |
| Audit log truncation (offline tampering) | Скрыть последние events | `last_audit_*` checkpoint в server_meta detects при startup verify |
| DB users snapshot | Offline brute (Argon2id-bound) | Force password rotation всем |
| Полный SystemStore | Всё выше + ticket_key + audit_chain_key | Полный teardown + re-bootstrap + audit forensics |
| Client password | User access | User меняет пароль |
| Сохранённый на клиенте pin | TOFU bypass attempt | Проверить pin вне протокола и задать заново |
| Bootstrap token (в TTL) | Создание admin (если ещё не использован) | Войти им первым или выпустить новый (`recover-superuser`) |
| Состояние браузерной сессии (XSS) | Запросы от имени пользователя до отзыва | Смена пароля или отзыв ключа (AUTH_PROTOCOL.md §12.4) |

---

## 4. Non-Guarantees

ShamirDB Auth Protocol v2 НЕ гарантирует:

4.1. **Forward secrecy против host RAM compromise.** TLS 1.3 даёт против network observer.

4.2. **Целостность ответов и конфиденциальность** — за TLS. Запросы сессии подписываются держательским ключом (SESSION_RESUMPTION.md §4), но это не шифрование: на plain TCP тело запроса и ответа видно и ответ не защищён этой подписью.

4.3. **Защита от чтения памяти клиента.** Одного handle или session_id мало: каждый запрос подтверждается держательским ключом. Кто прочитал память клиента вместе с этим ключом, действует от имени пользователя до конца сессии.

4.4. **Защита от malicious admin.** Superuser имеет полный доступ. Audit log с HMAC chain (IMPL §3.3) даёт forensics, но не prevention. **Важно (состояние реализации):** на сегодня в durable audit-лог попадают только события аутентификации; admin/DDL/ACL-операции (`CreateScramUser`, `SetSuperuser`, purge, drop и т.п.) durable-следа сейчас не оставляют — только эфемерный `log`/`tracing`. Таким образом forensic-ценность audit-лога против malicious admin сегодня ограничена auth-событиями; расширение durable-покрытия на admin/DDL/ACL — planned improvement (P1).

4.5. **Username confidentiality.** Username виден серверу. Длина наблюдаема через TLS frame size.

4.6. **Защита от cache-timing attacks.** Mitigation = generic errors + generic latency.

4.7. **Защита от physical access.** Cold-boot, evil maid. Сервер от этого не защищает: дампы памяти отключает `LimitCORE=0` в `deploy/shamir-db.service`, шифрование диска и подкачки — задача оператора.

4.8. **PQ resistance** для server identity. Ed25519 — Shor's. См. ROADMAP.

4.9. **Browser-mode security parity с native.** Browser лишён TLS exporter API → channel_binding ослаблен (`binding_mode=0x02`). Mitigations: strict TOFU + out-of-band pinning + HSTS + CSP.

4.10. **Embedded/library trust boundary (deliberate, not an open finding).** Эта модель описывает **wire-facing** развёртывание — `shamir-server` перед сетевыми клиентами. Когда `shamir-db` используется НАПРЯМУЮ как embedded-библиотека (без `shamir-server`/wire-протокола вообще), отдельного «клиента» для аутентификации не существует — сам встраивающий процесс И ЕСТЬ trust boundary: код с прямым доступом к API уже строго более привилегирован, чем любой wire-аутентифицированный superuser. Из этого следует:
- System-actor convenience-обёртки (`create_db`/`add_repo`/`rename_table`, task #606, `#[doc(hidden)]`, не `pub(crate)`) — корректны для embedded-вызывающих; опасны ТОЛЬКО если случайно попадут в код, обрабатывающий сетевые запросы (см. их SAFETY doc-комментарии).
- Отсутствие `PrincipalResolver` в embedded-режиме (task #561) намеренно допускает невалидированные owner/member id — это принятый default для этого режима, а не пробел. Для wire-facing развёртывания резолвер обязателен и подключается `shamir-server`'ом при старте; это уже покрыто и протестировано.

**TLS MITM в browser path** (прокси с доверенным CA, подменённый сертификат):

- `session_id` сам по себе ничего не разрешает: по сети запросы и переподключение подтверждаются держательским ключом (§4.3), а не идентификатором.
- Посредник без этого ключа не составит запрос от имени пользователя, но видит трафик и может менять ответы (§4.2).
- Посредник, подменивший загружаемый браузерный клиент, выполняет свой код на месте клиента: пароль, pin и держательский ключ следует считать раскрытыми.

**Mitigation для admin operations: использовать native client с out-of-band Ed25519 pin.** Browser-клиент приемлем для read-only / low-stakes operations.

Браузерную сессию нельзя перевести в native: `binding_mode` при переподключении не меняется.

4.16. **Password length confidentiality.** SCRAM does not transmit or store the password length.

4.11. **Сессии только в памяти.** Перезапуск и восстановление из backup завершают все сессии; откатываемых счётчиков возобновления нет.

4.12. **Lockout state warmup window.** Первые 60 секунд после restart применяется reduced rate limit (`/4`) пока in-memory state warmup'ится. Без этого distributed attacker мог бы получить burst attempts.

4.13. **Single-process trusted server.** ShamirDB v1 = monolithic process с всеми secrets (`server_secret`, `lockout_secret`, `server_ed25519_priv`, `ticket_key`, `audit_chain_key`) в одной address space. **RCE в любой части = compromise всех secrets simultaneously**. Mitigations:
- `LimitCORE=0` в `deploy/shamir-db.service` (дампов памяти нет); `mlock` не используется
- Минимизация attack surface (no FFI с untrusted libraries, no eval)
- Run в отдельном UID/container с restricted privileges
- v1.1+ ROADMAP: privilege separation (отдельный signer process для Ed25519 ops)

**Это не уязвимость**, это design choice для simplicity v1. Документируется явно чтобы deployment expectations были realistic.

4.14. **Clock dependency.** Auth flow зависит от server clock (timestamps в tickets, expires_at, tickets_invalid_before_ns). Server MUST использовать synchronized clock (NTP/PTP). Скачки часов сервер не отслеживает и событий о них не пишет.

4.15. **Session-only authentication.** Only sessions exist: SCRAM-PIN v2 over native TCP (plain/TLS-exporter), native WSS, local IPC and the browser WSS session endpoint `/shamir/v1/browser`. No bearer REST or bearer WebSocket endpoint exists. The optional HTTPS REST listener accepts only a REST session opened over an authenticated connection, with a holder proof and a one-use nonce per request ([TRANSPORT_HTTP.md](TRANSPORT_HTTP.md)).

---

## 5. Standards Compliance

| Standard | Status | Notes |
|---|---|---|
| RFC 5802 (SCRAM) | Modified | PBKDF2→Argon2id (memory-hard upgrade); GS2 framing→msgpack; SASLprep→PRECIS |
| RFC 9106 (Argon2) | Compliant | Argon2id v1.3 (0x13) |
| RFC 5869 (HKDF) | Compliant | HKDF-SHA256 для anti-enumeration fake values |
| RFC 8032 (Ed25519) | Compliant | `verify_strict`: reject non-canonical S, small-order pub, mixed-cofactor |
| Project-specific TLS exporter channel binding | ShamirDB §4.2 | Label `EXPORTER-ShamirDB-AUTH-v1`, ctx empty, L=32; not RFC 9266 `tls-exporter` |
| RFC 8265 (PRECIS) | Compliant | UsernameCaseMapped profile (NFC + casefold + ban control/format) |
| NIST SP 800-63B | Mostly compliant | Min 12 chars (>NIST 8); salt 128 bits (>32). Argon2id не в NIST allow-list (FIPS profile в ROADMAP) |
| OWASP ASVS 4.0 V2.4/V2.7/V3.3/V9 | Compliant | Argon2id 128 MB > OWASP min 19 MiB; OOB pin; session timeouts; TLS |

---

## 6. См. также

- **AUTH_PROTOCOL.md** — нормативный протокол
- **IMPLEMENTATION_GUIDE.md** — operational details + audit chain HMAC
- **SESSION_RESUMPTION.md** — активация, подписанные запросы, переподключение
- **../roadmap/ROADMAP.md** — v1.1+ roadmap
