# Admin UI Hosting

**Удалено.** Отдельного HTTP-сервера с admin UI у сервера нет: нет ни раздачи статики (`/admin/`, `/admin/static/*`), ни маршрутов `/shamir/v1/health`, `/shamir/v1/version` или `/admin/metrics`, ни секции `[admin_ui]` в конфигурации.

Что отвергается при запуске:

- вид слушателя `kind: http` — `ListenerKind` содержит только `tcp`, `ws`, `unix` (`crates/server/shamir-server/src/boot/config.rs:359-374`), `kind: http` отклоняется при разборе конфигурации (`crates/server/shamir-server/src/boot/config.rs:52`);
- секция `admin_ui` — `Config` отвергает неизвестные поля (`crates/server/shamir-server/src/boot/config.rs:98`).

Что использует оператор вместо этого:

- **Проверки и метрики** — observability-listener (`observability.addr`, по умолчанию `127.0.0.1:9090`; не-loopback требует `allow_public_metrics`): `/healthz`, `/readyz`, `/metrics`, `/info` (`crates/server/shamir-server/src/boot/config.rs:145-163`).
- **Администрирование** — нативные клиенты по сессиям: TCP (TLS или plain только loopback), WSS (`/shamir/v1` native и `/shamir/v1/browser` браузерный профиль, см. TRANSPORT_WS.md) и локальный IPC (`kind: unix`, см. TRANSPORT_UNIX.md). Аутентификация — SCRAM-PIN v2 (AUTH_PROTOCOL.md).
