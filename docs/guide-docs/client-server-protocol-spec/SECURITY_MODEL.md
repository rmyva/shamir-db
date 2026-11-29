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
| A6 | Compromised client device | Partial — known_hosts MAC, no client priv |
| A7 | Supply chain | Out of scope |
| A8 | Cache-timing / Spectre | Out of scope (acknowledged) |
| A9 | Hardware tampering / cold boot | Out of scope |
| A10 | DoS — botnets, amplification | In scope |
| A11 | Single-process RCE → all secrets | **Acknowledged limitation** (см. §4.13) |
| A12 | Compromised admin UI origin (CDN hijack, malicious deploy) | Partial — для browser path documented limitation |
| A13 | Держатель или похититель API-токена (TOKEN_API.md): утёкший токен, наблюдатель plaintext-канала | Yes — scope токена ограничивает ущерб, plaintext под rails (§4.15) |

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
| Distributed brute-force через ботнет | A2, A10 | Per-source pair backoff/lockout; bounded pair retention may drop accounting under pressure; HTTP has separate source credits. No per-account cap across subnets; see TOKEN_LOGIN_HTTP §3 and AUTH_PROTOCOL §5.2.5 |
| Offline brute-force после DB leak | A3 | Argon2id 128 MB / time=4 — memory-hard |
| Replay handshake | A2 | TLS prevents within session; channel_binding per-connection |
| Bootstrap MITM | A2 | Out-of-band pin обязателен; client_nonce в подписи; native-only |
| Bootstrap token leak via logs | A6 | TTY-only OR file mode; no logging; configurable TTL |
| Bootstrap CAS race | A2, A10 | Mutex + CAS. Invariant `bootstrap_token_hash NULL ⇔ superuser_ever_existed` |
| Silent re-bootstrap при corrupted backup | A6 | `superuser_ever_existed` flag персистентен |
| TOFU bypass via known_hosts deletion | A6 | known_hosts integrity tag (см. IMPLEMENTATION_GUIDE) |
| Session theft via file read | A6 | Session не persist'ится; ticket в memory only (browser) |
| Cross-transport resumption downgrade | A2, A6 | binding_strength monotonicity rule |
| Resumption ticket replay | A6 | Monotonic counter с synchronous persist |
| Stale resumption после revoke ролей | A5 (mitigated) | `tickets_invalid_before` инвалидирует tickets, обновляется через kickSession/updateUser |
| Identity rotation event replay | A2 | Per-recipient `session_id` (32 байта) в подписи |
| Identity rotation chain attack (stale pin) | A2 | `SHA256(old_pub)` в подписи |
| KCI (Key Compromise Impersonation) | A3 | Ed25519 priv независим от пароля |
| DoS — Argon2id flood | A10 | Login proof-verify выполняет NO server-side Argon2id (нет permit; burst ограничен connection cap + per-subnet rate limit). Проверка `binding_mode` идёт ДО challenge, но она не является защитой от password KDF: даже при совпавшем login сервер не запускает KDF. Semaphore (`argon2_concurrent_max`, configured) применяется только к privileged user-creation derivation |
| DoS — slowloris pre-proof | A10 | Pre-state GC через 10s |
| DoS — frame flood after auth | A10 | PER_SESSION_MEM=64 MB |
| DoS — admin lockout | A10 | Lockout per (subnet, user). Emergency `--regen-bootstrap` |
| Restart-replay window | A2 | Warmup rate limit `/4` первые 60s |
| Audit log truncation | A3 | Periodic `last_audit_hmac` checkpoint в server_meta + startup verify |
| **Browser TLS MITM → session hijack** | A2, A12 | TLS exporter недоступен в browser → relay attack возможен. SCRAM защищает password, но `session_id` может быть hijacked. См. §4.9 + recommend native client для admin operations. |
| Backup restore counter rollback → ticket replay | A6, A2 | Mandatory `revokeAllTickets` при любом restore (см. IMPLEMENTATION_GUIDE §5.7) |
| Подбор или подмена API-токена | A13, A10 | 71-символьный токен с 256-битным секретом; HMAC в памяти, сравнение за постоянное время; REST/native WS дают единый `401`, browser WS до проверки закрывает `4000` без HTTP `429`; отдельный лимитер по подсетям (не SCRAM `LockoutStore`) (TOKEN_API §5, §10) |
| Повышение прав через токен (superuser/replicator-владелец) | A13 | Права токена строятся `SessionPermissions::new(false, false, roles)`, deny-by-default allowlist, admin-листья запрещены (TOKEN_API §6, §7) |
| Подмена сессии между токен- и SCRAM-listener-ами | A13, A2 | Отдельное `TokenSessionStore`, соединение принимает только свой случайный `sid`, close `4010` (TOKEN_API §10) |
| Живой сокет или подписка переживают отзыв токена | A13 | Публикация отзыва, затем отмена сессий; перепроверка перед каждым запросом; close `4011` (TOKEN_API §10) |
| Воскрешение отозванных токенов из резервной копии | A6 | `restore` вызывает `invalidate_all_tickets`, общий порог `tickets_invalid_before_ns` убивает все токены, созданные до восстановления; runbook `token revoke-all` (IMPLEMENTATION_GUIDE §5.7, §5.8) |
| Утечка токена в логи, метрики, аудит | A13 | Редактирование `Authorization` в самой ранней точке, тест редактирования логов (TOKEN_API §13) |
| HTTP login transcript alteration/relay | A2, A10 | Proof binds listener/security/nonce/id/scope; no exporter/session binding; live relay remains. |
| HTTP login token theft | A1, A2, A6, A12, A13 | No-store scoped bearer, <=24h TTL and shared revocation; trusted proxy/XSS remain risks; remote plaintext forbidden for login only. |

---

### 2.1. Full SCRAM identity guarantees (handshake v2 only)

The current SCRAM server accepts version 2 only. A version-1 hello is rejected
before user lookup or Argon2id, then closed after `auth_init` with no challenge
or other application bytes and no typed server error. These guarantees apply to
the v2 full-SCRAM challenge; the separate HTTP password-to-token ceremony has
its own protocol.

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

## 3. Compromise Recovery (overview)

Detailed runbooks — IMPLEMENTATION_GUIDE.md §5.

| Утечка | Что атакующий получает | Высокоуровневое действие |
|---|---|---|
| `server_secret` | Possible enumeration precompute | Rotate с overlap 7 дней |
| `lockout_secret` | Может вычислять lockout state keys offline (tracking attempts not modifying) | Rotate с migration state |
| `server_ed25519_priv` | Server impersonation | Kill switch → `rotateServerIdentity` → re-pin клиентам |
| `audit_chain_key` | Может forge log entries | Rotate с overlap 30 дней; compromised entries marked stale |
| Audit log truncation (offline tampering) | Скрыть последние events | `last_audit_*` checkpoint в server_meta detects при startup verify |
| DB users snapshot | Offline brute (Argon2id-bound) | Force password rotation всем |
| Полный SystemStore | Всё выше + ticket_key + audit_chain_key | Полный teardown + re-bootstrap + audit forensics |
| Client password | User access | User меняет пароль |
| Client `known_hosts` | TOFU bypass attempt | Integrity MAC спасает; иначе re-pin |
| Bootstrap token (в TTL) | Создание admin (если ещё не использован) | TTL спасает; alert на bootstrap_used event |
| `ticket_key` | Forge tickets для всех юзеров | `revokeAllTickets` |
| Browser session ticket (XSS) | One resume-then-counter-blocked | `kickSession` + `revokeUserTickets` |
| Один API-токен | Доступ в пределах scope токена и прав владельца до срока | `RevokeApiToken` (онлайн) или `shamir-server token revoke <id>` (офлайн) |
| `token_key` или `server_meta` из резервной копии | Валидные MAC для записей, которые атакующий сумеет вставить в хранилище токенов (нужна ещё запись в хранилище) | `shamir-server token revoke-all` (заодно генерирует новый `token_key`), перевыпуск токенов (IMPLEMENTATION_GUIDE §5.8) |

---

## 4. Non-Guarantees

ShamirDB Auth Protocol v2 НЕ гарантирует:

4.1. **Forward secrecy против host RAM compromise.** TLS 1.3 даёт против network observer.

4.2. **Per-request integrity внутри сессии** на уровне application protocol. TLS / channel binding покрывают transport.

4.3. **Session non-transferability.** session_id — bearer. RAM read на клиенте → имперсонация до idle TTL.

4.4. **Защита от malicious admin.** Superuser имеет полный доступ. Audit log с HMAC chain (IMPL §3.3) даёт forensics, но не prevention. **Важно (состояние реализации):** на сегодня в durable audit-лог попадают только события аутентификации; admin/DDL/ACL-операции (`CreateScramUser`, `SetSuperuser`, purge, drop и т.п.) durable-следа сейчас не оставляют — только эфемерный `log`/`tracing`. Таким образом forensic-ценность audit-лога против malicious admin сегодня ограничена auth-событиями; расширение durable-покрытия на admin/DDL/ACL — planned improvement (P1).

4.5. **Username confidentiality.** Username виден серверу. Длина наблюдаема через TLS frame size.

4.6. **Защита от cache-timing attacks.** Mitigation = generic errors + generic latency.

4.7. **Защита от physical access.** Cold-boot, evil maid. Mitigation = mlock + disable_core_dumps best-effort.

4.8. **PQ resistance** для server identity. Ed25519 — Shor's. См. ROADMAP.

4.9. **Browser-mode security parity с native.** Browser лишён TLS exporter API → channel_binding ослаблен (`binding_mode=0x02`). Mitigations: strict TOFU + out-of-band pinning + HSTS + CSP.

4.10. **Embedded/library trust boundary (deliberate, not an open finding).** Эта модель описывает **wire-facing** развёртывание — `shamir-server` перед сетевыми клиентами. Когда `shamir-db` используется НАПРЯМУЮ как embedded-библиотека (без `shamir-server`/wire-протокола вообще), отдельного «клиента» для аутентификации не существует — сам встраивающий процесс И ЕСТЬ trust boundary: код с прямым доступом к API уже строго более привилегирован, чем любой wire-аутентифицированный superuser. Из этого следует:
- System-actor convenience-обёртки (`create_db`/`add_repo`/`rename_table`, task #606, `#[doc(hidden)]`, не `pub(crate)`) — корректны для embedded-вызывающих; опасны ТОЛЬКО если случайно попадут в код, обрабатывающий сетевые запросы (см. их SAFETY doc-комментарии).
- Отсутствие `PrincipalResolver` в embedded-режиме (task #561) намеренно допускает невалидированные owner/member id — это принятый default для этого режима, а не пробел. Для wire-facing развёртывания резолвер обязателен и подключается `shamir-server`'ом при старте; это уже покрыто и протестировано.

**Practical attack vectors при TLS MITM в browser path** (corporate proxy с installed CA, DNS hijack + rogue Let's Encrypt cert):
- Атакующий перехватывает `GET /admin/static/main.<hash>.js`
- Подменяет embedded Ed25519 server pin на свой
- Браузер юзера загружает modified bundle, доверяет attacker pin
- Атакующий проксирует SCRAM messages — relay attack
- **Password не утекает** (SCRAM делает свою работу — proof не reusable)
- НО **session_id может быть hijacked**: атакующий получает auth_ok с валидным session_id для своей connection

**Mitigation для admin operations: использовать native client с out-of-band Ed25519 pin.** Browser admin UI приемлем для read-only / low-stakes operations.

Resumption tickets из browser path **не могут upgrade** в native session при `allow_browser_ticket_upgrade=false` (server config).

4.10. **Password length confidentiality.** SCRAM does not transmit or store the password length.

4.11. **Resumption replay через graceful crash window — устранено** (synchronous fsync). Но: если SystemStore сам corrupt (disk failure), counter может откатиться → ticket replay в окне до восстановления. Mitigation: `revokeAllTickets` после disaster recovery.

4.12. **Lockout state warmup window.** Первые 60 секунд после restart применяется reduced rate limit (`/4`) пока in-memory state warmup'ится. Без этого distributed attacker мог бы получить burst attempts.

4.13. **Single-process trusted server.** ShamirDB v1 = monolithic process с всеми secrets (`server_secret`, `lockout_secret`, `server_ed25519_priv`, `ticket_key`, `audit_chain_key`) в одной address space. **RCE в любой части = compromise всех secrets simultaneously**. Mitigations:
- mlock на priv keys (best-effort)
- disable_core_dumps (best-effort per OS)
- Минимизация attack surface (no FFI с untrusted libraries, no eval)
- Run в отдельном UID/container с restricted privileges
- v1.1+ ROADMAP: privilege separation (отдельный signer process для Ed25519 ops)

**Это не уязвимость**, это design choice для simplicity v1. Документируется явно чтобы deployment expectations были realistic.

4.14. **Clock dependency.** Auth flow зависит от server clock (timestamps в tickets, expires_at, tickets_invalid_before_ns). Server MUST использовать synchronized clock (NTP/PTP). При clock jumps > 5s — recommended manual `revokeAllTickets`. Audit event `clock_anomaly_detected` если abs(now - last_observed) > 5s.

4.15. **Bearer-токен по plaintext и без TLS-привязки.** API-токен (TOKEN_API.md) — bearer-секрет: любой, кто его видит, действует от его имени в пределах scope. Токен-listener с `tls: false` по умолчанию loopback-only; наружу он открывается только явным `allow_plaintext_remote`, при этом принимаются лишь `read_only` токены, если не задан `allow_plaintext_write`. Эти rails снижают случайное раскрытие, но не устраняют перехват на пути. У токен-клиента нет Ed25519 pin сервера: единственная аутентификация сервера — сертификат (поэтому не-loopback TLS не стартует с автосгенерированным сертификатом без `allow_self_signed`). Токен не даёт forward secrecy, не привязан к каналу и действует до срока или отзыва. Сессия браузерного пути (`binding_mode = 0x02`, §4.9) токены создавать не может: захваченная браузерная сессия иначе превратилась бы в год доступа. The proposed fresh-password HTTP login is a separate creation path, weaker than 0x02, refuses superuser/replicator accounts and uses a maximum 24-hour compensating TTL. Remote plaintext is forbidden for HTTP login and for the browser bearer WebSocket `/shamir/v1/ws/browser` (loopback-only `ws://`, see the browser bearer WebSocket row below); REST and native bearer `allow_plaintext_remote` behavior above remains unchanged. In class 0x02 TLS terminates at the external proxy and the backend hop is loopback plaintext; proxy compromise, local observation, relay and XSS remain risks.

4.16. **Токен не администратор.** Токен никогда не несёт `is_superuser` и `is_replicator`, не выпускает и не отзывает токены, не меняет пароль, не выполняет DDL. Это сознательное ограничение, не пробел: компрометация токена не даёт административных операций. Права на данные при этом равны правам владельца как обычного принципала, включая ресурсы, созданные владельцем при работе как администратор (`session_actor` записывает superuser владельцем от имени `Actor::Admin`); для автоматизации заводятся отдельные сервисные аккаунты без `superuser`.

**Браузерный bearer WebSocket.** На `/shamir/v1/ws/browser` bearer принимается первым бинарным кадром после upgrade, не из URL, cookie или subprotocol. Это исключает утечку через URL/referrer, но кадр остаётся повторно предъявляемым bearer credential и уязвим к компрометации страницы, расширений и TLS-потока. До проверки ограничены число соединений, размер кадра и время ожидания; проверяются Origin/Host; обращения к БД невозможны. Меры ограничивают злоупотребление ресурсами и CSWSH, но не обеспечивают proof-of-possession, защиту от компрометации страницы или дополнительную защиту от повторного предъявления. Browser `ws://` только loopback; предпочтителен WSS.

---

## 5. Standards Compliance

| Standard | Status | Notes |
|---|---|---|
| RFC 5802 (SCRAM) | Modified | PBKDF2→Argon2id (memory-hard upgrade); GS2 framing→msgpack; SASLprep→PRECIS |
| RFC 9106 (Argon2) | Compliant | Argon2id v1.3 (0x13) |
| RFC 5869 (HKDF) | Compliant | HKDF-SHA256 для anti-enumeration fake values |
| RFC 8032 (Ed25519) | Compliant | `verify_strict`: reject non-canonical S, small-order pub, mixed-cofactor |
| Project-specific TLS exporter channel binding | ShamirDB §4.2 | Label `EXPORTER-ShamirDB-AUTH-v1`, ctx empty, L=32; not RFC 9266 `tls-exporter` |
| RFC 5077 (Session Tickets) | Inspired | Self-contained AES-256-GCM encrypted ticket с AAD binding |
| RFC 8265 (PRECIS) | Compliant | UsernameCaseMapped profile (NFC + casefold + ban control/format) |
| NIST SP 800-63B | Mostly compliant | Min 12 chars (>NIST 8); salt 128 bits (>32). Argon2id не в NIST allow-list (FIPS profile в ROADMAP) |
| RFC 6750 (Bearer Token Usage) | Subset | REST и нативный WS используют `Authorization`; браузерный WS использует единственный первый бинарный кадр на выделенном endpoint; токен не принимается из query, cookie или тела запроса; `WWW-Authenticate: Bearer` на HTTP 401 |
| OWASP ASVS 4.0 V2.4/V2.7/V3.3/V9 | Compliant | Argon2id 128 MB > OWASP min 19 MiB; OOB pin; session timeouts; TLS |

---

## 6. См. также

- **AUTH_PROTOCOL.md** — нормативный протокол
- **IMPLEMENTATION_GUIDE.md** — operational details + audit chain HMAC
- **SESSION_RESUMPTION.md** — ticket protocol
- **TOKEN_API.md** — API-токены: REST и WebSocket по bearer
- **../roadmap/ROADMAP.md** — v1.1+ roadmap
