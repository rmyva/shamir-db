# ShamirDB Protocol Specification

Спецификация transport-agnostic аутентификации и сессий. Один auth протокол, много транспортов.

## Принципы

1. **Простота** — каждый документ читается изолированно, ≤ 600 строк
2. **Универсальность** — auth не зависит от транспорта
3. **Security first** — все ревью-фиксы внутри (см. SECURITY_MODEL.md)
4. **Browser-friendly** — JS/WASM клиенты first-class

## Архитектура

```
                  ┌─────────────────────────────────┐
                  │  AUTH_PROTOCOL.md               │
                  │  Transport-agnostic SCRAM       │
                  │  + Ed25519 + channel binding    │
                  └──────────────┬──────────────────┘
                                 │
              ┌──────────────────┼──────────────────┐
              │                  │                  │
        ┌─────▼─────┐      ┌─────▼─────┐     ┌──────▼──────┐
        │   TCP     │      │  WS (wss) │     │ Unix/Pipe   │
        │ (TLS|plain│      │ native +  │     │ local IPC   │
        │ loopback) │      │ browser   │     │             │
        └───────────┘      └───────────┘     └─────────────┘
```

## Документы

### Core (нормативные)
- **[AUTH_PROTOCOL.md](AUTH_PROTOCOL.md)** — handshake, key derivation, errors. Transport-agnostic.
- **[SESSION_RESUMPTION.md](SESSION_RESUMPTION.md)** — активация сессии, вход по ключу, подписанные запросы, переподключение.
- **[SUBSCRIPTIONS.md](SUBSCRIPTIONS.md)** — live subscriptions v1.1: SubscribeOp/UnsubscribeOp, PushEnvelope, grant rejection codes, filter contract, early-buffer rule.
- **[CURSORS.md](CURSORS.md)** — server-side result cursors v1: CreateCursor/FetchNext/CancelCursor, CursorPage/CursorClosed, error codes. Backed by real MVCC-snapshot-pinned engine/session state (not wire-only scaffolding).
- **[WIRE_BODY_CODEC.md](WIRE_BODY_CODEC.md)** — numeric (declaration-index) DB request/reply wire: the single `DbRequest`/`DbResponse` grammar, refusal of named bodies, and the boundary with non-database interfaces. Numeric value semantics (integer widths) are in [NUMERIC_WIRE_SEMANTICS.md](NUMERIC_WIRE_SEMANTICS.md).

### Reference (informative)
- **[TRANSACTION_OUTCOMES.md](TRANSACTION_OUTCOMES.md)** — transaction status/reason/error, WAL durability warnings, materialization, `invalid_request` and other batch error codes, interactive handle cleanup and retry decisions.
- **[WRITE_PROTOCOL.md](WRITE_PROTOCOL.md)** — bounded login-key history, unknown write outcomes, repository lineage/epoch, replication Hello size failures and transaction timing metadata.
- **[SECURITY_MODEL.md](SECURITY_MODEL.md)** — adversary model, threat coverage, non-guarantees.
- **[IMPLEMENTATION_GUIDE.md](IMPLEMENTATION_GUIDE.md)** — operational details (storage, observability, audit, recovery runbooks).

### Transport bindings
- **[TRANSPORT_TCP.md](TRANSPORT_TCP.md)** — TCP (TLS или plain loopback).
- **[TRANSPORT_WS.md](TRANSPORT_WS.md)** — WebSocket (wss; native + browser endpoints).
- **[TRANSPORT_QUIC.md](TRANSPORT_QUIC.md)** — QUIC v1 (один поток; native и браузерный профиль WebTransport).
- **[TRANSPORT_UNIX.md](TRANSPORT_UNIX.md)** — local IPC (Unix domain socket / Windows Named Pipe).
- **[TRANSPORT_JACK.md](TRANSPORT_JACK.md)** — mcp-jack: подписанные запросы без соединения, один JSON-запрос в именованном виде (экспериментально, по умолчанию выключен).
- **[ADMIN_UI_HOSTING.md](ADMIN_UI_HOSTING.md)** — removal notice: no HTTP admin UI (observability listener and native clients instead).

### Clients
- **[CLIENT_BROWSER.md](CLIENT_BROWSER.md)** — browser SDK: WASM crypto, CSP, anti-XSS.

### Future (вне `docs/guide-docs/client-server-protocol-spec/`)
- **[../../dev-artifacts/roadmap/ROADMAP.md](../../dev-artifacts/roadmap/ROADMAP.md)** — v1.1+ planned features.

### Diagrams
- **[diagrams/](diagrams/)** — Mermaid sequence + state diagrams для всех flows. Renders на GitHub inline.

### Test vectors
- `crates/net/shamir-connect/test-vectors/` — per-vector JSON+TOML pairs, **fulfilled**
  for v1 (release blocker). See AUTH_PROTOCOL §16 for the real location/format
  and the full file list. (The historically-referenced `test-vectors/auth_v1.msgpack`
  never existed; the JSON+TOML convention is the real, working one.)

## Аутентификация

Единственная аутентификация — сессия: SCRAM-PIN v2 по TCP/TCP+TLS, native WSS, локальному IPC и браузерному WSS `/shamir/v1/browser` (плюс переподключение по ключу сессии, см. [SESSION_RESUMPTION.md](SESSION_RESUMPTION.md)). API-токены, HTTP password login и bearer REST/token-WS удалены; database REST data routes также удалены. Вместо них — сессионный HTTPS REST (`security.rest_listener`, [TRANSPORT_HTTP.md](TRANSPORT_HTTP.md)): REST-сессия открывается по аутентифицированному соединению. Файлы TOKEN_API.md, TOKEN_LOGIN_HTTP.md и guide/token-api.md удалены.

## Версионирование

- `auth_init.version: u8` — major version **AUTH_PROTOCOL.md**. Единственная версия в handshake.
- Каждый документ имеет свою версию в header. Backward-compat = minor bump. Wire-breaking = major bump.
- Domain tags привязаны к version своего документа: `SHAMIR-TICKET-v2` может появиться без `SHAMIR-AUTH-v2`.
- Compatibility matrix — IMPLEMENTATION_GUIDE.md §9.

## Статус

**v1 — draft, не заморожен.** Wire-формат может меняться несовместимо до первого стабильного релиза. Test vectors — `crates/net/shamir-connect/test-vectors/`.
