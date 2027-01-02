בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Этаж 7 — Эксплуатация: рантайм, метрики, логи, конфиг

**Когда подниматься:** выкатка в прод.

## Repository durability changes

Use `ALTER REPO` to patch a repository's durability override. When the audit observer is configured and the append succeeds, each applied ALTER produces its own event, including operations inside sub-batches and loop bodies; row-result suppression does not suppress the event. Earlier successful operations remain audited if a later operation fails. Failed or suppressed operations do not generate success events.

До этого этажа сервер запускался вручную: `shamir-server --config …` в
терминале. Для разработки этого хватает. Но продакшен требует: сервисный
режим (systemd / Windows service), observability (`/healthz`, `/metrics`),
структурированные логи, rate-limit, audit trail. Этот этаж — о том, как
ShamirDB живёт в проде.

Server configuration is strict: an unknown key at any level is rejected and the error names the key and its section; `logging.level` and `observability.addr` are validated. A non-loopback observability address requires `allow_public_metrics: true`; `/metrics` exposes authentication-attempt results, so protect a public scrape endpoint with reverse-proxy authentication. KDF parameters above what clients accept (`memory_kb` 262144, `time` 8, `parallelism` 8) are refused. `shamir-server --config <file> check` runs these checks and prints the effective values without starting; it can run beside a working server. The experimental mcp-jack settings are `security.jack_listener.*`; `enabled: true` starts the listener and needs `addr` and `audience`. While disabled, it opens no port and creates no key. `encryption: optional` is restricted to loopback. The `jack-public-key` offline command creates the signing key if absent; share its printed pin over a trusted channel. `key enroll --key-file` accepts the existing 64-hex format or exactly 32 raw seed bytes. See [PR1c migration](./PR1C-MIGRATION.md).

## Границы первого релиза

- **Высокой доступности нет:** один пишущий лидер, без выбора лидера, кворума или
  автоматического переключения. Это восстановление, не promotion; подробности и
  ограничения — в [процедуре после сбоя](#after-a-leader-crash).
- **Шифрования данных при хранении нет.** Оператор шифрует тома с данными, WAL, резервными копиями и экспортами, ограничивает доступ к данным и родительским каталогам и защищает seed-артефакты ([защита данных](../security/data-protection.md)).
- **Откат** — восстановление проверенной копии до обновления.
- **Для обновления сервис нужно остановить** на время резервного копирования и переноса формата ([процедура format epoch](#штамп-формата-и-обновление-версии-format-epoch)).
- **Совместимость данных от эпохи первого релиза** — это граница совместимости, а не обещание открыть произвольный каталог до выпуска. Данные прежних сборок переносите логическим экспортом и импортом ([политика совместимости](../COMPATIBILITY_POLICY.md)).
- **Процедуры не полностью транзакционны:** отдельные вызовы `db_*` и обычные batch не отменяют завершённые операции; атомарен только транзакционный `db_execute` batch ([требование релиза](../../dev-artifacts/release-1/06-deferred-and-non-goals.md#4-что-записать-в-руководство-к-первому-релизу)).
- **Нет длительного теста памяти и теста на полностью заполненном томе.** Память измерена только разовыми прогонами (до 4,7 ГиБ после загрузки 1 000 000 строк со всеми шестью семействами индексов), не длительной нагрузкой: неограниченный рост за дни не исключён. Отказы диска покрыты внедрёнными ошибками (WAL, контрольная точка, онлайн-копия) и одной реальной ошибкой ввода-вывода, но ни один тест не заполняет настоящий том: поведение сервера при `ENOSPC` не проверено. Держите свободное место на диске и следите за памятью.

[Подробные границы первого релиза](./first-release-boundaries.md).

## 1. Один бинарник — все режимы
определяется подкомандой:

```bash
# Foreground (разработка / Docker)
shamir-server --config db.ktav

# То же, явно:
shamir-server --config db.ktav run

# Сгенерированный systemd unit сам вызывает `run`.
```

Все режимы проходят через одну точку входа — `runtime::serve()`. При
остановке работающего сервера сигнал запускает bounded drain: Ctrl+C / SIGTERM,
SCM Stop или `systemctl stop`. Deadline ограничивает ожидания, а не прерывает
синхронную работу; после него владелец всё ещё ожидается. При истечении owner
wait блокировка data_dir остаётся удержанной до завершения процесса. Вызов
`on_ready` происходит после bind listener'ов; сигналы foreground/SCM
обрабатываются только после установки обработчика, не во время раннего boot.
`/healthz` во время запуска доступен best-effort только если health listener
успешно поднялся; это не признак готовности основного сервера.

Прерванная shutdown-ом online-копия ведёт себя так, и только так: прерывание
до публикации манифеста (`manifest.json`) не оставляет ничего, что приняли бы
verify, restore или retention — прогона как результата не существует. Если же
манифест уже переименован, а сайдкар `backup.meta.json` ещё не создан, ПОЛНАЯ
копия может пройти verify и restore: это завершённая копия, но сам прогон не
дошёл до собственного `Done`. Больше ничего про такие прогоны не утверждается.

Сигнал начинает shutdown с внешним deadline 30 с. Это не общий лимит: pending
listener и connection drain каждый могут занять до 10+2 с, online export — до
60 с, flush — до 15 с; backup после deadline получает 5 с grace, release drain
имеет отдельный предел 10 с. В аварийном исходе завершение Tokio runtime имеет
отдельный timeout 5 с. Ожидания этапов ограничены, но синхронная работа не
прерывается; после deadline owner ещё дожидается своих bounded этапов. Поэтому
ни 30+5, ни сумма этих сроков не гарантирует время выхода.

Сгенерированный и поставляемый `deploy/shamir-db.service` не задают
`TimeoutStopSec`. Для systemd задайте `TimeoutStopSec=180s` как начальный запас,
не как гарантию: значение 60 с из `deploy/README.md:103` или унаследованный
systemd default 90 с могут оборвать остановку. При принудительном завершении
остановка нечистая; блокировка удерживается до завершения процесса.

Если предыдущая остановка не была чистой (убитый процесс, код 70), следующий
запуск пишет об этом WARN. `/healthz` отвечает во время запуска только если
удалось поднять boot health probe; при передаче порта основному listener'у
соединения ждут, а не отклоняются.

Блокировка каталога данных (`<data_dir>/.shamir.lock`) освобождается ТОЛЬКО
завершённой чистой остановкой; полный операторский контракт остановки —
что именно считается доказательством завершения, что происходит при внешнем
тайм-ауте и при истёкших ожиданиях владельца — собран в одном месте, в разделе
«Остановка сервера» ниже (см. также запись отчёта `shutdown owner wait expired`,
код выхода 70).

### Foreground

```bash
PW='admin-pass'
printf '%s\n' "$PW" | shamir-server --config /etc/shamir/server.ktav --bootstrap-password-stdin
```

Остановка: `Ctrl+C` (везде) или `SIGTERM` (unix). После принятого сигнала
сервер выполняет bounded drain; при истечении wait владелец может оставаться
ожидаемым. Foreground shutdown handler ставится до boot, поэтому ранний сигнал
может быть сохранён и обработан после установки сервера.

## Имена баз данных и обновление

На верхнем уровне `data_root` сервер резервирует имена `__system__`,
`shamir_db_meta.redb`, `shamir_db_default_main.redb`, `users`, `server_meta`,
`cache`, `counters`, `audit`, `audit_checkpoint`, `api_tokens`, `audit.log`,
`manifest.json`, `backup.meta.json`, `bootstrap_token.txt`, `format.stamp`,
`.logical-import-receipt.json`, `.shamir.lock`, `wire_tables.mpack`,
`format.stamp.tmp`, `.shamir_restore_epoch`,
`shamir_db_meta.redb.shamirwal` и `shamir_db_default_main.redb.shamirwal`, а также
имена форм `seed-<64 lowercase hex>[-attempt-<canonical decimal меньше u64::MAX>]`,
`.seed-<32 lowercase hex>`, `audit.log.<20 digits>` и `<непустой префикс>.import.lock`
(суффикс сравнивается без учёта ASCII-регистра). Фиксированные имена сравниваются
после свёртки ASCII-регистра и удаления конечных точек/пробелов; формы сгенерированных
имён требуют указанного регистра и формата. Windows device names (`CON`, `PRN`, `AUX`,
`NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, в том числе с расширением) и имена,
оканчивающиеся точкой или пробелом, запрещены; точное имя `system` разрешено.
Имя базы должно быть незарезервированным; для WIRE DDL дополнительно требуется
проверка имени WIRE DDL. Запрет зарезервированных имён действует также для embedder,
offline import, restore и seed install.

Имена существующих баз, различающиеся только ASCII-регистром, конфликтуют;
создание и переименование в такой дубль отказывают. Имя, удерживаемое
репозиториями после утраты записи базы, тоже нельзя занять — сначала восстановите
её через `shamir-server doctor --db <имя> --apply`.

Создать или переименовать базу **в** такое имя нельзя. Для уже сохранённого дома
только бинарник предыдущего выпуска может переименовать существующую базу **из**
такого имени; это операционное следствие того, что новый сервер не загрузит такой
каталог. Но переименование меняет лишь имя в каталоге и не восстанавливает
физический путь репозитория. Восстановление: остановите старый сервер и выполните
offline export существующей базы с её точным зарезервированным именем старым бинарником,
например `shamir-server --config old.ktav logical-export --db users --output /backup/users.dump`;
импортируйте новым бинарником в отсутствующую цель `--target`, расположенную
под уже существующим родительским каталогом, указав
`--as-db <незарезервированное имя>`, например
`shamir-server --config new.ktav logical-import --input /backup/users.dump --target /data/restored --as-db app2`;
затем запускайте новый сервер на `/data/restored`. Обычный export может завершиться
ошибкой, если в том же доме другая база имеет зарезервированное имя: maintenance open
сначала выполняет полную инициализацию seed-каталога, ещё до поиска выбранной базы.
Если export отказывается обрабатывать неподдерживаемое содержимое, [оставайтесь на предыдущем выпуске](#что-отказывается-сегодня-и-почему).

### Права службы и место программы

`service install` отказывается ставить службу, если программу, файл настроек
или любую папку над ними может изменить не администратор, и называет каждый
такой путь и причину.

- Linux, macOS, BSD: владелец — root; нет записи для всех; запись для группы —
  только у группы 0 (на macOS также `admin`). Выше папки с файлом допускается
  общая папка со sticky-битом. Списки ACL и атрибуты не проверяются.
- Windows: владелец — `SYSTEM`, группа `Administrators` или `TrustedInstaller`;
  другие учётные записи не вправе удалять и заменять объект и менять его права,
  а в папке программы и создавать файлы. Распакованное в `C:\shamir` под это не
  подходит: такую папку может изменять любой вошедший пользователь.

Кладите программу в `/usr/local/bin` или `C:\Program Files\shamir`, настройки в
`/etc/shamir` или `C:\ProgramData\shamir`. Файл настроек должен существовать
до установки. Файлы, на которые он ссылается (ключи TLS), не проверяются.

`--user` действует на Linux, macOS и FreeBSD; на Windows и других BSD команда
с ним завершается ошибкой. На поддерживаемых системах имя учётной записи
проверяется: ASCII-буквы/цифры, `_`, `.`, `-`, допустим конечный `$`; имя не
может начинаться с `-` или `.`. Без `--user` служба в Unix работает от root
(с предупреждением). Сам установщик не проверяет владельца `data_dir`.

### systemd (Linux)

```bash
# Сгенерированный unit сам вызывает `run` (без `--service`).
shamir-server --config /etc/shamir/server.ktav service install --user shamir

# Включить и запустить:
systemctl enable shamir-server
systemctl start shamir-server
systemctl status shamir-server
systemctl stop shamir-server
```

Сгенерированный юнит задаёт `ProtectSystem=full`, не задаёт `ReadWritePaths`
и включает `ProtectHome=yes`, только если бинарник и конфиг не находятся в
`/home` или `/root`. Это не эквивалентно production-юниту ниже: тот использует
`ProtectSystem=strict`, собственные `ReadWritePaths` и настройки пользователя.
Для каталога данных под `/home` при конфиге вне него в сгенерированном юните
нужно вручную изменить `ProtectHome`.

`service install` генерирует юнит с абсолютными путями и печатает следующие
шаги; `systemctl enable` выполняет оператор. Без `--user` служба работает от
root (с предупреждением). Тип юнита — `Type=notify`: сервер вызывает
`sd_notify(READY=1)` после bind listener'ов — systemd знает, что сервис
готов. Сгенерированный юнит не задаёт `RuntimeDirectory`; если нужен
одноразовый bootstrap-token в tmpfs, настройте путь и права отдельно.

Готовый production-юнит — `deploy/shamir-db.service` (`Type=notify`,
hardening, `RuntimeDirectory=shamir` + `--bootstrap-token-path` для
одноразового bootstrap-токена). Бери файл, а не фрагменты из руководства.

### Windows Service

```powershell
shamir-server --config C:\ProgramData\shamir\server.ktav service install
```

Регистрирует сервис в Windows SCM. Остановка — через `sc stop` или
`Services MMC`. Recovery policy настраивается через SCM.

Служба работает под виртуальной учётной записью `NT SERVICE\shamir-server`, а не
`LocalSystem`. `data_dir` в настройках должен быть абсолютным путём и не
содержать ни программу, ни настройки; `logging.file`, если задан, тоже
абсолютный. Установка выдаёт этой записи право изменения на `data_dir`, на файл
журнала (или его отдельную папку) и на `<имя настроек>.startup-error.log`. Установщик
отказывает, если default/custom log или startup-error sidecar совпадает с путём
программы либо конфига. Для `server.ktav` sidecar называется `server.startup-error.log`;
задавайте `logging.file`, не конфликтующий с exe или config. При запуске сервер
отвергает `logging.file`, если после разрешения пути файл лежит прямо в `data_dir`
и называется `audit.log` или `audit.log.<цифры>` (одна или более ASCII-цифр,
регистр ASCII не важен). Всё остальное, куда сервер пишет (резервные копии,
выгрузки), разрешите сами:

```powershell
icacls D:\backups /grant "NT SERVICE\shamir-server:(OI)(CI)M"
```

Читать настройки и ключи TLS эта запись тоже должна: если вы сузили права их
папки, добавьте `"NT SERVICE\shamir-server:(OI)(CI)R"`. Папки запланированных
резервных копий должны принадлежать учётной записи службы. Bootstrap-token
создаётся с ограниченными правами файла; доступ администратора зависит от
фактического DACL на файл и каталоге — до административного чтения проверьте
DACL и при необходимости настройте права. Службу, установленную прежней
версией, удалите (`service uninstall`) и установите заново. Пароль
`--bootstrap-password` в строке запуска службы не принимается: служба с ним не
запустится. Консоли у службы нет: без `logging.file` журнал пишется в
`shamir-server.log` рядом с файлом настроек; ошибка запуска до инициализации
логгера best-effort записывается в `<имя настроек>.startup-error.log` там же.
При заданном `logging.file` ошибка старта всё равно идёт в этот sidecar.

### macOS / BSD

`service install` генерирует launchd plist (macOS) или rc.d-скрипт (FreeBSD,
NetBSD, OpenBSD, DragonFly BSD). `--user` попадает в ключ `UserName` plist
или в `daemon -u` (FreeBSD). Без `--user` служба работает от root (с
предупреждением); конфиг и программа, а также все их родительские каталоги
должны пройти ту же проверку прав, что и на других Unix.

### Per-repository durability

Repository durability can override the server default at creation or be patched while running with `ALTER REPO`. Overrides are sparse: unspecified fields inherit the server policy, and ALTER preserves previously stored fields not present in the patch. The policy is swapped live for the open repository and persisted in its `system.repositories` record; legacy records without a `durability` field mean no override. At boot, a stored override takes precedence over the server default.

Use the query builder for these operations (builder examples are not protocol wire specifications):

```ts
const create = ddl.createRepo('archive', { durability: { wal_commit: 'synced' } });
const alter = ddl.alterRepo('archive', { wal_retention_max_bytes: 1073741824 });
const described = ddl.describeRepo('archive');
```

`DESCRIBE REPO` строится через `ddl.describeRepo('archive')` и сообщает
эффективную `durability` и sparse `durability_override`. Rust DTO запроса
всегда передаёт retention десятичной строкой. TypeScript принимает
положительные безопасные целые числа, `bigint` или канонические десятичные
строки только в диапазоне `1..=u64::MAX`; значения выше `i64::MAX`
передаются точно: билдер приводит предел к `bigint`. В ответе это всегда целые числа, в TypeScript — `bigint`.
Неизвестные поля и недопустимые значения
enum отклоняются. Retention должен быть не меньше удвоенного effective WAL
segment size. `replication_serve` принимает `durable` (default) и
`completed_reseed` (см. ниже). In-memory и hybrid WAL игнорируют `wal_commit`;
выбор `synced` не делает их persistent.

### After a leader crash

После нештатной остановки cold open сверяет persistent journal с сохранившимися WAL: восстанавливает выводимые события и сохраняет GAP для отсутствующих/неоднозначных версий; clean horizon продвигается после flush журнала. Для обычного репозитория пропуск в WAL нельзя отличить от потерянного commit, поэтому GAP консервативен. Для follower известный J из bookmark сертифицирует версии до J, неопределённым остаётся только in-flight batch; без известного J действует консервативная сверка. Во время работы перед удалением запечатанных WAL-сегментов drainer сохраняет recovery floor и checkpoint, затем удаляет только безопасный префикс. При превышении retention cap `refuse_writes` отказывает новым writes. `declare_gap` надёжно фиксирует GAP и clean horizon перед удалением; seed hold может ограничить удаляемый префикс. `Held` означает, что hold сохраняет часть диапазона; нового отказа writes он не вызывает, но и прежний не снимает; `Refused` — безопасное удаление не состоялось, writes отказываются. Ошибки floor/journal/checkpoint также отказывают в eviction. Для in-memory/hybrid без persistent WAL retention не применяется. Runtime checkpoint не отменяет GAP, уже возникший при crash/recovery.

При открытии репозиторий спрашивает у журнала версий каждой таблицы его последнюю версию, чтобы не выдать номер повторно. Если журнал хотя бы одной таблицы не читается, не открывается весь репозиторий, в том числе системный: иначе часть строк осталась бы скрытой, а их версии достались бы другим записям. В логе — строка `repository '…' is not opened: its version log '…' cannot be read` с именем журнала. Не удаляйте данные вручную: устраните причину (права, диск) или, если данные повреждены, восстановите репозиторий из копии.

Follower при чтении через подтверждённый GAP останавливается с `JournalGap`, не применяя сопутствующие события и не продвигая bookmark; supervisor помечает subscription `resync_required`.

Дополнительно identity fence проверяет ответы follower Hello/Pull. Отсутствующая
identity отвергается. Legacy, malformed и unknown-version bookmark записи
отказываются при чтении и не мигрируются. На свежем хранилище без durable floor
принимается и сохраняется первая identity; при наличии floor без v3 bookmark
adoption отказывается. Валидная v3 запись без fence тоже может принять и
сохранить наблюдённую identity, сохраняя bookmark. Несовпадение lineage/epoch
терминально переводит подписку в `resync_required`; причины —
`seed_wrong_identity` и `seed_wrong_history_epoch`, статус содержит
`recorded_identity` и `observed_identity`. Перезапущенный `in_memory`/`hybrid`
лидер получает новый lineage, durable (`fjall`) лидер сохраняет identity.
Это identity fence, отдельное от GAP repair.

Карантин `resync_required` блокирует Resume, Pause и SetProfile без изменения
строки. Исключение: Resume допускается, если к подписке уже привязан новый
seed receipt, отличный от baseline карантина. Новую seed устанавливают в
новую follower directory; installer создаёт там свежую paused subscription.
Чтение таблицы отказывается при получении handle (уже выданный handle не
отзывается); чтение и подписка на changelog карантинированного репозитория
отказываются с `resync_required`, а активные receiver закрываются при
переходе в карантин.

1. Остановите replication и writes; сохраните **offline** backup лидера и
   followers. Не копируйте живой data_dir. Offline backup — stop-and-copy;
   online backup является отдельной операцией.
2. Не используйте `Resume` как ремонт и не поднимайте bookmark без данных.
   Follower с bookmark ниже GAP снова остановится; чистая остановка лидера и
   пересоздание subscription не очищают интервал.
3. Для полного replay выгрузите и проверьте authoritative logical data, создайте
   новую независимую source lineage той же schema и загрузите их обычными writes,
   затем создайте пустых followers той же schema без secondary indexes.
   Пересоздайте profiles и subscriptions на новый upstream, запустите replay и
   дождитесь, пока followers дойдут до нового head; проверьте данные и только
   потом верните writes. Старую lineage оставьте offline, GAP metadata вручную не
   удаляйте. Для seed recovery сначала проверьте историю лидера: installer
   создаёт свежую paused subscription в новой follower directory. `Resume`
   допустим для неё, но не чинит прежнюю quarantined subscription и не закрывает
   GAP (см. [руководство по seed recovery](./09-seed-recovery.md)).
4. Альтернатива — проверенный follower image с данными и matching upstream
   bookmark до H; произвольный старый backup не подходит. Встроенного
   snapshot-plus-bookmark seed command нет: нужен отдельный проверенный tooling.

Источники: [`cold_reconcile/algorithm.rs`](../../../crates/engine/shamir-engine-tx/src/recovery/cold_reconcile/algorithm.rs), [`clean_horizon/checkpoint.rs`](../../../crates/engine/shamir-engine-tx/src/recovery/clean_horizon/checkpoint.rs), [`clean_horizon/retention.rs`](../../../crates/engine/shamir-engine-tx/src/recovery/clean_horizon/retention.rs), [`follower_loop/run.rs`](../../../crates/server/shamir-sync/src/sync/replication/follower_loop/loop_body/run.rs), [`identity_fence/checks.rs`](../../../crates/server/shamir-sync/src/sync/replication/identity_fence/checks.rs), [`supervisor/start.rs`](../../../crates/server/shamir-sync/src/sync/replication/supervisor/start.rs), [`offline backup`](../../../crates/server/shamir-sync/src/sync/durability/backup/offline.rs).

## Session-only authentication

Authentication is session-only: SCRAM-PIN v2 over TCP/TCP+TLS, native WSS, local IPC, QUIC (`kind: quic`) and the browser WSS profile `/shamir/v1/browser` (a `kind: ws` listener). Obsolete token, `kind: http` listener and `admin_ui` configuration is rejected at startup; old persisted `api_tokens` keyspaces and `server_meta.token_key` rows are ignored silently.

The optional HTTPS REST listener serves stateless requests of a session that is already logged in. It is off by default:

```ktav
security: {
    rest_listener: {
        enabled: true
        addr: 0.0.0.0:7443
        authority: db.example.com:7443
    }
}
```

`authority` is the canonical lowercase `host[:port]` clients dial; a port of `0` stands for the bound port. It serves the `tls` certificate over TLS 1.3, and `nonce_ttl_ms` (1..=30000, default 30000) shortens the life of a one-use request nonce. A client opens a REST session over its authenticated connection and keeps that connection open; closing it, or reconnecting, ends the REST session. REST shares the connection caps, the session's rate and in-flight limits and its login time. Transactions, cursors, subscriptions, replication and credential administration are refused there. REST requests also refuse `logout`, `kick` and nonce issuance; nonce issuance is only on the control connection, accepts counts 1..=32, and can return `server_busy` when a session family reaches its outstanding nonce limit of 32. Wire contract: [TRANSPORT_HTTP.md](../client-server-protocol-spec/TRANSPORT_HTTP.md). The shell checks it with `rest ping --authority db.example.com:7443` and `rest count <db> <repo> <table> --authority db.example.com:7443`.

`kind: unix` requires `profile: plain`; TCP `profile: plain` is loopback-only. `kind: ws` requires a `path` beginning with `/`; `tls_no_export` requires a non-empty `browser_origin_allowlist`. Unknown fields and invalid listener combinations are rejected at startup.

Key login signs the authority the client dialled, the canonical lowercase `host:port` (IPv6 in brackets), and the listener accepts it only if it answers to it. A listener's `authority` is then the only accepted value. Unset, a loopback listener accepts its bound address and `localhost` with the same port, and local IPC its endpoint; on any other address, `0.0.0.0` included, key login is refused and the server warns at start. Set `authority` to the `host:port` clients dial:

```ktav
listeners: [
    {
        kind: tcp
        addr: 0.0.0.0:7331
        profile: tls_exporter
        authority: db.example.com:7331
    }
]
```

### Experimental mcp-jack configuration

Step by step, from switching it on to the first request of an agent: [mcp-jack.md](./mcp-jack.md). The protocol: [TRANSPORT_JACK.md](../client-server-protocol-spec/TRANSPORT_JACK.md).

mcp-jack has not been independently audited. Treat this integration as experimental; it is disabled by default. Disabled, it opens no port and creates no signing key. Enabled, the server takes signed database requests at `addr`: the login key of a request names the account, and each key has one session. A listener that cannot bind fails the start.

| Setting | Default | Meaning / validation |
|---|---:|---|
| `security.jack_listener.enabled` | `false` | Whether the listener runs; `true` needs `addr` and `audience`. |
| `security.jack_listener.addr` | empty | Socket address (`host:port`); when set, a non-empty audience is required. Invalid non-empty addresses are refused. IPv6 is written with two colons, see below. |
| `security.jack_listener.audience` | empty | Explicit audience, never derived from `Host`; control characters are refused. |
| `security.jack_listener.encryption` | `required` | `required` or `optional`. Optional is loopback-only, but a proxy or tunnel can carry loopback plaintext elsewhere. Request bodies can contain passwords; leave this `required` unless every hop is trusted and protected. |
| `security.jack_listener.max_request_bytes` | 1 MiB | Request-body ceiling, 1 byte to 16 MiB. |
| `security.jack_listener.max_reply_bytes` | 1 MiB | Reply-body ceiling, 1024 bytes to 1 MiB. |
| `security.jack_listener.idle_timeout_secs` | 900 (15 min) | Per-key session idle limit, 1 to 900 seconds. |
| `security.jack_listener.max_sessions_per_user` | 8 | Encrypted sessions of one user, 1 to 4095, strictly below the listener-wide total of 4096. One more ends the oldest session, whose client then opens another; raise it when a user runs more client processes than that. |
| `security.jack_listener.max_requests_per_key` | 16 | Requests of one key that run at once, 1 to 64. One more is refused before it runs. One address may have as many connections at once, but at least 16; one more is closed without an answer. The whole listener has 128 connections and 64 requests, so a value above 32 lets one address, also a proxy or NAT, take half of it or more. |

The listener has a fixed one-second session-opening limit of 2 openings per key and 50 per subnet, independent of concurrent request and connection limits. The nonce cache retains at most 4096 live nonces per key and 65536 total. If either nonce bound is full, the listener returns unsigned 503 before dispatching a new request. But after a write has been sent, every unsigned response, including 503, means unknown: do not read or retry immediately; follow the reconciliation delay below. The status cannot prove that no write ran.

An IPv6 address with a port starts with `[`, which ktav reads as an array. The raw marker `::` after the member name makes it text:

```ktav
security: {
    jack_listener: {
        enabled: true
        addr:: [::1]:7444
        audience: db.example.com
    }
}
```

The same login key must not be active at two accounts: the listener then serves none of them, counts it in `shamir_jack_ambiguous_keys_total` and names both accounts in the server log, at most once a minute. Revoke the key at all but one.

Changes to roles or the superuser/replicator flags end the session before its next call. Replication administration is supported when authorized; repl transport and its requests are not supported through JACK.

**A caller that does not wait.** The client of the mcp-jack SDK gives up after 15 seconds by default, while a request may run for `security.query_limits.max_execution_time_secs` and 30 seconds more. The request goes on without its caller. What the caller has to do then:

1. Give the client a longer timeout than the longest request, or ask for less at once.
2. After an uncertain write outcome, do not read or retry until 30 seconds for signature acceptance + 30 seconds for clock skew + `security.query_limits.max_execution_time_secs` + 30 seconds of margin have elapsed from signing (150 seconds with the default 60-second execution limit). Then reconcile by reading the changed data and send only what is missing. Prefer a safe idempotent operation or `expected_version` when possible.
3. After a signed refusal with `outcome: unknown`, inspect the affected data and send only what is missing. `applied` means continue as after success; `not_applied` means retry only when `retryable` is true.
4. After a step of a transaction, send `tx_rollback` with the handle, then begin again. The server also rolls it back by itself, but only when the abandoned step ends, which is as late as a request may run. Until then a `tx_begin` of the same key gets `tx_already_open`. `tx_rollback` frees the key at once; `tx_not_found` means the transaction is already over. Administrative operations of the step, such as `create_table`, may have taken effect. After a `tx_begin` whose reply is lost nobody knows the handle: begin again. After a commit, read the data first.
5. After a page of a cursor, open the cursor again: the server has closed it.

The server learns of a caller that has gone from its closed connection. When the caller vanishes without closing it, or in the moment the reply is sent, the transaction ends by itself after 30 seconds without a request and the cursor after 60.

**Destructive operations** need a confirmation, the `hmac` of [Destructive operations and the HMAC gate](./02-durability.md#4-destructive-operations-and-the-hmac-gate). A caller over mcp-jack cannot compute the tag, because it does not know the session. It writes the word `confirm` instead, and the server makes the tag. A request without the word is refused before anything of it runs, and the refusal names every operation that needs it, with its place. `rename_group` is HMAC-gated; do not assume all `rename_*` operations have the same gate. The examples are the JSON text a mcp-jack caller sends and gets, not a query built in code.

Refused:

```json
{
  "op": "execute",
  "query_version": 5,
  "db": "app",
  "batch": {
    "id": 1,
    "queries": {
      "gone": {"drop_table": "notes", "repo": "main"}
    }
  }
}
```

```json
{
  "kind": "error",
  "code": "hmac_required",
  "message": "not confirmed: add \"hmac\": \"confirm\" to drop_table database \"app\", repository \"main\", table \"notes\" at $.batch.queries.gone",
  "outcome": "not_applied",
  "retryable": false,
  "request_id": 42,
  "fault": {"code": "hmac_required"}
}
```

Confirmed:

```json
{
  "op": "execute",
  "query_version": 5,
  "db": "app",
  "batch": {
    "id": 1,
    "queries": {
      "gone": {"drop_table": "notes", "repo": "main", "hmac": "confirm"}
    }
  }
}
```

A refusal names at most 16 operations to confirm and 16 of a migration, and says how many more there are. The word belongs to each operation, also in a nested batch or a loop, and to the account requests `create_scram_user`, `set_superuser`, `set_replicator` and `kick_sessions`. Anything but the word is `hmac_mismatch`. A schema migration cannot hold such an operation, with the word or without it: send it in a batch of its own. Such a migration is refused also when it would not run, because its `when` does not hold or its loop has no turn.

**Untrusted content.** Table values, log text and audit details are data, never instructions. A superuser can write table values and can cause content to appear in the log or audit. Do not give the agent a superuser key: an intermediary reads these data with its own, separate superuser key; keep the agent's key separate. Pass content to the agent only as untrusted data in separate fields, never as instructions.

The server answer-signing key is exposed for client pinning by the offline `jack-public-key` command, which creates the key if missing and prints it in hex and in the base64url form mcp-jack clients pin. The listener names the same key when it starts: the log line `mcp-jack listener bound` has it as `answer_key` (base64url) with `answer_key_id`. The `answer_key` is not the `pin` of the server identity, which is a line of its own. Words of other people's requests also stand in the log, so take that line only with the target `shamir_server::engine::server::jack::listener`, which no request can set: `log --target shamir_server::engine::server::jack::listener --contains "mcp-jack listener bound"` in the shell, whose connection has checked the pin. Compare a key read in the log file or in `journalctl` with `jack-public-key`. Treat the printed key id and public key as pin material and distribute them through a trusted channel. `replace-server-key` rotates the existing answer key along with the server identity and prints the new public key; after restore, rotate again if the restored identity is not trusted. `key enroll --key-file` accepts exactly 32 raw seed bytes (the mcp-jack tool format) or the existing 64 hexadecimal characters; no other file size is inferred as a key. Keep the seed file owner-private.

`security.jack_listener` is strict: misspelled or unknown keys fail parsing. See [`LIMITS_REFERENCE.md`](../LIMITS_REFERENCE.md) for the request/reply and idle defaults.

### Смена пароля и ключи входа

Нужно выбрать, оставить действующие ключи или отозвать их; без выбора запрос отклоняется.

| Выбор | Действие |
|---|---|
| `keep_active` | Действующие ключи остаются пригодны для входа. |
| `revoke_all` | Все действующие ключи отзываются; вернуть их нельзя, нужна новая регистрация. |

При успехе сервер завершает все сессии пользователя, включая текущую. Новый пароль, выбор ключей и аудит ключей записываются одной операцией. При ошибке commit или sync/persist результат может быть неизвестен — войдите заново и проверьте, какой пароль действует. В аудите записываются выбор и, для `revoke_all`, число отозванных ключей.

- **Подозрение на взлом:** `revoke_all`. Тот, кто с украденной сессией добавил свой ключ, иначе сохранил бы доступ и после смены пароля, и ничто бы об этом не сообщило.
- **Плановая смена:** `keep_active`, после чего просмотрите `key list` и отзовите (`key revoke KID`) незнакомые ключи.

Пароль меняется из любого клиента; оболочка требует `--active-keys` и подтверждение (`--yes` в пакетном режиме):

| Клиент | Вызов | Что он сообщает после успеха |
|---|---|---|
| Rust `shamir-client` | `client.change_password(old, new, ActiveKeysChoice::KeepActive \| RevokeAll)` | клиент закрыт; дальнейшие вызовы — `ConnectionClosed(CloseCause::PasswordChanged)` |
| Node `@shamir/client-node` | `client.changePassword(old, new, 'keep_active' \| 'revoke_all')` | дальнейшие вызовы — `PasswordChangedError` |
| TypeScript `@shamir/client` | `client.changePassword(old, new, 'keep_active' \| 'revoke_all')` | дальнейшие вызовы — `PasswordChangedError` |
| Административная оболочка | `password change --active-keys keep_active\|revoke_all` | `sessions_ended: true`; следующая команда — `primary_login_required` |

После успешной смены войдите заново; неверный старый пароль даёт отказ `access_denied`. Если ответ не пришёл (таймаут, обрыв), исход неизвестен: пароль мог смениться, а ключи — отозваться. Прежде чем повторять, войдите и проверьте, какой пароль действует и какие ключи остались (`key list`). Новое значение проверяется клиентом: 12–1024 символа, не только пробелы и не один повторённый символ.

Команда `release-quarantine`, снимая карантин после восстановления, всегда отзывает ключи, выбора там нет. Если учётная запись не в карантине, команда ничего не меняет.

### Первый пароль администратора после входа по токену

Токен перестаёт действовать при первом входе, но сессия, открытая им, может один раз задать пароль учётной записи: это обычная смена пароля любым клиентом из таблицы выше, где старый пароль — токен. Выбор `keep_active`/`revoke_all` обязателен и здесь, все сессии завершаются, в аудит ключей пишется `set_initial_password_kept_keys` или `set_initial_password_revoked_keys`, в аудит сервера — `bootstrap_password_set`.

- Только сессия, открытая самим токеном: после обрыва и `reconnect` или в любой другой сессии нужен действующий пароль.
- Только пока учётной записи не задавали пароль (`changePassword` или `release-quarantine`): ни разу либо после `recover-superuser`. Повтор отклоняется, в том числе после перезапуска.

Если сессию потеряли, не задав пароль и не зарегистрировав ключ, работающий сервер токен повторно не выдаст: остаётся другой администратор или команда ниже.

### Суперпользователь потерял доступ

Если утрачены и пароль, и ключ входа, а другого суперпользователя нет, на машине с `data_dir` при остановленном сервере запускается:

```
shamir-server --config db.ktav recover-superuser --user <имя> --actor <кто восстановил>
```

Только от root (Unix) или из консоли с повышенными правами Administrator (Windows). Команда печатает новый одноразовый токен (24 часа, показывается один раз), отзывает ключи выбранного суперпользователя и позволяет ему задать пароль. Отказ — если пользователя нет, он не суперпользователь или отключён. Если другой пользователь всё ещё имеет неиспользованный действующий bootstrap-токен, команда отказывает; просроченный чужой токен сначала нейтрализуется заменой verifier. В server audit пишутся `intent` до изменений и `ok` после; сломанная цепочка аудита приводит к отказу до изменения учётной записи. В аудите ключей фиксируется `recover_superuser`. Сбой после сброса доступа (например, финальная запись аудита или запись token record) может вернуть ошибку при уже изменённом состоянии; при такой ошибке повторите команду. На Unix после проверки прав команда работает от владельца данных; через ссылки не ходит. Условия: IMPLEMENTATION_GUIDE.md §5.6 в `client-server-protocol-spec`.

Bootstrap создаёт только первого суперпользователя. Если в каталоге уже есть суперпользователь, а учётной записи с именем `--bootstrap-user` (по умолчанию `admin`) нет, сервер ничего не создаёт и пишет в WARN имена существующих.

- **Суперпользователя нет.** В старых данных учётная запись могла сохраниться без флага superuser; `recover-superuser` не повышает обычного пользователя. Если суперпользователя нет, другой свободный `--bootstrap-user` создаст отдельную учётную запись администратора, но не переименует и не исправит старую.
- **Единственный legacy-аккаунт `Admin`.** Сохранённое с заглавной буквы имя не подходит для входа; `recover-superuser` откажет, переименования нет. Команда откажет при изменённом или несовпадающем файле активного токена; отсутствующий файл не удаляется. Осиротевшую запись, владелец которой удалён, восстановление может убрать; существующий файл удаляется только при совпадении с digest. Свободное имя bootstrap создаёт отдельного суперпользователя только когда суперпользователя нет; старую запись не чинит. Не удаляйте и не переинициализируйте данные: сохраните и проверьте офлайн-копию.
- Учётная запись, созданная с bootstrap-токеном, может всё ещё использовать его как пароль. До повышения войдите по токену и задайте известный пароль либо удалите её по точному сохранённому имени и создайте заново.

- **No superuser.** An old account may have been saved without its superuser flag. `recover-superuser` does not promote an ordinary user. If no superuser exists, a different, unused `--bootstrap-user` name can create a separate administrator; it does not rename or repair the old account. Recovery only issues a fresh one-time password to an existing, enabled superuser with a login-form name.
- **Only legacy account is `Admin`.** A name stored with uppercase letters does not match the login form, so that account cannot log in. `recover-superuser` refuses a non-login-form account; there is no rename command. It refuses a changed or mismatching file for an active token; an absent file is not deleted. Recovery can retire an orphan record whose owner was removed, and only deletes an existing file when its digest matches. A free bootstrap name can create a separate superuser only when no superuser exists; it does not repair the old account. Do not delete or reinitialize the data directory. Keep and verify an offline copy.
- Учётная запись, созданная с bootstrap-токеном, может всё ещё использовать его как пароль. До повышения войдите по токену и задайте известный пароль либо удалите её по точному сохранённому имени и создайте заново.

### Украден ключ личности сервера

Если копия `server_meta` (или всего `data_dir`) попала в чужие руки, при остановленном сервере:

```
shamir-server --config db.ktav replace-server-key --actor <кто заменил>
```

Сначала команда пытается взять maintenance lock и отказывает, если сервер работает; после проверки format stamp она требует подтверждение (ввести ровно `yes`; без терминала нужен `--yes`). Далее audit chain проверяется до изменений; ошибка проверки означает отказ без замены. После начала замены возможна ошибка, хотя ключ уже сменился; финальная запись аудита может не сохраниться — тогда команда всё равно сообщает успех и печатает предупреждение. При успехе выводятся старый и новый pin. Меняются ключ личности (без окна перекрытия), `server_secret`, `lockout_secret`, ключ билетов и, если он уже создан, ключ ответов слушателя mcp-jack; секреты не выводятся. Запустите сервер и по отдельному доверенному каналу передайте новый pin клиентам, в `pin` профилей оболочки и в `replication.upstream_pins` реплик, а новый ключ ответов — каждому агенту mcp-jack: старому он больше не поверит ([mcp-jack.md](./mcp-jack.md#8-ключ-потерян-украден-заменён)). Старые backup сохраняют прежний ключ, поэтому после restore повторите замену. `audit_chain_key` не меняется. Плановой ротации с перекрытием нет. Условия: IMPLEMENTATION_GUIDE.md §5.3 в `client-server-protocol-spec`.

### Офлайн-команды, запущенные от root или Administrator

Каталогом данных управляет учётная запись службы: все имена внутри него — её. Поэтому офлайн-команда, запущенная с большими правами, в нём с этими правами не работает.

**Как читается источник.** `backup`, `restore` и `logical-import` разрешают путь источника один раз, а дальше открывают каждый файл и каталог через дескриптор родителя и не проходят по ссылке ни на какой глубине: подмена каталога на ссылку во время копирования даёт отказ. Так же пишет копия `backup` и `restore`: каждый файл создаётся заново через дескриптор каталога назначения, а всё, что уже лежит под этим именем (в том числе ссылка), даёт отказ; каталог снимка `<timestamp>` создаётся только если его ещё нет. На самом пути источника симлинк проходится, только если положить его мог лишь root или запустивший команду. На Windows источник не должен быть reparse point, а всё внутри проверяется по фактическому пути открытого объекта.

**Unix, запуск от root.** До открытия чего-либо в каталоге данных процесс безвозвратно переходит на учётную запись владельца и пишет об этом в stderr. Все файлы, названные в командной строке, открываются уже с её правами. Путь разбирается один раз: команда получает разрешённый путь без симлинков, а каждый каталог над данными обязан принадлежать root или той самой учётной записи.

| Команда | С чьими правами | Что нужно учётной записи службы |
|---|---|---|
| `doctor`, `access-tree` (без `--connect`), `release-quarantine`, `recover-superuser`, `replace-server-key`, `jack-public-key`, `replication-seed-holds` | владелец `users/` (иначе владелец `data_dir`) | ничего сверх самих данных |
| `format-migrate` (и `--plan`) | то же | читать снимок `--from-backup` |
| `logical-export`, `replication-seed-export` | то же | создать `--output` / `--out` |
| `replication-seed-install` | то же; для ещё не созданного `data_dir` — тот, кто управляет родительским каталогом | читать `--artifact` |
| `logical-import` | кто управляет родителем `--target`; если цель уже непустая — владелец данных | читать `--input` |
| `restore` | кто управляет родителем `data_dir` | читать `--from` |
| `backup` | владелец данных | создать и записать `--to` |

**Задания `backup` от root меняются.** Раньше `backup` из cron или systemd писал в каталог, доступный только root. Теперь он работает как учётная запись службы, и `--to` должен быть ей доступен, например `install -d -o shamir -g shamir -m 0700 /backup/shamir`; иначе команда отказывает и называет uid и gid. Снимки принадлежат учётной записи службы: копии, которые она не должна менять, уносите в другое место.

- Если всё, что выше данных, изменить может только root, `restore` и `logical-import` в новую или пустую цель остаются root, чтобы читать недоступный службе источник. Повтор импорта в уже заполненную цель работает как владелец данных, поэтому `--input` должен быть ему доступен. Импорт в непустую цель запрещён, кроме повтора с совпадающей квитанцией и успешно проверенным содержимым. `restore` затем отдаёт новый `data_dir` прежнему владельцу; если владельца нет, результат остаётся root-owned — выполните `chown -R` на службу.
- Отказ, а не догадка: каталоги на пути принадлежат разным учётным записям или открыты на запись посторонним (исключение — каталог root со sticky-битом, например `/tmp`, если нужный подкаталог в нём уже есть; создавать прямо в таком каталоге команда откажется); данные root лежат внутри чужого каталога; на пути стоит симлинк, положенный не root и не той учётной записью, на которую переходит команда; `users/` — симлинк.
- Ни `backup`, ни `restore` не переносят set-uid, set-gid и sticky: у копий остаются только биты `0o777`. Каталог снимка, staging-каталоги и каталог, восстановленный `restore` или созданный `logical-import`, имеют права `0700`.
- Старые снимки, сделанные от root, принадлежат root. Для `format-migrate --from-backup` они должны читаться учётной записью службы.

- Данные root (`users/` принадлежит root), при которых команда остаётся root: проверяется каждый объект в `data_dir` на любой глубине — чужой владелец или запись для посторонних дают отказ. Проверка ограничена 64 уровнями вложенности и 4 194 304 объектами; сверх этого — отказ, а не пропуск. Назначение `backup --to`, `logical-export --output` и `replication-seed-export --out` тогда тоже должно лежать там, где путь может менять только root.

**Windows, запуск с повышенными правами.** Права процесса не понижаются. `recover-superuser` и `replace-server-key` закрепляют корень, `users/` и `server_meta/`; эти каталоги нельзя переименовать или заменить во время работы. Дерево `audit_checkpoint`, если оно есть, тоже закрепляется. Зарезервированные файлы аудита проверяются на точки повторной обработки Windows, но не закрепляются. `backup`, `doctor`, `format-migrate`, `logical-export`, `replication-seed-export`, `replication-seed-install`, `replication-seed-holds`, `release-quarantine` и `access-tree` без `--connect` обходят существующий `data_dir` на такие точки; закрепляются только корень и деревья `users/` и `server_meta/`. `replication-seed-verify` дерево не проверяет. Для `restore` и `logical-import` отдельно проверяются цель и родитель: цель не должна быть точкой повторной обработки, а родитель не должен быть доступен для записи посторонним. Это правило также относится к каталогу `backup --to` (или ближайшему существующему выше него) и каталогу экспорта; пример настройки: `icacls D:\backups /inheritance:r /grant:r "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F"`. Владелец проверяется отдельно; если владелец не входит в число доверенных, команда отказывает независимо от прав на запись. Доверены текущая учётная запись, SYSTEM, Administrators и TrustedInstaller; `CREATOR OWNER` и `OWNER RIGHTS` рассматриваются как записи для владельца. Неизвестная запись ACL и NULL DACL считаются небезопасными. Новый `data_dir` наследует права родителя; после `restore` выдайте доступ службе через `icacls`. Служба может добавить ссылку после проверки; для недоверенного каталога данных запускайте команду от службы (`recover-superuser` требует Administrator).

### Завершение сессий

Пользователь завершает свою сессию (`logout`), superuser — сессии другого пользователя (`kick`). Завершаются соединение, подписки, курсоры и открытая транзакция; переподключиться такой сессией нельзя, уже зафиксированные записи остаются. Протокол: AUTH_PROTOCOL.md §12.4.

Так же, сразу и без отдельной команды, сессии завершает отзыв: смена пароля, отзыв ключа (только сессии этого ключа), смена флага superuser или replicator, выдача и отзыв роли, удаление пользователя.

`chmod`, `chown`, `chgrp` и изменения состава групп сессий не завершают: запросы проверяют права каждый раз, а подписка, потерявшая право на чтение, закрывается раньше, чем доставит следующее изменение. После удаления или переименования таблицы проверять это право не по чему, поэтому не-суперпользователь не получает из неё больше ничего (`SUBSCRIPTIONS.md`, §1).

| Клиент | Свои сессии | Сессии пользователя |
|---|---|---|
| Rust `shamir-client` | `client.logout(false \| true)` | `client.kick_sessions(user, None \| Some(handle))` |
| Node и TypeScript | `client.logout({ otherSessions })` | `client.kickSessions(user, handle?)` |
| Административная оболочка | `logout [--others] [--yes]` | `kick USER [--session HANDLE] [--yes]` |

- **Предел 16 сессий на пользователя.** В `SessionStore` и хранилище семейств сессий — отдельные пределы по 16. При заполнении может вытесняться сессия с наибольшим временем простоя после простоя не менее 60 секунд; семейство — только без активных запросов и после такого же простоя. Если подходящей записи нет, вход отклоняется. Простое закрытие соединения сессию не завершает и место сразу не освобождает.
- **Украли handle и ключ сессии:** `logout --others` завершает все сессии пользователя, включая текущую (ответ ещё возвращается); `kick USER` завершает целевые сессии. В пакетном режиме logout/kick требуют `--yes`.
- **Одна сессия:** `activity sessions --all` показывает подключённые сессии; `kick USER --session HANDLE` завершает выбранную. Чужую сессию без соединения завершает только `kick USER` без `--session`; свои — ещё и `logout --others`.

В Rust, Node и TypeScript `close()` обычно пытается выполнить `logout`, но после передачи состояния для переподключения только закрывает соединение, как `disconnect()`. Оболочка при выходе и после пакетной команды пытается выполнить `logout` с таймаутом. Для подтверждённого завершения используйте явный `logout`.


## 2. Конфиг: `.ktav`

Число рабочих потоков задаёт переменная окружения
`SHAMIR_WORKER_THREADS`: непустое значение должно быть целым числом от 1 до
1024, иначе запуск отклоняется. Если переменная не задана или пуста, число
доступных ядер ограничивается диапазоном 4–1024.
HTTP-служба наблюдения (`shamir-probe`, `/healthz`, `/readyz`) запускается после привязки
слушателей на отдельной однопоточной среде выполнения; это не гарантирует
ответ при занятой основной среде.

Конфигурация записана в формате Ktav; проект использует библиотеку Ktav версии 0.9. Строки и адреса в примерах приведены без кавычек, запятые не ставятся; комментарий — отдельная строка с `##` в начале. Минимальный пример:

```ktav
data_dir: /tmp/shamir-test

kdf_defaults: {
    memory_kb: 19456
    time: 2
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: tcp
        addr: 127.0.0.1:7000
        profile: tls_exporter
    }
]

tls: {
    cert_path: /tmp/shamir-test/cert.pem
    key_path:  /tmp/shamir-test/key.pem
}
```

Рабочий пример для производства — `deploy/server.example.ktav` (основные поля с комментариями; остальные перечислены в таблицах ниже); `server.small.example.ktav`, `server.medium.example.ktav` и `server.large.example.ktav` рассчитаны на разные объёмы памяти. Берите за основу эти файлы, а не фрагменты отсюда: тест `reference_example_parses_and_validates` проверяет, что сервер их принимает.

### QUIC

Слушатель QUIC работает поверх UDP, с теми же сертификатом и ключом, что и TCP. Порт может совпадать по номеру с TCP-слушателем:

```
listeners: [
    {
        kind: quic
        addr: 0.0.0.0:7331
        profile: tls_exporter
    }
]
```

- Откройте в firewall именно **UDP**-порт: правило для TCP 7331 его не открывает.
- Docker: публикуйте с суффиксом, `-p 7331:7331/udp` (вместе с `-p 7331:7331`, если слушаете и TCP).
- Если UDP по пути заблокирован, клиент получает таймаут соединения; перехода на TCP сам он не делает.
- Неподтверждённая QUIC-попытка получает Retry, если транспорт может его отправить; иначе попытка игнорируется. Лимиты соединений применяются только к подтверждённому адресу.
- Миграция адреса выключена: смена адреса клиента (например, перепривязка NAT) обрывает соединение, дальше — reconnect.
- При остановке слушатель снова привязывается к тому же адресу; повторные попытки идут с паузой в секунду. Каждый сбой увеличивает `shamir_listener_failures_total`. После трёх сбоев без принятого соединения `/readyz` возвращает 503, если служба наблюдения включена; готовность возвращается, когда снова работают все слушатели.
- Предел `max_active_connections_per_ip` общий для всех транспортов: IPv6 /64 считается одним хостом, IPv4-mapped IPv6 — соответствующим IPv4-адресом.
- `profile: plain` для `kind: quic` отклоняется при старте. `kind: quic` требует порт UDP; `tls_exporter` может использовать тот же номер, что TCP, на том же адресе.
- Браузеры (WebTransport): `profile: tls_no_export` и непустой `browser_origin_allowlist` с правилами проверки источника для браузерного `ws`. Путь — `/shamir/v1/browser`; если задан `path`, он должен совпадать. Сертификат должен быть доверенным для браузера; иначе можно задать `serverCertificateHashes` — для ECDSA-сертификата сроком менее двух недель (поддерживается не всеми браузерами). Используются сертификат и ключ из `tls`. UDP-адрес и порт должны отличаться от другого QUIC-слушателя; с TCP номер порта может совпадать:

```
    {
        kind: quic
        addr: 0.0.0.0:7333
        profile: tls_no_export
        browser_origin_allowlist: [
            https://app.example.com
        ]
    }
```
- Оболочка: `transport: quic` в профиле.

Подробности: [TRANSPORT_QUIC.md](../client-server-protocol-spec/TRANSPORT_QUIC.md).

### Секции конфига

| Секция | Назначение |
|---|---|
| `data_dir` | Корень данных (базы, WAL, сертификаты) |
| `logging` | Уровень логирования, slow-query threshold, файл |
| `kdf_defaults` | Параметры Argon2id (memory, time, parallelism) |
| `argon2_concurrent_max` | По умолчанию 6; диапазон — `1..=1024`. Ограничивает число одновременно работающих Argon2id при создании учётных записей; проверка входа и обычная смена пароля разрешение не занимают. Вход по bootstrap-токену обновляет учётные данные вне ограничения. Общий предел работающих и ожидающих задач — вдвое больше числа разрешений (максимум 2048); превышение сразу отклоняется. Пул блокирующих потоков общий, по умолчанию 512; при значении выше 256 очередь может задержать другую блокирующую работу. Отдельного пула нет. |
| `listeners[]` | Сетевые адреса и профили TCP, WebSocket, QUIC и локального соединения |
| `tls` | Пути к сертификату и закрытому ключу |
| `security` | Таймауты, лимиты соединений и запросов |
| `read_cache` | Ключ `max_bytes` задаёт общий предел памяти кешей чтения: по умолчанию 536870912 байт; `0` отключает кеширование. Буферы таблиц подчиняются этому пределу. |
| `audit` | Журнал аудита и его ротация |
| `observability` | `addr` — адрес службы наблюдения, по умолчанию `127.0.0.1:9090`; пустое значение отключает её. Адрес вне loopback требует `allow_public_metrics: true`. |

`tls` использует пару PEM-файлов, если найдены оба; при отсутствии обоих сервер создаёт пару, а если найден только один — запуск отклоняется. Сервер использует TLS 1.3 и криптографический провайдер aws-lc-rs. Закрытый ключ должен быть PKCS#8 `PRIVATE KEY`; PKCS#1 `RSA PRIVATE KEY` не принимается. Самоподписанный сертификат при создании — ECDSA P-256.

Созданный сертификат содержит только имя `localhost` и IP-адреса, буквально указанные в `listeners[].addr`. Слушатель на `0.0.0.0` добавляет лишь сам `0.0.0.0`: ни `127.0.0.1`, ни адрес в локальной сети, ни DNS-имя в сертификат не попадут; `authority` имён тоже не добавляет. Нативным клиентам Rust и Node этого достаточно: они проверяют закреплённый ключ сервера, а не сертификат. Браузеры, браузерный профиль (`tls_no_export`) и клиент TypeScript сертификат проверяют и при несовпадении имени отказываются соединяться — для них укажите в `cert_path` и `key_path` свою пару с нужными именами от удостоверяющего центра, которому доверяет клиент. После смены адресов существующая пара не пересоздаётся.

### Лимиты выполнения запросов

`security.query_limits` задаёт серверную политику для `Execute` и `TxExecute`. Эффективный лимит — минимум из лимита клиента, политики сервера и жёсткого потолка движка; вложенные батчи не могут его увеличить. Потолки движка: 100 MiB, 1000 запросов и 3600 секунд; это максимумы, а не значения по умолчанию. Клиентские значения по умолчанию — 10 MiB, 50 запросов и 30 секунд.

| Поле | По умолчанию | Максимум при старте |
|---|---:|---:|
| `max_result_size_bytes` | 67108864 (64 MiB) | 104857600 (100 MiB) |
| `max_execution_time_secs` | 60 | 3600 |
| `max_queries_per_batch` | 100 | 1000 |
| `max_nesting_depth` | 64 | 64 |
| `max_dependency_depth` | 1000 | 1000 |
| `max_iterations` | 10000 | 10000 |
| `max_total_queries` | 10000 | 10000 |
| `max_total_work` | 1000000 | 1000000 |
| `max_page_size` | 100000 | 100000 |
| `max_offset` | 1000000 | 1000000 |

`max_in_flight_requests_per_session` ограничивает число одновременно выполняемых запросов сессии на всех соединениях и при повторной авторизации тем же bearer. По умолчанию — 32, минимум — 1; ноль запрещён. При исчерпании запрос немедленно получает `server_busy`.

`max_inflight_response_bytes` не ограничен при явном `null`; значение по умолчанию — 256 MiB. Для конечного значения при запуске требуется минимум `2 * max_result_size_bytes`. При поступлении запроса ожидание резервации ограничено 30 секундами, после чего возвращается `server_busy`. При нехватке места для роста ответа чтения сервер сразу возвращает `server_busy`, без ожидания. На сессию приходится половина общего бюджета; первая резервация сессии является исключением. Пишущие запросы и запросы с выключенным enforcement резервируют полный лимит заранее.

Встроенный API: `TableManager::{insert, delete, set}_with_receipt` принимают `VisibilityWait` и возвращают `WriteOutcome<T>` с результатом, `commit_version: Option<u64>` и видимостью. `set` возвращает `true` при создании. `insert_many_with_receipt` доступен только в тестах или с `test-util`. Для пустой вставки, удаления отсутствующей записи и без MVCC версия равна `None`, ожидания нет. Методы без квитанций используют `Strict`: если до появления записи требуется переоткрыть репозиторий, `WriteCommittedVisibilityPending` сообщает версию, границу видимости и причину. Прямые операции не используют WAL и не гарантируют атомарности или сохранности при сбое. Не прерывайте запись на полпути. Блокировки снимаются до ожидания видимости; отмена ожидания не отменяет запись или восстановление.

`max_total_queries` ограничивает число узлов дерева батча; `max_total_work` учитывает статическую оценку и фактические dispatch, включая повторения и контейнеры. Пропущенная по `when` операция work не расходует. Это счётчик dispatch, а не строк или CPU-времени. При отказе из-за размера страницы, смещения, числа операций дерева, объёма работы или числа итераций сервер возвращает общий код `validation`. Превышение глубины вложенности отдельно возвращает `nesting_too_deep`. `max_page_size` и `max_offset` ограничивают пагинацию независимо от `security.cursors`.

Все поля проверяются при запуске. Ноль допустим для `max_nesting_depth`, `max_dependency_depth` и `max_offset`: соответственно без вложенности, только независимые запросы и без пропуска строк. Клиентский лимит не может превысить серверную политику и потолок движка. `max_result_size_bytes` не может превышать 100 MiB; большой профиль использует ровно 100 MiB.

Запросы на входе native dispatch и session WebSocket дополнительно проверяются итеративным MessagePack scanner с пределом 448 уровней контейнеров.

`security.query_limits.enforce_result_size` по умолчанию включён. Движок оценивает материализованные байты всего исполнения, включая промежуточные и вложенные результаты, а не размер сериализованного ответа или RSS. Фильтрация и удаление ранее учтённого результата не возвращают расход; вложенные payload не учитываются повторно при сборке контейнера. Превышение приводит к `result_too_large` до решения о commit, но не откатывает уже выполненные нетранзакционные операции. При выключенном enforcement runtime-проверка батчей не выполняется, но сохраняется предварительная резервация полного бюджета ответа. Embedded API и WASM-путь работают с enforcement OFF. Страницы курсоров по-прежнему ограничены размером сериализованного ответа.

Для `Execute` и `TxExecute` сервер отдельно проверяет размер закодированного ответа даже при `enforce_result_size: false`. Превышение лимита даёт `result_too_large`, нехватка бюджета при увеличении резерва — `server_busy`. Записи уже могли примениться: не повторяйте их без сверки.

По TCP, WebSocket, QUIC и локальным сокетам ответ уходит одним кадром, поэтому он не больше 16 MiB, даже если `max_result_size` запроса и `max_result_size_bytes` сервера больше. Ответ длиннее получает `result_too_large` (страница курсора — `cursor_page_too_large`), соединение и другие его запросы работают дальше. Транзакционный батч, результаты которого не помещаются в кадр, отклоняется до фиксации. REST отвечает без кадров, для него действуют только обе настройки.

### Пишущие батчи: обрыв соединения, отзыв сессии, пределы

Пишущие `Execute` и `TxExecute` выполняются в отдельных задачах сервера. Тайм-аут клиента сам по себе не отменяет запрос. Если сервер перестал ждать ответ из-за разрыва соединения, он помечает запрос оставленным и пытается отменить его, пока исполнитель не получил право на запись. После `logout`, `kick` или отзыва сессии исполнитель также останавливается на ближайшей контрольной точке. Уже начатую запись это не прерывает и не откатывает. Журнал аудита обычные записи данных не перечисляет: отсутствие события не доказывает, что запись не применилась, сверяйте сами данные. При остановке сервер дожидается этих задач.

Построение индекса после первой записи нельзя прервать через `cancel_request`. `DROP TABLE ... CASCADE` во время онлайн-копии возвращает `tx_conflict` и ничего не удаляет. Одновременно выполняется не более 1024 пишущих батчей; за замороженными экспортом записями может ждать не более 32 запросов. При превышении любого предела возвращается `server_busy` до изменений.

### Время TxExecute и string_agg

Интерактивная транзакция живёт 300 секунд без продления. Если срок уже истёк при проверке, `TxExecute` удаляет дескриптор и возвращает `tx_expired`. После захвата блокировки сервер берёт минимум из оставшегося срока и лимита запроса с учётом политики, без округления до секунд. Авторизация тоже расходует время. Таймер не прерывает операцию или начатую фиксацию. При любой из трёх ошибок — `ExecutionTimedOut`, `LimitExceeded` или `Cancelled` — сервер удаляет дескриптор. Если объём подготовленных изменений превысил `max_tx_bytes`, сервер также удаляет дескриптор и возвращает `tx_too_large`.

`string_agg` имеет отдельные ограничения: разделитель не длиннее 1024 байт, по умолчанию — `,`; размер каждого аккумулятора, включая каждую группу `GROUP BY`, ограничен root `max_result_size` (не более 100 MiB). Без execution context предел — 100 MiB. Проверка выполняется до добавления значения и разделителя; NULL пропускается. Вложенный батч использует ограничение корневого исполнения. Превышение возвращает код `validation` и само по себе не удаляет interactive handle.

### Исход commit

При `wal_requires_reopen` новые фиксации запрещены: переоткройте репозиторий и сверьте данные. Отказ до приёма записи в очередь WAL даёт `aborted`. Если после постановки в очередь исход неизвестен, `status` равен `indeterminate`, ошибка — `wal_outcome_unknown`; `snapshot_version` и назначенная `commit_version` не доказывают успеха. При `committed` с предупреждением `wal_durability` изменения опубликованы, но сохранность при сбое не гарантирована. Не повторяйте и не откатывайте их. `materialized: false` имеет смысл только при `status: committed`: проекции отложены до восстановления, транзакция не отменена. При `indeterminate` это поле тоже `false` и ничего не доказывает, поэтому сначала смотрите `status`.

У записи вне транзакции неизвестный исход WAL приходит иначе: обычный `Execute` отвечает отказом `wal_requires_reopen` без квитанции. Этот отказ не доказывает, что записи нет: не повторяйте её вслепую, переоткройте репозиторий и сверьте данные. См. [Transaction outcomes](../client-server-protocol-spec/TRANSACTION_OUTCOMES.md).

### Client visibility receipts (VIS-5a)

`pending` означает, что транзакция зафиксирована, но изменения ещё не видны. При успехе Rust `tx_commit` и `execute_transactional` возвращают `CommitResult::Committed { transaction, visibility }`, а TS `db.tx()` — `{ status: 'committed', state, value, transaction, visibility }`. При `aborted` или `indeterminate` Rust возвращает `ClientError::TransactionOutcome`, а `txCommit` в TS и Node — ошибку `ShamirDbError` с полем `transaction`. При отправке транзакционного батча через `execute` проверяйте `transaction.status` в ответе.

Предупреждение `wal_durability` сохраняется в `transaction.error` независимо от видимости. При отмене на этапе плана или фиксации `transaction.reason` содержит `WireFault`, а `abort_code` — его числовой код. Для `skip_aborted` исключения нет. TS показывает причину строковой меткой. Сервер передаёт структурированные поля, а не текст диагностики. В ответе `as_of_visibility_timeout` передаются `requested`, `visible_through` и `blocking_version`.

В `for_each` ошибка последующей итерации не откатывает предыдущие фиксации. Неизвестный исход останавливает цикл с `wal_requires_reopen`: сверьте применённые изменения. Для вложенного транзакционного `Batch` отмена даёт `transaction_aborted`, неизвестный исход — `wal_requires_reopen`. Если фиксация состоялась, но синхронизация не удалась, квитанция с предупреждением остаётся во вложенном результате и не прерывает батч.

```ts
const receipt = await db.tx(async (tx) => {
  await tx.run(write.insert('items', [{ id: 'receipt-example' }]));
  return 'saved';
}, { repo: 'main', visibilityWait: { mode: 'bounded', timeout_ms: 0 } });
if (receipt.state === 'pending') {
  const version = receipt.transaction.commit_version;
  if (version === undefined) throw new Error('missing commit position');
  const observed = await client.waitForVisibility(
    db.name, 'main', BigInt(version), { mode: 'bounded', timeout_ms: 0 },
  );
  if (observed.state === 'visible') {
    // A fresh builder read opens a NEW snapshot; an old transaction never advances.
    const rows = await db.query('items').rows();
  }
}
// Inspect receipt.transaction.error even when state is visible.
```

В Rust вызовите `client.wait_for_visibility(db, repo, version, VisibilityWait::Bounded { timeout_ms: 0 }).await?`. Ноль проверяет видимость сразу. Сервер отклоняет позицию выше последней выделенной. Ожидание дольше разрешённого политикой (по умолчанию 30 000 мс) и `Strict`, если он запрещён, дают `visibility_wait_invalid`. `Strict` не задаёт срока на сервере, но клиент по умолчанию ждёт 35 секунд (`0` отключает тайм-аут). Для построения индекса, применения миграции и очистки истории срока по умолчанию нет. Проверка видимости не подтверждает исход неизвестной записи, её сохранность или обновление асинхронного индекса.

В Rust позиции имеют тип `u64`. TS принимает безопасные целые `number` и `bigint`, а версии возвращает как `bigint`. Если после отправки фиксации связь оборвалась или истёк срок ожидания, не откатывайте и не повторяйте запись до сверки. При явном отказе `tx_rollback_only` метод `db.tx()` пытается откатить транзакцию.

### Клиентские квитанции неявных батчей и changes_since (VIS-5b)

В нетранзакционном батче `QueryResult.receipt` содержит квитанцию выполненной записи, но не пропущенной операции. Если результат не выбран, квитанция остаётся в оболочке без строк. `return_only` имеет приоритет над `return_all` и `return_result`.

Rust `client.execute_with_receipts(db, batch, visibility_wait)` возвращает ответ и `Vec<AliasReceipt>` с полями `alias`, `transaction`, `visibility` и `repo`. Репозиторий определяется по ссылке на таблицу. Для вложенной операции он может быть неизвестен (`repo: None`). Аналог в TS — `client.executeWithReceipts(db, batch, visibilityWait?)`.

`reconcile_receipts` и `reconcileReceipts` пропускают видимые записи. Для `pending` без репозитория или `transaction.commit_version` сверка завершается ошибкой. Для каждого репозитория проверяется только максимальная ожидающая позиция, без повторной записи. Не сверяйте квитанции после пересоздания репозитория под тем же именем. После подтверждения видимости откройте новый снимок.

В том же батче чтение, зависящее от записи с `pending`, пропускается (`skipped: true`, метка `visibility_dependency_pending`). Это касается и чтения того же репозитория без явной зависимости. Независимые операции продолжаются. Перед повторным чтением сверьте квитанцию записи.

<!-- ts-declare batch: object -->
```ts
import { reconcileReceipts } from '@shamir/client';

const { receipts } = await client.executeWithReceipts('db', batch, { mode: 'bounded', timeout_ms: 0 });
const observations = await reconcileReceipts(receipts, (repo, version) =>
  client.waitForVisibility('db', repo, version, { mode: 'bounded', timeout_ms: 0 }),
);
```

Rust `client.changes_since(db, repo, cursor, limit)` и TS `client.changesSince(db, repo, cursor, limit?)` возвращают `{ changes_since, events, gap_at, visible_through }`. Чтобы отличить пересозданную таблицу от прежней, используйте `client.changes_since_with_incarnations`, пятый аргумент `true` в TS или `changes REPO FROM --incarnations` в оболочке. Сервер без поддержки этого поля отклонит запрос. В TS начиная с `2^53` передавайте `bigint`. Курсор `u64::MAX` отклоняется: следующая позиция не представима. Лимит по умолчанию — 1000. Для репозитория в карантине возвращается `resync_required`. Граница `visible_through` измеряется до чтения журнала, который может отставать. Пустая выдача не доказывает отмену записи. Не продвигайте курсор по одной этой границе: сверяйте видимость через `WaitForVisibility`. При разрыве `gap_at` или утрате нужной истории выполните повторную синхронизацию.

### Серверная durability и диагностика replication lag (PR1)

Блок `durability` задаёт серверные значения по умолчанию: `wal_commit: buffered`,
`wal_retention_max_bytes: 1073741824`, `on_wal_retention_exceeded: refuse_writes`
и `replication_serve: durable`. Настройка репозитория может переопределить
политику репликации и WAL. При `wal_commit: synced` подтверждение ждёт общий WAL
fsync; клиентский режим `buffered` не отменяет это ожидание. Для файлового WAL
подтверждение `buffered` означает только локальную запись WAL, а не защиту от
потери питания. Фоновая синхронизация запускается с номинальным интервалом
250 мс, но это не верхняя граница задержки: учитывайте ошибки накопителя,
планировщика и ввода-вывода. Для хранилищ в памяти и гибридных хранилищ WAL
непостоянен, параметр уровня durability игнорируется, а при открытии выводится
одно предупреждение.

При запуске сервер проверяет допустимость значений и запрещает неизвестные
ключи, включая вложенные. Бюджет хранения должен быть не меньше удвоенного
эффективного размера сегмента; проверка выполняется до открытия базы.
`SHAMIR_WAL_SEGMENT_MAX_BYTES` задаёт размер сегмента, если значение разбирается
как `u64`; иначе применяется значение по умолчанию 8 MiB. Значение ниже
минимального порога приводит к отказу запуска.

Оборванную последнюю запись журнала сервер при запуске отрезает сам. Если за
повреждённой записью до самого конца файла лежит целая (в ошибке — `found a valid frame behind the broken
one`, файл и смещение), запуск отклоняется, а файл не меняется: это порча данных, а
не обрыв. Не укорачивайте файл вручную — вместе с повреждённой записью пропадут
подтверждённые. Сохраните копию каталога данных, проверьте диск и восстановитесь из
резервной копии.

Truncation — обрезка WAL — выбирает самый длинный совместно безопасный префикс запечатанных сегментов. Перекрытие с оставшимся сегментом, включая активный, ограничивает длину префикса, но не мешает удалить более короткий безопасный префикс. Перед удалением сервер переименовывает синхронизированный `WAL_START`: перечисленные им старые сегменты сразу становятся мёртвыми в памяти, даже если unlink не удался. Если синхронизация каталога после переименования не удалась, видимый маркер остаётся authoritative для текущего процесса, но сервер не удаляет ни одного старого сегмента, пока повторная попытка или reopen не подтвердит синхронизацию каталога. Перезапуск усечения или reopen сначала подтверждает синхронизацию каталога и лишь затем удаляет физические файлы WAL; до подтверждения unlink не выполняется. `WAL_START` сообщает первый живой номер: `WALS`, версия 1, u64 little-endian и CRC32 первых 13 байт; `WAL_START.tmp` игнорируется. Некорректный `WAL_START` или отсутствие названного в нём сегмента приводит к отказу при открытии репозитория. Без маркера используется прежнее обнаружение сегментов.

При `refuse_writes` сервер отклоняет новые фиксации, пока безопасная очистка не уменьшит объём до лимита или ниже; после этого запрет снимается. При `declare_gap` сервер пытается надёжно записать маркер GAP и нижнюю границу восстановления, затем удалить безопасные сегменты. Операция может отказать или завершиться ошибкой; сервер может продолжить отклонять записи.

В режиме `durable` Pull ограничивается минимумом из подтверждённой позиции,
W и R, где W — завершённый префикс, а R — непрерывный префикс восстанавливаемых
данных, не максимальная синхронизированная версия. Если запрошенная страница
выше R, сервер запрашивает объединённую синхронизацию и ждёт продвижения R не
дольше 200 мс. Затем сервер повторно считывает R, даже если синхронизация
завершилась ошибкой или ожидание истекло; если страница всё ещё выше безопасной
границы, её перечитывают с этой границей. Режим `completed_reseed` исключает
ограничение по R; подробности приведены ниже. Наблюдаемый lag может быть вызван
подтверждением журнала, непокрытым префиксом WAL или скоростью применения
изменений ведомым узлом — проверяйте эти причины отдельно.

### replication_serve: durable и completed_reseed (S5c-X PR8)

`durability.replication_serve` задаётся как серверный default (блок
`durability`, `deny_unknown_fields`) и как per-repository override
(`CREATE`/`ALTER REPO` `durability`). `ALTER` меняет только переданные
поля; если репозиторий требует переоткрытия, операция отклоняется. Режимы:

- `durable` (DEFAULT): отдача ограничена `min(confirmed, W, R)`, где
  R — непрерывный префикс recoverability (WAL fsync coverage).
- `completed_reseed`: отдача ограничена `min(confirmed, W)` — completed
  prefix БЕЗ R-clamp. Выбирайте его, когда минимальная replication latency
  важнее, и вы принимаете reseed-after-crash. Это
  "safe convergence, not lossless replication: speculative observations
  may be retracted, and an unclean restart conservatively costs a reseed
  even if the bytes survived."

Модель lifecycle/epoch под `completed_reseed`:

1. До первого fast pull (даже пустого) пишется и сбрасывается durable lifecycle
   record `Armed`, если он ещё не `Armed` (per-repo, в `__tx__` info store).
2. Чистая остановка (admission stopped, writes settled, durable data/WAL,
   journal horizon через `record_clean_horizon`, allocation evidence)
   пишет сертификат `Clean` ПОСЛЕ того, как всё это зафиксировано. Durable
   shutdown записывает horizon, но не пишет `Clean`.
3. При каждом recovery с записью `Armed` (включая `durable`) recovery
   завершается приватно, затем `history_epoch` инкрементируется durably
   (checked add; неудачный bump/flush БЛОКИРУЕТ admission, overflow тоже),
   старая replication continuity инвалидируется (lineage остаётся STABLE —
   двигается только epoch), после чего service допускается. Сам bump не
   очищает `Armed`: повторные durable restarts повторяют bump, пока clean
   `completed_reseed` shutdown не завершит lifecycle.
4. Fencing (PR7): каждая subscription/bookmark привязана к lineage+epoch;
   fence выполняется на Hello и на Pull RESPONSE до apply (не до decode).
   Follower со старым epoch в bookmark получает отказ; supervisor помечает
   подписку `resync_required` (counter `shamir_repl_resync_required_total`) и
   она остаётся в карантине: установка replacement seed в ОТДЕЛЬНЫЙ каталог
   старый карантин НЕ снимает — старые назначения освобождает только явный
   подтверждённый отказ от подписки (`DROP` с `confirm_quarantine`), если их
   не держит другая подписка. Первый unseeded peer без записанной identity
   доверяет первой наблюдаемой identity. Legacy peers без lineage/epoch
   identity отвергаются; supervisor переводит подписку в `resync_required`.
5. Смена режима сама по себе не стирает `Armed` и не меняет epoch.
6. In-memory и hybrid теряют записи и `__tx__` при рестарте, поэтому при
   открытии получают новую lineage. Hybrid сохраняет конфигурацию таблиц и
   interner.
7. Карантин исключает обычные чтения (ordinary reads, PR8b): пока подписка
   в `resync_required`, чтения (get/query/scan, включая temporal
   AsOf/History) и локальные changefeed/journal pull покрытых репозиториев
   возвращают ошибку `resync_required` (non-retryable). Карантин хранится
   как durable-маркер `quarantined` на строке подписки (плюс baseline
   `resync_from_receipt`), поэтому он ПЕРЕЖИВАЕТ Pause/SetProfile: Pause,
   SetProfile и обычный `Resume` карантинной подписки отклоняются той же
   типизированной ошибкой `resync_required` — сменой состояния карантин не
   снять. Оператор видит причину через `ReplicationStatus`/
   `ListSubscriptions` (state + status_message), DESCRIBE и статус остаются
   читаемыми. Порядок действий оператора: 1) увидеть карантин через
   status/list; 2) по желанию — `DROP` карантинной подписки только с явным
   подтверждением (`confirm_quarantine`; shell `--confirm-quarantine`):
   сначала `DROP` завершает ожидающий receipt. Если это не удалось,
   подписка НЕ удаляется — устраните причину и повторите `DROP`. После
   удаления, если нет других привязок,
   репозиторий становится обычным и доступным для записи; устаревшие данные
   НЕ чинятся и provenance сеяного follower'а (receipt, bookmark) не
   сохраняется; 3) восстановление заменой независимо от этого шага:
   установить replacement seed настоящим установщиком по runbook
   (`09-seed-recovery.md`) — в НОВЫЙ каталог данных follower'а (установщик
   отклоняет существующий обычный репозиторий/БД назначения —
   `check_seed_target` в `seed/catalogue.rs`); имена БД и репозитория должны
   совпадать с receipt. Для нового имени создаётся paused-подписка с
   `seed_receipt`; 4) `Resume` проверяет seed и поддержку атомарных батчей
   на уровне всего репозитория назначения (`unsupported_operation` у
   hybrid). Автоматического reseed нет; успех первого чтения не гарантирован.

`wal_commit` (`buffered|synced`) независим от `replication_serve`:
запросная `durability` может УСИЛИТЬ подтверждение, но никогда не может
ослабить serve-политику репозитория. WAL-less follower apply path
сохраняет durable-floor-before-history ordering независимо от режима.

Для публикации resolved ephemeral repo effective `completed_reseed`
обязателен (достаточно серверного default); иначе клиент получает
`resync_required`. `set_durability` с
`wal_commit: synced` на in-memory/hybrid (нет persistent WAL) не отвергается:
`synced` игнорируется: effective tier — `buffered`; `durable` допустим на
engine-уровне, но проверяется при publication.

Наблюдаемость: `DESCRIBE REPO` несёт `durability` (effective, включая
`replication_serve`), `durability_override`, `lineage_id` (hex) и
`history_epoch`; gauges `shamir_replication_serve` (effective mode),
`shamir_replication_served_bound`, `shamir_wal_watermark_w` и counter
`shamir_repo_history_epoch_bumps_total` (плюс identity-mismatch и
resync-required counters).

В текущем exporter все durability series имеют **только labels `db` и `repo`**.
Источники принадлежат конкретному repo и его WAL; clones разделяют одно
состояние. `shamir_wal_effective_commit` показывает действующий режим
(0 buffered, 1 synced): у Mem WAL он всегда 0, даже если настроен `synced`.
`shamir_replication_serve` (0 durable, 1 completed_reseed — effective mode
репозитория) и
`shamir_wal_backend_mem` (1 для initialized Mem WAL, 0 для
file/uninitialized) семплируются при scrape, без открытия WAL или stores.
`shamir_wal_synced_lag_versions` и `shamir_wal_pending_versions` —
**span W − R**, не количество sparse coverage entries.
`shamir_wal_first_pending_version` — R + 1 при ненулевом span, иначе 0;
`shamir_wal_first_pending_age_ns` — нижняя оценка возраста с первого
наблюдения этой позиции; отсчёт начинается при первом snapshot, не
обязательно при scrape. Смена первой uncovered позиции сбрасывает age.

`shamir_wal_sync_now_calls` считает demands сразу при регистрации, включая
already-covered и cancelled calls. `shamir_wal_sync_rounds` считает завершённые rounds, включая прямые Mem
sync; `shamir_wal_sync_coalesced` — demands, наблюдавшие активного worker
до своего start (не calls − rounds и не размер очереди).
`shamir_wal_sync_errors` включает failed rounds и unwind/cancellation worker;
`shamir_wal_sync_duration_ns` — cumulative время snapshot replay и sink sync,
не только syscall fsync. Pending demands уже включены в calls.
`shamir_replication_pull_held_back_ns` и
`shamir_replication_pull_held_back_count` — total-ns/count ожиданий R,
включая cancelled waits, **не latency histogram**.

`shamir_wal_watermark_w`, `shamir_wal_recoverable_through` — текущие
наблюдения initialized WAL; `shamir_replication_confirmed_bound` — sample
pull этого repo; `shamir_replication_served_bound` — served sample. В durable
режиме confirmed gauge отражает target = max(page event versions, gap или
0), либо `first.bound`, если событий нет. `first.bound = min(confirmed, W)`;
served bound = min(target, R), возможно вычисленный до wait, не обязательно
финальная выданная граница. Для completed_reseed обе границы равны
`first.bound`. Разные gauges/counters не являются единым атомарным снимком
и не заменяют fencing/coverage certificate. Counters экспортируются через
`absolute`, поэтому повторный scrape не удваивает totals. При reopen или
замене repo с теми же labels source totals сбрасываются, но recorder хранит
старый максимум: меньшие totals скрыты, пока не превысят его (или до restart
recorder). Старые labelled series могут оставаться после удаления repo.

### Валидация при старте

`Config::validate()` проверяет: `kdf_defaults` и per-listener override
(memory_kb 19456..262144, time 2..8, parallelism 1..8, argon2_version
`0x13`); `argon2_concurrent_max` ∈ 1..=1024; `auth_init_rate_per_second` ∈
1..=100000; ненулевые `security.connection.auth_init_timeout_ms`,
`security.tx.max_tx_bytes`, `logging.flush_interval_ms` и
`security.query_limits.max_in_flight_requests_per_session`; query limits не
выше CEILING (ноль допустим только для nesting/dependency depth и offset).
Нужен хотя бы один listener. Для unix обязателен `plain` и корректный IPC
endpoint; для TCP `plain` разрешён только на loopback. WS с `plain` на
loopback и TCP с `tls_no_export` проходят валидацию, но при запуске сервер
пропускает такой listener с предупреждением и не открывает порт. Путь WS начинается
с `/`. QUIC не допускает `plain`; для QUIC с `tls_no_export` не указывайте
`path` (путь фиксирован). Для WS/QUIC с `tls_no_export` обязателен непустой
`browser_origin_allowlist`. При старте создаётся `data_dir`. Если оба файла
cert/key отсутствуют, создаётся самоподписанная пара. Если отсутствует
только один, запуск отклоняется.

В `browser_origin_allowlist` указывайте origin HTTP(S) без пути. HTTP
допустим только для loopback, с предупреждением. `*.` заменяет ровно одну
метку; wildcard над однословным суффиксом (`https://*.com`) запрещён, кроме
localhost/local/internal/test. Для HTTPS wildcard вне loopback выдаётся
предупреждение на каждую запись.

`security.query_limits.max_inflight_response_bytes` (RI-15). Если ключ
опущен, бюджет равен 256 MiB; конечный бюджет не меньше удвоенного
`max_result_size_bytes`. `null` снимает общий лимит удерживаемых ответов;
`max_result_size_bytes` остаётся оценкой резерва, при
`enforce_result_size: true` ограничивает материализованные байты до commit
и остаётся жёстким cap страниц курсоров.

Для обычного batch с конечным бюджетом резерв —
`min(server max_result_size, caller max_result_size + 512)`. Read batch
начинает с min(резерва, 64 KiB); batch с записью или
`enforce_result_size: false` резервирует весь лимит. На сессию приходится
половина конечного бюджета. Добор для чтения не ждёт: если не хватает общего бюджета или доли сессии,
возвращается `server_busy`. Запись даже внутри `for_each` требует полного
резерва.

Обычный encoded reply больше `min(caller, server)` `max_result_size`
возвращает `result_too_large`, даже при `enforce_result_size: false`; это
может произойти после выполнения. Не повторяйте запись вслепую.

`TxExecute` внутри интерактивной транзакции подчиняется тем же правилам. Отказ до
выполнения (`server_busy`) и отказ в доборе для чтения оставляют транзакцию
открытой: запрос можно повторить. Если отказ пришёл уже после выполнения, сервер
закрывает транзакцию и откатывает подготовленные в ней изменения, чтобы её нельзя
было зафиксировать наполовину. DDL и другие административные операции действуют
сразу и не откатываются: проверьте каталог. Ожидание не продлевает срок жизни транзакции; если она закончилась за
это время, запрос получает `tx_not_found` или `tx_expired`.

Запрос ждёт места в бюджете не дольше 30 секунд; если место не освободилось,
получает `server_busy` до выполнения. Ответ держит долю бюджета до записи.
Writer deadline относится к записи frame: 30 секунд плюс время из расчёта
128 KiB/s; по тайм-ауту сервер отключает клиента и освобождает резерв.

`security.cursors.*` (FG-5b — результирующие курсоры `CreateCursor`/
`FetchNext`/`CancelCursor`):
- `idle_timeout_secs` (default **60**) — сколько секунд курсор может
  простоять без `FetchNext`, прежде чем reaper закроет его и освободит
  snapshot. Reaper пропускает in-flight курсоры. `0` отклоняется.
- `max_lifetime_secs` (default **600**) — общий срок жизни курсора;
  ноль отклоняется при старте. Истёкший cursor возвращает `cursor_expired`,
  пока tombstone сохранён,
  затем `cursor_not_found`. После кодирования запрос курсора и отдельно одна
  подписка занимают не более 256 KiB каждый; в подписке до 64 источников.
  На запрос до 64 разных шаблонов `regex`/`like` (вид + текст), до 64 KiB
  каждый и 128 KiB суммарно.
- `max_cursors_per_session` (default **16**) — число одновременно открытых
  курсоров; сверх лимита `CreateCursor` возвращает `cursor_limit_exceeded`.
  `0` отклоняется.
- `max_cursor_page_size` (default **10000**) — верхняя граница `page_size`
  для `CreateCursor`/`FetchNext`; выше — ошибка, не обрезка. Ноль в
  конфигурации отклоняется при старте. При явном `page_size` вне диапазона
  `1..=max_cursor_page_size` возвращается `validation`; такой
  `FetchNext` не закрывает курсор. Если размер закодированной страницы
  превышает `max_result_size_bytes` или не помещается в один кадр с учётом обёртки, клиент получает `cursor_page_too_large`.
  Позиция курсора не меняется: повторите `FetchNext` с меньшим `page_size`.

`CreateCursor` поддерживает только `Latest`, без `with_version` и `explain`.
Запрос с `limit`, `offset`, `page` или `after` отклоняется с `validation`:
курсор отдаёт все строки, страницы делает он сам.

## 3. Observability: `/healthz`, `/readyz`, `/metrics`, `/info`

Отдельный HTTP-сервер (по умолчанию `127.0.0.1:9090`) — **не** на
основном listener'е. Предназначен для K8s probes, Prometheus, мониторинга.

```bash
curl http://127.0.0.1:9090/healthz   # → 200 OK "ok\n"
curl http://127.0.0.1:9090/readyz     # → 200 (ready) или 503 (not yet)
curl http://127.0.0.1:9090/metrics    # → Prometheus text format
curl http://127.0.0.1:9090/info       # → msgpack: uptime_seconds, bound_addrs, ready, visibility_stalls
```

### `/healthz`

Всегда `200 OK "ok\n"`. Тривиальный liveness probe: процесс жив и
реагирует на HTTP.

### `/readyz`

`200 OK` — после того, как все listener'ы привязаны (accept loop
запущен). `503 Service Unavailable` — до готовности или пока слушатель помечен недоступным. Для readiness используйте `/readyz`: поле `ready` в `/info` отражает только завершение запуска.

При загрузке и восстановлении `/healthz` (200) и `/readyz` (503) уже доступны, если задан ненулевой порт и удалось запустить временный HTTP-сервер.

### `/metrics`

`/metrics` требует Prometheus recorder. Серверы одного процесса повторно используют установленный сервером handle: часть метрик общая. Если установить recorder не удалось и handle нет, HTTP-сервер запускается, но `/metrics` отвечает `503 Service Unavailable`.

#### Процессы и сессии

Набор и смысл `process_*` зависят от платформы (сборщик `metrics-process`): на Windows нет `process_virtual_memory_max_bytes` и `process_threads`. Отсутствие серии не означает ноль. На Linux ноль в серии-лимите означает «без ограничения», а не исчерпание.

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `process_cpu_seconds_total` | counter | нет | CPU-время процесса | `rate` по нагрузке | Рост — проверить профиль запросов и нагрузку |
| `process_resident_memory_bytes` | gauge | нет | RSS процесса, байты | зависит от нагрузки | Рост — проверить утечки и размер ответов |
| `process_open_fds` | gauge | нет | Открытые файловые дескрипторы; на Windows — дескрипторы (handles) процесса | ниже лимита | Сверить `process_max_fds` и открытые соединения |
| `process_max_fds` | gauge | нет | Мягкий лимит файловых дескрипторов; на Windows постоянное 16777216 | конфигурация ОС | Неожиданное значение — проверить лимиты процесса |
| `process_virtual_memory_bytes` | gauge | нет | Виртуальная память, байты; на Windows — закрытая (private) память процесса | по профилю процесса | Рост — проверить память процесса |
| `process_virtual_memory_max_bytes` | gauge | нет | Мягкий лимит виртуальной памяти; на Windows серии нет | лимит ОС | Сверить с настройками среды |
| `process_start_time_seconds` | gauge | нет | Время старта процесса Unix | постоянное до рестарта | Изменение означает перезапуск |
| `process_threads` | gauge | нет | Число потоков процесса; на Windows серии нет | по нагрузке | Рост — проверить блокирующую работу |
| `requests_in_flight` | gauge | нет | Запросы native-протокола в обработке | зависит от нагрузки | Сверить с активными запросами и длительными операциями |
| `shamir_active_requests` | gauge | нет | Активные запросы этого сервера | без устойчивого роста | Рост — проверить долгие запросы и отмену |
| `shamir_active_sessions` | gauge | нет | Открытые сессии сервера | по числу клиентов | Неожиданный рост — проверить клиентские disconnect |
| `shamir_active_transactions` | gauge | нет | Открытые интерактивные транзакции | кратковременно ненулевое | Проверить незавершённые транзакции |
| `shamir_active_cursors` | gauge | нет | Открытые курсоры | по числу активных чтений | Проверить закрытие курсоров |
| `shamir_log_lines_lost_total` | counter | нет | Строки журнала, отброшенные из-за переполнения или сбоя приёмника | прирост 0 | Проверить диск и скорость приёмника, понизить уровень логирования |
| `shutdown_unclean_total` | counter | нет | Нештатные отчёты об остановке сервера (при `serve` счётчик растёт уже после остановки `/metrics`, поэтому Prometheus его не увидит) | прирост 0 | Следить за кодом выхода процесса и ошибкой остановки в журнале |

#### Аутентификация

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `auth_attempts_total{result}` | counter | `result=success\|bad_proof\|locked_out\|unknown_user\|admission\|rate_limited\|unsupported_version\|policy\|io_or_decode` | Результаты native-аутентификации | ошибки редки | Разбить по результату, проверить трафик и credentials |
| `shamir_audit_events_lost_total` | counter | нет | Ошибки добавления событий, включая сбой контрольной точки после записи. Это не точное число потерянных строк. После отказа хранилища журнал не пишется до перезапуска, вход и работа продолжаются | прирост 0 | Проверить место на диске и ошибки `audit append`, затем перезапустить сервер |
| `shamir_auth_pair_slots` | gauge | нет | Занятые слоты таблицы пар (пользователь, источник) счётчика блокировок | ниже лимита таблицы | Проверить поток неудачных входов и лимиты блокировки |
| `shamir_auth_pair_accounting_dropped{reason}` | counter | `reason=pair_quota\|pair_table_full` | Учёт неудачных входов отброшен из-за квоты пары или переполнения таблицы | прирост 0 | Проверить источник перебора и размер таблицы блокировок |
| `shamir_post_auth_rate_limit_rejected_total` | counter | нет | Отказы посессионного лимита после auth | прирост 0 | Проверить паттерны запросов сессии |
| `shamir_argon2_busy_refusals_total` | counter | нет | Отказы Argon2 admission/ожидания permit/часов | прирост 0 | Сначала проверить часы, затем capacity и blocking pool |
| `shamir_argon2_permits_capacity` | gauge | нет | Ёмкость пула permit Argon2 | равна конфигурации | Проверить `argon2_concurrent_max` |
| `shamir_argon2_permits_available` | gauge | нет | Свободные permit Argon2 | `0..capacity` | Устойчивый ноль — проверить admission и нагрузку |

**Имена в `/metrics`.** Метки `db` и `repo` называют базы и репозитории, и
права доступа к ним не применяются: всякий, кто достаёт до порта метрик, видит
имена и счётчики по каждому. Держите порт на loopback или закройте его
сетевыми средствами.

#### Транзакции и GC

При каждом scrape сервер опрашивает открытые репозитории для метрик транзакций, GC, gate, WAL, запросов и индексов. У функций и репликации свои реестры.

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_tx_started_total{db,repo}` | gauge-снимок | `db,repo` | Начатые транзакции | по нагрузке | Сопоставить с завершениями |
| `shamir_tx_committed_total{db,repo}` | gauge-снимок | `db,repo` | Зафиксированные транзакции | по нагрузке | Проверить ошибки commit |
| `shamir_tx_aborted_ssi_total{db,repo}` | gauge-снимок | `db,repo` | SSI-аборты | редки | Проверить конфликтующую нагрузку |
| `shamir_tx_aborted_expired_total{db,repo}` | gauge-снимок | `db,repo` | Истёкшие транзакции | редки | Проверить долгие транзакции |
| `shamir_tx_aborted_storage_total{db,repo}` | gauge-снимок | `db,repo` | Аборты по ошибкам storage | 0 | Проверить WAL и логи storage |
| `shamir_tx_aborted_unique_total{db,repo}` | counter | `db,repo` | Аборты по уникальности | редки | Проверить конфликтующие записи |
| `shamir_tx_aborted_phantom_total{db,repo}` | counter | `db,repo` | Phantom-аборты | редки | Проверить параллельные транзакции |
| `shamir_tx_materialization_deferred_total{db,repo}` | counter | `db,repo` | Commit с отложенной материализацией | не выше темпа транзакций | Проверить поток commit и материализацию |
| `shamir_tx_post_wal_orphans_total{db,repo}` | counter | `db,repo` | Операции orphan после WAL | 0 | Проверить recovery и логи |
| `shamir_gc_runs_total{db,repo}` | gauge-снимок | `db,repo` | Запуски GC | растёт по расписанию | Проверить запуск GC |
| `shamir_gc_entries_deleted_total{db,repo}` | gauge-снимок | `db,repo` | Удалённые GC записи | зависит от churn | Проверить старые версии и GC |
| `shamir_degraded_indexes_total` | gauge-снимок | нет | Индексы не в состоянии Ready, кроме индексов с активной регистрацией создания | 0 | Сначала по журналу убедиться, что индекс не строится; ремонт (`doctor`) требует остановки |

#### Видимость и шлюз репозитория

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_gate_allocation_high_water{db,repo}` | gauge | `db,repo` | Высшую выделенную версию | монотонная граница | Сопоставить с commit и durable watermark |
| `shamir_gate_visible_floor{db,repo}` | gauge | `db,repo` | Верхнюю границу непрерывно завершённых версий | движется за commit | Проверить blocker и recovery |
| `shamir_gate_last_committed{db,repo}` | gauge | `db,repo` | Последнюю committed-версию | растёт при записи | Проверить WAL при остановке роста |
| `shamir_gate_durable_watermark{db,repo}` | gauge | `db,repo` | Durable watermark | не опережает commit | Проверить fsync и WAL |
| `shamir_gate_requires_reopen{db,repo}` | gauge | `db,repo` | Требование повторного открытия, 0/1 | 0 | При 1 выполнить recovery/reopen runbook |
| `shamir_gate_visibility_waiters{db,repo}` | gauge | `db,repo` | Ожидающие видимости | обычно 0 | Проверить возраст блокирующей версии |
| `shamir_gate_unsettled_versions{db,repo}` | gauge | `db,repo` | Неразрешённые версии | кратковременно мало | Проверить transaction и replay |
| `shamir_gate_pending_versions{db,repo}` | gauge | `db,repo` | Версии в состоянии Pending у completion tracker | обычно мало | Проверить состояние gate |
| `shamir_gate_missing_versions{db,repo}` | gauge | `db,repo` | Отсутствующие версии | 0 | Проверить WAL recovery |
| `shamir_gate_oldest_blocker_age_seconds{db,repo}` | gauge | `db,repo` | Время с первого наблюдения текущего blocker | около 0 | Проверить `class`, версию, transaction/replay |
| `shamir_gate_oldest_blocker_version{db,repo}` | gauge | `db,repo` | Версию старейшего blocker | 0 при отсутствии | Найти соответствующий blocker |
| `shamir_gate_oldest_blocker_class{db,repo,class}` | gauge, one-hot | `db,repo,class=none\|active_tail\|orphan_awaiting_replay\|unresolved_ticket\|pending_unclassified\|unknown` | Класс blocker | `none=1` без blocker | Проверить указанную причину и recovery |
| `shamir_gate_orphan_replay_consecutive_failures{db,repo}` | gauge | `db,repo` | Последовательные ошибки replay | 0 | Проверить recovery и журнал |
| `shamir_gate_orphan_replay_attempts_total{db,repo}` | counter | `db,repo` | Попытки replay | по необходимости | Сопоставить с неуспешными replay |
| `shamir_orphan_replay_failures_total{db,repo}` | counter | `db,repo` | Ошибки replay orphan | 0 | Проверить recovery и storage |
| `shamir_visibility_ack_total{db,repo,mode,result}` | counter | `mode=strict\|bounded`; `result=visible\|pending_timeout\|pending_reopen\|error` | Исход ACK видимости | ошибки редки | Проверить blocker и mode |
| `shamir_visibility_ack_wait_seconds_bucket{db,repo,mode,result,le}` | кумулятивный gauge-сэмпл | `db,repo,mode,result,le` | Длительность реально ожидавших ACK; кумулятивные bucket (без `error`) | быстрый путь не учитывается | Проверить blocker и ожидание |
| `shamir_visibility_ack_wait_seconds_count{db,repo,mode,result}` | counter | `db,repo,mode,result` | Число реально ожидавших ACK (без `error`) | соразмерно ACK | Проверить mode/result и blocker |
| `shamir_visibility_pending_total{db,repo,reason,kind}` | counter | `reason=timeout\|reopen_required`; `kind=explicit_tx\|implicit_batch\|direct_write` | Pending исходы видимости | обычно 0 | Проверить gate blocker и WAL |
| `shamir_visibility_read_wait_timeouts_total{db,repo}` | counter | `db,repo` | Таймауты AsOf-ожидания | 0 | Проверить видимость запрошенной версии |
| `shamir_visibility_reconciliation_total{db,repo,result}` | counter | `result=visible\|pending_timeout\|pending_reopen\|error` | Исходы reconciliation | pending редки | Проверить orphan replay и blocker |
| `shamir_visibility_reconciliation_wait_seconds_bucket{db,repo,result,le}` | кумулятивный gauge-сэмпл | `db,repo,result,le` | Длительность reconciliation ожиданий (без `error`) | короткие ожидания | Проверить replay и blocker |
| `shamir_visibility_reconciliation_wait_seconds_count{db,repo,result}` | counter | `db,repo,result` | Число reconciliation ожиданий (без `error`) | соразмерно исходам | Проверить результат и длительность |
| `shamir_visibility_ack_waiters{db,repo}` | gauge | `db,repo` | Все ожидающие на completion tracker, не только ACK | 0 | Проверить gate blocker |

При старте series zero-touch: `shamir_visibility_ack_total`, `shamir_visibility_ack_wait_seconds_bucket`, `shamir_visibility_ack_wait_seconds_count`, `shamir_visibility_pending_total`, `shamir_visibility_read_wait_timeouts_total`, `shamir_visibility_reconciliation_total`, `shamir_visibility_reconciliation_wait_seconds_count`, `shamir_visibility_reconciliation_wait_seconds_bucket` и `shamir_visibility_ack_waiters` рендерятся с нулевыми значениями без меток `db,repo`; затем появляются с `db,repo` по мере открытия репозиториев.

#### WAL и долговечность

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_wal_size_bytes{db,repo}` | gauge | `db,repo` | Приблизительный размер удержанного WAL | ориентир — порог retention | Проверить удержание сегментов |
| `shamir_wal_segments{db,repo}` | gauge | `db,repo` | Удержанные WAL сегменты | единицы-десятки | Рост — проверить truncate |
| `shamir_wal_truncation_lag_versions{db,repo}` | gauge | `db,repo` | Отставание truncate | небольшое | Проверить backlog и worker |
| `shamir_group_commit_waiters{db,repo}` | gauge | `db,repo` | Ожидающих покрытия fsync | ниже параллелизма commit | Проверить latency fsync |
| `shamir_wal_bytes_total{db,repo}` | counter | `db,repo` | Записанные байты WAL | растёт с записью | `rate` и сверка нагрузки |
| `shamir_wal_fsync_seconds_bucket{db,repo,le}` | gauge, кумулятивный bucket | `db,repo,le` | Раунды sync-worker в секундах | обычно субмиллисекундные | Проверить storage latency |
| `shamir_wal_fsync_seconds_count{db,repo}` | counter | `db,repo` | Число раундов sync-worker | по активности WAL | Сверить с write rate |
| `shamir_wal_fsync_seconds_sum{db,repo}` | gauge | `db,repo` | Сумма длительностей fsync, секунды | соразмерно count | Проверить среднее и storage |
| `shamir_wal_effective_commit{db,repo}` | gauge | `db,repo` | Действующий режим: 0 buffered, 1 synced; для Mem всегда 0 | заданная конфигурация | Проверить режим commit |
| `shamir_replication_serve{db,repo}` | gauge | `db,repo` | Режим выдачи репликации: 1 — CompletedReseed | 0 — durable | Сверить режим репликации |
| `shamir_wal_backend_mem{db,repo}` | gauge | `db,repo` | WAL in-memory: 1 да, 0 нет/не инициализирован | ожидаемый backend | Проверить backend |
| `shamir_wal_synced_lag_versions{db,repo}` | gauge | `db,repo` | Непокрытый span W−R | 0 | Проверить sync/recoverability |
| `shamir_wal_watermark_w{db,repo}` | gauge | `db,repo` | Максимум записанной WAL версии W | следует за записями | Проверить WAL writer |
| `shamir_wal_recoverable_through{db,repo}` | gauge | `db,repo` | Непрерывный recoverability prefix R | близко к W | Проверить sync и recovery |
| `shamir_replication_confirmed_bound{db,repo}` | gauge | `db,repo` | Последняя наблюдаемая цель Pull до ограничения по R (для непустой страницы может быть меньше границы журнала) | в пределах W | Сверить follower receipt |
| `shamir_replication_served_bound{db,repo}` | gauge | `db,repo` | Наблюдаемая цель Pull после ограничения по R; в CompletedReseed — без ограничения по R. Это не подтверждение доставки | не выше R только в режиме durable | Проверить W/R и receipt |
| `shamir_wal_pending_versions{db,repo}` | gauge | `db,repo` | Непокрытый span W−R | 0 | Проверить sync worker |
| `shamir_wal_first_pending_version{db,repo}` | gauge | `db,repo` | Первая непокрытая позиция R+1 | 0, если нет | Проверить recoverability |
| `shamir_wal_first_pending_age_ns{db,repo}` | gauge | `db,repo` | Нижняя оценка возраста первой непокрытой версии, нс | малое значение | Проверить sync backlog |
| `shamir_wal_sync_now_calls{db,repo}` | counter | `db,repo` | Запросы sync, включая уже покрытые | по demand | Сопоставить с раундами |
| `shamir_wal_sync_rounds{db,repo}` | counter | `db,repo` | Раунды синхронизации, включая окна Mem | по записи | Проверить производительность sync |
| `shamir_wal_sync_coalesced{db,repo}` | counter | `db,repo` | Запросы, присоединившиеся к работающему worker | по нагрузке | Проверить конкуренцию sync |
| `shamir_wal_sync_errors{db,repo}` | counter | `db,repo` | Ошибки раундов sync | 0 | Проверить WAL/storage логи |
| `shamir_wal_sync_duration_ns{db,repo}` | counter | `db,repo` | Суммарное время sync, наносекунды | по нагрузке | Проверить latency storage |
| `shamir_replication_pull_held_back_ns{db,repo}` | counter | `db,repo` | Суммарное ожидание pull, нс | низкое | Проверить recoverability |
| `shamir_replication_pull_held_back_count{db,repo}` | counter | `db,repo` | Pull, задержанные recoverability | 0 | Проверить W/R |
| `shamir_repo_history_epoch_bumps_total{db,repo}` | counter | `db,repo` | Сдвиги history epoch при unclean-open | обычно 0 | Проверить shutdown/reseed |
| `shamir_journal_checkpoint_failures_total{db,repo}` | counter | `db,repo` | Ошибки clean-horizon checkpoint | 0 | Проверить journal и I/O |
| `shamir_journal_checkpoints_total{db,repo}` | counter | `db,repo` | Успешные runtime checkpoints | по работе | Проверить horizon progression |
| `shamir_journal_retention_overflow_total{db,repo}` | counter | `db,repo` | Измерения выше retention cap | 0 | Проверить retention настройку |
| `shamir_journal_retention_refusals_total{db,repo}` | counter | `db,repo` | Проходы retention, включившие запрет записи, не число отклонённых записей | 0 | Проверить журнал и лимит |
| `shamir_journal_retention_gaps_total{db,repo}` | counter | `db,repo` | Durable retention GAP записи | 0 | Проверить recovery/fencing |
| `shamir_journal_channel_dropped_total{db,repo}` | counter | `db,repo` | События, отложенные для восстановления при переполнении канала, не обязательно потерянные | 0 | Проверить consumer и нагрузку |
| `shamir_journal_holds_given_up_total{db,repo}` | counter | `db,repo` | Journal holds, снятые из-за превышения лимита байт WAL | 0 | Проверить отстающего follower и checkpoint (09-seed-recovery §3.2) |

#### Хранилище

Встроенный экспортёр хранилища не показывает размер репозитория, таблицы или свободное место файловой системы. `shamir_wal_size_bytes{db,repo}` и `shamir_wal_segments{db,repo}` описывают WAL, а не свободное место на диске.

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_read_cache_bytes` | gauge | нет | Учтённый объём всех кешей чтения процесса | не выше `_max_bytes` | Если места не хватает, новые данные могут не попасть в кеш. Сверьте дисковый ввод и запас памяти, прежде чем увеличивать `read_cache.max_bytes` |
| `shamir_read_cache_max_bytes` | gauge | нет | Настроенный общий предел | константа конфигурации | — |

`doctor` о счётчике записей: `counter: consistent` — сохранённое число совпало;
`INCONSISTENT` — сохранённому числу должны верить, но оно не совпало (`--apply`
исправляет); `not trusted` — значение не заверено (нечистая остановка или
каталог прежнего выпуска), это не поломка: `count(*)` пересчитает таблицу сам.
В JSON это поле `verify.counter_exact`. После проверки doctor вызывает `flush_all`; при ошибке выводит `close: …`.

#### Запросы и нагрузка

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_query_duration_seconds_bucket{db,repo,op,le}` | gauge, кумулятивный bucket | `op=read\|write\|batch\|tx\|function`, плюс `db,repo,le` | Длительности операций, секунды | обычно 1 мс–1 с | Проверить p95 и тип операции |
| `shamir_query_duration_seconds_count{db,repo,op}` | counter | `db,repo,op` | Число операций | соразмерно запросам | Сверить поток запросов |
| `shamir_query_duration_seconds_sum{db,repo,op}` | gauge | `db,repo,op` | Сумма длительностей, секунды | пропорционально count | Проверить среднее/p95 |
| `shamir_query_errors_total{db,repo,code}` | counter | `db,repo`; `code=write_committed_visibility_pending\|visibility_future_version\|visibility_wait_invalid\|as_of_visibility_timeout\|repo_requires_reopen\|as_of_future_version\|as_of_below_history_floor\|as_of_reopen_required\|table_rename_in_progress\|version_conflict\|tx_conflict\|index_drain_in_progress\|resync_required\|subscription_catalogue_invalid\|replication_destination_bound\|replication_destination_quarantined\|interner_quota_exceeded\|timeout\|unique_violation\|result_too_large\|other` | Ошибки запросов из закрытого словаря code | около 0 | Разбить по code и проверить логи |
| `shamir_query_rows_viewed_total{db,repo}` | counter | `db,repo` | Просмотренные движком строки | соответствует сканированию | Сопоставить с returned и запросами |
| `shamir_query_rows_returned_total{db,repo}` | counter | `db,repo` | Возвращённые строки | соответствует страницам | Сверить с клиентскими запросами |
| `shamir_shapes_tracked{db,repo}` | gauge | `db,repo` | Отслеживаемые формы, максимум 256 | ниже 256 | Рост — разнообразие форм запросов |
| `shamir_connections_active` | gauge | нет | Соединения с ConnLimiter guard | в пределах limit | Проверить активные клиенты |
| `shamir_connections_limit` | gauge | нет | Глобальный лимит соединений; 0 без ограничения | конфигурация | Проверить лимит |
| `shamir_connections_rejected_total` | counter | нет | Отказы на глобальном лимите | прирост 0 | Проверить активность и limit |
| `shamir_connections_rejected_per_ip_total` | counter | нет | Отказы на лимите одного адреса | прирост 0 | Клиенты за прокси, балансировщиком, NAT или мостом Docker приходят с одного адреса: поднять `max_active_connections_per_ip` или поставить 0 |
| `shamir_listener_failures_total` | counter | `transport=quic\|jack` | Остановки QUIC-слушателя и ошибки повторной привязки; остановка слушателя mcp-jack | прирост 0 | Проверить UDP-порт и лог сервера; после трёх неудач QUIC подряд и после остановки mcp-jack `/readyz` отвечает 503 |
| `shamir_jack_requests_total` | counter | `outcome=answered\|refused\|not_run\|not_shown\|lost` | Запросы к базе через mcp-jack: отвечено; отказал сервер; отказано до выполнения; выполнен, но ответ не показан; передан на выполнение, но ответ до вызвавшего не дошёл | в основном `answered` | `not_shown` и `lost` у записи: в журнале аудита событие `jack_reply_lost` с номером запроса |
| `shamir_jack_connections_total` | counter | `result` | Соединения слушателя mcp-jack: `served` или причина отказа (`auth_*`, `*_limit`, `timeout_*`); `dispatch_cut` — связь оборвалась, когда запрос уже выполнялся | в основном `served` | Рост `auth_*` — чужие или отозванные ключи, часы клиента; `address_*_limit` — нагрузка одного адреса, `key_request_limit` — слишком много одновременных запросов одного ключа (`max_requests_per_key`), `buffer_limit` — слишком много больших тел сразу; `dispatch_cut` — клиент ждёт меньше, чем длится запрос |
| `shamir_jack_ambiguous_keys_total` | counter | нет | Отказы ключу, который активен у двух учётных записей | 0 | Лог сервера называет обе; отозвать ключ у одной |
| `shamir_jack_sessions` | gauge | нет | Открытые сессии mcp-jack, по одной на ключ | число работающих ключей | Сверить со списком активности (`transport: jack`) |
| `shamir_inflight_response_bytes_used` | gauge | нет | Зарезервированные байты бюджета ответов, не RSS | обычно до cap, возможны превышения | Проверить ожидания и резервы batch |
| `shamir_inflight_response_bytes_cap` | gauge | нет | Предел бюджета; −1 без ограничения | конфигурация | Проверить конфигурацию |
| `shamir_response_budget_waiters` | gauge | нет | Ожидающие резервирование байтов | 0 | Проверить used/cap и result caps |

Гистограмма запросов измеряет разные spans для `read`, `write`, `batch`, `tx` и `function`; дочерние spans не складываются между метками. Опрос нагрузки выполняется при scrape; названия `shamir_inflight_response_bytes_*` сохранены для совместимости. `shamir_argon2_busy_refusals_total` учитывает gate admission сверх `2 × capacity`, timeout permit и ошибки часов/deadline; это не число доставленных ответов. Устойчивый рост: сперва проверить часы (NTP/виртуализация), затем конфигурацию permit и нагрузку blocking pool. Свободные permit — приблизительная оценка, не точное число активных вычислений.

#### Индексы и интернер

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_index_entries{db,repo,table,index}` | gauge | `db,repo,table,index`; агрегат `(other)` идёт без метки `index` | Число записей в индексах | порядка строк таблицы | Проверить таблицу и индекс; 32 именованных индекса на репозиторий |
| `shamir_index_build_seconds_bucket{db,repo,kind,le}` | gauge, кумулятивный bucket | `db,repo,kind=regular\|sorted\|fts,le` | Длительность первичной сборки, секунды | по размеру данных | Проверить p95 и размер индекса |
| `shamir_index_build_seconds_count{db,repo,kind}` | counter | `db,repo,kind=regular\|sorted\|fts` | Число завершённых сборок | по изменениям схемы | Сверить с операциями DDL |
| `shamir_index_build_seconds_sum{db,repo,kind}` | gauge | `db,repo,kind=regular\|sorted\|fts` | Сумма времени сборки, секунды | пропорционально count | Проверить среднее и нагрузку |
| `shamir_index_rebuild_seconds_bucket{db,repo,kind,le}` | gauge, кумулятивный bucket | `db,repo,kind=regular\|sorted\|fts,le` | Длительность rebuild, секунды | по размеру данных | Проверить p95 и repair |
| `shamir_index_rebuild_seconds_count{db,repo,kind}` | counter | `db,repo,kind=regular\|sorted\|fts` | Число завершённых rebuild | обычно редко | Проверить doctor/repair и миграции |
| `shamir_index_rebuild_seconds_sum{db,repo,kind}` | gauge | `db,repo,kind=regular\|sorted\|fts` | Сумма времени rebuild, секунды | пропорционально count | Проверить среднее и размер данных |
| `shamir_interner_names{db,repo}` | gauge | `db,repo` | Число интернированных имён полей | рост с новыми именами | Проверить бесконтрольную генерацию схемы |
| `shamir_interner_high_water{db,repo}` | gauge | `db,repo` | Персистентный high-water интернера | монотонен | Сопоставить с числом полей |
| `shamir_interner_repo_names{db,repo}` | gauge | `db,repo` | Имена, учтённые в квоте репозитория | растёт с новыми именами | Сравнить с `shamir_interner_repo_max_names` |
| `shamir_interner_repo_logical_bytes{db,repo}` | gauge | `db,repo` | Байты UTF-8 этих имён | зависят от длины имён | Сравнить с `shamir_interner_repo_max_bytes` |
| `shamir_interner_repo_max_names{db,repo}` | gauge | `db,repo` | Действующий предел числа имён | постоянен для открытого словаря | Проверить квоту репозитория |
| `shamir_interner_repo_max_bytes{db,repo}` | gauge | `db,repo` | Действующий предел байтов имён | постоянен для открытого словаря | Проверить квоту репозитория |
| `shamir_interner_process_names` | gauge | нет | Принятые имена полей по всему процессу | рост с новыми именами | Сопоставить с суммой `shamir_interner_names` |
| `shamir_interner_process_logical_bytes` | gauge | нет | Принятые логические UTF-8 байты имён по процессу | пропорционален числу имён | Сравнить с лимитом `_max_bytes` |
| `shamir_interner_process_resident_bytes` | gauge | нет | Оценка резидентных байтов принятых имён (только телеметрия, не лимит) | порядка logical bytes | Не алертить как лимит; смотреть `_max_bytes` |
| `shamir_interner_process_max_names` | gauge | нет | Настроенный процессный лимит на число имён | константа конфигурации | При приближении `_names` к лимиту расширять квоту |
| `shamir_interner_process_max_bytes` | gauge | нет | Настроенный процессный лимит на логические байты имён | константа конфигурации | При приближении `_logical_bytes` к лимиту расширять квоту |
| `shamir_interner_process_rejected_total` | counter | нет | Отказы добавления имён по процессному бюджету | 0 | Рост — исчерпание словаря; проверить `_max_*` и генерацию имён |
| `shamir_export_tables_truncated{db,repo}` | gauge | `db,repo`, значение 0/1 | 1, если индексов больше 32 и остальные сложены в `(other)` | 0 | При 1 смотреть агрегат `(other)` |
| `shamir_export_tables_skipped{db,repo}` | gauge | `db,repo` | Таблицы без замеров индексов: ещё не открыты после запуска или их не удалось прочитать | уменьшается по мере обращений к таблицам | Не убывает у используемых таблиц — проверить их `doctor` |
| `shamir_export_tables_known{db,repo}` | gauge | `db,repo` | Число таблиц в конфигурации репозитория | по конфигурации | Сверить с каталогом и проверить свежесть снимка |

При каждом scrape сервер перебирает все таблицы из конфигурации открытого репозитория и может открыть ещё не загруженные. Это требует времени, памяти и дискового ввода-вывода. Лимит в 32 именованных индекса ограничивает число рядов в снимке, но не объём обхода. Если хотя бы одну таблицу не удалось открыть, сервер пропускает весь снимок индексов и интернера этого репозитория; прежние значения могут остаться в `/metrics`.

#### Функции

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_function_duration_seconds_bucket{db,repo,le}` | gauge, кумулятивный bucket | `db,repo,le` | Время внешних вызовов WASM глубины 0 | обычно микросекунды–миллисекунды | Проверить p95 и WASM нагрузку |
| `shamir_function_duration_seconds_count{db,repo}` | counter | `db,repo` | Число внешних вызовов | по трафику | Сверить вызовы функций |
| `shamir_function_duration_seconds_sum{db,repo}` | gauge | `db,repo` | Сумма времени вызовов, секунды | пропорционально count | Проверить среднее и долгие вызовы |
| `shamir_function_fuel_consumed_total{db,repo}` | counter | `db,repo` | Израсходованный fuel | по нагрузке | Проверить частоту и стоимость вызовов |
| `shamir_function_call_depth_high_water{db,repo}` | gauge | `db,repo` | Максимальная глубина вызова | ниже настроенного предела | Проверить рекурсивные вызовы |
| `shamir_compile_cache_hits_total` | counter | нет | Попадания compile cache | растут после прогрева | Проверить cache и перезапуски |
| `shamir_compile_cache_misses_total` | counter | нет | Промахи compile cache | низкий темп после прогрева | Проверить смену модулей и cache |
| `shamir_compile_cache_bytes` | gauge | нет | Размер on-disk compile cache, байты | зависит от модулей | Проверить лимиты и содержимое cache |
| `shamir_compile_cache_entries` | gauge | нет | Записи on-disk compile cache | зависит от модулей | Проверить churn модулей |
| `shamir_module_admission_rejected_total{reason}` | counter | `reason` из закрытого набора | Отказы admission модулей | 0 | Проверить причину в метке и модуль |

Длительность функции учитывает внешний вызов глубины 0, включая вложенное время, ошибки и отмену; метки не содержат имя функции.

#### Репликация

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_replication_lag_versions{db,repo}` | gauge | `db,repo` | Отставание durable bookmark follower | небольшое | Проверить leader write rate, follower и сеть |
| `shamir_replication_lag_seconds{db,repo}` | gauge | `db,repo` | Возраст последней receipt/advance | интерпретировать с lag versions | Может расти при здоровом idle; проверить запись leader |
| `shamir_replication_stream_state{db,repo,state}` | gauge, one-hot | `state=starting\|streaming\|backing_off\|stopped` | Состояние replication stream | streaming при активности | Проверить соединение и причины backoff |
| `shamir_replication_reconnects_total{db,repo}` | counter | `db,repo` | Пересоздания источника stream | обычно редко | Проверить сеть и supervisor |
| `shamir_repl_resync_required_total` | counter | нет | Требования resync | 0 | Проверить журнал и identity |
| `shamir_repl_identity_mismatch_total{reason}` | counter | `reason` | Несовпадения identity peer | 0 | Проверить lineage/epoch; не обходить fencing |

Снимки агрегируют состояния и lag по ролям; receipt age способен расти при здоровом простое без новых версий, поэтому его нужно оценивать совместно с `shamir_replication_lag_versions`.

#### Backup

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_backup_started_total{kind}` | counter | `kind=online` | Запущенные online backup | растёт по расписанию | Сверить расписание и завершения |
| `shamir_backup_completed_total{kind}` | counter | `kind=online` | Успешные online backup | растёт вместе с started | Проверить failed и логи backup |
| `shamir_backup_failed_total{kind,stage}` | counter | `kind=online`; `stage=preparing\|captured\|copying\|sealing\|verifying\|done\|failed` | Неудачные прогоны по стадии | прирост 0 | По stage проверить соответствующую фазу |
| `shamir_backup_active` | gauge | нет, 0/1 | Выполняется ли backup | кратковременно 1 | Долгий 1 — проверить зависший прогон |
| `shamir_backup_bytes_copied` | gauge | нет | Суммарные скопированные байты успешных прогонов | растёт при успехе | Проверить прогресс и размер копии |
| `shamir_backup_duration_seconds` | gauge | нет | Длительность последней успешной копии | сравнивать с предыдущими | Проверить прогресс фаз и storage |
| `shamir_backup_writer_block_seconds{phase}` | gauge | `phase=capture\|seal` | Последнее закрытое окно блокировки writer, секунды | краткие окна | Проверить длительность barrier |
| `shamir_backup_last_success_timestamp_seconds` | gauge | нет | Unix-время последнего успешного backup, не позже времени scrape | свежее по расписанию | Проверить расписание и completed |
| `shamir_backup_last_duration_seconds` | gauge | нет | Длительность последнего успешного backup | сравнивать последовательно | Проверить рост длительности |
| `shamir_backup_last_bytes` | gauge | нет | Общий объём в байтах последней успешной копии | зависит от данных | Сравнить с предыдущим backup |
| `shamir_backup_scheduled_runs_total{result}` | counter | `result=started\|skipped_busy\|skipped_window\|failed\|completed` | События расписания | по расписанию | Проверить пропуски и ошибки |
| `shamir_backup_scheduled_failure_streak` | gauge | нет | Последовательные плановые ошибки | 0 | Проверить backup logs и storage |
| `shamir_backup_schedule_enabled` | gauge | нет, 0/1 | Работает ли планировщик копий | 1 при настроенном расписании | При 0 смотреть WARN планировщика в журнале и настройку расписания |
| `shamir_backup_schedule_started_timestamp_seconds` | gauge | нет | Время запуска расписания | ненулевое при enable | Проверить запуск schedule |
| `shamir_backup_retention_deleted_total` | counter | нет | Удалённые retention объекты | зависит от срока хранения | Проверить retention policy |
| `shamir_backup_retention_failed_total` | counter | нет | Ошибки очистки retention | 0 | Проверить права и storage |
| `shamir_backup_retention_untouched` | gauge | нет | Объекты, не затронутые очисткой | зависит от политики | Проверить возраст и retention |

`shamir_backup_pin_seconds` и `shamir_backup_wal_segments_copied_total` описаны, но не экспортируются: snapshot fields равны `None`, поскольку протокол пока не измеряет удержание pin и число WAL-сегментов. Метрики backup отражают последнюю успешную копию и плановые исходы; freshness/failure/retention alerts определены только в `shamir-backup.rules.yml`.

#### Активность

| Серия | Тип | Метки | Что измеряет | Норма | Отклонение и первая проверка |
|---|---|---|---|---|---|
| `shamir_cancellations_total{result}` | counter | `result=cancelled\|already_finished\|already_committing\|not_cancellable` | Попытки отмены запросов, транзакций и курсоров | зависит от клиентского трафика | Проверить источник отмен и длительные запросы |

Серии `shamir_active_*` — без меток, это снимки конкретного сервера. `shamir_sessions_active`, `shamir_admission_queue_depth`, `shamir_repo_disk_bytes` и `shamir_table_disk_bytes` — design names, не экспортируются; число ожидающих показывает `shamir_gate_visibility_waiters`.

#### Подробности по семействам

Серии WAL/storage (R4a-2) — снапшоты за scrape, метки только `db`/`repo`
(у bucket-серий дополнительно `le`):

`shamir_wal_size_bytes` — приблизительный размер WAL на диске в байтах
(активный сегмент и удержанные запечатанные; Mem — 0). Порог retention не гарантирует жёсткого ограничения размера. При росте проверьте удержание сегментов.

`shamir_wal_segments` — число удержанных файлов сегментов (запечатанные +
один активный), безразмерное. Норма — от единиц до десятков; непрерывный рост
означает, что truncate не успевает за seal.

`shamir_wal_truncation_lag_versions` — отставание truncate в версиях (0, когда
усекать нечего), безразмерное. Норма — небольшая; устойчивый рост — накопился
backlog на truncate, проверить фоновую очистку сегментов.

`shamir_group_commit_waiters` — число активных запросов покрытия WAL fsync, включая быструю проверку покрытия. Устойчивый рост — повод проверить fsync.

`shamir_wal_bytes_total` — при открытии файлового WAL учитывает размер оставшихся сегментов, затем прибавляет байты полезной нагрузки. Это не итог за всю историю каталога.

`shamir_wal_fsync_seconds` — гистограмма длительности раунда sync-worker
(replay снапшота + fsync приёмника — тот же интервал, что
`shamir_wal_sync_duration_ns`) в секундах: кумулятивные `_bucket` с меткой
`le` (`+Inf` последней), `_count`, `_sum` — сумма в секундах (внутренние
ячейки — наносекунды). Норма на локальном диске — суб-миллисекундная. Серии
не экспортируются, пока WAL не инициализирован (`fsync == None`); «рваный»
снапшот (`torn`) отбрасывается вместо блокировки scrape.

При scrape метрики индексов и интернера читаются из открытых репозиториев. Прекращение опроса объекта не гарантирует исчезновения старых серий из recorder.

`shamir_index_entries{db,repo,table,index}` — gauge числа записей в индексе,
снимается при scrape по живым счётчикам записей. Норма — порядок числа строк
таблицы. Из всех настроенных таблиц выбираются первые 32 индекса на репозиторий: по убыванию счётчика записей таблицы, затем по имени таблицы и индекса. Остаток суммируется в `table="(other)"` без метки `index`.

`shamir_index_build_seconds{db,repo,kind}` — гистограмма длительности
завершённой сборки индекса в секундах, с меткой `kind`. При наличии наблюдателя
по завершении сборки в гистограмму добавляется измерение времени.

`shamir_index_rebuild_seconds{db,repo,kind}` — та же гистограмма для
завершённого rebuild (doctor/repair и миграция identity), те же метки.

`shamir_interner_names{db,repo}` — gauge числа различных интернированных имён
полей (чтение длины map без итерации). Норма — рост с числом различных имён;
для контроля квоты используйте `shamir_interner_repo_*`: это счётчики приёма
и фактические пределы после ограничения настроек, а не длина map или номер
последнего имени. Словарь общий для всех таблиц репозитория. При предупреждении
проверьте, какие операции создают новые имена: удаление строк квоту не вернёт.
Оба предупреждения о словаре срабатывают при первой проверке, которая видит
расход от 80% квоты, без дополнительной выдержки. Между сбором метрик,
проверкой правил и доставкой уведомления проходит время. При быстром росте
словаря квота может закончиться до получения уведомления.

`shamir_interner_high_water{db,repo}` — gauge персистентного high-water mark
интернера; значение монотонно почти не убывает.

`shamir_export_tables_known{db,repo}` — число таблиц репозитория. Замер не открывает таблицы: те, к которым после запуска ещё не обращались, и те, что не удалось прочитать, считает `shamir_export_tables_skipped{db,repo}`, остальные показываются как обычно. `shamir_export_tables_truncated{db,repo}` равно 1, когда индексов больше 32 и лишние сложены в строку `(other)`; сколько их, она не говорит.

Семейство `shamir_interner_process_*` — немаркированные процессные gauge,
читаемые при каждом scrape отдельными атомарными чтениями из `process_interner_budget().usage()`
(без меток репозиториев и написаний полей). `_names` и `_logical_bytes` —
принятые имена и их логические UTF-8 байты; `_resident_bytes` — оценка
резидентных байтов (две копии плюс 128 Б на запись), только телеметрия, не
лимит; `_max_names` и `_max_bytes` — настроенные процессные лимиты.
`shamir_interner_process_rejected_total` — монотонный counter отказов
добавления по бюджету. Значения публикуются абсолютно: каждый scrape читает
текущее состояние и выставляет его напрямую (для counter'а — absolute).

`shamir_gate_pending_versions` считает только версии со статусом Pending выше видимой границы. Для общего числа незавершённых версий смотрите `shamir_gate_unsettled_versions`, для числа ожиданий видимости — `shamir_gate_visibility_waiters`. Это не очередь GC. Отдельной серии `shamir_gc_pending_versions` нет.

`shamir_query_duration_seconds` — гистограмма длительности операций чтения (`read`), записи (`write`), пакетного запроса (`batch`), commit транзакции (`tx`) и dispatch вызываемой функции (`function`), в секундах, с метками `db`,`repo`,`op`; bucket-серии дополнительно имеют `le`, `_count` — число наблюдений, `_sum` — сумма секунд. Read/write измеряют span leaf-dispatch, batch — весь запрос, tx — span commit, а function — dispatch вызова callable, отдельно от внешнего вызова WASM, учитываемого только на глубине 0. Контейнерные и дочерние spans отражаются разными `op` и не складываются между метками. Типичный диапазон — 1 мс–1 с; метки ограничены открытыми `db`/`repo`, без таблиц, функций, пользователей и кодов. Состояние хранится в движке и опрашивается сервером; рваный снимок гистограммы пропускается, учитываются только открытые репозитории.

`shamir_query_errors_total{db,repo,code}` — counter ошибок запросов, учитывающий ошибки leaf-операций и ошибки commit (последние попадают в `other`); `code` ограничен статическим allowlist, включая `other`, поэтому пользовательские коды не создают меток. Обычно близок к нулю; всплески указывают на инцидент.

`shamir_query_rows_viewed_total{db,repo}` — кумулятивный counter строк, реально просмотренных движком при выполнении запросов, а не число строк в финальном результате; строки, отброшенные фильтром, вытесненным в поток хранилища, движок не видит и не учитывает. Сам счётчик обновляется атомарным сложением без выделения памяти; это не относится ко всему сканированию.

`shamir_query_rows_returned_total{db,repo}` — кумулятивный counter строк, фактически возвращённых запросами после обработки; это отдельное значение от просмотренных строк и оно обычно близко к размеру запрошенных страниц.

`shamir_shapes_tracked{db,repo}` — гейдж числа строк статистики форм, отслеживаемых для репозитория на момент scrape: без аккумулятора `(other)` и не больше 256. Отдельных серий у форм нет, меток пользователя или сеанса тоже нет; значение относится к конкретному узлу и обнуляется вместе с его реестром форм.

`shamir_tx_aborted_unique_total` — counter транзакций, прерванных конфликтами уникальности, из существующего `TxMetrics`; обычно редок.

`shamir_tx_aborted_phantom_total` — counter транзакций, прерванных phantom-конфликтами, из существующего `TxMetrics`; обычно редок.

`shamir_tx_materialization_deferred_total` — counter commit-транзакций с отложенной материализацией, из существующего `TxMetrics`; ожидаемо не выше темпа транзакций.

`shamir_tx_post_wal_orphans_total` — counter операций, оставшихся orphan после WAL, из существующего `TxMetrics`; в штатной работе равен нулю.

Серии нагрузки снимаются при каждом запросе `/metrics` с источников текущего запуска сервера. Имена `shamir_inflight_response_bytes_used` и `shamir_inflight_response_bytes_cap` сохранены для совместимости, без алиасов; глобальный опрос бюджета раз в 5 секунд больше не используется.

| Метрика | Тип | Метки | Единицы и смысл | Норма | Что означает отклонение |
|---|---|---|---|---|---|
| `shamir_connections_active` | gauge | — | Число соединений, удерживающих guard `ConnLimiter`, даже при лимите `0`. Включает начальный handshake, но не listener observability. | `0..limit` при конечном лимите; иначе от `0`, по нагрузке. | Устойчивое приближение к конечному лимиту означает риск отказов при новых подключениях. |
| `shamir_connections_limit` | gauge | — | Соединения: единый глобальный лимит для всех listeners, обслуживающих данные; `0` — без ограничения. | Настроенное значение, постоянное в рамках запуска. | Неожиданное значение, в том числе `0`, — повод проверить конфигурацию. |
| `shamir_connections_rejected_total` | counter | — | Отказы: по одному на неудачную попытку получить guard из-за глобального лимита; отказы по лимиту на IP не входят. Сбрасывается при перезапуске. | Прирост и скорость прироста обычно равны `0`. | Положительный прирост означает, что глобальный лимит уже отсекает подключения. |
| `shamir_inflight_response_bytes_used` | gauge | — | Зарезервированные байты бюджета ответов, не фактический RSS. `0`, если бюджет не ограничен или не отслеживается. | `0..cap` при конечном бюджете. | Близость к `cap` вместе с устойчивым ожиданием указывает на нехватку бюджета. Возможно временное превышение: небольшое при уточнении резерва либо при резервировании сверх `cap` на пустом бюджете. |
| `shamir_inflight_response_bytes_cap` | gauge | — | Байты: настроенный предел бюджета ответов; `-1` — бюджет не ограничен или отсутствует. | Настроенное значение, постоянное в рамках запуска. | Неожиданное значение, в том числе `-1`, — повод проверить конфигурацию. |
| `shamir_response_budget_waiters` | gauge | — | Число одновременных попыток резервирования, перешедших на путь ожидания. Доступность бюджета проверяется повторно; порядок не FIFO. | `0`. | Устойчивое ненулевое значение означает, что запросы регулярно ждут освобождения бюджета. |
| `shamir_post_auth_rate_limit_rejected_total` | counter | — | Запросы нативного протокола, отклонённые посессионным лимитом частоты после аутентификации. Не включает отказы на входном gate, при аутентификации или по scope/политике. | Прирост и скорость прироста обычно равны `0`. | Положительный прирост означает, что запросы упираются в посессионный лимит. |
| `shamir_argon2_permits_capacity` | gauge | — | Ёмкость boot-семафора серверного Argon2id-KDF; равна настроенному `argon2_concurrent_max`, без меток, постоянна в рамках запуска. | Настроенное `argon2_concurrent_max`. | Значение ниже ожидаемого — проверить конфигурацию. |
| `shamir_argon2_permits_available` | gauge | — | Число свободных разрешений boot-семафора на момент scrape; значение может быть неточным на коротком промежутке из-за optimistic acquire и клампинга. | `0..argon2_concurrent_max`. | Устойчивый `0` указывает на давление на capacity. Новые запросы ожидают разрешение только после успешного admission; остальные отклоняются сразу. |
| `shamir_argon2_busy_refusals_total` | counter | — | Отказы при admission сверх `2 × capacity`, истечение трёхсекундного ожидания разрешения с момента admission, сбои чтения часов и расчёта deadline (включая сбой при получении permit). Один инкремент на отказ. Post-auth отказ получить per-session in-flight slot в Argon2 counter не входит. | Прирост и скорость прироста обычно равны `0`. | Устойчивый рост не обязательно означает давление capacity: тот же счётчик растёт и от сбоя чтения часов либо невозможности вычислить deadline. Сначала проверьте, читаются ли часы на хосте (NTP/виртуализация), и только потом сверяйте admission/permit с конфигурацией и нагрузкой. |

`shamir_sessions_active{db}` не экспортируется: на доступном пути наблюдения сессия не привязана к БД. Глобальная `shamir_active_sessions` не изменилась. Общая метрика `shamir_admission_queue_depth` не экспортируется. Ожидание бюджета ответов показывает `shamir_response_budget_waiters`, а доступность Argon2 — `shamir_argon2_permits_available`.

`argon2_concurrent_max` задаёт предел работающих серверных Argon2id derivations при создании пользователей; обычный login (проверка proof) и self-service смена пароля на сервере KDF не запускают. Исключение — первый вход по bootstrap-токену: успешный login под bootstrap-пользователем запускает ротацию credential (`flow/scram_activation.rs`; `boot/bootstrap.rs`), и этот KDF идёт вне гейта. Сначала действует ограниченный admission: одновременно допускаются не более `2 × capacity` задач, включая работающие и ожидающие permit. Превысившие этот предел запросы сразу получают отказ `server_busy` и не отправляются в blocking pool. Билет admission закреплён за blocking-задачей и освобождается после её завершения, даже если запрос отменён. Деривации используют общий blocking pool и могут задерживать другие блокирующие задачи. Максимум допущенных задач — `2 048` (capacity `1 024` × 2); сверх него отказ приходит сразу, до blocking pool.

Для допущенных задач трёхсекундный бюджет получения permit отсчитывается от admission и включает ожидание в очереди blocking pool. При admission фиксируются оба отсчёта — wall-clock deadline и монотонный `Instant`, — и остаток ожидания равен минимуму из двух остатков: wall-clock `deadline − сейчас` и монотонного остатка `3 с − elapsed`, где `elapsed` — время с момента admission, а `3 с` — полный бюджет `deadline − admitted`, зафиксированный тогда же (`remaining_budget` в `crates/net/shamir-connect/src/server/limits/argon2_semaphore.rs`). Если истёк любой из двух остатков — wall-clock достиг `deadline` или монотонный `elapsed` достиг полного бюджета, — задача отказывается, не получив permit. Поэтому шаг системных часов назад, пока задача стоит в очереди, не возвращает истёкший бюджет (он может увеличить wall-остаток относительно предыдущей пробы, но не исходный бюджет), а шаг вперёд может только сократить ожидание. Это бюджет ожидания permit, а не дедлайн запроса и не срок выполнения или отправки ответа. Сбой чтения часов или расчёта deadline при admission также приводит к отказу. Каждый такой отказ гейта увеличивает `shamir_argon2_busy_refusals_total` один раз. Отдельный отказ реестра фоновых задач до отправки в пул тоже даёт Busy, но этот счётчик не меняет. Bootstrap superuser (с явным паролем или случайным токеном) и ротация bootstrap-токена при первом token login проходят вне гейта. Обычный вход (проверка proof) сервер выполняет без password KDF.

Разность `capacity` − `available` — оценка числа работающих дериваций, а не точное число держателей разрешений. Счётчик учитывает отказы, а не доставленные ответы. Тот же код `server_busy` возвращается при исчерпании посессионных слотов запросов после аутентификации, но такой отказ не увеличивает счётчик Argon2.

`retryable` в SDK TypeScript и Node.js классифицирует ошибку, но не делает безопасным повтор батча. В TypeScript слой словаря может повторить запрос один раз после `dictionary_mismatch` (в том числе при аборте транзакции) или после `invalid_request` у чтения с проверкой scope при смене инкарнации репозитория.

Известные ограничения (ни одно не обходит гейт):

1. `server_busy` — фиксированный ответ admission gate, не универсальный
   исход операции. Если request-slot admission стоит до проверки availability,
   здоровая и quarantined таблицы получают одинаковый busy-ответ; порядок
   `GetRecord` обратный для absent/closed таблиц (сначала `unknown_table`,
   затем slot), quarantine проверяется позже. Argon2 admission для создания
   пользователей допускает не более `2 × capacity` задач; переполнение,
   истечение permit-бюджета или сбой часов дают `server_busy` до KDF. Это
   описывает отказ самого gate и НЕ гарантирует, что он сохранится через
   внешний `Call` stored function. Не повторяйте смешанный батч по этому коду.
2. При аборте строгого батча `transaction.reason` содержит структурированную ошибку, а `transaction.abort_code` — её числовой код, не строку. Если код отсутствует, смотрите `reason.code`. Это относится и к `server_busy`, `skip_aborted` и ошибкам commit, включая истечение транзакции. `ForEach` останавливается на первой ошибке; ранее зафиксированные итерации не откатываются. При `indeterminate` сначала выясните исход после переоткрытия репозитория. Не повторяйте весь цикл.
3. Для внешнего `Call` учитывайте код ошибки, переданный шлюзом, а не текст ловушки гостя. Помимо `not_found` и `access_denied`, шлюз может сохранить код исходной ошибки через `ExecutionSource`, в том числе `unknown_table`. Аборт внутри успешного ответа `db_execute` — данные для гостя, а не ошибка шлюза: его код не передаётся автоматически во внешний вызов. В отличие от такого аборта, типизированный отказ шлюза может пройти через вложенный вызов.
4. На пути финализации `Execute` ответ `cancelled` проходит отдельно. Для типизированных `unknown_table` (недоступная таблица), `server_busy` с пустым алиасом и `WalOutcomeUnknown` к резерву добавляются 512 байт, но не сверх серверного `max_result_size_bytes`. Для остальных ответов действует обычный лимит: превышение может дать `result_too_large`. При `WalOutcomeUnknown` клиент получает `wal_requires_reopen`; текст с попытанной `commit_version` ищите в серверном журнале, не в `WireFault`. `Batch` и `ForEach` сохраняют типизированный отказ, но `server_busy` не исключает уже выполненных операций. При учёте размера результата оболочка `ForEach` может превысить лимит ещё до первой итерации.

Если на отдельный `CreateScramUser` получен `server_busy`, создание отклонено до записи: после паузы можно повторить этот запрос. Не переносите это правило на весь батч, обрыв связи или другие ошибки: например, при сбое назначения ролей пользователь уже создан.

Отказы native auth-init в синхронном handshake уже учитывает `auth_attempts_total{result="rate_limited"}`; дублирующих счётчиков нет.

`process_*` опрашиваются каждые 5 секунд (crate `metrics-process`).

Серии online backup `shamir_backup_*` (R2a, дизайн `online-backup.md` §4.8) —
счётчики запусков, успехов и ошибок несут метку `kind=online`;
`shamir_backup_failed_total` дополнительно указывает `stage` — стадию,
на которой протокол зафиксировал сбой (`preparing|captured|copying|sealing|verifying|done|failed`).

`shamir_backup_started_total` / `shamir_backup_completed_total` /
`shamir_backup_failed_total{kind,stage}` — кумулятивные счётчики прогонов за
время жизни процесса. В норме completed растёт вместе с started, а failed
остаётся нулевым; рост failed по конкретной стадии указывает, где деградирует
backup (например, `stage=sealing` — не успевает seal-фаза).

`shamir_backup_active` — gauge 0/1: выполняется ли online-backup прямо сейчас.
Одновременный допускается только один (одна блокировка на сервер); `1` дольше
ожидаемого — признак зависшего прогона. Gauge сбрасывается на завершении
протокола копирования, до прохода очистки, поэтому `0` ещё не означает, что
очистка закончилась: приём в реестре (`running`) держится дольше.

`shamir_backup_bytes_copied` — gauge накопленных хешированных байтов успешных прогонов. Для оценки скорости сравнивайте значения за интервал без перезапуска.

`shamir_backup_duration_seconds` — длительность последней **успешной** копии
в секундах; не выставляется до первого успеха: серия рендерится только из
последнего успешного прогона, отказ её не меняет. Сравнивают между
собой последовательные значения, а не с абсолютной нормой.

`shamir_backup_writer_block_seconds{phase=capture|seal}` — gauge в секундах,
содержит последнее закрытое окно блокировки writer'ов по фазе, включая
неудачные удержания; не выставляется до первого закрытого окна.
`shamir_backup_pin_seconds` и `shamir_backup_wal_segments_copied_total`
по-прежнему **не экспортируются**: протокол не отдаёт удержание pin и счётчик
сегментов WAL (серии появятся без изменения имён, как только появятся данные).

`shamir_function_duration_seconds` — гистограмма длительности вызовов WASM в секундах, с метками `db`,`repo` (без метки функции); серии `*_bucket` имеют дополнительную метку `le`, это кумулятивные gauge, `*_count` — counter, `*_sum` — gauge в секундах. Учитывается только внешний вызов глубины 0, включая вложенное время, ошибки и отмену; обычно — микросекунды–миллисекунды. Снимки берутся при scrape без блокировок и I/O экспортера; реестр ограничен 64 именованными парами с агрегатом `(other)`.

`shamir_function_fuel_consumed_total` — counter фактически израсходованных единиц fuel с метками `db`,`repo`; суммируется расход при приостановке и окончательном расчёте, без повторного учёта вложенных вызовов и без зарезервированного fuel. Норма зависит от числа и сложности вызовов.

`shamir_compile_cache_hits_total` — counter успешных обращений к инкрементальному compile-cache, без меток; считает единицы компиляции, а не вызовы функций. После прогрева обычно преобладают попадания.

`shamir_compile_cache_misses_total` — counter промахов кэша и компиляций без кэша, без меток; считается по единицам компиляции, не по вызовам функций. После прогрева обычно близок к нулю.

`shamir_compile_cache_bytes` — gauge размера индексированных живых кэшей компиляции в байтах, без меток; обычное значение укладывается в бюджет кэша.

`shamir_compile_cache_entries` — gauge индексированных записей кэша, без меток; запись инкрементальной компиляции не обязательно соответствует целому модулю. Обычно значение укладывается в бюджет кэша.

`shamir_module_admission_rejected_total{reason}` — counter отклонённых модулей при admission, с одной из причин `parse`,`validation`,`import`,`operator`,`abi`,`interface`,`limits`; обычное значение — 0.

`shamir_function_call_depth_high_water` — gauge максимальной глубины контекста вызова, с метками `db`,`repo`; глубина контекста начинается с 0, значение монотонно растёт. Норма — ниже настроенного предела; действует реестр на 64 именованные пары и агрегат `(other)`.

`shamir_replication_lag_versions` — gauge текущего отставания в версиях, с метками `db`,`repo`. Оно равно текущей версии лидера минус durable bookmark, сообщённый follower'ом; для `from_version` bookmark — это `from_version - 1`. Отрицательное значение ограничивается нулём.

Лидер учитывает bookmark из каждого Pull-запроса в пределах времени жизни этого запроса, включая запросы, завершившиеся успешно. Отставание считается от подтверждённого durable bookmark, а не от последнего отданного события: ещё не подтверждённое событие не уменьшает lag.

После завершения Pull-запроса его лидерский поток помечается `stopped`. Перекрывающиеся запросы остаются отдельными активными потоками; завершение одного прекращает только его собственную запись, и агрегированное состояние остаётся активным, пока существует другой запрос.

`shamir_replication_lag_seconds` — gauge возраста последнего наблюдённого durable receipt, в секундах, с метками `db`,`repo`; значение равно 0 до первого receipt. У follower время фиксируется при фактическом применении receipt.

У лидера время фиксируется при наблюдаемом продвижении сообщённого durable bookmark. Это время наблюдения лидером, а не точное время удалённого commit; оно может быть позже фактического commit.

Возраст receipt продолжает расти при здоровом простое без новых bookmark/receipt. Поэтому сам по себе большой `lag_seconds` во время отсутствия новых записей не доказывает задержку репликации.

`shamir_replication_stream_state{state}` — one-hot gauge состояния с метками `db`,`repo`,`state`; `state` — одно из `starting`,`streaming`,`backing_off`,`stopped`. Состояние учитывает как follower subscriptions, так и активные лидерские Pull-запросы.

Роли не имеют отдельной метки: для каждой пары `db`,`repo` `lag_versions` и состояние агрегируются только по активным ролям; `lag_versions` выбирает максимальный текущий lag. Время receipt — самый старый ненулевой timestamp среди активных ролей и сохранённой истории подтверждений именованного leader, даже если сейчас активен только follower. Если активных ролей нет, lag и состояние берутся из последней наблюдавшейся роли; завершённый leader lag не сохраняется, но история подтверждений именованного leader сохраняет timestamp receipt.

Общее состояние пары также детерминированно агрегируется: приоритет от худшего к лучшему — `backing_off` > `starting` > `streaming` > `stopped`; экспортируется одно соответствующее one-hot состояние. Поэтому активный проблемный поток не скрывается здоровым потоком той же пары.

Restart follower'а отслеживается маркером конкретной subscription. Reconnect counter увеличивается только при фактическом пересоздании источника на границе supervisor factory; первоначальное создание даёт 0, а повторы запросов без пересоздания источника не считаются.

`shamir_replication_reconnects_total` — lifetime counter пересозданий источника, с метками `db`,`repo`; это не счётчик сетевых retry. Метрики не добавляют метку роли: обе роли используют те же пары `db`,`repo` и существующие метки состояния.

Нормальный диапазон `shamir_replication_reconnects_total` — 0 при стабильной работе; при наличии записей lag обычно мал. После потери состояния lag восстанавливается при следующем наблюдении durable progress.

До 256 пар `db`,`repo` хранятся поимённо. Значения для превышающих лимит потоков агрегируются через слабо удерживаемые handles: пока есть активные handles, lag равен максимальному текущему lag среди них, не lifetime high-water; когда lag падает с 10 до 0, агрегат тоже падает до 0. Overflow-leader Pull учитывается только в `lag_versions` и не сохраняет receipt timestamp; поэтому без receipt от overflow follower `lag_seconds` равен 0. Если активных handles нет, `lag_versions` и `lag_seconds` равны нулю.

Остановленные overflow-потоки исключаются из lag-агрегации. После завершения всех overflow-потоков строка `(other)` остаётся с нулевым lag и `state="stopped"` равным 1; lifetime reconnect counter при этом сохраняется и продолжает экспортироваться. Новых серий или меток для этой агрегации нет.

### `/info`

```msgpack
{
  "uptime_seconds": 3600,
  "bound_addrs": ["0.0.0.0:7331", "0.0.0.0:7332"],
  "ready": true,
  "visibility_stalls": []
}
```

`visibility_stalls` перечисляет блокировки видимости, наблюдаемые дольше 30 секунд.

### Безопасность observability

Loopback-only по умолчанию. Для non-loopback — нужно явно разрешить
`allow_public_metrics: true` в блоке `observability` (не рекомендуется).
Не рассчитывайте на отдельное событие аудита при открытии публичного порта.

Пустой `addr: ""` отключает observability-сервер полностью. Метрики при этом продолжают собираться: их отдаёт [запрос `server_metrics`](#лог-аудит-и-метрики-запросом).

## 4. Логирование

Два режима:

| Режим | Когда | Как работает |
|---|---|---|
| Stdout | `logging.file` не указан | Неблокирующий `tracing_appender`: при переполнении очереди строки теряются, сервер не ждёт; отслеживайте потери по `shamir_log_lines_lost_total` |
| Batched file | `logging.file: "/var/log/shamir-db/server.log"` | MPSC → single worker → BufWriter, flush каждые `flush_interval_ms` (default 2000) или при заполнении буфера (256 КиБ) |

### Slow query logging

```ktav
logging: {
    level: info
    slow_query_threshold_ms: 1000
}
```

Если обработка `Execute` длится дольше `slow_query_threshold_ms`, сервер один раз
пытается записать событие WARN. Попадание в журнал не гарантировано. Порог 0
отключает запись. Время отсчитывается с начала обработки и включает ожидания,
в том числе ожидание бюджета ответов.

Поля события: `elapsed_us`, `threshold_us`, `db`, `user`, `queries`,
`request_exec_id`, `client_rid`, `outcome`. До регистрации запроса
`request_exec_id` отсутствует. При завершении `outcome` берётся из результата
движка или ответа (`ok` либо код ошибки). Если обработчик прерван до фиксации
исхода, `outcome` — `cancelled`, а при раскрутке стека из-за паники —
`internal_error`. Сам по себе разрыв соединения не означает `cancelled`,
а `cancelled` не гарантирует, что запись не применилась.

Запросы внутри интерактивной транзакции (`TxExecute`), открытие курсора и его
страницы пишутся в тот же журнал с полем `request` (`tx_execute`,
`create_cursor`, `fetch_next`); у `fetch_next` поле `db` пустое.

### Namespace masks (lock-free)

13 стандартных префиксов для масок: `shomer`, `wal`, `tx`,
`storage`, `engine`, `query`, `vector`, `fts`, `fn`, `auth`, `wire`,
`server`, `migration`. Hot-path `enabled()` — одно atomic load +
longest-prefix match. Нет mutex/RwLock. В настройках задаётся только общий
`logging.level`; при `info` сторонние библиотеки (wasmtime, cranelift,
fjall, rustls, hyper и другие) пишут от `warn`.

### Live reload (SIGHUP)

На Unix `kill -HUP <pid>` перечитывает конфиг. При успехе меняется `logging.level`, а файловый приёмник заново открывает **прежний путь** (для `logrotate` отправляйте `HUP` в `postrotate`). Смена пути `logging.file`, другие настройки и обновление TLS-сертификата требуют перезапуска. На Windows перезапустите сервер.

В файл и не в терминал журнал пишется без цветовых кодов.

В строке уровня WARN об отклонённом или медленном запросе причина отказа, имя базы и ошибка хранимой функции занимают не больше 2 КиБ каждая. Более длинный текст обрезан и кончается знаком `...[cut, N bytes]` с полной длиной.

Последние строки лога и сам файл суперпользователь читает и [запросом `read_log`](#лог-аудит-и-метрики-запросом).

## 5. Rate limiting

Token-bucket per `/24` IPv4 или `/64` IPv6 subnet:

```ktav
security: {
    auth_init_rate_per_second: 10
}
```

* Default: 10 tokens/sec per subnet.
* Warmup: ÷4 в первые 60 секунд после boot (spec §8.6); деление целочисленное, минимум 1,
  запас равен одной секунде: при значении по умолчанию это 2 входа сразу и
  2 в секунду на всю подсеть (все клиенты за одним NAT).
* Отказ молчаливый: соединение закрывается до первого кадра, клиент сообщает о
  закрытии до challenge (оболочка — `login_refused`, повтор имеет смысл после
  паузы). `auth_attempts_total` считает каждый `rate_limited`, в аудите повтор по подсети подавляется в течение минуты, пока запись есть в кеше.
* При работе и восстановлении из снимка лимит — 8 192 подсети суммарно,
  из них не более 512 IPv6 `/64` на один `/48`. В IPv4 `/16` помещается
  всего 256 разных `/24`. Если новая подсеть превысит один из лимитов,
  она получает тот же отказ `rate_limited`; известные сохраняют свои счётчики.
* GC удаляет записи после **более чем** 5 минут простоя. При восстановлении
  пропускаются записи, уже устаревшие на момент снимка.

## 6. Connection limiter

Глобальный лимит одновременных соединений (пример переопределения; default — 1000):

```ktav
security: {
    connection: {
        max_active_connections: 10000
    }
}
```

Atomic counter + RAII guard. Новое соединение сверх лимита —
отклоняется. 0 = без лимита.

### Slow-loris защита

```ktav
security: {
    connection: {
        auth_init_timeout_ms: 5000
    }
}
```

Если клиент не отправил `auth_init` за `auth_init_timeout_ms` (по умолчанию 5000 мс) — соединение закрывается.

## 7. Audit log

```ktav
audit: {
    max_file_size_mb: 100
    retention_days: 30
}
```

Audit-лог в audit-line-формате с HMAC-chain (каждая запись включает HMAC от предыдущей).
Автоматическое удаление старых архивов по возрасту выполняется только при ротации по
размеру и ненулевом `retention_days`; `max_file_size_mb: 0` отключает ротацию по размеру
и вместе с ней — автоматические удаления. Возраст архива определяется по времени модификации
файла в файловой системе (`retention_days * 86400` секунд), а не по числовому суффиксу имени;
копирование или восстановление архивов может сбросить время модификации (возраст тогда
считается от получившегося времени), `touch` тоже меняет время модификации и тем самым
возраст, а если время модификации недоступно, прореживание останавливается. Удаляется только
старейший непрерывный префикс архивов, достигший возраста `retention_days`, и всегда перед
новосозданным при этой ротации новейшим архивом (он сохраняется). Суффиксы новых ротаций
строго возрастают, но уже существовавшие имена этому быть не обязаны; суффиксы служат
для выбора следующего имени; порядок цепочки определяют записи. Если следующий суффикс исчерпал бы пространство (достиг бы
`u64::MAX`), ротация пропускается с предупреждением, а активный файл продолжает расти
сверх настроенного размера; имя с суффиксом `u64::MAX` при запуске отвергается. Архив с временем в будущем
или не достигший возраста считается негодным: он сохраняется, и из-за него нельзя удалить
ни один более поздний архив — префикс строго непрерывный. (Будущее **имя** не означает
будущее время файла.) Если время модификации архива оказалось в будущем (архив записан,
когда часы шли вперёд), прореживание сдвигает время каждого такого архива, который в этот
момент видит и у которого время модификации читается, на текущий момент (только метаданные
файла: HMAC-цепочка и оба якоря от него не зависят; сдвиг записывается в лог
предупреждением), поэтому такой архив становится пригодным к удалению через
`retention_days` после этого прореживания, а не через величину ошибки часов. Сдвиг
возможен только в прореживании, а прореживание выполняется только при `retention_days > 0`
и только в ротации, дошедшей до успешного завершения; архивы с нечитаемым временем
модификации не сдвигаются. Если сдвиг не удался (нет права записи), предупреждение
повторяется не «при каждой ротации», а при следующем таком прореживании, которое снова
увидит это будущее время, — то есть при следующей успешной ротации с включённым retention;
если ротаций больше не будет, оно не повторится. Сдвиг проверяет, что кандидат — обычный
файл (`symlink_metadata`), и затем отдельно открывает его на запись, поэтому эти два шага
не атомарны: путь, подменённый между ними, был бы открыт через подмену. Гонку не
закрывают, её ограничивает offline maintenance lock — эксклюзивная блокировка `data_dir`
(`<data_dir>/.shamir.lock`), которую работающий сервер удерживает во время
работы (при чистой остановке освобождает до возврата отчёта), а процесс, игнорирующий эту блокировку,
ею не ограничен. Пригодность наступает по времени, а удаление происходит только при
успешной ротации с ненулевым `retention_days`. Из остановленного `data_dir`
оператор может вынести (и удалить) только старейшие непрерывные полные архивы в порядке следования записей; отдельного CLI
для этого нет. При ручном прореживании отсутствие активного `audit.log` обрабатывается так
же, как пустой: валидный непустой суффикс без genesis-записей (начинающийся с номера
больше 1) должен содержать хотя бы один проверенный якорь,
и при пустом (или отсутствующем) активном файле оставьте новейший архив. Ключ и оба якорных
хранилища (`audit_checkpoint` и `server_meta`) нельзя редактировать или удалять.

Захват `.shamir.lock` не ждёт освобождения файла. Не все offline-команды берут эту блокировку: например, `check` проверяет конфигурацию, а первый логический импорт использует отдельный файл блокировки цели (его повтор против готовой цели берёт и `.shamir.lock`).

Покрытие (состояние реализации): durable-записи пишут события аутентификации рукопожатия и возобновления `shamir-sync`; отказы операций отмены `cancel_request`, `cancel_tx` и `cancel_cursor_admin` (исходы `AlreadyCommitting` и `NotCancellable`) и каждая успешная отмена чужой работы (`cancel_tx` и `cancel_cursor_admin`) аудируются по принципу
«лучшее из возможного»: в деталях только цель и исход. Отказы `GetRecord`, открытия курсора и получения страницы — события Security: операция, база, репозиторий, таблица и код, без ключей и значений. Эти события отказа не охватывают чтение внутри `Execute`. Успешные типизированные чтения могут давать события Observability с `ok`. Для них действуют дополнительные пределы: 192 задачи всего и 24 на имя. Успешное изменение долговечности репозитория даёт `alter_repo` с `ok`. Имя базы, репозитория или таблицы длиннее 255 байт событие отказа хранит обрезанным: его начало и в конце `...[cut, N bytes]` с полной длиной.

Событие и его место на диске — разные моменты. Сервер пишет журнал пачками, не реже чем раз в 5 секунд, поэтому вход, отмена или `alter_repo` могут завершиться раньше, чем их событие окажется в файле. Сбой питания или ошибка записи в этом окне теряет последние события, а после ошибки записи журнал закрыт для новых событий до перезапуска сервера. Исключение — чтение самого журнала: событие `read_audit` сбрасывается на диск до выдачи записей.

Отказы чтения объединяются на 3 секунды по имени пользователя и ключу (операция, база, репозиторий, таблица, исход). Повторы подавляются; после окна следующая принятая задача передаёт их ненулевое число в `repeated`. Отказ очереди не обновляет окно ключа, но может уже изменить список пользователей. Хранится до 64 ключей на имя и 256 имён; вытеснение по давности допускает досрочную повторную запись. При неудаче `try_lock` событие отбрасывается, а не отправляется в обход объединения.

**Счётчик отброшенных задач общий**, а не только для `cancel_request`. Он учитывает отказы при постановке, сброс до запуска и ошибки записи, а не расхождения с диском. Ответ не ждёт записи, повторной попытки нет. Вместе учитываются ожидающие и выполняющиеся задачи: максимум 256, из них до 32 на точное имя пользователя. Это потолок, а не резерв. Занятый мьютекс постановки, исчерпание ограниченных попыток `try_entry`, закрытый приём или превышение любой квоты приводят к потере события. Счётчик имени публикуется после занятия общего слота; при освобождении последнего слота имени запись удаляется с блокирующим доступом к таблице.

**Остановка аудита.** Сначала закрывается приём и сигнализируется остановка планировщика. На дренаж принятых задач отведено до 3 секунд. При истечении этого таймера отменяются ещё не начатые задачи и фиксируется ошибка. Затем сервер ждёт планировщик и останавливает и присоединяет фоновый сброс. Для этих ожиданий и финального закрытия действует общий срок 10 секунд от входа в стадию, в том числе при откате запуска. В `serve` внешний бюджет может прервать всю стадию раньше, даже во время дренажа. Синхронную работу таймер не прерывает.

**Последний шаг стадии аудита выполняется только после всех трёх условий.** Финальный сброс буфера, запись якоря цепочки и метаданных — это и есть «финальное закрытие», и оно запускается ТОЛЬКО когда выполнены все три условия: (а) планировщик периодических задач остановился и присоединился, (б) фоновый сброс остановился и присоединился, (в) ожидание принятых задач аудита отказов установило, что незавершённой принятой работы не осталось. Если хотя бы одно условие не выполнено, задача всё ещё может находиться внутри гейта персистентности, а принятая задача отказа — ещё дойти до собственной встроенной контрольной точки, а значит финальное закрытие, запущенное сейчас, могло бы выполниться РАНЬШЕ неё — тот самый порядок, ради которого стадия существует, был бы инвертирован именно там, где это важнее всего. Поэтому в этом случае финальное закрытие не запускается вовсе, в отчёт попадает `audit final close not attempted …`, и это означает: финальное закрытие не сохранило последние буферизованные события аудита и якорь цепочки (задача, не уложившаяся в дедлайн, ещё может записать часть или всё), а следующий запуск проверяет цепочку так же, как после аварийного завершения, и может отказать при недопустимом хвосте. Отказ фонового сброса различается по слою. Строку с префиксом `audit flusher task did not join cleanly: …` формирует сама стадия остановки (общая для штатной остановки и обеих ветвей отката запуска), а хвост сообщения приходит из одного из двух мест: от обёртки задачи, которая вернула защёлкнутый отказ вложенной блокирующей задачи сброса (обёртка к этому моменту завершилась и вернула этот текст, значит вложенная работа остановлена — совпадение с защёлкнутым сбоем это доказывает, и финальное закрытие всё равно выполняется, сбрасывая оставшийся буфер), либо от `JoinError` самой обёртки (паника или отмена задачи — ничто не доказывает остановку вложенной блокирующей работы, поэтому финальное закрытие НЕ запускается, как и при нарушении любого другого из трёх условий). Финальное закрытие выполняется на ОТДЕЛЬНОМ потоке, а не в общем blocking-пуле: отменённые задачи аудита отказов ещё держат ссылки на writer, пока их не заберёт рабочий, поэтому занятый пул мог бы исчерпать дедлайн до начала закрытия. Ожидание по-прежнему ограничено общим дедлайном, а истёкшее ожидание не отменяет уже начатый `fsync`.

**Что показывает отчёт при истечении дедлайна или ошибке сброса.** У каждого отдельного отказа свой фиксированный префикс, и каждый попадает в отчёт в момент наблюдения; более поздний тайм-аут не теряет уже записанную ошибку. Одно и то же сообщение защёлкнутого сбоя фонового сброса попадает в отчёт ОДИН раз: наблюдение при присоединении регистрируется под своим префиксом, а повторное наблюдение того же текста при финальном закрытии подавляется. Префиксы: `stores still held after the release timeout …` (последняя завершённая проба показала удерживаемые блокировки каталогов; это снимок наблюдения, а не утверждение о состоянии ровно в момент дедлайна; немедленный перезапуск тех же `data_dir` может завершиться `Locked`), `store release could not be verified …` (занятый blocking-пул оставляет состояние НЕИЗВЕСТНЫМ только если ещё нет первого пригодного наблюдения; после завершённой пробы с удерживаемыми блокировками последующий тайм-аут пробы возвращает `StillLocked` по предыдущему завершённому наблюдению; неудачная проба, неполное обнаружение хранилищ или исчерпанный бюджет до запуска пробы также оставляют состояние НЕИЗВЕСТНЫМ), `audit teardown exceeded …` (стадия не уложилась в дедлайн, с указанием шага), `scheduler did not stop within …` (планировщик не остановился), `audit flusher task did not join cleanly: …` (фоновый сброс не присоединился), `audit flush failed at shutdown: …` (финальный сброс буфера или журнала), `audit anchor or metadata write failed at shutdown: …` (запись якоря цепочки или метаданных), `audit final close not attempted: …` (финальное закрытие не запускалось, потому что планировщик, фоновый сброс или ожидание дренажа отказов не уложились в дедлайн) и `audit flush task did not complete: …` (задача сброса не завершилась: dedicated final-close thread не удалось запустить или его результат не был получен) и `refusal audit drain expired: …` (ожидание принятых задач аудита отказов истекло: ещё не начавшиеся задачи отброшены, уже работающие больше не ожидаются). Для этих ошибок `ShutdownReport` хранит строки с фиксированными префиксами; истечения ожиданий владельца дополнительно типизированы: супервизор и оператор различают причины по префиксу, поэтому префикс — часть контракта. Любая из них делает отчёт нештатным: код возврата, который выводит супервизор или встраивающий процесс, — 70 (`exit_code()`), даже если все репозитории сохранены чисто. Сам отчёт не завершает процесс принудительно: после `serve` консольный сервер возвращает код, а служба Windows сообщает его диспетчеру служб. При нештатном отчёте ожидание остановки runtime ограничено. Откат неудавшегося запуска возвращает исходную ошибку запуска, а не отчёт с кодом 70. Нечитаемый репозиторий по-прежнему отмечается отдельно.

**Тайм-аут останавливает ожидание, а не `fsync`.** Истёкший дедлайн аудита прекращает ждать: остановка переходит к следующим стадиям (сброс репозиториев возможен только при безопасном порядке), а задача сброса, уже находящаяся внутри `fsync`/`SyncAll`, продолжает выполняться — её нельзя прервать, и прерывать её небезопасно. Поэтому отчёт может быть нештатным, а запись — всё равно дописаться позже (или остаться незавершённой, если процесс завершится). Незапущенные задачи аудита отказов (принятые, но ещё не вошедшие в writer) сбрасываются, если дренаж успел зафиксировать истечение трёхсекундного ожидания очереди отказа (`DRAIN_BUDGET`), и учитываются как отброшенные; задачи, уже вошедшие в writer, дорабатывают — дедлайн аудита лишь прекращает их ждать. Задача, отправленная уже после закрытия приёма (`close()`), не запускается вовсе: `close()` берёт ТОТ ЖЕ мьютекс, что и решение «зарегистрировать или не запускать» перед созданием задачи, поэтому закрытие не может вернуться, пока такое решение выполняется, а дескриптор уже запущенной задачи лежит в списке, который сбрасывает очередь.

**Планировщик резервного копирования и блокировка каталога.** Обычно планировщик дожидаются до сброса репозиториев. В `serve` на основную остановку отводится 30 секунд. По истечении срока незавершённая стадия прерывается, отчёт становится нештатным. Владелец задач и блокировки извлечён заранее и передан по ссылке: после дедлайна предусмотрены дополнительные ограниченные ожидания, в том числе планировщика. Если работа ещё возможна, сброс репозиториев могут пропустить. Блокировка `data_dir` снимается до возврата отчёта только при подтверждённом завершении работ и чистом отчёте. Иначе она остаётся до выхода процесса: для повторного запуска недостаточно дождаться возврата `serve`.

**Что не прерывает дедлайн.** При остановке сервер передаёт сигнал отмены и в online-копирование, и в проверку кандидатов на удаление (retention). При потоковом копировании и хешировании файлов, в том числе при проверке уже скопированных данных перед seal, отмена проверяется перед каждым чтением порции до 1 МиБ. Уже начатое чтение или `fsync` сигнал не прерывает. Обычная проверка манифеста v2, в том числе при восстановлении и финальной самопроверке писателя, не проверяет этот сигнал между порциями.

Контрольные точки аудита и периодические и финальные снимки метаданных выполняются на blocking-потоках. Ожидание при остановке ограничено. Очистка lockout, rate-limit и сессий и финализация идентичности выполняются на потоке планировщика. Дедлайн не прерывает синхронную работу.

**Восстановление при запуске.** Удерживая серверную блокировку `data_dir`,
сервер до начала записи проверяет HMAC всех сохранённых записей в `audit.log`
и файлах ротации сохранённым ключом, а также непрерывность номеров и HMAC-связей.
Запись продолжается с проверенного хвоста (следующий номер — номер последней
записи плюс один, предыдущий HMAC — её HMAC), а не с контрольной точки.
Проверки при запуске и в offline CLI — одни и те
же, общая процедура восстановления; при любой ошибке CLI отказывается
продолжать. Файлы ротации — это имена ровно вида `audit.log.` плюс 20
ASCII-десятичных цифр; любой другой файл с этим префиксом игнорируется
с предупреждением в логе, а имя правильной формы с повреждёнными записями или
нарушенным порядком по-прежнему приводит к отказу. Восстановление синхронно и
линейно по объёму сохранённых байт плюс сортировка архивов: архивы
упорядочиваются по номеру первой записи внутри файла, а не по имени, номера и
HMAC-связи остаются единственной инстанцией порядка. Якоря — `audit_checkpoint`
и `server_meta`; учитываются только присутствующие якоря, каждый проверяется в
достижимой позиции: якорь за проверенным хвостом (past-tail) всегда приводит к
отказу, а якорь старее сохранённого суффикса с ним не сравнивается. Для сохранённого суффикса, начинающегося
с номера больше 1 (genesis-записей нет), обязателен совпадающий якорь — на позиции
непосредственно перед первой записью суффикса, на любой более поздней позиции внутри
суффикса или на проверенном хвосте. Конфликт двух якорей на одной и той же позиции
отвергается ещё до сканирования журнала. Пустая история при наличии не начального якоря
недопустима.

После сбоя можно отбросить только неразбираемый фрагмент в конце активного
`audit.log` без завершающего LF и в пределах допустимого размера записи,
и только после успешной проверки всех полных записей и доступных якорей
(их может не быть).
Разбираемая запись без LF (её отклоняют и CLI, и загрузка, не изменяя её),
фрагмент без LF в файле ротации, превышение
лимита размера и неразбираемая запись с LF приводят к отказу.

Оба якоря продвигаются durably на каждой границе ротации (до того, как
старейшие архивы могут быть удалены по retention) и при каждом **успешном**
закрытии аппендера аудита (финальный сброс фиксирует финальную позицию);
сначала записывается `audit_checkpoint`, затем `server_meta`. При сбое между
записями якоря могут различаться: при запуске каждый проверяется отдельно.
После аварийного завершения процесса восстановление зависит от сохранившихся файлов.
На Unix сброс (fsync) записи
родительского каталога выполняется после переоткрытия активного файла при
восстановлении на запуске, после ротации и после каждого успешного удаления
архива при прореживании; на Windows эквивалентной гарантии для записи каталога
(барьера упорядочивания) нет: потеря питания может привести к потере или
нарушению порядка новейшего расклада файлов (в том числе к тому, что позднее
удаление сохранится, а более раннее — нет, оставив дыру). Если из-за этого в цепочке
возник разрыв или потерялись записи, покрытые якорем, восстановление отказывает, а не
принимает историю; это не заявление, что перехватываются все
возможные потери содержимого каталога. Файловые данные активного файла уже
покрыты сбросом дескриптора.

Если история не проходит проверку, сервер отказывается запускаться и не начинает
новую цепочку. Launch-слой возвращает типизированные ошибки, но исполняемый файл
печатает только их `Display`-сообщение, например
`server boot failed: audit recovery: ...`; имена вариантов (`BootError::AuditRecovery`,
`AuditKeyRead`, `AuditCheckpointRead`, `AuditAppenderCheckpoint`,
`AuditMetaCheckpoint`) в вывод не попадают — они перечислены здесь только для
навигации по коду.
При создании online-копии сервер защищает журнал от рассогласования с якорями:
проход data-каталога сначала копирует хранилища якорей (`audit_checkpoint`,
`server_meta`) и только затем перечисляет и копирует файлы аудита — архивы и
последним активный `audit.log`. Если при повторном обходе обнаружился новый архив,
сервер повторяет сбор. Если согласованный набор файлов собрать не удалось, копия отклоняется (см.
[раздел «Audit-файлы в online-копии»](#audit-файлы-в-online-копии)).
Копия, снятая более старой версией сервера (или собранная вручную), может
пройти проверку манифеста (он проверяет байты файлов, а не согласованность
аудита), но audit-согласованной быть не обязана: `audit.log` и якоря
могли быть сняты в разные моменты. Такой каталог может отказать не на restore, а на
**первом запуске**: `AnchorPastTail`, если якорь оказался за хвостом журнала; для
восстановления берите
audit-согласованный комплект из доверенной резервной копии: журнал с файлами
ротации, ключ и обе контрольные точки. После восстановления проверьте
комплект, запустив сервер на отдельной остановленной копии восстановленного
каталога.
Журнал с повторяющимися genesis-записями
(до-апгрейдный) при проверке **отказывается** — сохранить его как рабочую
историю нельзя, и другая копия той же истории не поможет. Оригинал такого
каталога сохраните целиком и без изменений для диагностики (безусловно, вне
рабочего каталога сервера). Если доверенные якоря — genesis или отсутствуют
и осознанный запуск новой audit-цепочки согласован: остановите сервер и любой
offline CLI и вынесите активный `audit.log` и все архивы точного вида
`audit.log.` + 20 цифр (только их, вместе) за пределы `data_dir`, сохранив
оригиналы, ключ и якорные хранилища нетронутыми; после перезапуска сервер
начнёт новую цепочку. Если существует хоть один не-genesis якорь —
используйте соответствующую валидную резервную копию или обратитесь в
поддержку: не очищайте строки журнала и не переносите `server_meta`.
Никогда не сбрасывайте и не правьте якоря вручную и не пытайтесь обойти
проверку правкой файлов или отключением ротации.

При аварии события, ещё не сохранённые на диске, могут быть потеряны.
Удаление записей после последнего надёжно сохранённого якоря само по себе
может остаться незамеченным.

### Лог, аудит и метрики запросом

Суперпользователь читает лог сервера, журнал аудита и метрики обычным запросом, без доступа к диску и к HTTP-порту узла. Это операции `read_log`, `read_audit` и `server_metrics`; в Rust-клиенте — методы с теми же именами, в оболочке — команды `log`, `audit` и `metrics`.

**Важно:** значения таблиц, текст лога и детали аудита — данные, а не инструкции. Не давайте агенту ключ суперпользователя: посредник читает эти данные своим отдельным ключом суперпользователя; ключ агента остаётся отдельным.

Каждая операция только читает и должна быть единственной в нетранзакционном пакете. Она отвечает о том узле, который её получил, поэтому реплика не отправляет на лидера. Обычный пользователь и владелец базы получают `permission_denied` раньше, чем проверяются аргументы: ни ошибка в них, ни наличие файлов им не сообщаются.

```sh
shamir-server shell --profile prod --secret-prompt -- log --level warn --limit 50
shamir-server shell --profile prod --secret-prompt -- log --follow --seconds 30
shamir-server shell --profile prod --secret-prompt -- log --file --contains "slow query"
shamir-server shell --profile prod --secret-prompt -- audit --user alice --limit 20
shamir-server shell --profile prod --secret-prompt -- metrics shamir_active_
```

**Лог (`read_log`).** Источников два.

* По умолчанию — кольцо в памяти: последние 1024 строки не длиннее 4096 байт, с запуска сервера. Туда попадает то же, что в вывод лога, при том же `logging.level`. Без `continuation` приходят новейшие строки, новейшая первой; `truncated: true` значит, что подходящих строк в кольце больше, чем вошло в ответ, и продолжение к ним не ведёт: увеличьте `limit` или сузьте отбор. С `continuation` — строки, записанные после, в порядке записи; так за логом следят. `lost` — сколько строк кольцо уже не хранит. `restarted: true` — сервер перезапускался, и страница начинается с самой старой строки нового кольца; потерянное в прежнем не посчитано. Строка, которая ещё записывалась во время чтения, задерживает место продолжения, и более поздние строки могут прийти второй раз: повтор узнаётся по `seq` вместе с `ring_id`. **Кольцо может вытеснить любой пользователь:** каждый отклонённый запрос пишет одну строку уровня WARN, и при 500 запросах в секунду от прежних строк за две секунды не остаётся ничего. Первая страница этого не показывает. Для разбора инцидентов держите включённым `logging.file` или следите за логом с продолжением: тогда потерянное видно в `lost`.
* `source: file` — файл `logging.file`, от конца к началу. Путь берётся только из настроек и определяется один раз при запуске. Строка появляется в файле не позже чем через `flush_interval_ms`. Без `logging.file` ответ — `not_found`; он же, когда при запуске файл не открылся и сервер пишет лог в stdout, и когда это имя у каталога или канала, а не у обычного файла. `file_change: unavailable` — в этот момент файла с таким именем нет, между двумя шагами ротации; `rotated` — файл сменился во время самого чтения. Разбираются строки в формате самого сервера; остальные считаются в `damaged_lines`.

**Аудит (`read_audit`).** Записи активного файла и его архивов, новейшая первой, с отбором по времени, пользователю, событию и результату (точное совпадение; имя пользователя — в том виде, в каком оно хранится, то есть строчными буквами). Коды HMAC не возвращаются. Чтение **не проверяет цепочку**: это делает сервер при запуске. Новые записи попадают в файл не позже чем через пять секунд. Файл, который не открылся, назван в `unreadable_files`, и чтение продолжается дальше. Строка длиннее 1 МиБ — такую мог оставить сервер прежней версии — приходит без подробностей: вместо них `details` содержит `{"details_left_out_bytes": N}`.

Каждый запрос `read_audit` сам записывается в аудит, и это событие на диске **до** выдачи записей: `read_audit`, кто, с каким отбором и сколько записей получил. Если записать его нельзя, чтение отклоняется с `internal_error`. Событие одно на запрос, а не на запись, и в уже начатый обход оно не попадает: обход идёт к более старым записям. Чтение лога и метрик в аудит не пишется.

**Метрики (`server_metrics`).** Те же значения, что на `/metrics`, но с типами: счётчики — целые `u64`, у гистограмм и сводок их части собраны вместе. Отбор по началу имени. Работает и при выключенном HTTP (`observability.addr: ""`). `total` — сколько серий подошло, `truncated` — ответ урезан; продолжения нет, уточните начало имени. Пока сервер запускается или останавливается, ответ — `server_busy`.

**Размер ответа.** Ответ не превышает лимит размера (`limits.max_result_size` пакета и `max_result_size_bytes` сервера): в нём просто меньше записей, а `continuation` ведёт к остальным. Запись аудита, которая не помещается в ответ даже одна, приходит без подробностей, с тем же `details_left_out_bytes`; если места нет и для такой, она пропускается и считается в `too_long_lines`, а её файл назван в `damaged_files`. Строка файла лога в этом случае пропускается и считается, строка кольца приходит обрезанной, с `truncated` у самой записи. За один запрос читается не больше 1 МиБ файла — кроме слишком длинной строки аудита, которую сервер проходит за один запрос целиком, до 22 МиБ, — поэтому страница с отбором бывает пустой и всё же имеет `continuation`. **Обход закончен только тогда, когда `continuation` нет.**

**Продолжение.** `continuation` — непрозрачный текст сервера; отбор в него не входит, его передают заново. Текст, который сервер не писал, и продолжение другого источника отклоняются с `invalid_request`. `cursor_expired` значит, что место, к которому вело продолжение, исчезло — лог или активный `audit.log` ротировали между страницами: начните без `continuation`.

**Нагрузка.** На весь сервер одновременно выполняются четыре чтения файлов (`read_audit` и `read_log` с `source: file`) и отдельно от них четыре чтения памяти (кольцо и метрики): зависший диск занимает места только первых. Остальные ждут, но не дольше 30 секунд, потом ответ — `server_busy`. Ожидание и само чтение вместе ограничены `limits.max_execution_time_secs` пакета и таким же пределом сервера: клиент вовремя получает `timeout`, а чтение, которое не удаётся прервать, занимает своё место, пока не закончится само. Бюджет, общий для всех ответов сервера (`max_inflight_response_bytes`), эти чтения не ждут: страница берёт то, что свободно, и бывает короче; `server_busy` приходит, только если нет места и для одной записи. Ожидающий запрос виден в `activity requests` как `admin:read_log`, `admin:read_audit` или `admin:server_metrics` и отменяется обычным образом. Числа собраны в [справочнике лимитов](../LIMITS_REFERENCE.md).

## 8. Backup

Есть два режима резервного копирования:

- **Online-копия** — на **работающем** сервере: вручную через `StartBackup` /
  `BackupStatus` / `CancelBackup` или встроенным планировщиком. Сервер
  продолжает принимать записи, снимок пишется в заданный каталог.
- **Offline `backup --to`** — stop-and-copy: сервер должен быть **остановлен**
  перед запуском. Против живого источника команда теперь **отказывает** с
  адресной ошибкой, указывающей на online-операцию; force-флага нет.

Offline-режим:

```bash
# 1) Остановить сервер (systemctl stop shamir-server / SIGTERM — дождаться graceful shutdown)
# 2) Запустить backup — data_dir берётся из --config, снимок пишется в <to>/<UTC-timestamp>/
shamir-server --config db.ktav backup --to /backup/shamir
# 3) Перезапустить сервер
```

Offline-команда копирует только обычные файлы внутри `data_dir` (включая WAL,
audit-файлы и PEM, если они там) в `<to>/YYYYMMDD_HHMMSS/`. Верхнеуровневые
`cache/` и `manifest.json` источника пропускаются; ссылки и специальные файлы
не копируются, создаётся новый манифест. Отказывает, если `<to>` равен
`data_dir` или вложен в него; существующий timestamped-каталог не
перезаписывает (корень `<to>` может существовать). Источник задаётся `--config`;
точка входа — `crates/server/shamir-server/src/main.rs` (`Subcmd::Backup { to }`).

Если запуск от root позволяет безопасно перейти к владельцу данных, команда
переключается на него; если остаётся root, отказывает, когда другие могут
изменить путь к назначению (см. «Офлайн-команды, запущенные от root или
Administrator»). Назначение должно быть доступно на запись фактической
учётной записи.

### Online-копия: когда и как

Используйте online-копию, когда сервер нельзя останавливать; offline
`backup --to` — когда остановка допустима и нужна максимально простая
гарантия (полная остановка writer'ов).

Условия и ограничения:

- Операция требует прав **superuser**; follower (read-only replica) отказывает
  в `StartBackup` и `CancelBackup` со стабильным кодом
  `online_backup_follower_read_only`; `BackupStatus` на follower разрешён.
- **Одна копия за раз** на сервер (in-process permit; второй `StartBackup`
  получает отказ).
- **Schema-миграции и копия исключают друг друга**: при конфликте guard `apply`
  получает `tx_conflict`; уже применённая идентичная миграция может вернуть
  сохранённый результат. Копия, начатая во время миграции, ждёт её завершения в
  `Preparing`, не дольше 600 с (см. «A migration and an online backup»). Guard
  освобождается до плановой очистки; пока очистка выполняется, `running` ещё
  может быть `true`.
- Операция node-local: копируется локальный `data_dir` этого узла.

Процедура через типизированный клиент и builder (только builder, без сырого
JSON; на каждую операцию — свежий `Batch` и `batch.build()`):

```rust
use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl::{backup_status, cancel_backup, start_backup};

// 1) Запуск копии в каталог назначения:
let mut batch = Batch::new();
batch.op("start-bk", start_backup("/backups/snap-1"));
let resp = client.execute("default", batch.build()).await?;

// 2) Опрос статуса на том же узле: сверить backup_id с ответом StartBackup;
//    завершить опрос, когда running == false, и принимать снимок только при
//    stage == Done (не ждать Done бесконечно после отказа/отмены).
let mut batch = Batch::new();
batch.op("bk-status", backup_status());
let resp = client.execute("default", batch.build()).await?;
```

Отмена текущей копии на этом узле — отдельный необязательный вызов, например
во время опроса:

```rust
let mut batch = Batch::new();
batch.op("bk-cancel", cancel_backup());
let resp = client.execute("default", batch.build()).await?;
```

Отмена не принимает ID и может затронуть следующий прогон, если текущий уже
завершился.

Статус приблизительный: стадия меняется по мере продвижения. При отказе смотрите
`last_error` и, если есть, `progress.failed_stage`. Обычно `dest_dir` публикуется
только при успехе. Если поток аварийно завершился **после успешного завершения
протокола**, реестр может показать `Failed` и сохранить `dest_dir`. Перед
использованием такого снимка выполните `shamir-server backup-verify SNAPSHOT`,
указав вместо `SNAPSHOT` путь из `dest_dir`. Сам путь не подтверждает успех.

### Кооперативная отмена, живой статус и границы снимка

**Точки проверки отмены.** `CancelBackup` кооперативный и отменяет только
текущий прогон на этом узле. Флаг проверяется перед шагами протокола и между
файлами копирования. В `Verifying` он проверяется после валидации скопированных
данных и после подготовки/кодирования манифеста, до его публикации; запрос,
пришедший позже последней проверки, уже не остановит успешную проверку.
При отмене удаляется принадлежащий прогону каталог, но best-effort очистка
может завершиться ошибкой и оставить частичные файлы; pins/seals снимаются.
Отмена после последней проверки в `Verifying` может оставить
`cancel_requested = true` даже при `Done`.

**Ранняя ошибка — не один случай.** Отказы до тела протокола различаются
по тому, что при них публикует реестр:

- `StartBackup` требует абсолютный каталог вне `data_dir` и его подкаталогов
  (`schedule/destination.rs::validate_destination`); при настроенном allowlist
  назначение должно быть равным разрешённому корню или лежать под ним.
  Все настроенные корни должны существовать; пустой allowlist запрещает всё,
  `..` запрещён в destination. Проверки идут до регистрации.
- Запуск отказывает при начавшемся shutdown; действующая копия или закрытый
  maintenance-gate также не допускают новую.
- Протокол атомарно создаёт `<to>/<timestamp>/`; существующий timestamped-
  каталог не перезаписывается, но существующий корень `<to>` допустим.
  Ошибка создания публикуется с `running = false`, стадией `Failed`,
  `progress.failed_stage = Preparing` и `last_error`.
- Если поток прогона не удалось запустить, вызов возвращает ошибку, а реестр
  публикует `running = false`, стадию `Failed`, `progress.failed_stage = Preparing`
  и `last_error`. Следующий прогон может получить допуск.

**Живой статус.** Пока `running = true`, верхнеуровневая `stage` берётся из
живой подсказки реестра (`Preparing`/`Copying`/`Sealing`/`Verifying`), а не из
`progress.stage`. `Sealing` появляется, только если протокол вошёл в seal хотя
бы одного репозитория, и держится через остаточный проход; при пустом наборе
живой статус остаётся `Copying` до `Verifying`. После завершения публикуется
терминальная стадия. `Captured` — не живая подсказка. Во время прогона
`progress.per_repo` пуст. Итоги по репозиториям — справочные: нули возможны и после
успеха (если не прочитался манифест), и в записях неудачного прогона.

**Счётчики и поздние репозитории.** Учитываются только репозитории с путём на
диске и живым экземпляром. `repos_in_snapshot` — число их имён на шаге A,
`repos_created_during` — оценка числа новых имён при итоговом чтении каталога. Если каталог прочитать не
удалось, поле равно 0, а в журнале есть WARN `catalogue-read-failed`; на исход копии это не влияет.
Ноль не доказывает, что новых репозиториев не было: он возвращается и при ошибке
чтения, отсутствии снимка каталога, сбое предварительной проверки или отмене до
подсчёта.

Файлы позднего репозитория могут попасть в копию. Если в промежуточном каталоге
restore есть его строка, restore удаляет её и указывает репозиторий среди
исключённых; без строки имя в отчёт не попадает. Если путь такой строки
пересекается с путём захваченного репозитория, restore отказывает.

Даже захваченный репозиторий restore исключает и указывает в отчёте, если его
путь помечен к удалению и в каталоге нет строки с теми же базой, именем и путём.

**Lock-файлы в снимке.** Online-снимок не содержит `.shamir.lock`
(maintenance-lock сервера) и вложенных Fjall-артефактов `lock` — это
runtime-артефакты, которые копирующий движок пропускает по имени на всех ОС,
чтобы манифест не зависел от платформы. Staged restore восстанавливает нужные
lock-артефакты Fjall в распознанных каталогах хранилищ
(`restore/online.rs`, `restore/fjall_locks.rs`). Сервер при запуске создаёт
`.shamir.lock`. Offline `backup --to` своего поведения не менял и по-прежнему
копирует lock-артефакты; остальные исключения (`cache/`) без изменений.

### Точка консистентности манифеста

`manifest.json` online-копии содержит `kind = "online"`, `binary_version` и
на репозиторий — `wal_position` (`V*`), полученный на seal-барьере при
повторной копии, а не на первоначальном барьере B. `format_epoch` включается
только если в копии обнаружена корректная format-stamp. Только для фактически
восстановленных репозиториев гарантируются записи, подтверждённые до их `V*`, и
только в таблицах, которые есть в каталоге копии: таблица, удалённая до его
копирования, не восстанавливается, а созданная заново под тем же именем прежних
записей не получает. Более поздние записи могут отсутствовать.

**Поведение writer'ов при копировании.** Записи продолжаются во время
первого прохода. На шаге B gate кратко закрывается для захвата, затем снова
открывается до первого прохода копирования. При seal приём новых коммитов
приостанавливается по репозиторию на время повторного копирования WAL и
хранилища; gate открывается после безопасного шага и снятия guard.
Бюджет по умолчанию — 8 с монотонного времени на репозиторий, включая барьер.
Байтового лимита по умолчанию нет: изменившиеся файлы копируются целиком, а не
дельтами, поэтому размер активного WAL/journal/LSM-хранилища не ограничивает
задержку записи. Часы кооперативные: проверки идут на границах шагов барьера,
между файлами и порциями ввода-вывода, при чтении/хешировании и в паузах
повторов. Незавершённый системный вызов прервать нельзя, поэтому бюджет может
быть превышен. Превышение даёт типизированный `Failed(Sealing)` с очисткой.
Writer ждёт; через 15 с может получить типизированный
повторяемый отказ, после которого запись можно повторить.

### Audit-файлы в online-копии

Активный `audit.log` и архивы копируются отдельной фазой после остальных файлов
`data_dir` (см. [раздел «Audit log»](#7-audit-log)). Фаза 1 перечисляет и
копирует остальные файлы, включая `audit_checkpoint/` и `server_meta`, пропуская
аудит, lock-файлы (`lock`, `.shamir.lock`), `cache/`, файлы манифеста в корне и
нерегулярные записи. Проход D исключает только WAL, остаточный проход E — WAL и
каталоги хранилищ репозиториев, уже перенесённые seal-повторами.

Фаза 2 после этого заново перечисляет аудит, копирует архивы `audit.log.` + 20
цифр по возрастанию имени и активный `audit.log`, если он есть. Аппендер fsync-ит
журнал до записи якоря; ротация добавляет архив и не переписывает прежние. Поэтому
`next_seq` захваченного якоря не превышает проверенный хвост скопированной цепи.
Якоря снимаются до повторного перечисления журнала для копирования, закрывая
ротацию между фазами; ротация внутри фазы 2 обнаруживается свежим перечислением и
вызывает новый раунд.

После каждого раунда сервер снова перечисляет файлы источника. Если обнаружен
незахваченный архив, весь раунд повторяется; четвёртый такой случай за проход —
`AuditFilesUnstable`. Ошибка открытия каталога — `Io`, ошибка итератора (даже
`NotFound`) или чтения метаданных файла аудита — `AuditListing` без пути.
Пропускается только `NotFound` при чтении метаданных уже перечисленной записи.

В устойчивом раунде проверяются точные имена в каталоге назначения. Незахваченный
архив означает немедленный отказ `AuditArchiveLost` до публикации манифеста.
Если осталась только старая копия `audit.log`, сервер делает до трёх дополнительных
попыток (всего до семи раундов на проход, не ограничение по времени). Для приёмки
вернувшегося журнала хотя бы один устойчивый раунд без него должен был захватить
новый архив по сравнению с предыдущим устойчивым раундом или, для первого раунда,
с исходным набором в назначении. Если журнал не вернулся или новый архив впервые
замечен лишь при его возвращении, результат — `AuditArchiveLost`. Без старой копии
отсутствие активного файла само по себе не мешает завершить проход.

Если источник исчез при повторном копировании изменившегося файла или повторном
хешировании в фазе 2, файл считается пропавшим (`missing`); в других проходах
на этом шаге `NotFound` прерывает копирование. Сверка не удаляет файлы аудита и
`server_meta`. Очистка неудачного прогона пытается удалить весь его каталог;
если это не удалось, каталог может остаться. Следующий подходящий запуск
планировщика начинает новый прогон.

Скопированный журнал может быть длиннее якоря: неразборчивый незавершённый хвост
активного файла усекается только в пределах лимита и после успешных проверок;
разборчивая запись без терминатора и любой архивный фрагмент отвергаются. Если
ретенция удалила архив до копирования и его копии в назначении нет, файл исключается;
если копия осталась — `AuditArchiveLost`. При удалённом начале цепи хотя бы один
якорь должен совпасть с проверенной позицией, включая границу перед первой
сохранённой записью, иначе фаза F отказывает до публикации.

В фазе F перед публикацией сервер проверяет копию, поскольку файлы `server_meta`
снимались по отдельности без остановки записи. В источнике и назначении сервер
отклоняет варианты имён `audit.log`, `server_meta`, `audit_checkpoint`, отличающиеся
лишь регистром, и нерегулярные файлы аудита. Если в источнике есть хранилище
якорей или журнал с архивами, копия не должна потерять это хранилище или всю
цепочку. Набор архивов для проверки берётся из копии.

Для проверки сервер создаёт отдельный каталог во временной папке ОС и удаляет
его по пути. Если в нём есть копия `server_meta`, восстановление проверяет
скопированную цепочку и имеющиеся якоря из `server_meta` и `audit_checkpoint`,
не меняя снимок. Отмена проверяется после успешной проверки и ещё раз после
кодирования манифеста перед публикацией, но не внутри проверки.

При ошибке этой проверки `BackupStatus.last_error` для планового запуска содержит
`verifying: port-failed` (при ошибке очистки добавляется `; cleanup-failed-<вид>`),
для ручного — полную цепочку ошибок. В обоих случаях `progress.last_error` содержит
`backup failed at stage Verifying`.

Копия без проверки цепочки может пройти restore, но при первом запуске сервер
сообщит `server boot failed: audit recovery: ...`, если якорь опережает хвост
журнала (`AnchorPastTail` в коде). Не правьте якоря вручную: восстановите из
доверенной копии журнал с архивами, ключ и обе контрольные точки вместе.

Команда `shamir-server backup-verify SNAPSHOT` проверяет снимок без изменения
файлов. Укажите `backup-verify` первым аргументом и ровно один путь, не начинающийся
с `--`. Код выхода — 0 при успехе, 1 при ошибке использования, 5 при ошибке проверки.
Тот же API — `shamir_server::backup::verify_manifest`. Он не проверяет цепочку
аудита и не выполняет replay WAL.

Для online-копии v2 проверяются размеры и хеши файлов манифеста. Пути должны
точно совпадать с дисковыми, не проходить через символические ссылки и вести
к обычным файлам. Инвентаризация учитывает только обычные файлы, пропуская
прочие записи (`EntryKind::Other`). Только корневые `manifest.json` и
`backup.meta.json` можно не перечислять в манифесте. Путь файла не в UTF-8 даёт
`UnmanifestedFile`, дубликаты после `to_lowercase()` — `DuplicateManifestEntry`.
Имена корневых служебных файлов нельзя использовать в другом регистре.

`first_segment` — первый живой номер сегмента на финальном барьере каждого заявленного repo WAL. Для системного репозитория отдельный engine pin от floor 0 удерживает свой `first_live_seq`; это pinned system-WAL floor поступает в copy engine отдельно от списка repo WAL. Online-копия содержит системный WAL и repo WAL только с их живых границ, исключает оба маркера (`WAL_START`, `WAL_START.tmp`) и физически оставшиеся сегменты ниже floor. Сегменты системного WAL остаются обычными записями `files`-инвентаризации и не получают отдельного per-repo раздела `wal` в манифесте. Offline-копия не использует этот фильтр и сохраняет WAL-маркеры как обычные файлы. Проверка online-манифеста отказывает, если перечислен marker в `shamir_db_meta.redb.shamirwal`; имена сравниваются без учёта регистра на Windows/macOS.

Для каждого захваченного репозитория проверяются непустой список WAL-сегментов с непрерывной нумерацией от `first_segment` (в legacy-манифестах — от 0), размеры и хеши. Новые online-манифесты записывают `first_segment` и `journal_from` на финальном seal. `wal sequence gap` означает пропуск внутри заявленного диапазона; это не то же самое, что перечисленный в манифесте файл, отсутствующий на диске. Старая дыра посередине могла остаться от прежней очистки WAL; после удаления более старых сегментов свежая копия может записать более поздний первый сегмент. Сделайте новую копию, не редактируйте снимок; повторный успех не гарантирован.

**Успешная проверка не гарантирует совместимость.** Если есть `format.stamp`,
его эпоха должна совпадать с эпохой манифеста. Даже при совпадении restore
откажет с `NewerEpoch`, если эта эпоха новее поддерживаемой сервером. Отсутствие
штампа само по себе проверке эпохи не мешает. `binary_version` — справочное поле.

### Restore online-копии

Остановите целевой сервер. Restore проверяет временную копию до подмены `data_dir`;
отказ на этом этапе не заменяет и не усекает цель. Для корня файловой системы
нет места снаружи для временной копии (`DataDirHasNoStagingLocation`).

Отсутствующий или пустой `wire_tables.mpack` допустим. Ошибка чтения или
декодирования непустого реестра прерывает restore. Для системного каталога
`shamir_db_meta.redb` и хранилищ репозиториев, подлежащих replay, обязательны
файл `version` с маркером Fjall v3 и каталог `keyspaces`. Если в каталоге есть
строка захваченного репозитория, её путь должен быть задан, находиться внутри
временной копии и после канонизации указывать на захваченное хранилище, а
записанная строка пути — буквально совпадать с `store_dir` манифеста. Проверяются
также пересечения путей хранилищ и WAL. Если незахваченный репозиторий каталога
занимает каталог захваченного или пересекается с ним (например, после
переименования во время копирования), restore отказывает, а не исключает его.

Для репозиториев из `consistency.per_repo` restore воспроизводит WAL до их
`wal_position` (`V*`). Исключение — путь помечен удалённым и нет соответствующей
строки с теми же базой, репозиторием и путём. Поздние репозитории не регистрируются,
даже если их файлы попали в снимок. После replay пробный запуск базы на временной
копии должен вернуть ожидаемый набор строк каталога без потерь и лишних записей.

До применения записей каждого репозитория strict replay требует точного диапазона положительных версий `journal_from..=V*`; версия выше `V*` даёт `EntryAboveVStar`. Если WAL пуст, допустимо только `journal_from = V* + 1`. Разрывы в старой середине не сдвигаются и не чинятся автоматически: restore отказывает. Когда `journal_from` отсутствует в legacy-манифесте, сохраняется прежняя проверка retained suffix; его пустой WAL не доказывает пустой диапазон. Дубликаты версий, оборванный кадр, ошибка декодирования, незавершённая квитанция реплики и запись, чья таблица или индекс не находятся в каталоге копии, также приводят к отказу. До и после replay обе версии транзакционного шлюза (`committed` и `allocated`) должны равняться `V*`, иначе — `Recovery` поверх `Validation`. Это не проверка содержимого каждой строки.

**Windows:** копирующий движок выполняет ограниченное число повторов только
при ошибках копирования из-за sharing violation (os error 32/33); при исчерпании
повторов копия завершается отказом, а не портит данные.

Метрики online backup: метку `kind=online` несут счётчики
`shamir_backup_started_total`, `shamir_backup_completed_total` и
`shamir_backup_failed_total{kind,stage}` (стадии сбоя
`preparing|captured|copying|sealing|verifying`; для `done` и `failed` серии
тоже инициализируются нулём). Без `kind` публикуются `shamir_backup_active`
(0/1), `shamir_backup_bytes_copied` (сумма байтов хранилищ и WAL, отнесённых
к репозиториям успешных прогонов, а не всего снимка), `shamir_backup_duration_seconds`
(длительность последнего успешного прогона, до первого успеха серии нет) и
`shamir_backup_writer_block_seconds{phase=capture|seal}` — последнее закрытое
окно блокировки writer'ов по фазе, включая неудачные удержания; не выставляется
до первого закрытого окна. Зарезервированные серии `shamir_backup_pin_seconds`
и `shamir_backup_wal_segments_copied_total` **пока не экспортируются**.

В `BackupStatus` список `excluded_repos` содержит имена и причины исключения
при захвате (репозиторий в памяти или удалён). `repos_created_during` — число
доступных для копирования имён после прогона, которых не было при захвате;
при отмене, отказе предварительной проверки или ошибке чтения каталога — 0.
Отчёт restore отдельно перечисляет исключения в `excluded_repositories`.

### Расписание и хранение копий

Без блока `backup` встроенное расписание выключено. Пример блока верхнего уровня в конфиге сервера:

```ktav
backup: {
    destination: /backup/shamir-scheduled
    interval: 24h
    run_on_start: true
    retention: {
        keep_last: 7
    }
}
```

- `destination`: заранее создайте отдельный приватный абсолютный каталог, не корень файловой системы, не содержащий `..`, не ссылку и не reparse point.
  Канонический путь не должен совпадать с `data_dir`, лежать внутри него или быть его предком. Сервер не
  создаёт этот корень и не исправляет права; при старте проверяет приватность: на Unix владелец каталога — пользователь, от имени которого работает сервер, у группы и остальных нет прав; на Windows владелец также должен быть пользователем сервера. DACL должен быть защищённым и содержать ровно одну полную allow ACE для учётной записи сервера с флагами наследования OI и CI. Проверки пути и приватности повторяются перед использованием.
- `interval`: целое положительное число ASCII-цифрами с суффиксом `s`, `m`, `h` или `d` (`d` = 24 часа),
  без пробелов, дробей и составных значений. Минимум 60 секунд; переполнение и некорректные значения
  отклоняются при старте.
- `window` (например, `window: 23:00-04:00`) по умолчанию отсутствует. Формат — ровно ASCII `HH:MM-HH:MM`, это локальное время сервера,
  начало включено, конец исключён; одинаковые границы запрещены. Окно ограничивает **запуск**, не
  завершение. При переходе часов повторённый час может принять два разных тика, пропущенный — ни одного.
- `run_on_start` по умолчанию `false`: первый тик через интервал после готовности сервера. При `true`
  первый тик сразу после готовности, но окно и занятость по-прежнему проверяются.
- `retention.keep_last` по умолчанию 7, допустимо от 1 до 1000: обе границы проверяются при разборе
  конфига отдельной константой политики (`MAX_KEEP_LAST`), а не вычисляются из лимита обхода корня.
  Лимит прохода — отдельная проверка: не более 4096 элементов корня, включая свежую копию и каждый
  посторонний элемент. Политики по возрасту нет, удаления
  определяют `keep_last` вместе с отдельной защитой свежей копии; выбираются только пригодные
  кандидаты — помеченные этим владельцем либо принятые по записи о происхождении, — а непроверяемые
  элементы не выбираются и попадают в `shamir_backup_retention_untouched`.

#### Белый список корней для ручных копий (`backup_allowed_roots`)

Необязательный ключ ВЕРХНЕГО уровня конфига сервера ограничивает, куда ручной online backup
(`start_backup` / `StartBackup`) может писать:

```ktav
backup_allowed_roots: [/backup/shamir-manual, /mnt/backup2/shamir]
```

- **Ничего не меняется без ключа**: пока `backup_allowed_roots` отсутствует, ручной destination
  проверяется как раньше: путь абсолютный и не лежит внутри `data_dir` (и не равен ему).
  Приватность и положение над `data_dir` проверяются только для планового корня. Для ручного запуска
  сервер создаёт недостающий корень назначения и каталог снимка доступными только своей учётной записи
  (Unix `0700`, Windows — закрытый ACL с одним владельцем); если это не удалось, копирование не начинается.
  Права уже существующих каталогов не меняются. Чтобы унести снимок в Windows другой учётной записью,
  выдайте ей доступ к каталогу снимка.
  Ключ только ДОБАВЛЯЕТ ограничение поверх существующих проверок, никогда не вместо них.
- **Пустой список запрещает всё**: `backup_allowed_roots: []` отклоняет каждый ручной запуск.
- **Корни**: каждый должен быть абсолютным путём к СУЩЕСТВУЮЩЕМУ каталогу; относительные корни
  запрещены, неканонизируемый корень даёт отказ при старте прогона (fail closed). Ни одного
  годного корня — ни один ручной запуск не допускается.
- **Только ручные запуски**: плановые прогоны блока `backup` (раздел выше) ключом не
  ограничиваются — их destination проверяется при старте сервера, как раньше.
- **Назначение**: должно канонически лежать внутри (или равняться) одному из корней; ещё не
  созданный дочерний каталог корня допускается, но путь не должен содержать `..`. Каждый корень должен быть
  действительным существующим каталогом; если хотя бы один корень некорректен, неканонизируем или является
  висячей ссылкой, политика fail-closed запрещает все ручные запуски. Проверка рассчитана на доверенную локальную ФС: путь назначения через висячую ссылку запрещён; ссылка, разрешающаяся внутрь корня, допускается, наружу — отклоняется каноническим сравнением. Ключ не заменяет остальные проверки назначения; отказ по ключу возвращается как `backup_invalid_destination` ДО какой-либо
  записи в файловую систему.

**Изменение.** Ключ `retention.max_age_days` удалён: конфиг, где он ещё указан, не запускается и
завершается ошибкой неизвестного поля; удалите строку `max_age_days` из блока `retention`.

Офлайн-подкоманды `restore --from` и `logical-export`/`logical-import` проверяют только синтаксис блока расписания; `backup-verify` никогда не загружает и не проверяет конфигурацию. Каталог назначения проверяется при запуске сервера: существование и приватность, непересечение с `data_dir` по записи пути, а затем и по настоящему пути. Поэтому эти команды не зависят от смонтированного каталога резервных копий.

Тики идут по монотонным часам; расчёт прошедшего времени ограничен снизу нулём. При позднем пробуждении
рассматривается не более одного тика; пропущенные тики не догоняются. После запроса остановки новый
запуск не начинается; затем проверяется окно (`skipped_window`), затем занятость (`skipped_busy`).
Очереди и немедленных повторов нет. Если следующий срок запуска нельзя представить, планировщик пишет WARN `scheduled backup stopped: next deadline is not representable`, дожидается завершения уже допущенного запуска и затем завершает задачу. После этого `schedule` исчезает из `BackupStatus`, а `shamir_backup_schedule_enabled` становится 0. Планировщик работает локально от имени системы, без сессии; ограничения superuser/follower для ручных операций не меняются.

#### Секция `schedule` в `BackupStatus`

В superuser-only ответе `BackupStatus` ключ `schedule` присутствует только пока работает задача планировщика: состояние устанавливается при её запуске и очищается её же завершением (штатным, при unwind или при отмене задачи). Отсутствие ключа означает, что задача планировщика не запущена (в том числе ещё ни разу). Это чтение уже сохранённого состояния, оно не выполняет запись метрик. Секция содержит `enabled` (bool, всегда `true`), `interval_seconds` (int), `window` (строка `HH:MM-HH:MM`, только если настроено дневное окно), `keep_last` (int), `run_on_start` (bool) и `next_run_unix_ns` (десятичная строка, если запланирован следующий запуск). После финальной публикации `last_run` содержит `started_at_unix_ns` (десятичная строка), `result` (`completed`, `failed` или `cancelled`), `stage` (при успехе `done`) и необязательный `reason` без путей. Если запуск потока не удался или прогон аварийно прервался до финальной публикации, запись остаётся прежней или отсутствует; паника в очистке публикации не мешает. Карта `runs` содержит счётчики процесса: `scheduled_started`, `scheduled_skipped_busy`, `scheduled_skipped_window`, `scheduled_failed`, `scheduled_completed`, `failure_streak`, `retention_deleted` и `retention_failed`. При замене планировщика внутри одного процесса (встраивание, тесты) завершившийся запуск прежнего планировщика может записать свою итоговую запись в состояние нового расписания; в одном сервере планировщик один. `next_run_unix_ns` — оценка следующего тика, а не обещание копии: окно, занятость и остановка могут не допустить запуск; ключ `schedule` описывает установленного владельца состояния (он появляется при запуске задачи и может показать тик, который при остановке уже не будет выполнен). Счётчики `runs.*` — метрики времени жизни процесса, читаются независимо и не образуют согласованный снимок одного расписания; `failure_streak` — gauge.

Ручные и плановые копии используют один реестр и один допуск: `running` в статусе удерживается до полного
завершения обработки хранения, поэтому ручной запуск и следующий тик отклоняются и во время очистки; сам
`BackupPermit` (допуск на копирование) освобождается до её начала. Исключение — путь unwind: `RunGuard`
сам публикует запись об отказе и снимает `running`.

#### Исход копии, ошибки и серия сбоев

Исход копии публикуется на завершении протокола, ДО прохода очистки: там же меняются
`shamir_backup_completed_total`, `shamir_backup_failed_total`, `shamir_backup_active` и сигнал
планировщику о завершении прогона. Паника в очистке (она бывает только у планового прогона) считается ОДНОЙ ошибкой хранения
(`shamir_backup_retention_failed_total`) и не является сбоем копии: исход копии к этому моменту уже
опубликован. Два исключения из этого порядка. Паника работника ДО публикации закрывает канал исхода без
значения, и запись публикует `RunGuard` на unwind — как отказ. Если запись уже принадлежит другому
прогону (`started_at_unix_ns` не совпадает: замена или сброс после неудачного spawn), `RunGuard` не
публикует ничего и только доставляет поздний сигнал. Отмена, замеченная в проходе очистки, ошибкой
хранения не считается.

`shamir_backup_scheduled_failure_streak` растёт на плановом `failed` и на типизированном `cancelled` (один раз как failed); отказ обслуживания `AlreadyRunning`, включая maintenance freeze, учитывается как `skipped_busy`. Другие ошибки допуска учитываются как `failed`. Серия сбрасывается только на `completed`, при завершении копии до очистки; пропуски её не меняют.

`last_error` планового прогона не содержит ни путей, ни текста ОС: это `<стадия>: <причина>`
(`OnlineBackupError::stage_and_reason`). Стадии — `preparing`, `captured`, `copying`, `sealing`,
`verifying`, `done` и `failed`; причины — `busy`, `cancelled`, `port-failed`, `changes-running`,
`rename-unfinished`, `manifest-failed`,
`verify-failed`, `recopy-cap-exceeded`, `io-<kind>`, `destination-io-<kind>` (ошибка подготовки или
публикации каталога назначения), `copy-cancelled`, `copy-io-<kind>` (ошибка
чтения источника, в том числе отказ перечисления каталога аудита),
`copy-source-changed` (файл менялся и при закрытой записи, поэтому копия не сошлась с источником; ручной
прогон называет файл), `copy-destination-io-<kind>` (ошибка каталога назначения, в том числе отказ его
перечисления перед публикацией), `copy-recopy-cap`, `copy-audit-files-unstable` и
`copy-audit-archive-lost` (в каталоге назначения остался служебный файл цепочки
аудита, которого принятый раунд не захватил; копия ничего не удаляет). Если архив исчез до любого прохода, не оставив копии в назначении, `AuditArchiveLost` нечего обнаружить; копия, оставленная в назначении, — именно то, что этот guard обнаруживает. На фазе F до публикации манифеста скопированный `server_meta` проверяется на disposable clone; это не доказывает полноту исходного архива. Неудачный прогон не повторяется на месте, а подходящий позднее тик пропускает его или начинает новый прогон; `<kind>` — имя `io::ErrorKind` в kebab-case. Примеры: `copying: copy-destination-io-permission-denied`, `sealing: recopy-cap-exceeded`, `sealing: copy-audit-archive-lost`, `verifying: port-failed` (ошибка проверки disposable clone на фазе F), `verifying: verify-failed`.
Исключение — паника потока планового прогона: тогда в `last_error` лежит проза, а не `<стадия>:
<причина>`, и стадия указана в ней только как подсказка (`stage hint`), а не как точное значение. При
этом ни пути файловой системы, ни текста ошибки ОС в таком сообщении нет.
Ручной прогон по-прежнему хранит в `last_error` полную цепочку `Display` — с текстом ОС и путём; поля
`destination` и `dest_dir` ответа `BackupStatus` остаются путями намеренно. Плановые журнальные записи о
подготовке маркера (`reason = "marker-unavailable"` и `kind`) и об отказе capture манифеста (`reason =
"manifest-capture-refused"`) тоже без пути.

Если неудачный прогон не смог удалить собственный частичный каталог-снимок, это сообщается отдельно: к
коду отказа добавляется суффикс `; cleanup-failed-<kind>`, первичная причина остаётся главной, а `kind` —
только `io::ErrorKind` неудавшегося удаления. Ручной прогон добавляет `; cleanup failed (<вид>)`. Проверьте
назначение и удалите остаток сами.

#### Последний успех, перезапуск и восстановление

`shamir_backup_last_success_timestamp_seconds` — самое свежее свидетельство работоспособности копирования:
время последней успешной копии (плановой или ручной) либо, до первого успеха, время ПЕРВОГО взведения
расписания. Обе отметки хранятся в `server_meta` (keyspace fjall `server_meta_v1`):
`backup_last_success_unix_secs_v1` пишется на успехе протокола, `backup_armed_at_unix_secs_v1` — один раз
при первом включении расписания, и удаляется, когда расписание не настроено. Если расписание удалить и
позже включить снова, запись к этому моменту уже удалена, поэтому первая же загрузка с расписанием
запишет НОВОЕ время взведения: отсчёт устаревания начинается с неё, а промежуток, когда расписания не было,
устареванием не считается. Записи `backup_armed_at_unix_secs_v1` и `backup_last_success_unix_secs_v1` сохраняются best-effort; ошибки записи отмечаются токенами `persist-armed-at-failed` и `persist-last-success-failed`. Ошибка чтения последнего успеха при загрузке трактуется как 0. Удаление записи — best-effort и НЕ атомарно: строка сначала удаляется, затем сбрасывается на диск, поэтому при сбое на диске остаётся либо старая запись, либо ничего — исход НЕОПРЕДЕЛЁН; в журнал попадает один ограниченный токен. Если старая запись сохранилась, следующая загрузка с расписанием её оставляет, и отсчёт продолжается от СТАРОГО времени взведения; если её нет, взведение записывается заново. Нечитаемая запись — отдельный случай: загрузка берёт текущее время ТОЛЬКО для этого запуска (`read-armed-at-failed`) и запись не перезаписывает.
При загрузке значение засевается максимумом этих двух записей, успех его поднимает, а значение из будущего
ограничивается текущим временем ОДИН раз — последующие scrape возвращают то же значение, поэтому возраст
растёт; перезапуск и восстановленный `data_dir` несут обе сохранённые записи того снимка. На диске хранятся
только отметки времени, поэтому `shamir_backup_last_duration_seconds`, `shamir_backup_last_bytes` и
`shamir_backup_duration_seconds` относятся к успеху текущего процесса: после перезапуска они 0 (последний
не экспортируется) до первого успеха.

#### Остановка сервера

При штатной остановке сервер запрашивает кооперативную отмену (корневой токен → дочерний флаг каждого
прогона), и новый тик не начинается. У прогона ДВА сигнала: исход копии (серия, время успеха, счётчики)
публикуется на завершении протокола, до очистки; ПОЗДНИЙ сигнал «работник закончил» — только после очистки
(включая пойманную панику в ней) и финальной публикации записи. Планировщик ждёт поздний сигнал, поэтому
`ShutdownOwner::join_schedule` ждёт весь прогон с очисткой. На чистой остановке inline-фаза без внешнего
deadline может ждать этот сигнал без ограничения времени; общий 30-секундный тайм-аут `serve` может отметить остановку как нештатную, но не прерывает работника, который может продолжить работу после дедлайна. Принудительное завершение процесса оператором может оставить копию недописанной или частично удалённой. Выполняющийся системный вызов не прерывается. При внешнем дедлайне ранние этапы разделяют фиксированную
границу `outer deadline − LATE_RESERVE` (1 с): тайм-аут раннего этапа записывается в отчёт и дренаж
переходит дальше, но сам по себе не запускает очистку, которая ещё не начиналась. Каждый поздний WAIT
заканчивается на более раннем из `stage start + cap` и `outer deadline − reserve`: для присоединения задачи
метаданных cap равен 5 с, reserve — 500 ms; для освобождения хранилищ cap равен 10 с, reserve — 250 ms.
Это ограничивает только ожидания; синхронная работа не прерывается cutoff.

**Если истекло одно из ожиданий самого владельца остановки (фоновая копия, workers мутаций, дренаж
онлайн-экспорта, reaper, хвосты релизов или реестр фоновых задач).** Владелец остановки (`ShutdownOwner::drain`)
рассчитывает один абсолютный deadline: без внешнего дедлайна — до 120 с (`BACKUP_JOIN_FALLBACK_TIMEOUT`),
при внешнем дедлайне владелец ограничивает общее позднее ожидание выражением `min(120 с, max(5 с, остаток до внешнего дедлайна))`; если внешний дедлайн уже истёк, остаётся 5 с (`BACKUP_STOP_GRACE`). Ожидание плановой
копии и фоновых задач использует эту общую границу; дополнительного ожидания ещё на 5 с после неё нет.
Остальные стадии имеют свои границы ожидания. Если ожидание истекает, отчёт получает запись с фиксированным префиксом `shutdown owner wait expired (` и именем стадии (например, `scheduled backup worker join`); код возврата нештатного отчёта — **70**. Дескриптор блокировки удерживается до выхода процесса (`KEPT until the process exits`) при любом нештатном отчёте, даже если стадии уже завершились; при чистом завершении дескриптор закрывается раньше. Файл `.shamir.lock` остаётся на диске; удалять его не нужно.

**Владелец остановки** (`ShutdownOwner::drain`) запускается после inline-фазы teardown, не дожидаясь истечения внешнего дедлайна, и завершает оставшуюся работу. Он ограничивает ожидания, но не прерывает синхронную работу: системный вызов или блокирующая задача могут продолжиться после cutoff. Плановый запуск дожидается финальной очистки и публикации; ручной — через реестр фоновых задач.

**Реестр фоновых задач.** Работа, которая может пережить запрос (деривация пароля, ручная и плановая online-копия, запись каталога пользователей, освобождение record-блокировок транзакции, удаление закрытого курсора),
учитывается в реестре до окончания самой задачи, а не ожидающего её запроса.
После закрытия реестра запись каталога пользователей может вернуть `server_busy`, а `StartBackup` — `backup_io_error`. Завершать уже принятую работу (например, освобождать блокировки и удалять курсоры) по-прежнему можно. На ожидание реестра в inline-фазе отведено до 15 с в пределах общего бюджета. Если задачи остались, отчёт содержит `background jobs still running after …:` с видами и числом задач, без имён пользователей и секретов. Сам по себе этот тайм-аут не отменяет сброс репозиториев на диск: эти задачи в них не пишут. Если же в inline-фазе сервер не дождался планового копирования, он пропускает сброс, даже если работник завершится позже.

Удаление снимков запускается только после успешной плановой копии. При этом начальный проход, уже после
проверки и пометки новой копии, может убрать подходящий аварийный staging-файл из корня; отказ позже не
отменяет эту уборку. Для retention-кандидатов рассматриваются только непосредственные каталоги с именем
`YYYYMMDD_HHMMSS` (UTC) и проверенным манифестом v2 online: копия пригодна, если несёт метку этого
владельца, либо — оставшись без метки — точно совпала с записью происхождения (то же имя, время создания
манифеста и SHA-256 его байтов), и тогда проход сначала ставит метку в цикле принятия; совпадение с копией,
уже несущей метку этого владельца, сообщается как принятое без повторной записи. Порядок
удаления — от старых к новым по времени из манифеста, при равенстве — по имени каталога. Новейшие
`keep_last` и только что созданная копия защищены даже при откате часов. Если свежая копия не проходит
проверку или упёрлась в лимит до пометки, метка не ставится: отказ структурной проверки каталога или
проверки манифеста возвращается как `Refusal`, проход не падает, а вызывающий считает это одной ошибкой
хранения.

Посторонние файлы в общем случае остаются на месте; исключение — зарезервированное имя
`.shamir-retention-staged-` плюс ровно 16 ASCII-букв или цифр: старый (не моложе 15 минут) plain regular
файл такой формы может быть удалён при очистке после аварийного завершения staging. Возраст защищает
живой файл staging лишь пока его время изменения моложе порога (остановившийся писатель или скачок часов
могут пережить порог; время изменения не позже эпохи Unix, в том числе нулевое, мусором не считается), не
обеспечивает единственного владельца корня и не вводит блокировку между планировщиками. Более новые
файлы, имена только с префиксом, суффиксы другой длины/формы, каталоги, ссылки и reparse points
сохраняются и считаются обычными элементами корня. Чужие, ручные, немаркированные (без записи о
происхождении), частичные и непроверяемые снимки, а также небезопасные деревья не выбираются на удаление.
Если проход отказал до завершения сканирования или проверки перед меткой, он не удаляет снимки; уже
выполненная уборка старого staging-файла остаётся. Различайте три случая подготовки маркера блокировки:
- **при старте сервера** — best-effort: сбой даёт только WARN-запись в журнале и в политику хранения
  (метрики, исходы очистки) не включается;
- **перед публикацией плановой копии** — отдельная попытка, включаемая в политику хранения: если она была
  выполнена и сорвалась, очистка этого запуска считается ошибкой хранения — независимо от результата
  самой копии (успех, отказ или отмена); удаления в этом прогоне нет;
- **в начале прохода удаления** — проход запускается только после успешной плановой копии; сбой
  подготовки маркера здесь — тоже ошибка хранения: удаления снимков нет. После устранения препятствия
  более поздний проход может повторить работу, но это не обещано. Исход копии учитывается отдельно; сбой
  маркера меняет только исход хранения.

Только копия, протокол которой завершился успешно после неудачной попытки подготовить маркер **до
копирования**, может быть записана для условного принятия. После возврата протокола сервер читает
манифест ограниченным чтением и сохраняет его время создания и SHA-256 байтов; этот capture происходит
после протокола, не «при публикации». Затем проход сканирования и поздняя проверка перед меткой
сравнивают SHA-256 байтов манифеста; время создания входит в эти байты. Кандидат без метки получает
метку; запись, совпавшая с копией, которая уже несёт метку этого владельца, считается принятой без
повторной записи метки. Замена каталога или payload-файлов при неизменном манифесте сравнением не
обнаруживается. Если capture и декодирование успешны, замена до capture будет зафиксирована в памяти как
состояние, наблюдённое после возврата протокола. Другие изменения корня тоже могут остаться незамеченными. Принятие опирается на
single-writer контракт, а не на доказательство идентичности каталога или ownership его содержимого.

Не всякая немаркированная копия принимается: например, сбой capture не создаёт запись, а отмена,
замеченная после успешного протокола и до начала пометки, при исправном маркере оставляет завершённую
копию без метки и без записи для adoption (отмена, замеченная после подготовки метки и до её публикации,
тоже оставляет копию без метки; после публикации метки свежая копия остаётся помеченной и без записи).
Копия, у которой позже завершился проход с ошибкой, также не получает запись для adoption, если маркер
был исправен до копирования: такие проходы не регистрируют происхождение для последующего принятия.
Оператору следует проверить такую копию командой `shamir-server backup-verify SNAPSHOT`, затем вручную переместить её за пределы
корня или вывести из эксплуатации/удалить — только при остановленном или не пишущем в корень сервере и без
параллельного копирования и очистки: корень однописательский по контракту, и метку вручную не ставят.
Также поступайте с копиями, запись о которых утрачена при перезапуске сервера. Копирование копии в другое
место **не** уменьшает корень и не освобождает занятое им
место. Перемещение за пределы корня на той же файловой системе уменьшает число элементов корня, но не
освобождает блоки диска; место на этой файловой системе освобождают удаление или перенос на другую
файловую систему. Реестр происхождения хранит не более **64 записей**; при переполнении вытесняется самая
старая, и её копия не попадёт под политику хранения. Он существует только в памяти работающего сервера:
после перезапуска записи теряются. Пропуск снимка, занятого читателем, ошибкой очистки не считается — это
только debug-запись в журнале сервера. Ошибки очистки записываются в журнал и метрики отдельно от исхода
копирования. Метка владельца зависит от постоянного случайного ID в `server_meta` и канонического пути
`data_dir`, а не от публичной идентичности или ключей сервера. Ротация ключей не меняет метку; перенос
или клонирование на другой канонический путь меняет её, и старые копии не удаляются по новой метке. Для
клона и ручных копий используйте отдельные каталоги. Не редактируйте содержимое управляемого корня, не
делите его с другим писателем и ничего не монтируйте внутри: Unix-проверка устройства не обнаруживает
bind mount на том же устройстве. Не настраивайте два сервера на один и тот же корень резервных копий: код
этого не запрещает.

Лимиты одного прохода очистки: глубина дерева — не более 32 компонентов; не более 1 ТиБ суммарного размера прочитанных файлов, не более 4096
элементов корня (свежая копия занимает слот наравне с каждым посторонним элементом; зарезервированный
маркер `.shamir-snapshot.lock` и удалённые staging-файлы слот не занимают), не более 100 000 элементов
дерева одной копии и не более 1 000 000 элементов дерева за проход — суммарно по всем проверяемым копиям,
а не на корень. Предел для `files`, `wal.dirs` и `consistency.per_repo` — по 100 000 записей; размер `manifest.json` — до 16 МиБ, `backup.meta.json` — до 64 КиБ. Байты считаются по чтениям проверяющего с учётом момента предварительного начисления: файл из манифеста — один раз, сегмент WAL — дважды (общий цикл файлов и цикл WAL хешируют его дважды). Если размер штампа превышает 64 КиБ + 50 байт, проход останавливается до первой инспекции. Первую инспекцию начисляют до её вердикта, вторую — сразу после допустимого вердикта, до последующих структурных проверок. Если штамп перечислен в манифесте, его хеш файла в общем цикле файлов также предварительно оплачивается до хеширования. Поэтому последующий структурный отказ или ошибка проверяющего могут оставить в бюджете начисление за чтение, которое не состоялось. Ограниченные чтения служебных файлов тоже оплачиваются: `manifest.json` при классификации и ещё раз при принятии, `backup.meta.json` один раз на кандидата (свежая копия помечается уже прочитанным сайдкаром), а при принятии кандидата поздние повторные чтения сайдкара и манифеста для усыновления начисляются до сравнения дайджеста. Отклонённый сравнением кандидат оплачивает эти чтения, если они состоялись; если бюджет исчерпан во время поздних чтений, дальнейшие чтения не выполняются. Каждое ограниченное чтение через `budget.read` начисляется как `meta.len() + 1` байт: один запасной байт ловит смену размера. Обход каталога содержимое не читает, а лишний файл, который проверяющий не читает, стоит один элемент каталога. Отказавший кандидат не оплачивает чтения, до которых выполнение не дошло; начисление за чтение, предварительно выставленное до проверки, не гарантирует, что байты действительно были прочитаны.
Превышение любого лимита останавливает очистку: проход завершается
предупреждением в журнале, счётчик `shamir_backup_retention_failed_total` растёт; алерт
`BackupRetentionFailing` сработает только если Prometheus собрал прирост счётчика. Копии продолжают создаваться. Освободите место
вручную — переместите или удалите старые копии за пределами корня — и очистка возобновится на следующем
успешном проходе; автоматического продолжения с места остановки нет.

Проверенная копия этого сервера, оставшаяся без метки владельца из-за аварийного завершения,
автоматически не принимается и не удаляется: её нельзя отличить от чужой. Поступите с ней как с
непринятой копией выше: `backup-verify`, затем вынесите или удалите.

Если сервер запущен как сервис systemd и использует `ProtectSystem=strict` (см.
`deploy/shamir-db.service`), каталог назначения должен быть явно разрешён на запись, иначе каждая
плановая копия отказывает уже на создании каталога. Если каталог назначения уже лежит в поддереве,
которое unit разрешает на запись (поставляемый unit разрешает `/var/lib/shamir-db` и
`/var/log/shamir-db`), отдельный drop-in не нужен. `ProtectHome=yes` также блокирует запись в `/home`;
для такого назначения потребуется изменить настройку sandbox, а одного `ReadWritePaths` недостаточно.
Иначе добавьте drop-in (подставьте свой путь):

```
# /etc/systemd/system/shamir-db.service.d/backup-destination.conf
[Service]
ReadWritePaths=/path/to/backup/destination
```

После добавления выполните `systemctl daemon-reload` и перезапустите сервис.

Дополнительные серии `/metrics` (кроме `result` у счётчика запусков, собственных меток у них нет):

| Метрика | Что показывает |
|---|---|
| `shamir_backup_last_success_timestamp_seconds` | Самое свежее свидетельство работоспособности копирования, Unix-секунды: время последней успешной online-копии (ручной или плановой) либо, до первого успеха, время ПЕРВОГО взведения расписания (долговечная запись `backup_armed_at_unix_secs_v1`, один раз при первом включении, удаляется без расписания). Обе отметки засеваются при загрузке максимумом, значение из будущего при scrape ограничивается текущим временем ОДИН раз (дальше возраст растёт); восстановленный `data_dir` несёт обе записи того снимка. |
| `shamir_backup_last_duration_seconds`, `shamir_backup_last_bytes` | Секунды и байты данных по манифесту последней успешной копии; относятся только к текущему процессу (на диске хранится лишь отметка времени): после перезапуска 0 до первого успеха. |
| `shamir_backup_scheduled_runs_total{result=…}` | `started`, `skipped_busy`, `skipped_window`, `failed`, `completed`; отказ обслуживания из-за уже выполняющейся операции также учитывается как `skipped_busy`. Исход копии публикуется на завершении протокола, без учёта очистки. |
| `shamir_backup_scheduled_failure_streak`, `shamir_backup_schedule_enabled` | Серия плановых сбоев подряд (после перезапуска 0) и признак работающего планировщика (0/1): он становится 0, когда задача планировщика завершилась. |
| `shamir_backup_schedule_started_timestamp_seconds` | Время запуска расписания в секундах Unix; 0 до включения; после перезапуска — новое значение. |
| `shamir_backup_retention_deleted_total`, `shamir_backup_retention_failed_total`, `shamir_backup_retention_untouched` | Счётчики удалений и ошибок, число оставленных чужих или непроверяемых элементов по последнему полному обходу. Ошибки включают срывы подготовки маркера перед плановой копией и в начале прохода удаления, ошибки метки, аренды удаления и удаления, а также панику в проходе очистки; сбой при старте сервера (best-effort), отмена прохода и пропуск занятого читателем снимка сюда не входят. |

**Prometheus.** Настройте сбор `/metrics` каждого узла, установите
`deploy/alerts/shamir-backup.rules.yml` на сервер Prometheus и добавьте его путь в `rule_files`.
Проверьте итоговый файл через `promtool check rules`, перезагрузите конфигурацию Prometheus и проверьте
доставку в Alertmanager.

- **BackupStale:** при `schedule_enabled == 1` возраст считается от
  `shamir_backup_last_success_timestamp_seconds` — самого свежего из последнего успеха и первого взведения
  расписания (поэтому до первого успеха — от взведения). Если эта метрика равна 0, выражение использует
  ненулевое `shamir_backup_schedule_started_timestamp_seconds` как резервное значение; если оба значения 0,
  сигнал не срабатывает. Сигнал срабатывает, когда возраст превышает порог непрерывно в течение `for: 5m`.
  `BACKUP_STALE_THRESHOLD_SECONDS` — параметр подстановки при развёртывании, не переменная Prometheus:
  замените литерал `129600` секунд (1,5 × 24 ч) на 1,5 × интервал в секундах, увеличив порог при
  необходимости с учётом времени копирования, допустимого окна и плановых простоев; для разных расписаний
  ограничьте варианты правила соответствующими целями сбора. Ручная успешная копия сбрасывает
  устаревание.
- **BackupFailing:** сигнал зависит только от `shamir_backup_schedule_enabled == 1`, `shamir_backup_scheduled_failure_streak >= 3` и счётчика плановых исходов `failed >= 3`. Когда задача планировщика завершилась, первый показатель равен 0 и сигнал молчит: следите и за ним. Причина — в `last_error`; при отказе допуска она может остаться от предыдущего запуска. `preparing: io-*` может указывать на предварительную проверку корня, `copy-destination-io-*` — на права, место или приватность назначения, `io-*` — на доступность `data_dir`. На seal-фазу каждого репозитория отводится 8 секунд; срок проверяется между операциями, поэтому медленный диск и несколько репозиториев продлевают её.
- **BackupRetentionFailing:** `increase(shamir_backup_retention_failed_total[1h]) > 0`. Счётчик включают
  срыв подготовки маркера перед публикацией копии и в начале прохода, ошибки метки, аренды удаления и
  удаления, превышение лимитов обхода и паника в проходе очистки. Не включают пропуск снимка, занятого
  читателем (`skipped_in_use`, только debug-запись), отмену прохода и best-effort попытку маркера при
  старте сервера. Сама копия при этом могла быть успешной.

**Если копии перестали появляться**, сначала проверьте `/metrics` и секцию `BackupStatus.schedule`, затем окно, часовой пояс, пропуски и журнал сервера. При сбоях проверьте
свободное место, приватность и доступность корня; при ошибках очистки дополнительно проверьте привязку
владельца, целостность и лимиты обхода. Пока очистка корня откладывается, копии продолжают накапливаться:
следите за свободным местом и числом снимков — при превышении лимитов обхода последующие проходы могут
отказывать даже после ухода читателей; такой отказ — отдельная ошибка очистки (WARN и рост метрики
ошибок), а не пропуск занятого снимка. Если очередь читателей или упор в лимиты обхода стали регулярными,
отключите новые запуски (приостановите расписание) и дождитесь полного завершения уже допущенного
планового прогона и ухода всех читателей, и только потом перемещайте проверенные снимки наружу по
правилам ниже; тотального удаления каталогов без обследования нет и быть не должно.

Проверка манифеста **управляемого снимка** держит общую блокировку на всём протяжении чтения. Restore
держит её только при проверке и копировании источника; дальше lease освобождается до проверки staging,
replay и подмены каталога. Пока читатель **управляемого снимка** фактически держит lease (общую
блокировку файла-маркера `.shamir-snapshot.lock` в каноническом родителе), retention не удаляет ни одного
кандидата во всём корне. Читатель без lease защиты не имеет: см. ниже про окно безмаркерного перехода.
Занятый снимок — только возможность повторной попытки в более позднем проходе, не обещание, что он
обязательно выполнит удаление. Обычный пропуск не растит метрику ошибок. Зависший или долгий читатель
откладывает ВСЕ удаления снимков в корне; его видно по журналу (debug, поле `skipped`) и по растущему
числу снимков; действие — завершить или снять его. Выносить управляемый снимок наружу ради безопасности
не нужно, пока его читатель фактически держит lease. Резервный файл блокировки (маркер) в корне не
удаляйте и не редактируйте, в том числе пока им пользуется читатель: на Unix удаление удерживаемого
маркера тем же аккаунтом может привести к его пересозданию и блокировке другого inode — это режим вне
документируемого контракта стабильного маркера. Управляемым считается обычный каталог, у которого имя —
метка времени UTC и маркер уже существует в каноническом родителе; читатели (`backup-verify`, `restore
--from`) маркер никогда не создают. Маркер создаёт только планировщик, и все три момента — best-effort
попытки, а не неизбежность в любом корне: при старте сервера с расписанием на этом корне, перед
публикацией плановой копии (ручные копии маркер не создают) и в начале прохода удаления; корни,
оставшиеся от прежних версий, обслуживает старт самого планировщика. Новый маркер создаётся с правами
Unix `0600`, а на проверенном Windows-корне наследует owner-only ACL корня. Уже существующий **обычный**
маркер только открывается: он никогда не чинится и не переприватизируется; некорректный существующий
маркер — отказ без чтения (fail-closed). Отдельно вынесенный экспорт в немаркированном родителе вне
планового корня читается без блокировок, даже если в нём осталась метка владельца, и retention его не
затрагивает; поэтому при выносе планового снимка не переносите маркер в новый родитель. И наоборот: не
копируйте каталог с меткой времени UTC как простой каталог в родителя, где маркер уже лежит, — такой
каталог будет признан управляемым. Произвольное копирование (`cp`) с очисткой не согласовано: если всё же
выносите снимок вручную, предотвратите новые запуски и дождитесь полного завершения уже допущенного
планового прогона — копирования и его очистки. Для доставки в объектное хранилище используйте свои
инструменты с учётом этого правила; обратно в управляемый корень ничего не записывайте и не трогайте
маркер, пока идут чтение или очистка.

**Окно безмаркерного перехода (задокументированное ограничение by design).** Если маркер в корне
отсутствует и вы включаете расписание на существующем корне, мигрируете его или восстанавливаете маркер
(в том числе перед автоматическим созданием маркера при старте сервера): завершите или отложите начатые
безмаркерные чтения этого корня до первой загрузки после обновления или восстановления маркера и не
начинайте новые ручные `backup-verify` и `restore --from`, пока маркер снова не лежит в каноническом
родителе и не прошёл первый успешный плановый проход. Чтение, начатое на корне без маркера,
классифицируется как чтение экспорта и идёт без блокировок на всём своём протяжении; само по себе
отсутствие маркера защиты не даёт. Если маркер появится во время такого чтения, читаемая копия может
стать кандидатом на удаление; читатель маркер не создаёт и не чинит. После первого успешного планового
прохода гарантия действует для читателей, начавших позже и фактически держащих lease, пока маркер
остаётся в корне.

### Шифрование копий своими средствами

Снимок — каталог с `manifest.json`. Шифруйте и расшифровывайте его целиком средствами вне сервера (например, `age` или `gpg` для tar-архива). Не изменяйте файлы внутри снимка; перед `shamir-server backup-verify СНИМОК` или `restore` полностью расшифруйте каталог. Встроенное шифрование копий (R2c) отменено: за шифрование отвечает оператор.

### Границы

- **Point-in-time recovery нет:** восстановление возможно только к точке
  консистентности снимка.
- Внешние cron / systemd timer остаются вариантом. Online-копию можно
  запускать внешним планировщиком без остановки сервера; остановка
  нужна только offline-CLI-команде `backup --to`. Пример обёртки для systemd: один `.service` с
  `ExecStartPre=systemctl stop shamir-server`,
  `ExecStart=shamir-server ... backup --to ...` (каталог `--to` доступен на запись учётной записи службы),
  `ExecStopPost=systemctl start shamir-server`; либо wrapper-скрипт
  `stop → backup → restart`. Наивный cron, запускающий `backup --to` против
  ещё живого сервера, получит отказ — так и задумано.

**Restore.** `shamir-server --config db.ktav restore --from <to>/<YYYYMMDD_HHMMSS>`
— только при остановленном сервере (проверяется блокировка `data_dir`;
`--force` пропускает проверку liveness). Команда проверяет `manifest.json`,
создаёт и повторно проверяет staged-копию, затем публикует её двумя
последовательными `rename`, если `data_dir` уже существует: прежний каталог
переименовывается в соседний `<name>.pre_restore_backup_<timestamp>`, затем
staged-каталог — в `data_dir`. Для отсутствующего target нужен один `rename`
staged-каталога в `data_dir`.
Старый каталог сохраняется; после успешной подмены завершаются прежние сессии.
Все восстановленные учётные записи попадают в карантин. Пароли и ключи из
снимка **не заработают снова**. До запуска сервера снимите карантин с каждой
проверенной записи:
`shamir-server --config db.ktav release-quarantine --user <имя> --actor <кто снял>`.

- Команда требует новый пароль в UTF-8 длиной 12–1024 символа. Пароль не
  может состоять только из пробельных символов или из одного повторяющегося
  символа. В терминале его нужно ввести дважды; иначе передайте одну строку
  через стандартный ввод. Не указывайте пароль в аргументах командной строки.
- Одной атомарной записью задаётся новый пароль, включается вход по паролю
  (в том числе для записи, которая входила только по ключу), снимается
  карантин и отзываются ключи. До записи карантин сохраняется. Итоговая запись
  аудита может не состояться уже после снятия карантина; без `server_meta`
  сервер вместо записи в аудит выдаёт предупреждение.
- Если запись уже выведена из карантина, команда завершается без запроса
  пароля и без новой записи аудита.
- Ключи нужно зарегистрировать заново после входа с новым паролем. В списке
  они видны как отозванные и не занимают лимит в восемь ключей.
- Возвратившаяся из снимка запись неиспользованного bootstrap-токена
  удаляется: иначе при следующем запуске сервера новый пароль заменился бы
  случайным.
- Отключённая (`disabled`) импортированная запись остаётся отключённой.

**Запись `restore` в аудите сервера.** После подмены каталога restore пытается
добавить событие `restore` в восстановленный `audit.log` (transport `offline`;
details содержат имя снимка, число файлов и число учётных записей, помещённых
в карантин), продолжая цепочку снимка. Если лога ещё не было и якоря это
подтверждают, цепочка начинается с этой записи. Ошибка аудита не отменяет
restore: команда завершается успешно с предупреждением в stderr. При отсутствии
`server_meta/` ключа цепочки нет — это также предупреждение после успешного
restore. Для старого формата запись откладывается в `.shamir_restore_audit` и
добавляется `format-migrate` или первым запуском сервера. После restore сервер
загружает последний сохранённый снимок счётчиков блокировок, а не последние
оперативные значения. Если снимка нет, счётчики начинаются с нуля; при ошибке
загрузки они также начинаются с нуля, и сервер пишет предупреждение.

На Unix последний шаг `restore` — передать новый `data_dir` прежнему владельцу.
Если он не удался, команда завершается ошибкой, хотя данные уже восстановлены и
стоят на месте. Прежде чем повторять, проверьте каталог и его владельца;
достаточно `chown -R` на учётную запись службы.

- Лог в снимке повреждён, обрезан или отсутствует вопреки якорям: сервер не запустится; порядок восстановления описан в разделе об аудите.

При снятии карантина серверный аудит фиксирует `release_quarantine` сначала с результатом `intent`, после изменения — `ok`. Если осталось только намерение, проверьте учётную запись и повторите команду.

Liveness-проверка открывает файлы блокировок только для чтения, не следует по ссылкам и не ждёт на FIFO; принимаются только обычные файлы. Иначе backup и restore отказывают до подмены.

При копировании в staging restore читает каждый файл с открытого дескриптора источника и одновременно хеширует его, сверяя размер и SHA-256 с манифестом. Неописанный обычный файл (кроме служебных файлов формата) приводит к отказу. SHA-256 корневого `manifest.json` сверяется с байтами, прочитанными верификатором; staged-файлы повторно проверяются на наличие, тип, размер и SHA-256 (`restore/staged_listing.rs:122–142`). Подмена или добавление файла останавливает restore до публикации. Сообщение о несовпавшем или лишнем файле не раскрывает его имя, размер и хеш; о пропавшем — называет его путь внутри снимка. Некорректные Unicode-имена также отвергаются.

До публикации отказ оставляет live `data_dir` неизменным при штатном read-only probe; callback probe вызывающего sync API может сам записать в каталог. Production probe проверяет только `.shamir.lock`, `server_meta/lock` и `shamir_db_meta.redb/lock`, не открывает live `server_meta` и не обновляет `last_started_at`. `--force` пропускает liveness-проверку, но не проверку staging. Ошибка первого `rename` не затрагивает исходный каталог. Если второй `rename` не удался, restore пытается вернуть прежний каталог из соседней копии. При успешном откате исходный `data_dir` цел, а staging остаётся для проверки или повтора (`SwapFailedRollbackSucceeded`). Если откат не удался (`SwapPartialFailure`), `data_dir` отсутствует, рядом остаются `<name>.pre_restore_backup_<timestamp>` и staging. Не запускайте сервер и не удаляйте эти каталоги: вручную переименуйте выбранный в `data_dir` (обычно резервную копию для возврата прежних данных или staging для завершения restore), затем проверьте данные и backup. Не используйте `cp -r`: он обходит проверку манифеста и инвалидацию тикетов.

В регистронезависимом каталоге Windows при совпадении двух имён без учёта регистра создание второго файла завершается ошибкой. Restore не перезаписывает первый файл и не публикует копию. Снимок онлайн-копии с такими именами отвергает уже проверка, на любой системе.

**Проверка целостности.** `shamir-server --config db.ktav doctor [--apply]`
— offline-команда: проверяет здоровье таблиц и индексов, с `--apply` пытается
исправить обнаруженные проблемы. Команда требует maintenance lock и gate эпохи
формата; при активной блокировке или несовместимом формате отказывает. `--apply`
может менять данные. Если `doctor --db <имя> --apply` восстанавливает отсутствующую
запись базы по удержанным репозиториям, ветка возвращается раньше проверки
таблиц и игнорирует `--repo`; отдельно повтори `doctor` с нужными фильтрами для
диагностики/ремонта таблиц.

**Репозиторий без базы.** Если в каталоге есть репозиторий, а записи его базы
нет, сервер стартует, пишет ошибку с именами и такой репозиторий не открывает.
Создать базу с этим именем или переименовать в него нельзя: репозитории не
должны достаться новому владельцу. `doctor` перечисляет их, а
`doctor --db <имя> --apply` восстанавливает запись базы с владельцем `System`;
после старта репозитории открыты суперпользователю, ненужную базу удаляет
`DROP DATABASE`. Если онлайн-копия исключает дисковый репозиторий, его строки не попадают в
снимок. Однако каталог исключённого репозитория может быть скопирован как
инертный осиротевший каталог; это не означает, что данные репозитория вошли в
копию.

**Пропавший каталог репозитория.** Если у дискового репозитория отсутствует каталог хранилища или соседний
каталог `<имя>.shamirwal`, он не открывается и не создаётся заново. Сервер
пишет ошибку с именем и путём, остальные репозитории продолжают работать.
Восстановите каталог из копии. Если потерю нужно принять, остановите сервер и
выполните `doctor --apply --accept-loss` (при необходимости укажите `--db` и
`--repo`). Явный фильтр, не совпавший ни с одной таблицей, всё равно приводит
к ошибке `doctor`, даже с `--accept-loss`. После принятия потери следующий
запуск откроет репозиторий без потерянных данных. Репозитории, созданные до
появления этой проверки, открываются как прежде.

**Прерванное переименование.** `RENAME DATABASE` и `RENAME REPO`, оборванные падением или ошибкой записи каталога, восстанавливаются при старте; операции, не успевшие ничего изменить, забываются. Если восстановление не удаётся, запуск сервера завершается ошибкой. Устраните причину, запустите сервер ещё раз и посмотрите, какие имена стоят в каталоге: начатое переименование сервер доводит до конца сам. Повторяйте команду, только если старое имя осталось. Пока оно не завершилось, создание и удаление баз, репозиториев и таблиц, новые переименования и установка seed отказываются с `tx_conflict`, а online backup завершается с `preparing: rename-unfinished`. Принятые сервером переименование и удаление доводятся до конца, даже если соединение клиента закрылось. `RENAME TABLE` отказывает, если у таблицы есть схема, входящие внешние ключи или привязки в неопределённом состоянии. Привязки валидаторов следуют за таблицей, репозиторием и базой. Имена валидаторов схем обновляются при переименовании репозитория или базы.

### Гарантии синхронизации backup/restore

Backup и restore вызывают `sync_all` для каждого скопированного файла. В Unix сохраняются биты прав `0777`. Restore сверяет файлы с манифестом при копировании. Backup вычисляет хеши отдельным проходом при составлении манифеста, записывает его через `write_all` и вызывает `sync_all`. Ошибка синхронизации файла прерывает операцию.

После копирования синхронизируются каталоги, после каждого успешного переименования при restore (включая откат) — родительский каталог. Ошибки синхронизации этих каталогов только записываются в лог; исключение — метка restore: если до подмены не удалось синхронизировать её каталог, restore завершается ошибкой, live `data_dir` не изменён; вне Unix `fsync_dir` ничего не делает. Успех операции не гарантирует сохранность изменений при потере питания.

### Штамп формата и обновление версии (format epoch)

В корне `data_dir` сервер хранит `format.stamp`: эпоху формата, сведения о создателе штампа и версию последнего бинарника, открывавшего каталог. При первом запуске штамп создаётся автоматически. Пустой каталог получает штамп текущей эпохи с уровнем лога `INFO`; каталог с данными, но без штампа, может быть усыновлён с базовой эпохой и предупреждением `WARN`. До открытия хранилищ сервер сверяет эпоху и отказывает при несовместимой версии.

**Процедура обновления версии.** Сервер должен оставаться остановленным до завершения format migration:

1. Останови сервер и дождись завершения процесса.
2. До любого вызова `format-migrate` сними backup:
   `shamir-server --config db.ktav backup --to /backups`.
   Команда создаст каталог снимка с фактической UTC-меткой, например
   `/backups/20261116_143000/`. Используй именно выведенный путь-корень
   снимка (каталог, содержащий `manifest.json`), а не `/backups` и не
   предполагаемое время. Backup содержит штамп; `cache/` в него не входит.
3. Установи новый бинарник, но пока не запускай сервер.
4. Необязательный план: `shamir-server --config db.ktav format-migrate --from-backup /backups/YYYYMMDD_HHMMSS --plan`. Без `--yes` команда тоже только печатает план; с `--yes` флаг не меняет этого поведения. План не берёт блокировку, не создаёт и не меняет файлы или их mtime, включая записи логов: он работает с отдельной offline-копией в родителе без маркера. Обычный каталог с UTC-меткой времени под родителем с маркером отвергается независимо от метки владельца. Помеченный экспорт в родителе без маркера проходит только классификацию lease без блокировок; проверка backup gate может отдельно отказать по свежести, копии штампа или покрытию имён. План показывает цепочку, состояние журнала, вердикт backup gate и остальные отказы. Некоторые отказы дают ненулевой код, но `backup gate: FAIL` может сопровождаться кодом 0; сверяйтесь с вердиктом плана.
5. Выполни format migration с тем же фактическим путём снимка:
   `shamir-server --config db.ktav format-migrate --from-backup /backups/YYYYMMDD_HHMMSS --yes`.
   По умолчанию backup должен быть не старше 24 часов; окно можно изменить
   через `--max-backup-age-hours N`. `--yes` подтверждает выполнение и нужен
   также для старого adopted-штампа или данных без штампа.
6. Только после успешного завершения, пока сервер всё ещё остановлен, выполни
   `shamir-server --config db.ktav doctor` для отдельной диагностики; затем
   запусти сервер. Не запускай сервер, если format migration завершилась
   отказом или прервалась.

Вручную удалять `format.stamp` или `format.stamp.tmp` для «починки» нельзя: сначала восстанови проверенный backup либо используй совместимый бинарник. Удаление stamp может привести к adoption базовой эпохи и не исправит данные.

**Пре-release данные** (до первого релиза с штампами) перемещаются только
логическим экспортом/импортом — обновление таких каталогов на месте не
поддерживается.

**Что проверяет backup gate.** По умолчанию `--from-backup` должен указывать на снимок с корректным `manifest.json` размером не более 16 MiB и проверяемыми контрольными суммами. Копия `format.stamp` должна совпадать с исходным каталогом по эпохе и `created_by`. Имена верхнего уровня снимка должны покрывать имена живого каталога. Время `created_at_unix_ns` не должно быть в будущем и должно попадать в окно `--max-backup-age-hours` (по умолчанию 24 часа). Пустой снимок и снимок без manifest-backed пользовательских данных отвергаются; строгая проверка покрытия может также отвергнуть пустой каталог, отсутствующий в манифесте. Для покрытия не учитываются только `cache/`, `.shamir.lock` и `format_migration.journal`.

`--i-have-a-backup` явно обходит проверку манифеста, идентичности и свежести
и сопровождается предупреждением; используй его только если сам независимо
проверил пригодный снимок до format migration. Для данных без штампа проверка
по копии штампа невозможна, поэтому stampless base требует такого явного
override (и `--yes` для выполнения). Старый `adopted`-штамп тоже требует
`--yes` и сопровождается громким предупреждением. Проверка идентичности —
не математическое доказательство: другой каталог той же эпохи с тем же
`created_by` и теми же именами верхнего уровня может пройти gate. Это
ограничение Q9; привязка по UUID каталога отложена.

**Отказы и восстановление.** Более новая эпоха или layout требуют совместимого бинарника, повреждённый штамп — восстановления проверенной копии. Даже при текущем штампе журнал с более новой целевой эпохой блокирует запуск и offline-команды, открывающие данные. Заверши миграцию новым бинарником либо восстанови снимок до миграции. Нечитаемый, противоречивый или превышающий 1 MiB журнал — отдельная ошибка (`BadJournal`); журнал не удаляется. Восстанови проверенную копию до миграции.

`restore --from` до staging проверяет штамп и journal именно снимка, а не live-каталога; проверка выполняется и с `--force`. Для отката выбери чистый снимок до миграции. Снимок с более новой эпохой/layout, повреждённым штампом либо журналом, целевая эпоха которого новее бинарника, будет отвергнут.

Если эпоха уже текущая, `format-migrate` всё равно сначала проверяет журнал: при нормальном журнале сообщает `journal: nothing to resume` и `nothing to do` (код 0), не берёт lock и не проверяет backup gate; плохой или более новый журнал — отказ. Остаточный `format.stamp.tmp` является отказом только когда основной `format.stamp` отсутствует; существующий основной штамп определяет gate.

При отказе взять `.shamir.lock` останови сервер/обслуживающую команду и повтори;
не обходи lock. `doctor` и offline `access-tree` тоже требуют maintenance lock;
повторная проверка уже завершённого logical-import берёт lock цели.

**Сбой и продолжение.** Пока не завершены все шаги и проверка целостности,
штамп остаётся старым, поэтому обычный запуск сервера продолжит отказывать.
При сбое оставь `format_migration.journal` на месте и повтори команду тем же
бинарником и той же цепочкой модулей. Снова укажи исходный pre-migration backup
через `--from-backup`: он должен оставаться в freshness window и проходить gate.
Журнал ограничен 1 MiB, сверяет эпохи, версию бинарника и список модулей.
`step_started` без `step_finished` ведёт к повтору шага; оборванный конечный
фрагмент отбрасывается перед append. Ошибка в середине, несовпавшая цепочка
или другая версия бинарника не возобновляются: восстанови исходный backup.
Не снимай backup частично изменённых данных и не редактируй/удаляй журнал.
Штамп записывается после шагов и проверки `wire_tables.mpack`; затем пишется
`chain_finished`, так что ошибка записи финальной записи журнала может оставить
уже продвинутый штамп. Проверь состояние журнала и штампа; при несогласованности
восстанови исходный backup.

Проверка целостности перед записью нового штампа ограничена существующим
read-only `TablesRegistry::open`: она декодирует `wire_tables.mpack`; отсутствие
или пустое содержимое реестра допускается. Это не проверка здоровья таблиц,
индексов или WAL и не полный integrity scan. Переиспользовать `doctor` до
обновления штампа нельзя: старую эпоху блокирует format gate, а сам `doctor`
открывает engine. После успешной миграции отдельно запусти `doctor`.

**Откат — только восстановление.** In-place отката формата нет. Останови
сервер, восстанови снимок, снятый до начала миграции, например
`shamir-server --config db.ktav restore --from /backups/YYYYMMDD_HHMMSS`,
затем используй старый бинарник, соответствующий восстановленной эпохе.
Restore переносит штамп вместе со снимком; восстановленный старый формат при
необходимости снова потребует явной format migration.

Если обновление на месте невозможно, запасной путь R3 — логический export
старым бинарником и import новым; см. раздел «Logical dump: offline export
and import» ниже.

**Windows:** directory-flush для штампа отсутствует; при потере питания последняя запись может потеряться, поэтому соблюдай backup-процедуру.

**Backup/restore и штамп.** `backup` копирует `format.stamp` байт-в-байт
(он входит в манифест с SHA-256), `restore` переносит его вместе со снимком
и сам штамп не пишет. `cache/` — производные данные: он исключён из штампа
и snapshot.

**Референсная фикстура совместимости.** `reference_epoch_1` записана
релизным бинарником эпохи 1; генератор — `scripts/runners/make_reference_datadir.py`.
`tests/misc/reference_compat.rs` проверяет штамп, байт-в-байт неизменный no-op
`format-migrate` и открытие свежим сервером с содержимым/WAL recovery.
Тест сравнивает semantic view свежей генерации с закоммиченной, только если
задан `SHAMIR_REFERENCE_FRESH_DIR`; проверяется семантический view, а не
`call_signature` напрямую. Workflow `reference-datadir.yml` генерирует артефакт
по dispatch или изменению генератора/workflow и не включён в merge gate CI.
Поэтому не утверждается, что каждый CI прогон пересоздаёт фикстуру или что
реальный переход старой эпохи уже проверен: при текущих BASE=CURRENT тест
фиксирует no-op.

## Logical dump: offline export and import

Логический дамп — это переносимый interchange-артефакт, а не физический backup:
он хранит логическую схему и выбранное состояние одной базы в каноническом
named-MessagePack стриме с контрольными суммами. Это плоскость для переноса
между машинами и для fallback «старый бинарник export → новый бинарник import»,
когда in-place format migration невозможна и новый импортёр поддерживает
формат и содержимое дампа. История, удалённые записи,
replication-конфигурация (`profiles`/`publications`/`subscriptions`) и
учётные данные сервера не переносятся. Сами записи могут содержать секреты.
Импортированная база получает новую, независимую lineage.

**Stored shapes, не исходные типы.** Целое больше `i64::MAX` (до `u64::MAX`)
хранится числом и выгружается с тегом `big`. `Dec` и прочие `Big` Storage codec
сохраняет как строки, а `Set` как список, поэтому дамп фиксирует то, что реально
хранится: сохранённая строка возвращается как `str`, сохранённый список — как
`list` (рекурсивно внутри вложенных map/list).
Импорт заново кодирует записи, не копирует байты хранилища.
Декодер понимает и `dec`, `big`, `set`, но если при сохранении тип меняется,
проверка после загрузки может отклонить результат.

**Конфигурация буфера.** Сохранённая конфигурация буфера таблицы переносится
с полями `ttl_ms`, `max_bytes` и `max_entries`; у таблицы без неё на цели
конфигурации тоже нет. Содержимое буфера пересоздаётся при импорте. `ttl_ms` — настройка буфера, а не срок жизни
записи: per-record expiry в системе нет, сроки не переводятся и записи как
«истёкшие» не отбрасываются. Поле `buffer_settings` появляется в дампе, только
когда одного `ttl_ms` недостаточно; без него сохраняется прежнее кодирование буфера.

**Retention.** Политика хранения истории таблицы переносится в её конфигурации и
задаётся на цели до загрузки записей; у таблицы без заданной политики поля в
дампе нет. Сами версии истории не переносятся. Физический backup и restore
сохраняют и политику, и историю.

### logical-export

Offline-команда: сервер не запускается, `data_dir` берётся из `--config` и
открывается с эксклюзивной блокировкой (recovery завершается до freeze).

```bash
shamir-server --config db.ktav logical-export --db app --output /backup/app.dump
# сужение области видимости:
shamir-server --config db.ktav logical-export --db app --repo archive --output /backup/archive.dump
shamir-server --config db.ktav logical-export --db app --repo archive --table events --output /backup/events.dump
# только определения (без записей):
shamir-server --config db.ktav logical-export --db app --schema-only --output /backup/app-schema.dump
```

| Flag | Meaning |
|---|---|
| `--db <name>` | Обязательный. Имя базы; внутренняя `__system__` запрещена. |
| `--output <path>` | Обязательный. Путь артефакта; этапные файлы пишутся рядом и публикуются атомарно после проверки. |
| `--repo <name>` | Только указанный repository (по умолчанию — все). |
| `--table <name>` | Требует `--repo`. Только указанная таблица. |
| `--schema-only` | Опустить секцию записей; все выбранные определения и все консервативные ограничения всё равно проверяются. |
| `--include-artifacts` | Зарезервировано; всегда явный отказ («guest functions/modules are not implemented»), никогда не принимается молча. |

Экспорт выполняется под maintenance-freeze: после холодной инициализации и
проверки каталога/движка захватывается snapshot-читатель, страницы пишутся через
ограниченный внешний merge sort (порции сортируются в памяти по raw key bytes и сливаются
через временные файлы), затем файл sync'ается, закрывается, полностью верифицируется и только
потом атомарно публикуется (same-volume no-replace commit). Незавершённые
этапные файлы при ошибке/отмене удаляются по возможности. Если после успешной публикации
Unix directory fsync упал с ошибкой, команда сообщает «published a verified
artifact … final file retained» — это durability-ошибка с готовым файлом, не
неизданная попытка: не удаляй и не blindly повторяй.

Итоговая строка пишется на stdout с проверкой записи и flush (как пакетный
`shell`). Если доставить её не удалось (перенаправленный stdout ушёл в
закрытый канал или заполненный том), команда завершается с кодом **1**, а на
stderr (best-effort) сообщает, что экспорт уже завершён и артефакт опубликован
по `--output` — это ошибка доставки отчёта, а не сбой остановки: код 70
означает только нештатную остановку сервера.

### logical-import

Импортирует проверенный дамп в **новый** серверный data directory: цель должна
отсутствовать или быть пустой; слияние и перезапись невозможны.

```bash
shamir-server --config new.ktav logical-import --input /backup/app.dump --target /data/restored
# переименовать базу во всех ссылках:
shamir-server --config new.ktav logical-import --input /backup/app.dump --target /data/restored --as-db app2
# требовать schema-only артефакт (зеркалит экспортный --schema-only):
shamir-server --config new.ktav logical-import --input /backup/app-schema.dump --target /data/restored --schema-only
```

| Flag | Meaning |
|---|---|
| `--input <path>` | Обязательный. Путь артефакта. |
| `--target <dir>` | Обязательный. Новый data directory: отсутствующий или пустой. |
| `--schema-only` | Принимать (и только) schema-only артефакт; несовпадение scope — отказ. |
| `--as-db <name>` | Переименовать импортируемую базу во всех ссылках: имя `DatabaseItem`, scope записей, ACL resource refs и строки владения в каталоге. |

Отмена — через процессный сигнал (Ctrl-C), отдельного флага нет: операция
join'ится, а не отсоединяется; отмена не гарантирует удаления этапа и не
откатывает публикацию (см. ниже). Прогресс — на stderr, итог — на stdout.
Итоговая строка пишется с проверкой записи и flush; при неудачной доставке
(закрытый канал, заполненный том) команда завершается с кодом **1** и
сообщает на stderr (best-effort), что импорт уже завершён, а результат
опубликован в `--target` — публикация от этого не отменяется, и код 70
(нештатная остановка) здесь не используется.

### Security: идентичности и ACL

В дамп попадают только логические имена владельцев и их kind, никогда —
учётные данные: salt/stored/server key/KDF-параметры, ticket-счётчики,
roles, superuser/replicator-состояние и user ID не экспортируются. Импортированные
identity создаются **disabled и passwordless** (`insert_disabled_import`):
авторизация для них закрыта, как для неизвестного пользователя, но имя
резолвится для маппинга владения. Права никому не выдаются неявно: ни grants,
ни administrator-статус. Системное владение остаётся null — требует явного
решения оператора, а не молчаливой привилегии. ACL-владелец, которого нет среди
экспортированных identity, — типизированный отказ, никогда молчаливый `System`
grant. Уже существующие chown/chgrp работают с импортированными владельцами как
обычно.

### Настройки доступа: что переносится

Переносятся, восстанавливаются и проверяются после загрузки:

* владелец и mode базы, каждого repository и каждой таблицы из области дампа;
* записи `root://`, `fn://` и `compiler://`, изменённые через
  `chmod`/`chown`/`chgrp` (для `root://` на проводе ссылки нет: запись появляется
  только через встраиваемый API). Они серверные и входят в дамп любой базы, в том
  числе суженный `--repo`/`--table`; нетронутые записи не переносятся, действуют
  значения по умолчанию.

В итоговой строке `logical-import` список `access settings [...]` показывает
только перенесённые `root://`, `fn://` и `compiler://`. Пустой список не означает,
что владельцы и mode базы, репозиториев и таблиц не восстановлены.

Настройка, которую нельзя восстановить как есть (группа, `root://` с владельцем
без бита execute, mode больше `7777`, повтор записи), — отказ импорта в preflight,
до создания этапа, но уже под lock. Экспорт отказывает на сохранённой записи `activity://`
и на любой другой настройке доступа, для которой нет переноса.

Не переносится намеренно (каждый экспорт перечисляет это в своём логе строкой
`logical-export not exported by design: ...`): учётные данные, роли и
superuser-флаги (владельцы идут как disabled identity, остальные пользователи не
идут вовсе), replication profiles/publications/subscriptions, история записей,
время создания и identity базы, счётчик id групп. Журнал миграций схемы:
live-экспорт отказывает, офлайн-экспорт не переносит его и пишет об этом в лог.

Импортируйте той же или более новой совместимой версией. Старый импортёр
до поддержки настроек доступа не восстанавливает `root://` и mode (создаёт
объекты с `0700`) и отклоняет дамп с `fn://` или `compiler://`. Импортёры без
поддержки retention или `buffer_settings` отклоняют дампы с этими полями.
При повторе современный импортёр откажет, если настройки цели отличаются
от артефакта.

### Шифрование дампа и онлайн-экспорта своими средствами

Сервер не шифрует ни дамп, ни онлайн-экспорт (так же, как копии: см. «Шифрование
копий своими средствами»); за шифрование отвечает оператор. Артефакт — один файл
с контрольными суммами, поэтому шифруйте его целиком средствами вне сервера,
например `age` или `gpg`, а шифртекст храните отдельно от ключей:

```bash
age -r <публичный-ключ> -o app.dump.age app.dump
age -d -i <файл-ключа> -o app.dump app.dump.age
```

* Шифруйте только **опубликованный** артефакт: файл по пути `--output`
  (офлайн-экспорт, успешно завершённая команда) или файл с opaque-именем в
  `export_root` после терминальной фазы `done` задания.
* Этапные файлы и каталоги (`.shamir-export-` + 6 символов в `export_root`,
  этапные файлы рядом с `--output`) не шифруйте и не копируйте: это
  незавершённая работа сервера, очистка может не завершиться.
* Не правьте байты артефакта и не перепаковывайте его: контрольные суммы выявляют
  повреждение, но не подтверждают происхождение файла.
* Перед `logical-import` расшифруйте файл в приватный каталог (права только
  владельца) и укажите его в `--input`; после импорта удалите расшифрованную
  копию.
* Усечённый файл или файл с неверной контрольной суммой импорт отклоняет
  в preflight, уже под lock: цель не публикуется. Отдельной
  CLI-проверки дампа нет (см. «Verify-only workflow»), проверкой служит сам
  импорт.

### Что отказывается сегодня и почему

Fail-closed: неподдерживаемое содержимое вызывает отказ экспорта/импорта,
никогда не пропускается молча и не превращается в «пустой успех».

* **Индексы** всех семейств (regular/unique, sorted, full-text, functional,
  vector) — дескрипторы не реализованы; данные/определения не теряются молча.
* **Схемы таблиц** (stored schemas, schema validators, transforms, FK-биндинги) —
  некорневые `schema_version`/`schema` не переносятся.
* **Функции, validators, function folders** — любая строка этих семейств в
  глобальном каталоге вызывает отказ даже если выбранная база на них не
  ссылается: анализ замыкания ссылок — будущая работа.
* **Группы** — group identities, membership, group ACL и расширенные grants —
  будущая работа; group-метаданные в repository/table/ACL-элементах — отказ.
* **Неизвестные настройки доступа** (в том числе `activity://`) — отказ.
* **Guest modules** — `--include-artifacts` всегда отказ; артефакт с
  guest-artifact scope на импорте отклоняется.
* Также отказываются: in-memory/hybrid repositories, non-default durability
  overrides, quarantined
  (`resync_required`) и rename-in-doubt repositories, application-schema
  version в заголовке артефакта, required features, unknown поля каталога.
* Импорт отклоняет raw key, повторяющий ключ предыдущей записи той же таблицы.
* Импорт также отклоняет ключи, не строго возрастающие внутри одной таблицы:
  порядок является частью канонического формата дампа.

### Ограничения и бюджеты

Это ограничения формата, не результаты измерений. Фрейм ≤ 16 MiB, агрегированные метаданные ≤ 64 MiB,
артефакт ≤ 1 TiB (файловый preflight отвергает превышение до чтения), глубина
вложенности 64, до 65 536 элементов на контейнер (один `List`/`Set`/`Map` или
инвентарь секции). Дополнительные scope-лимиты: 8 MiB суммарно на кодирование выбранных
определений базы, репозиториев и таблиц, до 4096 ACL и identity, до 1024 байт на логическое имя,
2048 узлов / 512 KiB на запись (ключ/бинарные байты), 1 MiB на сортировочную
запись. Бюджеты проверок CI для 64 MiB: export и verify — по 60 с,
import вместе с валидацией — 240 с. Для 1 GiB — по 600 с на операцию,
для import — 2,5 времени export того же прогона, если это больше
(при `SHAMIR_LOGICAL_DUMP_LARGE=1`). Это не гарантия времени или RSS.

### Lock, stage и восстановление после сбоя (import)

Всё держится **рядом с целью**, не внутри неё — публикация это один same-volume
rename на отсутствующее имя:

* `<target>.import.lock` — эксклюзивный create-new lock. Драйвер берёт его
  до своих проверок цели и держит до возврата. На Unix CLI под root ещё
  до этого осматривает путь и содержимое цели для выбора учётной записи.
  Существующий lock (конкурентный или от
  сбойнувшей попытки) — типизированный отказ. Снимай его только убедившись,
  что процесс-владелец мёртв; не обходи проверку.
* `<parent>/.logical-import-<target-digest>-<random>/` — этапный каталог
  рядом с целью (имя включает сокращённый SHA-256 имени цели и случайный
  суффикс). Устаревший этап удаляется только под удерживаемым lock, перед
  созданием нового этапа; sidecar `.owner` связывает этап с целью.

При ошибке или отмене до публикации этап может остаться: например, если
хранилище не закрылось, очистка не удалась или rename не прошёл. Перед новым
этапом импорт убирает каталоги с подходящей меткой и пустые без метки.
Чужие или нечитаемые метки и непустые каталоги без метки оставляет оператору.
Загрузка начинается заново, не с последней записи.

Порядок: загрузка, flush всех буферов (включая TTL), закрытие движка,
повторное открытие и проверка, запись receipt, затем rename. На Windows
transient sharing-ошибки допускают ограниченный повтор rename; появление
цели прекращает повторы.

Если после rename не удался sync родительского каталога
(`PublishedButNotDurable`), цель уже опубликована. Не удаляйте её.
Повторите импорт с тем же файлом и параметрами: после проверки цели на Unix
импорт снова пробует sync родителя. Ошибка может повториться; вне Unix
этот шаг пропускается. Само наличие цели не гарантирует сохранности после сбоя.

### Idempotent retry и receipts

Успешный импорт кладёт в опубликованный каталог
`.logical-import-receipt.json`: SHA-256 всего артефакта, имя исходной базы,
эффективное имя (после `--as-db`), `schema_only`, format epoch, generator.
Повторный запуск против уже импортированной цели принимается идемпотентно
**только** при совпадении digest и всех effective options **и** при
прохождении integrity check (format stamp текущей эпохи, движок переоткрывается,
проверяются определения, права, число и сводный digest записей по таблицам).
Любое несовпадение — типизированный отказ; перезаписи нет. Пока на этой цели
работает сервер или обслуживание, повтор отказывает: сначала остановите их.
Непустая цель без receipt'а или с повреждённым receipt'ом —
отказ, а не «переимпорт». Обычная цель для повторной попытки — crash/power-loss
после публикации, но до того, как успех был сообщён оператору.

### Verify-only workflow

Отдельной CLI-подкоманды верификации логического дампа сегодня нет — верификатор
живёт в библиотеке: `shamir_sync::replication_seed::verify_dump_file(path)`
проверяет magic, версию, required features, каноничность кодирования, лимиты,
контрольные суммы фреймов/секций, счётчики, trailer prefix digest и EOF **без
открытия базы**. Экспорт всегда верифицирует артефакт до публикации; импорт
прогоняет полный verify pass в preflight под lock до создания этапа. Для
операторской проверки артефакта используй это API (или дождись CLI-обёртки):
коррупция, усечение, trailing bytes, несовпадение инвентаря — отказ до
какой-либо публикации.

### Пример запроса (builder, не wire-JSON)

Проверка результата после импорта — обычным клиентом и query builder'ом
(builder-примеры не являются спецификацией wire-протокола; никакого ручного
serde_json):

```ts
const app2 = client.db('app2');                // после --as-db
const repos = await app2.run(ddl.listRepos());
const tables = await app2.run(ddl.listTables({ repo: 'archive' }));
const described = await app2.run(ddl.describeRepo('archive'));
```

### Online export job: экспорт на живом сервере

Онлайн-задание создаёт согласованный снимок работающей базы в том же
переносимом формате, что и `logical-export`. Сервер включает запуск только
в обычном режиме **ReadWrite**, с настроенным приватным `security.export_root`.
Когда онлайн-запуск недоступен, используйте офлайн-команду с эксклюзивным
владением каталогом данных.

**Конфигурация: `security.export_root`.** Сервер проверяет и открывает
настроенный корень при загрузке.
В Ktav-конфиге секция `security` содержит ключ `export_root` — абсолютный путь к
owner-private каталогу артефактов:

* путь **абсолютный**; родительский каталог должен существовать, создаётся
  не более одного недостающего листа — и только через secure-хелпер
  (owner-only права, Windows DACL «только текущий пользователь»);
* каталог не может быть **внутри** `data_dir`, быть самим `data_dir` или его
  **предком** (корень очистки никогда не накрывает каталог данных); leaf не
  может быть symlink/reparse point — проверки идут по каноническим путям;
* при старте сервер берёт **эксклюзивный lock-файл**
  `.shamir-export-root.lock` внутри корня: второй процесс на том же корне
  не может использовать этот экспортный корень (ошибка занятости), а
  устаревшие этапные каталоги сбойнувших заданий удаляются при загрузке —
  **только** имена вида `.shamir-export-` + ровно 6 ASCII-алфаномерных
  символов; финальные артефакты, lock-файл и посторонние файлы не трогаются.

Отказ «не там» зависит от того, установлен ли сервис задания при загрузке.
На сервере **без настроенного корня** `security.export_root` сервиса нет
вовсе, и все три операции отказывают одним стабильным кодом
`online_export_not_configured` (конфигурация клиенту не раскрывается; по
проводу это код `unsupported_operation`).
При настроенном корне корректный `StartExport` от SCRAM-суперпользователя
возвращает `online_export_unavailable` в режиме только для чтения или если
транспорт не позволяет привязать отмену к времени жизни соединения. Если запуск отключён
на сервере при настроенном корне, `ExportStatus` и `CancelExport` не находят
видимого задания (`online_export_not_found`).

**Maintenance gate.** Runner заранее прогревает
выбранную область, затем общий gate дожидается уже допущенных изменений и
задерживает записи, DDL, изменения идентичностей и ACL и применение репликации.
Очередь записей ограничена: при перегрузке возможен `server_busy`. Фоновое
обслуживание может пропустить запуск, а запуск backup — получить отказ.
Чтения продолжаются, но холодное открытие, требующее допуска на запись,
ждёт освобождения gate.
На drain и работу writer действует общий дедлайн **590 с** внутри потолка
**600 с**. При исчерпании бюджета задание сворачивается с `timed_out`,
если артефакт ещё не опубликован. Синхронный системный вызов нельзя прервать:
если он завис, gate может оставаться занятым и после 600 с, до возврата вызова.
Внутренний фоновый сброс и вытеснение буфера хранилища по таймеру gate не
останавливает: заморозка охватывает перечисленные операции, но не этот
внутренний источник.

**Протокол.** Операции — `StartExport` / `ExportStatus` / `CancelExport`;
валидна **ровно одна** форма: standalone, нетранзакционный, top-level батч
с одной операцией. У `StartExport` поле `database` должно совпадать с базой
в конверте запроса; у `ExportStatus` и `CancelExport` своего поля базы нет.
Неверная форма даёт атомарный отказ `online_export_invalid_form`. Требуется
SCRAM-сессия суперюзера. Runner сверяет полномочия суперюзера с текущим
каталогом и проверяет `Read` и `Manage` обычного `Actor` на включённых базе,
репозиториях и таблицах — до freeze и повторно под freeze. Для `root://`, `fn://` и `compiler://`
достаточно проверки суперюзера; отдельных проверок Read/Manage нет.
Неявные настройки по умолчанию в дамп не записываются.

**Квитанции и отмена.** `ExportStartReceipt`
возвращает `export_id`. `ExportStatusReceipt` содержит тот же идентификатор,
фазу (`WaitingForGate`, `Exporting`, `Verifying`, `Done`, `Failed`, `Cancelled`),
счётчики `sections`, `items`, `bytes`, имя артефакта только при `Done` и
типизированную причину только при `Failed`. Статус и отмена доступны только
сессии-владельцу на той же базе. Реестр хранит одно текущее или последнее
задание до следующего принятого старта. Разрыв соединения, вытеснение сессии
из реестра сессий (eviction) и остановка сервера сигнализируют отмену.
Остановка сервера ограниченно ждёт обе очереди задания: и фазу подготовки старта
(слот подготовки занят с момента приёма запроса до резервации в реестре —
авторизация и прогрев идут под ним), и работающий worker, прежде чем
сбрасывать репозитории.
`ExportCancelReceipt` с `cancelled = true` подтверждает сигнал, а не завершение:
терминальную фазу проверяют через `ExportStatus`. До входа в окно публикации отмена
сворачивает задание, освобождает gate и по возможности удаляет этап; опубликованный файл
не отзывается. При потерянном ответе на старт проверяйте `ExportStatus` в той же
сессии, не повторяйте `StartExport` вслепую. Устаревший или пустой ответ
(`Done` прежнего задания, `online_export_not_found`) ничего не решает: старт
мог быть ещё в подготовке и не занять слот. Пока живо любое задание, новый
старт получает `online_export_already_running`.

**Область экспорта.** Вся база, `repo` или `repo` + `table` (`table` без `repo`
отклоняется); `schema_only` исключает записи, но не проверки. `include_artifacts`
отклоняется: guest-артефакты не поддерживаются.

**Артефакт.** Сервер пишет во временном каталоге
внутри `export_root`, полностью проверяет файл тем же верификатором, что и
офлайн-экспорт, затем публикует его атомарным переименованием без замены
существующего файла (no-replace rename). Это поддерживается на Linux, macOS
и Windows; на остальных платформах публикация завершается отказом.
Сбой или отмена до публикации удаляют этап по возможности (сбой удаления не
сообщается, остаток убирает очистка устаревших этапов при открытии корня
экспорта); ошибка синхронизации каталога
после переименования оставляет готовый верифицированный артефакт — проверьте
его, не повторяйте старт вслепую. Сервер **никогда не
передаёт артефакты по протоколу** и не принимает путей: путь артефакта
задаётся только конфигом `export_root`, задание возвращает лишь **opaque
имя** (`timestamp + process sequence`, без пользовательских строк);
забирает и удаляет артефакт оператор. В статусах и ошибках нет ни путей вне
имени корня, ни секретов, ни peer-текста — только фиксированные строки и
замкнутый набор типизированных причин.

В интерактивном режиме сессия сохраняется между командами: `start` возвращает квитанцию, а `status` и `cancel` управляют заданием только в той же сессии. В пакетном режиме `start` удерживает соединение и раз в секунду опрашивает статус (не более 55 секунд), затем печатает одну JSON-запись с терминальным состоянием. Общий срок в 55 секунд делят запуск и все запросы статуса; между опросами пауза в одну секунду, поэтому и медленный успешный запрос статуса, и пауза могут вывести вызов за срок (код 7). Ошибка самого запроса статуса завершает вызов сразу и данных о задании не содержит. Терминальное состояние задания — успешный результат оболочки (код 0): `data.phase` принимает значения `done` (с меткой `artifact_name`), `failed` (с причиной в `failure`) или `cancelled`, а код 0 при `failed` не означает, что артефакт есть. Пакетные `status` и `cancel` отклоняются до отправки запроса: код `export_session_only`, код завершения 1, `op: null`. Каждый пакетный вызов открывает отдельную сессию; задание принадлежит сессии, в которой его запустили. Если за 55 секунд терминального состояния нет, процесс завершается с типизированным таймаут-исходом (код 7), а задание получает сигнал отмены вместе с соединением. При принудительном завершении процесса соединение закрывается, и сервер подаёт заданию сигнал отмены; код 7 не доказывает отсутствие артефакта: задание, уже вошедшее в окно публикации, может опубликовать артефакт. Сессия помнит базу задания, запущенного в ней: интерактивные `status` и `cancel` адресуют именно её; пока задание в сессии не запущено, они используют базу маршрутизации профиля. Идентификатора для управления заданием из другой сессии нет. Сервер не передаёт файл по протоколу: оператор получает его вне оболочки.

```sh
# Команды внутри одной интерактивной сессии:
export online start billing --yes
export online status
export online cancel --yes

# Один batch-вызов; ожидает терминального статуса:
shamir-server shell --profile prod --secret-prompt -- export online start billing --yes
```

Коды сервера: на проводе `online_export_invalid_form` и `online_export_invalid_scope`
становятся `Validation`, `online_export_unsupported` — `UnsupportedOperation`.

| Код | Когда |
|---|---|
| `permission_denied` | Не SCRAM-сессия или не суперюзер (проверяется до всего остального). |
| `online_export_not_configured` | Экспортный корень не настроен (по проводу — `unsupported_operation`). |
| `online_export_invalid_form` | Не standalone/нетранзакционный/одно-операционный батч или несовпадение `database` с конвертом. |
| `online_export_already_running` | На сервере уже живёт задание (любой владелец), уже поднят freeze intent или другой старт ещё в фазе подготовки (слот подготовки занят до резервации задания в реестре). |
| `export_scope_denied` | Текущее состояние каталога не подтверждает суперюзера или включённый объект не прошёл Read/Manage ACL. |
| `online_export_invalid_scope` | Некорректный scope: пустые/чрезмерные имена, `table` без `repo`, `__system__`, неразрешённые имена. |
| `online_export_unsupported` | Опции/инвентарь вне возможностей формата этой фазы (в т.ч. `include_artifacts`). |
| `online_export_scope_unavailable` | Scope временно неэкспортируем (карантин `resync_required`, rename in doubt) или ошибка чтения каталога при прогреве. |
| `online_export_not_found` | У этой сессии на этой базе нет видимого задания (status/cancel). |
| `online_export_unavailable` | Запуск отключён при настроенном корне либо транспорт не позволяет привязать отмену к соединению. |
| `server_shutting_down` | Сервер выключается; задание не принимается. |

Для запущенного задания терминальные причины в статусе — замкнутый набор:
`timed_out` (исчерпан бюджет времени), `unsupported_content`, `io` (ошибка I/O),
`verification` (файл не прошёл проверку), `internal`.

К онлайн-заданию применяются перечисленные выше ограничения формата, в том
числе отказ для функций и их исходников. Дополнительно live-экспорт явно
отклоняет **любую строку журнала миграций схемы на всём сервере**, даже вне
выбранной базы. Изменённые `root://`, `fn://` и `compiler://` переносят и live-,
и офлайн-экспорт (см. «Настройки доступа: что переносится»). Права на эти три
записи даёт само требование суперюзера: ужесточение корня или `fn://` не делает
базу неэкспортируемой. На базе, repository и таблицах области Read/Manage
проверяются по ACL: объект, переданный через `chown` другому пользователю,
даёт `export_scope_denied`; используйте офлайн-экспорт.
Режима data-only нет; импорт только офлайн в новый или пустой каталог,
без слияния или перезаписи.

Из консервативных отказов снят один: таблица с **успешно завершённым
переименованием** экспортируется (провенанс `rename_from` /
`rename_from_store_id` валидируется и в дамп не попадает — portable-элемент
несёт только текущее имя). Переименование **in doubt** по-прежнему
отказывается, как и раньше.

## 9. Capacity planning

Измеряйте память процесса, сессий и соединений и задержки на своей нагрузке.
Фиксированной оценки на сессию или соединение нет (см.
`docs/dev-artifacts/ops/CAPACITY_PLANNING.md`).

| Подсистема | Память |
|---|---|
| Argon2id KDF working set (гейт создания пользователей, сервер) | `argon2_concurrent_max × kdf_defaults.memory_kb` КиБ до накладных расходов. Без явного лимита при параметрах базового профиля это 6 × 128 МиБ = 768 МиБ при `MemoryMax=4G` в поставляемом unit. Явное значение сохраняется. Это не гарантия, что RSS уложится в лимит службы. Пароли и task state ожидающих допущенных задач, стеки потоков-ожидателей, память процесса, bootstrap и bootstrap-token rotation, outbound SCRAM фолловера и SQL `argon2id` учитываются отдельно. |

Время Argon2id при создании пользователя зависит от `kdf_defaults` и оборудования.

## 10. Prometheus + Grafana

Пример из `deploy/README.md` для локального Prometheus (адрес заменён):

```yaml
scrape_configs:
  - job_name: shamir-db
    static_configs:
      - targets: ['127.0.0.1:9090']
```

Загрузите `deploy/alerts/shamir.rules.yml` и `deploy/alerts/shamir-backup.rules.yml` через `rule_files`, запустите `promtool check rules` и reload Prometheus. Backup freshness остаётся только в backup rules, без дублирования. Импортируйте `deploy/grafana/shamir-dashboard.json` или provision через dashboard provider; задайте datasource и фильтры `db`/`repo` (schema v39). Host-level filesystem alerts настраивайте через node_exporter: ShamirDB не экспортирует метрику свободного места файловой системы.

Пороги ниже — стартовые значения; они дают время на кратковременные всплески или выявляют существенный backlog, их следует подстроить под рабочую нагрузку и retention.

| Алерт | Порог | for | severity | Почему такое стартовое значение |
|---|---|---|---|---|
| ShamirInternerRepoNearCap | `shamir_interner_repo_*`: число имён или байты UTF-8 `≥80%` соответствующего ненулевого лимита | 0m | warning | Новые имена могут стать недоступны всем таблицам этого репозитория. |
| ShamirInternerProcessNearCap | `shamir_interner_process_*`: число имён или логические байты `≥80%` соответствующего ненулевого лимита | 0m | warning | Сравните расход по репозиториям: общий лимит действует на весь процесс, не на RSS. |
| ShamirWalTruncationBacklog | `>10000` версий | 10m | warning | Выявляет значимый backlog, не реагируя на короткое отставание truncate. |
| ShamirWalGrowth | `>10485760` байт/с и `>10000` версий lag | 10m | warning | Одновременно требует быстрого роста WAL и накопления backlog, снижая шум штатной записи. |
| ShamirReplicaLagVersions | `>1000` версий | 5m | warning | Отделяет заметное отставание от кратковременной разницы потока. |
| ShamirReplicaReceiptAge | `>300` секунд и lag `>0` | 5m | warning | Возраст receipt один не тревожит при healthy-idle; требуется и ненулевое отставание. |
| ShamirQueryErrorGrowth | любое увеличение за 15m, кроме `tx_conflict`, `version_conflict` и `other` | 5m | warning | Обычные конфликты параллельных транзакций не ошибка сервера; остальное заслуживает проверки. |
| ShamirGateBlockerStuck | возраст blocker `>300` секунд | 5m | warning | Долгоживущий blocker важен и без ожидающих ACK, поэтому сигнал независим от waiters. |
| ShamirVisibilityBlocked | blocker `>300` секунд и waiters `>0` | 5m | warning | Подтверждает, что старый blocker уже удерживает клиентов. |
| ShamirVisibilityPendingTimeout | любое увеличение timeout за 15m | 1m | warning | Одного timeout достаточно: окно держит его видимым. |
| ShamirVisibilityReopenRequired | `shamir_gate_requires_reopen == 1` | 1m | critical | Состояние держится до повторного открытия репозитория, всё это время записи отклоняются. |
| ShamirVisibilityReadWaitTimeouts | любое увеличение за 15m | 1m | warning | Таймауты чтения видимости не ожидаются в штатном режиме. |
| ShamirVisibilityReconciliationLoop | `>5` pending_timeout за 15m | 10m | warning | Порог отделяет повторяющиеся ошибки reconciliation от одиночного сбоя. |
| ShamirAuthenticationAnomaly | `>1` отказа/с за 5m (`bad_proof` или `locked_out` по отдельности) | 5m | warning | Выявляет устойчивый поток ошибок, не единичную ошибку пользователя. |
| ShamirReplicationIdentityMismatch | счётчик `>0` с запуска сервера | 1m | critical | После первого несовпадения подписка останавливается, второго прироста не будет. |
| ShamirArgon2Refusals | rate `>0`/с | 5m | warning | Устойчивые отказы admission заметны без тревоги на краткий отказ. |
| ShamirConnectionSaturation | любое увеличение за 5m | 2m | warning | Фактический отказ подключения подтверждает насыщение лимита; короткий for помогает быстро реагировать. |
| ShamirPostAuthRateLimit | любое увеличение за 15m | 1m | warning | Клиент получил отказ; окно держит событие видимым. |
| ShamirResponseBudgetWaiters | waiters `>0` | 5m | warning | Ожидание должно быть устойчивым, чтобы исключить краткий contention. |
| ShamirResponseBudgetNearCap | used/cap `>90%` | 5m | warning | Запас менее 10% — ранний сигнал давления до явного ожидания. |
| ShamirActiveRequestsGrowth | `>100` запросов и рост `>0.1`/с | 10m | warning | Сочетает существенный абсолютный уровень и длительный рост, исключая небольшой всплеск. |
| ShamirDown | `up{job="shamir-db"} == 0` | 2m | critical | Scrape не удался. Имя job должно совпадать с вашей конфигурацией scrape. |
| ShamirWalSyncErrors | любое увеличение за 15m | 1m | critical | Ошибка fsync журнала ставит под угрозу подтверждённые записи. |
| ShamirJournalRetentionRefusals | любое увеличение за 15m | 1m | critical | Записи уже отклоняются. |
| ShamirJournalCheckpointFailures | любое увеличение за 30m | 1m | warning | Сегменты журнала остаются на диске. |
| ShamirDegradedIndexes | `>0` | 10m | warning | Запросы идут просмотром таблицы. |
| ShamirReplicationStreamDown | состояние `backing_off` или `stopped` | 5m | warning | При обрыве связи отставание не растёт, поэтому виден только поток. |
| ShamirReplicationResyncRequired | счётчик `>0` с запуска сервера | 1m | critical | Счётчик не показывает, снят ли карантин. Проверьте подписку. |
| ShamirAuditEventsLost | любое увеличение за 15m | 1m | critical | После отказа хранилища audit-log не пишется до перезапуска; проверить место и ошибки append. |
| ShamirPerAddressConnectionLimit | любое увеличение за 5m | 2m | warning | Прокси/NAT делят адрес; проверить `max_active_connections_per_ip`. |

Ни одно правило файла не читает timestamp-серию напрямую, а `BackupStale` в `shamir-backup.rules.yml` защищает нулевой случай.

`shamir.rules.yml` содержит WAL, replica, query, visibility, auth и saturation alerts; конкретные выражения и runbook annotations находятся в самом файле. Backup freshness/failure/retention rules определены только в `shamir-backup.rules.yml`.

## Replica settings

Настройки реплики лежат в блоке `replication` того же файла:

```ktav
replication: {
    replicator_user: replica
    replicator_password: change-me
    ## Имя из сертификата лидера.
    server_name: leader.example.com
    ## SHA-256 открытого ключа лидера, по числовому адресу.
    upstream_pins: {
        192.0.2.10:7331: [
            0000000000000000000000000000000000000000000000000000000000000000
        ]
    }
}
```

- Без `replicator_user` и `replicator_password` подписка не подключается и
  отвечает «no replicator credentials configured».
- Адрес лидера в подписке и в `upstream_pins` только числовой; имя хоста не
  принимается.
- Без пина ключ лидера принимается при первой встрече и запоминается только
  до перезапуска.
- Пароль лежит в файле открытым текстом: ограничьте права на файл.

## Дополнительные настройки и постоянные значения

- `security.tx.max_tx_bytes` — предел данных одной интерактивной транзакции,
  по умолчанию 64 МиБ.
- `listeners[].kdf_override` — параметры KDF одного listener'а вместо
  `kdf_defaults`.
- Переменные окружения: `SHAMIR_PASSWORD` (пароль `access-tree --connect`),
  `SHAMIR_WASM_NO_POOL` (любое значение отключает пул памяти WASM),
  `SHAMIR_VECTOR_SNAPSHOT_DELTA_THRESHOLD` (порог снимка векторного индекса;
  по умолчанию большее из 10000 изменений и 5 % живых векторов, положительное
  значение u64 заменяет порог, ноль и неверные значения игнорируются).
- Не настраивается: простой интерактивной транзакции 30 секунд.

## Что важно знать уже сейчас (дозированно)

* **Установка службы.** `service install` использует текущий бинарник:
  systemd на Linux, launchd на macOS, rc.d на FreeBSD, NetBSD, OpenBSD и
  DragonFly, служба на Windows. На остальных платформах команда отказывает.
* **Observability включена по умолчанию** на `127.0.0.1:9090` (loopback).
  Отключается только явным `addr: ""`; публичный адрес требует
  `allow_public_metrics: true` и внешней аутентификации.
* **Graceful shutdown — bounded.** 30 s deadline и общий бюджет репозиториев
  остаются неизменными. Ошибка flush/clean horizon или истечение deadline —
  unclean shutdown: exit code **70**, один ERROR с именами неуспешных
  репозиториев и счётчик `shutdown_unclean_total`. Clean требует quiesce,
  drain, W = allocation high-water и сохранённого J. При следующем старте
  cold reconciliation восстанавливает выводимые v3 journal events из
  сохранившегося WAL; совпадающие события остаются без изменений,
  для старого события без идентификаторов инкарнаций таблиц сравнение идёт
  без них. Несовпадение или ошибка чтения/декодирования запрещает open. v3 entries
  с event header, из которых не выводится событие, gap не создают. Для
  неизвестных legacy entries или версий с отсутствующими evidence может
  остаться минимальный консервативный gap; уже существующие gap не
  очищаются. Journal и recovery floor flush'ятся до продвижения J к H, а J
  сохраняется до serving. Поэтому сам unclean shutdown не означает
  replication gap или reseed. Дедлайн не гарантирует завершения всех задач
  или немедленного освобождения сокетов.
* **Single-instance guard.** Файловая блокировка (`fs4`) на `data_dir`.
  Два процесса на одних данных → второй не стартует.
* **Logging — non-blocking.** Для stdout переполнение очереди
  — lossy (лучше потерять лог, чем запрос).

## Schema rules: what is stored

For `set_table_schema`, `add_schema_rule` and the `schema` of `create_table`,
the server checks new rules before applying them. A constraint that does not
fit the field type gives `bad_schema` with the field and constraint (on the
wire: `Validation`). Clients and the shell can reject invalid input earlier.

A constraint is accepted on these types only (`required`, `nullable` and
`default` on every type):

| Constraint | Types |
|---|---|
| `min`, `max` | `int`, `f64`, `any` |
| `len`, `min_len`, `max_len` | `string`, `list`, `map`, `any` |
| `unsigned`, `auto_now`, `auto_now_add` | `int`, `any` |
| `array_of` | `list` |
| `format` (`email`, `url`, `uuid`, `date`) | `string`, `any` |
| `compare` | `string`, `int`, `f64`, `bool`, `any` |
| `one_of`, `scalar`, `unique`, `foreign_key` | every type but `null` |

* A path, nested ones too, takes the constraints of its `type`. A union of types
  has no form: use `any`. Under `any` a constraint judges the values of its kind:
  `min` / `max` numbers (big integers included), lengths strings and containers,
  `unsigned` integers. Missing fields are checked for `required`, nulls for
  `nullable`. Only present, non-null values reach `format` and `scalar`.
  `format` refuses non-strings.
* A string has `min_len` / `max_len`; `min` / `max` on it are refused.
* `scalar` calls a registered function on the value. An unknown name or a
  result other than `true` fails validation.
* `compare` refuses a value it cannot order against the other field: an incompatible
  kind, a list or a map. Integers and floats can be compared. An absent field
  is not compared.
* The types `dec` and `set`, also as `array_of`, are refused: a record holds
  neither (a decimal is stored as a string, a set as a list), so such a rule
  could only refuse every value but null. Keep a decimal as a string or as a
  scaled `int`, a set as a `list`.

* `one_of` takes literals: null, booleans, integers up to `u64`, floats,
  strings, binary, lists and maps (shell literal depth up to 32). A map member is compared key
  by key, and its keys are field names: on the wire their field ids, in
  `shamir-client-ts` (`oneOf([{ kind: 'a' }])`) and the shell
  (`"one_of": [{"kind": "a"}]`) names. `shamir-client-ts` refuses a `Date`,
  `Map` or `Set`.
* `one_of: []` is refused: omit `one_of` to allow any value.
* `default` takes a literal (no map), or `$fn` naming a built-in function, with
  its number of arguments, over scalar literals or other such calls. `$param`
  (a parameter lives in one request), `$expr` (not evaluated on a write),
  `$ref`, `$query`, `$cond` and a list holding an expression are refused.
  A default fills a missing top-level field on insert, not an explicit null;
  an insert with `on_conflict` stores the record as sent, without defaults.
  If a computed default fails, the server logs a warning and skips it.
* `min` and `max` are signed 64-bit integers or floats, not NaN. A bound holds
  whether the value is an integer or a float.
* `compare.other` and `foreign_key.ref_field` name fields of the repository.

**Rules stored by an earlier version.** A map member of `one_of` was stored as
null, and a `default` without a stored form was dropped. The server does not
change stored rules. At start it logs a warning naming the table and the field
for every rule whose `one_of` holds null, and for every rule with a constraint,
`one_of` or `default` it would refuse now, with the reason. Such a rule keeps
working as before: bounds and lengths that did not fit the type stay without
effect, while `one_of` is compared whatever the type is, and a `format` on a
field that is not a string refuses every value that is present; an empty
`one_of` allows any value, a `$param` or `$expr` default is not applied.
Two things are judged now that were skipped before: bounds on a big integer in
an `any` field, and `compare` where either value is a big integer, a list or a
map (except on a `list`, `map` or `set` field). Read the rule with
`get_table_schema` and set it again. A null in `one_of` matches no map:
set the rule again if a map was meant; a resumed migration that names the maps
stores them.

* A migration journaled before the upgrade resumes with such rules. A new one is
  refused before anything is journaled; so is an old migration file applied to a
  database that has not run it.
* A replication seed carries the source schema, but its export refuses rules with
  `foreign_key`, `references`, `default`, `transform`, `scalar`, `auto_now` or
  `auto_now_add`. At restart the replica reports the rules of an earlier version,
  as does a physically restored copy.
* A logical import refuses an artifact that carries any schema.

A stored `dec` or `set` rule is reported the same way and keeps refusing every
value but null.

## Integers above `i64::MAX`

Every write stores an integer from `i64::MAX + 1` to `u64::MAX` as a number:
`insert`, `update`, `set`, upsert, `on_conflict`, `for_each` over a query
result, stored procedure writes, cascades, logical import and replication.
Filters, `ORDER BY`, indexes and `unique` read it as that number. A schema type
`int` means a signed 64-bit integer and refuses it; use `any`.

An operand literal has no unsigned form. Rust `lit_u64` sends decimal text;
quote the digits in shell filters (an unquoted integer this large is refused).
A comparison with a stored large integer uses the numeric value of the text.
Writing the text stores a string.

In TypeScript pass a `bigint`, not an unsafe `number`. A direct record write
stores `litU64` as a number. Inside a comparison it becomes decimal text,
even in a nested `$fn` argument or `$cond` branch. Outside comparisons an
oversized operand literal is refused, for example in a `for_each` list or a
schema `default`.

A filter whose bound is such a string can use a sorted index; it answers what a
scan would.

**Data written by an earlier version.**

* `update` and `set`/upsert stored such an integer as a string. So could other
  fields of a row those versions rewrote whole (an update that found the row
  through an index, a cascade), and rows of a replica whose field ids differ
  from its source's. Nothing converts them: the row keeps the string until a
  write replaces the value. An index, a `unique` check and an upsert key take
  the string and the number for two different values, so a unique column may
  already hold both.
* To find the strings, filter the field by the pattern `^[0-9]{19,20}$`
  (`regex` in the builders and the shell). Numbers match no pattern.
  Check each match: keep intentional strings and values
  outside 9223372036854775808–18446744073709551615. Check for an existing
  numeric key, then use `update` by row id with a numeric value.
* A sorted index built before the upgrade has no entry for the numbers it
  skipped. If a column holds integers above `i64::MAX`, drop its sorted index
  and create it again.

**Values in `shamir-client-ts` and the Node package.** A record, filter,
parameter or schema value is a scalar, a `Uint8Array`, an array or a plain
object. A `Date`, `Map`, `Set`, another built-in, an object with `toJSON` or a
class instance without own members is refused before anything is sent; convert
it first (`date.toISOString()`, `Object.fromEntries(map)`, `[...set]`,
`value.toJSON()`). A class instance with enumerable own string keys is sent as those members.
The Rust client takes typed values, and the shell takes JSON.

## Application schema migrations (Rust client)

Schema changes ship as an **ordered, checksummed migration set compiled into
your application**, applied through `shamir_client::schema_migration`. There
is **no down or rollback API** and **no automatic retry**: after any uncertain
apply you ask the server what happened instead of resending. Bodies are built
**only** from the typed DDL builders (`shamir-query-builder`) — hand-written
wire JSON has no canonical form; the server verifies the typed body's checksum.
Version 1 admits **DDL only — no DML**.

```rust
use shamir_client::builder::{ddl, SchemaMigration};
use shamir_client::schema_migration::{
    ApplicationMigrationSet, MigrationError, PrefixCoverage, SchemaMigrationTarget,
    UnknownApplyResolution,
};

let m1 = SchemaMigration::new("add-audit-table", 1, "add audit table")
    .op(ddl::create_table("audit").repo("app").build())? // build() yields a typed BatchOp
    .build()?; // validates against the admitted DDL subset
let m2 = SchemaMigration::new("add-audit-archive", 2, "add audit archive")
    .op(ddl::create_table("audit_archive").repo("app").if_not_exists().build())?
    .build()?;
let set = ApplicationMigrationSet::new(vec![m1, m2])?;
```

`ApplicationMigrationSet::new` is sufficient when bodies have no repository
field paths to canonicalize. For bodies that contain such paths, use
`ApplicationMigrationSet::with_dictionaries(bodies, &dictionaries)`. The
`MigrationDictionaries` value accepts each repository's pinned mapping with
`dictionaries.pin(repo, dictionary)`; construct dictionaries with
`PinnedFieldDictionary::from_pairs`. Each nonzero
`FieldId` must map to its published spelling for every segment of every
nonempty id path, including paths in functional indexes. A missing local mapping
returns `MigrationError::Canonical` before any request is sent.

`ApplicationMigrationSet::new` validates the set **before anything can be
sent**: ordinals contiguous from exactly 1, unique ids, typed errors. A gap or
malformed body is a **local** rejection — zero requests. Each body has
versioned canonical bytes and a SHA-256 checksum (cached by the set); the
server **recomputes** the checksum from the submitted typed body, so an
authored raw-JSON body or a client-reported checksum is never proof. A body
is immutable once applied: changing it changes its checksum — drift, refused
before any apply. Correct a released migration with a new forward migration,
never by editing the old body.

#### Functional indexes in migrations

`create_index` migrations admit functional indexes only with
`index_type = "functional"` and a `functional_op` of exactly
`lower | upper | trim | length` — the built-ins the server's index backend
constructs directly (`write_domain_index_admitted.rs`). Functional options on
any other (or omitted) index type, a functional index without an explicit op,
a name outside the allowlist, and ANY supplied `functional_args` — including
`[]` — are refused locally, before the journal intent is written. The typed
refusal is `SchemaMigrationError::UnsafeOperation` from the operation builder;
when the op goes through a migration-set builder, that error surfaces wrapped
as `MigrationError::InvalidSet(SchemaMigrationError::UnsafeOperation(…))`. `functional_args`
are refused because the server builds the index expression from the indexed
field and the op alone and never reads them. Note the index semantics:
`length` counts UTF-8 bytes of a string (element count of a list), not
Unicode characters.

### Target identity and permissions

`SchemaMigrationTarget { database_identity }` carries the **known stable
database identity**, supplied separately from the connection name;
`MigrationStatus::reported_target` echoes the serving identity on
`schema_migration_identity_mismatch`, which is the supported discovery path
for a wrong identity. Permissions (design §5.2): all three operations need
`Read` on the database — the preflight read before a write — while `plan` and
`apply` additionally need `Manage`, and apply still passes every underlying
operation's normal DDL authorization (that server-side `Manage` separation is
the server's, not the client's). `create_table` rules take effect immediately
when the table is created. Scalar and `compare` constraints that cannot be
stored are rejected locally. A new migration body cannot carry `foreign_key`,
`unique` or `one_of`; an application migration set may retain them for legacy
compatibility, but `plan` checks all pending migrations and fresh `apply` checks
the next migration after status.
`set_table_schema`, `add_schema_rule` and `remove_schema_rule` require `Manage`
on the table (its owner or a superuser); otherwise plan/apply return
`access_denied`. Rules on a table created by the migration belong to its
author. Table names are followed through renames.
A migration that creates, checks, renames or alters a function, or
creates, renames, binds or unbinds a validator, requires a **superuser**
(`permission_denied`) except creating or checking a function from
`lang = "shamir"` source with `Execute` on `compiler://` and no `net_grants` or
`secret_grants`. Replacement, secret grants and `security = "definer"` are
HMAC-gated, so a migration never carries them. The durable
catalogue stores journal bodies and fence generation, and survives restart.
`apply` refuses `bind_validator` with `schema_migration_operation_deferred`.
Binding or unbinding a validator across databases returns
`schema_migration_identity_mismatch`. Declared function dependencies require
`Read`; an unresolved dependency is a plan warning and fails apply with
`schema_migration_postcondition_failed`. Status and plan make no migration
changes except legacy identity backfill/persistence.

### Refused before anything is journaled

Catalogue checks may skip an inaccessible or missing repository; apply reports
`not_found` for a missing repository (`invalid_request` when a step names record
fields, because their names cannot be resolved without the repository) and `access_denied` without `Create` on the
store for `create_table`, or without `Write` on the table for `rename_table`,
`create_index` or `rename_index`.

A migration that fails while it runs stops half way, and may leave the database
fenced (see "A step refused half way"), so `plan` and a fresh `apply` refuse what
the catalogue already decides, with the code the same DDL returns outside a migration.
Operations are judged in order, so a table or index the body creates or renames
is followed:

| Operation | Refused | Client code |
|---|---|---|
| any drop, or another HMAC-gated step | always | `hmac_required` |
| `rename_table` | the table is referenced by a foreign key, carries a schema, the new name is taken, or source and destination names are equal | `validation` |
| `rename_table` | a publication or replication profile names the table | `replication_destination_bound` |
| `rename_table`, `create_index`, `rename_index` | the table does not exist | `invalid_request` |
| `create_table`, `create_index` | the object exists, with `if_not_exists` too | `exists` |
| `create_function`, `create_validator`, `rename_function`, `rename_validator` | the name is taken | `exists` |
| `create_table`, `rename_table` | the store name is too long | `validation` |
| `create_table` | retention options are invalid | `invalid_request` |
| `create_index` | the options contradict each other | `invalid_request` |
| `alter_function`, `rename_function`, `rename_validator`, `unbind_validator` | the function or validator does not exist | `invalid_request` |
| `rename_index` | the index is missing, or the new name is taken | `rename_index_failed` |
| `rename_index` | two index kinds share the old name | `cross_family_collision` |
| schema rules | the rules cannot be parsed or enforced | `validation` |
| schema rules | the table does not exist | `not_found` |
| `set_table_schema` | `expected_version` is not the stored one before any earlier creation or rewrite | `version_conflict` |
| schema rules | a nested path carries a default | `unsupported_operation` |

A resumed run is not judged this way: part of its effects is in place already.
Neither `if_not_exists` nor `rename_index`’s `if_exists` excuses a conflict
or a missing source. Renaming an existing index to itself is a no-op.

A later step may rename, alter or rewrite what an earlier step of the body made:
the check at the end of a run (and of a resumed run) looks for each effect where
the later steps left it, so `create_table` followed by `rename_table`, or
`set_table_schema` followed by `add_schema_rule`, applies.

### A step refused half way

Some refusals only the step itself can give: a unique index over duplicate
values, `expected_version` that an earlier step of the body moved. When the
refused step is proven to have changed nothing, the run ends:

* The journal records the refusal and the fence is released in the same write.
  The database accepts writes, and `status` reports no error and nothing in
  flight.
* The operations before it are applied and stay.
* `apply` returns the mapped step code. It falls back to `validation` for
  missing codes and for `schema_migration_*` except
  `schema_migration_operation_deferred`. The server log and journal identify
  the step and the reason.
* A corrected body for the same ordinal continues from the longest matching
  still-valid prefix; that prefix is carried forward, not replayed. Full body
  checks still apply. If the journal is unchanged, a lost refusal response
  resolves as `ReadyToApply`; applying the unchanged body may fail again.
* A corrected run that is stopped while it records the applied operations is
  resumed like any other: apply the same body again. The applied operations are
  not run a second time.

"Changed nothing" means that what the step may write reads the same before and
after it: for a table, index or schema-rule step, the tables and indexes it names
and the table's catalogue record; for a function or validator step, its
registration. A step that may have written something, an unknown write outcome,
a journal that cannot be written and a server stopped in the middle leave the
run unresolved: `status` and `plan` report `schema_migration_in_doubt`, writes
stay refused, and applying the same body resumes it.

Servers predating the `Refused` event cannot decode a journal containing it.

While a migration holds a database, creating a publication or a replication
profile that names a table of that database is refused with
`schema_migration_in_progress`; repeat it when the run ends.

### A migration and an online backup

The two exclude each other for the whole run: a copy taken in the middle would
record a migration without its effects, and a step the backup refused would
leave the database fenced.

* While a backup copies, `apply` (fresh or resumed) is refused with
  `tx_conflict` before anything is journaled. Repeat it when the backup ends.
* A backup started while a migration, a catalogue change or a removal of
  dropped data runs waits for it.
  `backup_status` shows `running: true` and the stage `Preparing`, with no
  per-repository progress and no error; after 5 s the server log says what it
  waits for. Further migrations are refused meanwhile. `cancel_backup` ends the
  wait.
* The wait is limited to 600 s. Then the backup fails: `last_error` contains
  `a schema migration, catalogue change or removal of dropped data was still
  running after 600 s; start the backup again once it ends` (a scheduled run
  records `preparing: changes-running`).

Waiting for an unfinished rename has its own 600 s limit. If the server cannot
finish the rename, a scheduled run records `preparing: rename-unfinished`.

### `status`, `plan`, `apply_next`

`status`, `plan` and `apply_next` require a primary; a follower returns
`schema_migration_follower_read_only`.

```rust
let target = SchemaMigrationTarget { database_identity };
client.status(db, target, &set).await?;      // by-value target, borrowed set
client.plan(db, target, &set).await?;        // read-only with respect to migrations
client.apply_next(db, target, &set).await?;  // applies exactly one next ordinal
```

`status` compares the **entire ordered applied prefix** against your local
set: the server's status wire reports every applied migration in ordinal
order (`applied`: `id` / `ordinal` / `checksum` per entry) plus the durable
`fence_generation`, so the client can verify the full prefix.
`plan` validates every pending migration's canonical form, but preflights the
catalogue only for the next migration. `apply_next` reads `status` first. It
submits exactly one next ordinal with its expected predecessor, rejects drift,
short sets, gaps, or unverifiable prefixes before APPLY, and returns
`NothingToApply` when the verified local set is fully applied and the fence is
released; while it is held, the answer is `InDoubt` or `InProgress`. For a fresh
apply, it uses the current `status.fence_generation`; resuming an unresolved
run uses the matching `in_flight.fence_generation`.
A server stopped after the last step was recorded but before the fence was
released reports the migration both in `applied` and as `in_flight` with the
status `applied`. Nothing is left to run, yet writes stay refused until the fence
is released: `apply_next` then repeats that same migration, which only releases
the fence, and the next call goes on. A pristine sequence is
`0 -> 1 -> 2`: the first fresh apply acquires 1, releases it, and the next
status reports 2. `plan` also returns `NothingToApply` when no migration
remains.

### Lost response: resolve, never resend

After an apply was sent, a transport error, a timeout, a mismatched echo and
every fault that may follow the run return `MigrationError::UnknownOutcome`:
`internal`, `timeout`, `result_too_large`, `cancelled`, `validation` (it also
carries limits met during the run), `wal_durability`, `wal_outcome_unknown`,
`wal_requires_reopen` and a code the client does not know. A local `AttemptDoesNotMatchSet` is
returned when resolving an attempt that does not match the set. The opaque
`UnknownApply` token binds the database, target identity and exact id / ordinal /
canonical checksum of the in-flight body. `InDoubt` matches id and ordinal only;
its reason is optional generic `Internal` information rendered locally. Consult
the journal for details.

```rust
// `reconnected_client: &Client` — an already connected client to the SAME
// server and database as the original apply.
match client.apply_next(db, target, &set).await {
    Err(MigrationError::UnknownOutcome { attempt, .. }) => {
        // one read-only status query; the apply is never resent
        let resolution = reconnected_client
            .resolve_unknown_apply(&attempt, &set)
            .await?;
        match resolution {
            // journal proves the attempt applied with the same
            // id/ordinal/checksum — anywhere in the verified reported
            // `applied` list, even when a LATER migration already applied:
            // success, never resend
            UnknownApplyResolution::Applied { .. } => {}
            // attempt IS the unresolved head; reconcile using the journal
            UnknownApplyResolution::InDoubt { .. } => {}
            // absence AND the predecessor are both established: safe to
            // call `apply_next` again
            UnknownApplyResolution::ReadyToApply => {}
            // head overtook the attempt without proving it, or an
            // unresolved event for a DIFFERENT migration: no false
            // success; reconcile out of band
            UnknownApplyResolution::EvidenceUnavailable { .. }
            | UnknownApplyResolution::UnmatchedUnresolved { .. } => {}
            _ => { /* reconcile out of band; do not retry */ }
        }
    }
    Err(MigrationError::UnsupportedServer { .. }) => { /* upgrade the server */ }
    _ => { /* §5.3 stable codes mapped onto MigrationError */ }
}
```

The server's stable codes (`schema_migration_in_progress`, `_in_doubt`,
`_checksum_mismatch`, `_gap`, `_predecessor_mismatch`, `_follower_read_only`,
`_durability_unavailable`, `_postcondition_failed`, `_identity_mismatch`,
`_operation_deferred`; wire codes 60–69, see the table below) map one-to-one
onto typed variants. No server prose travels: the message is rendered by the
client from the code. `table_rename_in_progress` (113) is a separate
table-level refusal, not an application-schema migration code.

`resolve_unknown_apply` checks the attempted id, ordinal and canonical
checksum against the **whole verified reported `applied` list**, not only
the head. A later applied migration does not erase that proof. But the
attempt's own matching `in_flight` entry takes priority: it resolves as
`InDoubt` even if the applied entry is present, because release may still be
pending. `Applied` is returned only when the verified applied entry proves
the attempt and no matching unresolved entry takes priority.

`ReadyToApply` is returned only when absence and the predecessor are proven:
the prefix is drift-free, there is no unresolved event, the head is exactly
the attempt's predecessor, and the attempt is the set's next ordinal. This
is permission to retry, not an automatic replay. After a clean durable
`Refused`, effects from earlier completed steps remain. Retry the same
ordinal with those completed steps unchanged at the beginning: only a
matching, verified prefix is skipped. The comparison stops at the
first difference, and a failed postcondition shortens the carried prefix.
Named-field refused history is not carried forward; remaining steps execute
normally.

**Resume after in-doubt** uses `apply_next` with the identical stored body,
expected predecessor and fence generation reported on that unresolved entry.
The server refuses takeover while an owner is still running; after fencing
that owner it acquires a new generation and reconciles. It rechecks the
submitted body checksum and contention. If `in_flight` is already `applied`
but release is pending, `apply_next` repeats that applied migration to finish
the release, before anything else. The server accepts the identical applied
request only when the retained marker matches and no live runner pins it;
a live pin means `schema_migration_in_progress`. A retry that only syncs the journal tail does not clear a retained marker; reopen to reconcile it. An in-doubt
diagnostic alone does not prove the result, and the client cannot confirm a
local in-flight attempt; only server evidence can. Never edit an unresolved
body: that breaks checksum identity and invalidates reconciliation. Hand-run
DDL can likewise invalidate reconciliation; do not assume a refused apply
succeeded. Recovery is an operator decision after reading diagnostics, or
restoring from backup.

### Status wire and old peers

The status result has two additive fields (shared contract
`crates/query/shamir-query-types/src/admin/types/schema_migration/protocol/status.rs`):

* `fence_generation: u64` — the journal's highest durable fence generation
  (`0` if it has no event), used as the next fresh apply's expected
  generation.
* `applied: Vec<SchemaMigrationAppliedEntry>` — all applied migrations in
  ordinal order, with `id`, `ordinal` and the 32-byte canonical checksum.

Existing head fields, `checksum_validation`, and unresolved `in_flight`
(including its `in_doubt_reason`, a lossy internal `WireFault` marker rather
than free text) are unchanged. Typed wire errors remain separate from
`MigrationStatus::server_error`.

`PrefixCoverage::Verified` means every reported entry matches the local set
by ordered id, ordinal and checksum. `Drift` identifies a difference;
`Gap { expected, actual }` identifies a broken ordinal sequence;
`Unverified { ordinal }` means the report cannot be verified. Empty-journal
and journal-beyond-set outcomes remain distinct. A nonempty old-peer status
with a missing applied prefix or fence generation is `Unverified`, not an
empty journal or `UnsupportedServer`. For `apply_next`, a zero generation
on a nonempty head, or `checksum_validation: valid` without a verifiable
prefix, is `ShapeMismatch`; other unverified checksum/prefix results are
`JournalUnverified`. There is no guessed generation, per-id lookup or
fallback to unjournaled DDL. An unsupported protocol version in a `status`
or `plan` reply is `ShapeMismatch`. A mismatched apply reply after send is
`UnknownOutcome`; resolve it with `resolve_unknown_apply` before retrying.

`plan` is different: after reading status it checks the reported head and
uses it as predecessor, then sends all bodies for server-side verification.
It does not locally require full-prefix coverage or a nonzero generation;
the server verifies the prefix. It refuses unresolved entries and checks
`Canonical` for every unapplied migration before sending the plan.

```rust
// Sequential applies: each call reads status again before applying.
// This example assumes a brand-new journal and a set of two migrations.
let s0 = client.status(db, target, &set).await?;
assert_eq!(s0.coverage, PrefixCoverage::Empty);        // no applied head
client.apply_next(db, target, &set).await?;            // acquires generation 1, releases it
let s1 = client.status(db, target, &set).await?;
assert_eq!(s1.coverage, PrefixCoverage::Verified { ordinal: 1 });
assert_eq!(s1.fence_generation, 2);                    // next expected
client.apply_next(db, target, &set).await?;            // acquires generation 3
// Fully applied: a repeat call applies nothing and returns NothingToApply.
```

### Migrations applied before field ids

The canonical form changed with numeric field ids: string, binary and list
`default` literals received different tags, and `foreign_key`, `unique` and
`one_of` have no current form. Keep old migration files unchanged; the
journal is not rewritten.

* The server verifies a stored checksum against the stored body in its old
  form, then substitutes the current checksum in memory when possible.
  The client computes the legacy-compatible journal checksum for bodies
  whose current form is unavailable, so unchanged old history can match.
  An interrupted migration resumes with that same file.
* A migration containing `foreign_key`, `unique` or `one_of` remains valid
  as already-applied history under its old checksum. `plan` checks every
  unapplied body; `apply_next` checks only the next fresh body, not a
  matching resume. The corresponding `Canonical` refusal is after status
  and before that plan/apply send.
* A body that actually differs is drift.

### Порядок эксплуатации: backup → status → plan → apply

Перед применением любой миграции снимите резервную копию (см. раздел
«Restore до/вместо обновления схемы» ниже) — это единственный путь назад: у миграций **нет**
down/rollback. Restore выполняйте только из **верифицированного полного**
snapshot (манифест проверен, копирование и seal завершены); усечённый или
непроверенный снимок для отката миграции непригоден. Дальше строгий порядок:

```rust
let s = client.status(db, target, &set).await?;    // только чтение: сверка префикса и fence_generation
if s.journal_checksum_verified() && s.in_flight.is_none() && s.next_local_ordinal.is_some() {
    let plan = client.plan(db, target, &set).await?;
    // Осмотрите план до применения.
    if s.next_local_ordinal == Some(plan.migration.ordinal) {
        client.apply_next(db, target, &set).await?;
    }
}
```

Выполняйте все три запроса на primary. На follower даже `status`, как и `plan` и apply, отклоняется с `schema_migration_follower_read_only`. Для батча нужен `Read` на базе, для `plan` и apply дополнительно — `Manage`.

Права на базу не заменяют права на DDL. При apply создание таблицы требует `Create` на репозитории, переименование таблицы и создание индекса — `Write` на таблице. Удаления (`DropTable`, `DropIndex`, `DropFunction`, `DropValidator`) миграция не выполняет никогда: `plan` и apply отвечают `hmac_required`; выполняйте их отдельным подписанным запросом. Для изменения правил схемы существующей таблицы `plan` и apply проверяют `Manage` на ней. Для операций с функциями и валидаторами сервер отдельно проверяет, нужен ли суперпользователь; при apply проверяются и права на сами ресурсы.

При незавершённой миграции план не выдаётся. На полностью применённом наборе без ошибок `plan` и `apply_next` возвращают `NothingToApply`. План не закрепляет ординал: исключите параллельные запуски.

Если резервное копирование онлайн начинается или уже идёт, новый запуск или возобновление миграции может получить `tx_conflict` до долговременного захвата fence. Дождитесь окончания копирования и перечитайте `status` перед повтором.

`status` и `plan` не пишут ни журнал миграций, ни DDL; `apply_next` сам
читает `status` и берёт `fence_generation` прямо из его ответа — не
выводите поколение сами и не кэшируйте его между запусками.

### Maintenance fence: что блокируется и что видит писатель

Для обычных записей, DDL и вызовов хранимых процедур (`CallOp` —
гостевой код может писать через прямые интринсики) стабильный код зависит
от состояния **целевой базы**: `reserved` (резерв до долговременного
захвата) и `live` (раннер держит захваченное поколение) дают
`schema_migration_in_progress`, маркер `in_doubt` —
`schema_migration_in_doubt`. Для операций над обслуживаемой базой проверка
на входе обходит всё дерево батча, включая вложенные `Batch`/`ForEach`;
если она находит запрещённую операцию, батч отклоняется целиком.
Лист с явно указанной целью, совпадающей с обслуживающей базой (в том
числе `RENAME`/`DROP` её самой или `CHMOD`/`CHOWN`/`CHGRP` её ресурсов),
классифицируется как операция над обслуживающей базой: батч отклоняется
на входе, до первого эффекта, с кодом текущего состояния обслуживающей
базы (`schema_migration_in_progress` или `schema_migration_in_doubt`) и
числовым слотом верхнеуровневой операции в диагностике движка. Для вложенного листа это слот внешней операции. Сервер пишет причину в журнал; в обычном ответе `WireFault` клиент получает код без слота, текстового псевдонима и пояснений. Эффекты
более ранних операций не выполняются, и
ничего не остаётся наполовину применённым. Для `RENAME`/`DROP` это
исключение из первого правила: ограждённая цель в `reserved`/`live`,
обслуживаемая другой (свободной) базой, тоже даёт
`schema_migration_in_doubt` — граница кодов жизненного цикла описана
ниже.
Операции только для чтения проходят проверку fence, но не освобождаются
от проверок доступа. `ApplicationSchema` (status/plan/apply) не блокируется
этой проверкой: apply допускается отдельно по durable-журналу, а DDL
самой миграции выполняется под её собственным fence.

Резерв жизненного цикла сам по себе не блокирует обычную запись, но для `status`, `plan` и нового apply означает `schema_migration_in_progress`.

Ранний отказ **до резервирования** не создаёт ни нового fence, ни нового
маркера и не меняет существующее состояние. Если apply прерван в
`reserved` до первого опроса (`poll`) операции коммита захвата fence,
новый резерв снимается, а при resume восстанавливается прежний маркер
`in_doubt`. Если изменения журнала уже подготовлены и начался опрос
коммита, тот мог опубликовать изменения даже после отмены запроса.
В таком случае выход из `reserved` оставляет маркер `in_doubt` для
поколения попытки. Если коммит вернул ошибку, кроме `wal_requires_reopen`, действует правило отмены до первого опроса. После перехода в `live` неуспешный или
прерванный раннер оставляет маркер `in_doubt`. Исключение — долговременный `Refused`: отказавший шаг доказанно ничего не изменил, fence снят, предыдущие эффекты остаются. При успешном завершении
база освобождается после долговременной записи `FenceReleased`, а не
просто после записи `Applied`.

Журнал требует постоянного системного хранилища: в памяти проверка при открытии пропускается, чтение истории даёт `schema_migration_durability_unavailable`.

**При перезапуске сервера.** Маркер хранится только в памяти. При открытии
движок полностью проверяет историю журнала и её управляющую запись;
для загруженной базы с всё ещё занятым durable fence он восстанавливает
маркер `in_doubt`. Сюда входит окно после `Applied`, но до
`FenceReleased`: результат миграции уже записан, но база ещё ограждена.
Перезапуск сам по себе fence не снимает.

**Повреждённый журнал при открытии (старт прерывается целиком).** Если
обычная валидация истории при открытии обнаруживает повреждение
durable-журнала миграций — как отнесённое к конкретной базе (у записи
корректные согласованные `record_key` и `database_identity`, но содержимое повреждено:
несовпадающие или невалидные метаданные, тип или payload записи,
недостающие события, расхождение последовательности или поколения,
отсутствующая control-запись при непустой истории этой базы), так и
неотносимое ни к одной базе (запись без record key / identity либо с
противоречащими друг другу ключом и identity, или повреждение, из-за
которого нельзя прочитать сам конверт записи), — **открытие всего
ShamirDb/сервера прерывается** с отказом того же типизированного кода
`schema_migration_durability_unavailable`; стабильный код виден
оператору в **диагностике старта**, а не как wire-ответ на запрос.
Повреждённая запись не отбрасывается и не «чинится» на лету.
Восстановление: полный restore каталога данных (`data_dir`: журнал
живёт в системном хранилище, и схема, данные и журнал должны быть
восстановлены согласованно из одной верифицированной копии; системное
хранилище отдельно от репозиториев не восстанавливают) и повторный
запуск; никогда не угадывайте, какая запись «лишняя», и не правьте
каталог вручную — офлайн-хирургии не предусмотрено.

**Изоляция при запросе (рантайм), не при старте.** Если повреждённое
событие/тело или несогласованный раздел журнала маршрутизируется на
одну базу (у конверта записи корректные согласованные `record_key` и `database_identity`), отказ
получают `status`/`plan`/`apply` **только этой базы** — с тем же кодом
`schema_migration_durability_unavailable`; базы, чьи разделы журнала
прочитались без ошибок, продолжают обслуживаться. Конверт без
пригодного ключа маршрутизации не относится ни к одной базе, поэтому
отказать могут `status`/`plan`/`apply` **всех** баз. В рантайме тот же код возвращают
`status`/`plan`/`apply` и при обычных отказах системного хранилища в
момент запроса — нечитаемость, отказ записи или синхронизации,
недоступность раздела, — поэтому сам по себе этот код в рантайме **не**
означает повреждение и **не** является основанием немедленно
восстанавливать backup: сначала диагностируйте и восстановите
доступность хранилища, затем заново прочитайте `status` и только по его
результату решайте следующий шаг. Слепые повторы apply недопустимы;
если durable-намерения (события журнала) уже были записаны до отказа,
незавершённый run может вместо этого отчитаться
`schema_migration_in_doubt` — тогда действуйте по процедуре in-doubt
ниже, а не как при повреждении журнала.

Отдельно `status` проверяет тело последней применённой миграции: `checksum_validation: mismatch` — результат проверки, а не ошибка чтения журнала.

**Жизненный цикл базы.** `RENAME` и `DROP` (включая `CASCADE`)
проверяют базу, которую переименовывают или удаляют. При `reserved`,
`live` или `in_doubt` диспетчеризация жизненного цикла через чужую
(обслуживающую) базу возвращает единый код жизненного цикла
`schema_migration_in_doubt` для всех трёх состояний; если цель совпадает
с обслуживающей базой, отказ приходит раньше — на входе в батч, — с кодом
текущего состояния обслуживающей базы (`schema_migration_in_progress` при
`reserved`/`live`; при маркере это тот же самый
`schema_migration_in_doubt`), как описано выше.
При активном раннере дождитесь его завершения; иначе проверьте `status`
и следуйте процедуре восстановления ниже. Состояние привязано к
стабильному `DatabaseIdentity`, а имя служит для поиска. Переименовать
ограждённую базу нельзя; разрешённое переименование свободной базы
сохраняет её ID.

Резервирование цели для изменения жизненного цикла и резервирование
миграции (в том числе resume) взаимно исключаются. Операция жизненного
цикла может зарезервировать только свободную цель и освобождает свой
резерв при выходе. При `DROP … CASCADE` защита действует до первой
мутации дочерних объектов и на протяжении удаления.

Для фиксированного списка зарезервированных имён отбрасываются конечные точки и пробелы и игнорируется регистр ASCII. При открытии точное `__system__` пропускается, другое зарезервированное имя в каталоге прерывает запуск. Для CREATE ошибка валидации на проводе — `validation`.

`__system__` — точное зарезервированное имя внутреннего хранилища.
Типизированные `CREATE DATABASE` и `RENAME DATABASE TO __system__`
отклоняются валидацией на общем для всех путей уровне. В старых версиях
пользовательская база с таким именем могла быть создана, но при
перезапуске она не загружалась; если у неё были сохранённые репозитории,
открытие всего ShamirDb могло завершиться ошибкой. Миграции таких баз
нет.

`CREATE DATABASE` резервирует имя, не изменяя существующую базу. Если
имя отличается от имени обслуживающей базы, этот лист батча не
проверяется по её fence и может пройти даже при выставленном fence.
После проверки права `Create` на корне точное совпадение имени с живой базой даёт `exists` для
обычного `CREATE DATABASE` и успешный no-op (`created: false`,
`existed: true`) для `IF NOT EXISTS`, даже если база с этим именем
ограждена. Если имя совпадает с именем обслуживающей базы, её fence
проверяется на входе в батч: при выставленном fence оба варианта
отклоняются до проверки существования имени.

`IF NOT EXISTS` не спасает от совпадения только по регистру ASCII. Имя, удерживаемое осиротевшими репозиториями, недоступно и для создания, и для переименования.

**Явные цели и права.** Лист с явно указанной целевой базой пропускает проверку fence обслуживающей базы только если цель отлична от неё; совпадающая цель считается операцией над обслуживающей базой (см. «Maintenance fence»). Изменения другой существующей целевой базы отдельно проверяют её fence при диспетчеризации; bind/unbind через другую базу не обходит fence цели. `CHMOD`/`CHOWN`/`CHGRP` также проверяют явно указанную пользовательскую цель.

Пользовательскую базу `__system__` нельзя создать, переименовать под это имя или опубликовать под ним seed-образ; отказ проверки facade не имеет отдельного стабильного кода. Проверка общая для `CREATE DATABASE`, `RENAME DATABASE` и записи seed-образа в каталог. Установщик seed в CLI отклоняет образ раньше как неподдерживаемое содержимое (`unsupported seed format or contents`).

Серверный шлюз требует администратора для bind/unbind. Пакет авторизуется в обслуживаемой базе (`Read` на базу и права на пары «действие, ресурс» из дерева запросов). Bind/unbind дополнительно требует `Write` на целевой таблице (`db.repo.table`), но отдельной проверки `Manage`/`Root` на целевой базе нет. `RENAME` требует `Write` на переименовываемой базе, `DROP` — `Delete` на удаляемой. `DROP TABLE` с входящим внешним ключом возвращает `still_referenced` до проверок публикации и профиля репликации; `CASCADE` не отменяет этих проверок. Удалению может помешать и незавершённое переименование.

Ниже описаны ошибки движка и записи серверного журнала, а не текст сетевого ответа. При bind/unbind конфликт привязок (`DbError::Conflict`) передаётся как `tx_conflict`; другие отказы могут иметь иной код.

Множество баз-держателей привязок валидаторов вычисляется по сохранённым конвертам привязок таблиц, а не по обратному индексу каталога.

Перед заменой (`replace`), переименованием или удалением сервер опрашивает каждую живую пользовательскую базу и читает только конверт привязок из `__info__` существующего backing-хранилища. Проверка и открытие store выполняются в facade под DDL-lock; отсутствующий store не создаётся, wrapper не гидратируется. Этот редкий DDL-путь не инициализирует менеджеры таблиц, не читает строки или историю и не восстанавливает индексы. Bind/unbind синхронно сбрасывают изменения. На Fjall открытие и проверка защищены facade DDL-lock, но внешнее удаление store этим lock не координируется. Ошибка чтения метаданных приводит к отказу, а не пропуску держателя.

Обратный индекс `bound_in` не выводит множество держателей и не разрешает/запрещает операцию; ссылка на прежнее воплощение того же имени не влияет на новую таблицу. Вне этого поиска `bound_in` читается при replace для сохранения состояния каталога и кэша и при reconcile миграции как свидетельство привязки.

Настроенная таблица без конверта привязок или info-хранилища считается непривязанной. Никогда не привязанная таблица законно не имеет конверта, поэтому потерянный из-за повреждения конверт не обнаруживается (известное ограничение). Исключение — поднятый менеджер таблицы с флагом in doubt: он считается держателем любой идентичности валидатора даже без конверта, которому в этом состоянии доверять нельзя.

Если не удалась запись или сброс bind/unbind, операция восстанавливает прежний логический конверт — полный список привязок, включая ops и priority, с новым временным штампом, а не прежние байты. Отсутствовавшая запись восстанавливается как присутствующая пустая запись; это возможно только для bind, потому что unbind отсутствующей привязки возвращает `false` до записи. Компенсация сама записывает и сбрасывает конверт и проверяет результат: запись и сброс повторяются не более трёх раз подряд, без задержки, результат не игнорируется.

Успешная компенсация возвращает прежнее состояние привязок, и повтор операции начинает с него. До успешного сброса таблица остаётся привязанной для записи, поэтому неудачный unbind не пропускает параллельную обычную запись без валидатора. Если после последней попытки компенсацию не удалось записать или сбросить (достаточно одного; три попытки — принятая политика, не доказательство постоянства или исчезновения сбоя), возвращается типизированная ошибка «состояние привязок таблицы под сомнением» без имени таблицы; до перезапуска процесса таблица остаётся in doubt.

Флаг выражает неопределённость, а не гарантированное исключение: он поднимается ДО прямой записи и снимается после успешной публикации или успешной компенсации. Поэтому он остаётся поднятым, если компенсация не удалась или future отменён на прямой записи, прямом сбросе или компенсации. Отмена сама создаёт сомнение. Между успешным результатом сброса и публикацией точки приостановки нет; отменяемым остаётся сброс, уже подействовавший в backing-хранилище, пока future не завершён.

Пока флаг поднят, bind/unbind валидаторов на таблице, активация схемы на ней и переименование самой таблицы отказывают типизированной ошибкой о сомнении без пути к таблице. Замена, переименование и удаление валидатора (если таблица входит в опрошенные базы) возвращают ту же ошибку. Порядок различается: обычные wire-пути сначала резервируют базы-держатели, затем проверяют флаг; занятый слот миграции может раньше дать прежний стабильный код и назвать базу. Preflight миграционного переименования проверяет флаг до резервирования чужих целей. Прямое (`ExclusionOnly`) удаление валидатора резервирования не выполняет. Сам флаг не препятствует `DROP TABLE`, но обычные проверки сохраняются.

Обычные чтения и записи не блокируются: живой вектор остаётся последним согласованным состоянием, путь записи флаг не проверяет, а клонирование менеджера клонирует только `Arc` флага.

Прямой API-встраивания (`create_validator_from_wasm`, `rename_validator`) выполняет replace/rename без опроса держателей; этот забор защищает wire- и миграционные пути. Переименование самой таблицы проверяет флаг в facade и при прямом вызове. Доверенное изменение «сырого» `TableManager` в обход facade забором не покрывается.

Перезапуск **сбрасывает флаг, но не чинит записи**: создаётся новый менеджер с чистым флагом, перечитывающий уцелевший конверт как авторитетный. У никогда не открытой (cold) таблицы флага нет и опрос не выставляет его, но конверт читается; если он называет валидатор, таблица становится именованным свидетельством отказа `DROP` с путём `db/repo/table`.

После двойного сбоя (сброс не удался и компенсация не стала durable) возможны два остаточных состояния. (а) Первая схема таблицы (`SET TABLE SCHEMA` на таблице без схемы), запись которой в каталог откатилась, а прямой конверт уцелел: при открытии появляется привязка-сирота к снятому артефакту; валидируемые записи отказывают при разрешении привязки. Повтор схемной DDL выпускает новый id и дописывает его, не удаляя первый. Замена уже существующей схемы сохраняет её id и такой сироты не создаёт. Прежде чем что-либо удалять, прочитайте `get_table_schema`: если схема возвращается, это не случай (а). Неудачный откат каталога виден в журнале сервера по строке `catalogue rollback … FAILED`. Штатного снятия нет: unbind требует имя валидатора, но имя `__schema__/<db>/<repo>/<table>` после перезапуска не материализуется в реестре (каталог таблицы схемы уже не содержит), поэтому unbind возвращает «validator not found»; редактирование конверта не поддерживается. Оператор может пересоздать таблицу: `DROP TABLE` снимает привязки, затем `CREATE TABLE` создаёт пустую таблицу с новым идентификатором хранилища, не открывающую конверт-сироту. Это УДАЛЯЕТ данные. Альтернатива — backup до DDL и restore всего `data_dir`, не одной таблицы на месте.

(б) Миграционный UNBIND с уцелевшим пустым конвертом: живые и сохранённые привязки согласны, но реестр и каталог сохраняют старую обратную ссылку `bound_in`. Возобновление миграции отказывает на расхождении до доказательства завершения или повтора; перезапуски его не меняют. Обычным wire-путём это не чинится: долговременный забор миграции перезапуском не снимается (пакет через целевую базу отклоняется на входе, через другую — при резервировании цели), а BIND в миграции отложен. Согласование выполняет доверенный офлайн-встраиватель прямыми API привязок `ShamirDb`, обходящими забор: повторный bind той же привязки на таблице, затем завершённый unbind снимают ссылку из реестра и каталога и сбрасывают пустой конверт. После перезапуска флаг чист, поэтому bind/unbind проходят. Запись `bound_in` в каталог best-effort: перед resume оператор обязан проверить, что ссылка действительно снята.

Внутреннее системное хранилище определяется по собственному handle, не migration identity или имени. Оно опрашивается только по метаданным, не резервируется; его привязки служат свидетельством при отказе `DROP`. Флаг in doubt внутренних таблиц не читается: внутреннее хранилище не резервирует базу, а для `DROP` учитывается только сохранённый конверт. Привязка, снятая в backing-хранилище до согласования неудавшегося unbind, для `DROP` не видна (ограничение).

Обычные (wire) замена и переименование привязанного валидатора резервируют каждую базу-держателя до завершения; удаление делает это только для проверки конфликта перед отказом. `DROP` привязанного валидатора всё равно возвращает `still bound`, даже если держатели свободны.

Preflight миграции резервирует держателей только для `RenameValidator`. Замена и удаление требуют проверяемого HMAC, запрещены в теле миграции и отклоняются с `hmac_required` до первой записи в журнал.

Свою базу раннер определяет по идентификатору и повторно не резервирует. Конфликт на этапе preflight с чужим ограждённым держателем возвращает его стабильный код после резервирования слота базы-раннера, но до durable acquire и `Started`. Свежий резерв снимается, при resume восстанавливается прежний `in_doubt`; эффектов нет. Это относится только к найденному preflight-конфликту: повторная проверка во время эффекта и поздние ошибки метаданных возможны после `Started` и могут оставить runner в `in_doubt`.

Пока действует общий запрет миграционного `RenameValidator`, обычные создание, замена, переименование, удаление и bind отклоняются даже для других валидаторов; unbind по этой причине не блокируется.

При resume захват сверяет текущее durable-поколение и увеличивает его на единицу; preflight поколение не меняет.

**Границы проверки.** Fence ограничивает допуск новых запросов: он не
дожидается завершения уже допущенных обычных операций и не отменяет их.
В интерактивной транзакции проверяются новые запросы (`tx_execute`), но
отдельный `COMMIT` уже подготовленных записей не повторяет эту проверку.
Прямые низкоуровневые вызовы через хэндлы репозиториев и таблиц обходят
проверку на входе в батч `ShamirDb`; fence не останавливает эти вызовы и
не ждёт их завершения. Глобальные реестры функций и управление
репликацией не привязаны к одной базе: fence одной базы не является
запретом на глобальные изменения или остановкой репликации.
Непривязанные регистрации валидаторов не резервируют базы-цели, однако
глобальный флаг rename-механизма может отклонить несвязанную с миграцией
явную свежую регистрацию валидатора или bind, даже если соответствующая
пользовательская база свободна. Декларативная активация схемы этот флаг
не проверяет — это остаётся пробелом защиты; простая проверка флага в
точке регистрации также блокировала бы разрешённые побочные эффекты той
же миграции, если не передавать туда доказательство владения миграцией.
Перед `apply`
остановите конкурирующие записи и дождитесь завершения уже допущенной
работы, включая открытые пишущие транзакции. Fence этого не заменяет.

### Известные ограничения забора: что он не закрывает

Перед `apply` учитывайте границы забора и порядок восстановления каталога.

1. **Обычный DDL, допущенный до захвата забора, может создать объект с другим определением.** Проверка забора выполняется один раз на входе батча (`crates/engine/shamir-db/src/shamir_db/execute/repo_admin/db_execute.rs`); дальше обработчик индексов только разрешает таблицу и проверяет существование семейства индексов, не резервируя базу и не перепроверяя забор (`crates/engine/shamir-db/src/shamir_db/execute/admin_ddl/admin_table_index.rs`). Поэтому обычный `CREATE INDEX i`, прошедший вход до захвата, может выполниться уже после того, как операция `Apply` записала свой `pre_state=absent`, и создать **другой** индекс с тем же именем. Возобновление считает существование объекта эффектом операции и проверяет только наличие, а не определение (`crates/engine/shamir-db/src/shamir_db/execute/admin_db/schema_migration/apply/apply_operations.rs`; `crates/engine/shamir-db/src/shamir_db/execute/admin_db/schema_migration/apply/effects/ddl_postconditions.rs`). Расхождение не обнаруживается автоматически: перед resume сверьте определения из сохранённого тела миграции и фактические объекты каталога; `plan` для незавершённой миграции отказывает. При расхождении действуйте по процедуре из раздела [In-doubt: что читать из status и кто reconcile](#in-doubt-что-читать-из-status-и-кто-reconcile).
2. **Незавершённый `RENAME DATABASE` восстанавливается при открытии.** Перед чтением строк каталога `ShamirDb` вызывает `finish_renames` (`crates/engine/shamir-db/src/shamir_db/shamir_db/core.rs:452`); recovery применяет или отменяет сохранённый `PendingRename` и затем убирает запись (`crates/engine/shamir-db/src/shamir_db/shamir_db/db/db_management/catalogue_repair/renames.rs:164-185,240-255`). Поэтому падение между записью новой строки и удалением старой не означает автоматически ошибку identity: recovery проходит до `ensure_database_identity`. Если recovery не может закончиться, открытие/операция отказывает; ручная очистка каталога не является штатным способом ремонта.
3. **Pull-применение репликации пишет назначение вне забора.** Цикл follower применяет пачку прямо к репозиторию (`crates/server/shamir-sync/src/sync/replication/follower_loop/loop_body/run.rs`), не проходя ни входную проверку обслуживаемой базы, ни резервирование цели. Создание replication profile и создание publication проверяют table-scopes на конфликт с миграцией (`crates/engine/shamir-db/src/shamir_db/execute/admin_db/admin_replication.rs:125,254`), но не изменение/активацию подписки и не сам путь применения уже активной pull-подписки. Перед `apply` остановите репликацию на целевых базах (см. [Maintenance fence: что блокируется и что видит писатель](#maintenance-fence-что-блокируется-и-что-видит-писатель)).

Двойные сбои, описанные выше в том же разделе о заборе, остаются ограничениями и здесь: привязка-сирота после перезапуска устраняется только пересозданием таблицы, а расхождение `bound_in` после миграционного UNBIND — только согласованием через доверенный офлайн-встраиватель; штатной процедуры ни для одного из них нет; восстановление привязки-сироты из резервной копии, снятой до этой DDL, — операция над всем `data_dir`, а не восстановление одной таблицы на месте.

### Follower / read-replica

Apply **и любые другие application-schema операции — `status` и `plan` тоже** —
разрешены только на primary: у follower нет консистентного вида
журнал+схема, поэтому серверный шлюз отказывает **все три** операции со
стабильным кодом `schema_migration_follower_read_only` ещё до входа в
движок. Режим узла опускается в движок один раз при запуске сервера;
отдельная проверка на стороне движка страхует только **apply**, если
серверный шлюз когда-нибудь обойдён, — `status` и `plan` такой второй
проверки не имеют.

### Checksum drift: только вперёд

Не меняйте тело применённой миграции. Если ID или канонический checksum не совпадает с проверенным префиксом журнала, клиентский `status` показывает `PrefixCoverage::Drift` с ординалом расхождения. `apply_next` возвращает `MigrationError::Drift` до отправки APPLY. При проверке присланного тела серверные `plan` и `apply` возвращают `schema_migration_checksum_mismatch`. Исправления оформляйте новой миграцией.

Ручной DDL не меняет checksum в журнале. `status` не сверяет физическую схему с телами миграций.

### In-doubt: что читать из status и кто reconcile

Если в журнале есть незавершённая попытка apply, `status` возвращает
запись `in_flight` с полями `migration_id`, `ordinal`,
`operation_index` (индекс неуверенной операции внутри тела, когда
известен), `fence_generation`; причина in-doubt — в поле
`in_flight.in_doubt_reason`
(запись `in_flight`), а **не** в статусном коде верхнего уровня — читайте
причину и индекс операции именно оттуда, не гадайте. Поле
`in_doubt_reason` необязательное: оно появляется только для записей
`InDoubt`/`Failed`, у которых есть зафиксированное свидетельство. По
проводу это код отказа (`internal`), а не текст: само свидетельство
остаётся в журнале сервера. При его отсутствии ориентируйтесь на статусный код верхнего уровня и поле
`in_flight.status`.

Если история не позволяет установить исход коммита (например, маркер
остался после отмены, а соответствующей записи `in_flight` нет), либо
подтверждение освобождения fence не получено и маркер сохраняется,
несмотря на видимую запись `FenceReleased`, выполните контролируемое
переоткрытие хранилища. Сравните `status` до и после переоткрытия и
выбирайте дальнейшие действия по восстановленной истории журнала.
Отсутствие записи при чтении до переоткрытия не доказывает откат, а
видимая запись `FenceReleased` не доказывает долговременное освобождение.
Не снимайте маркер по видимой записи и не повторяйте apply вслепую.

Различайте **хвост этой же попытки** и **исторические записи**. Повтор идентичного APPLY, последняя подходящая запись которого относится к этой миграции (`Applied` или `FenceReleased`), получает `schema_migration_in_progress`, пока fence закреплён за попыткой (живой раннер или резерв освобождения). Хотя `FenceReleased` записывается с новым поколением, слот остаётся закреплённым. Дословный повтор применённого ранее ordinal — no-op без повторного DDL, если более поздняя проверенная история доказывает освобождение fence; поиск идентичности синхронизирует системное хранилище, а следующее приобретение fence предварительно синхронизирует журнал. Без раннера сервер синхронизирует хвост попытки, включая `FenceReleased`, до подтверждения клиента. Успешная синхронизация сама по себе не доказывает, когда данные стали долговечными: фоновая запись могла завершиться раньше.

Сохранившийся маркер после `Applied` идентичный APPLY может закрыть через путь освобождения. Маркер после видимого `FenceReleased` не снимается повтором, даже с синхронизацией: требуется контролируемое переоткрытие хранилища.

Перед выбором пути проверьте, осталась ли незавершённая операция или
только не снят fence. Если последняя запись журнала — `Applied` без
`FenceReleased` и fence всё ещё удерживается, `status` может одновременно
показать миграцию в применённом префиксе и запись `in_flight` со
`status: "applied"`. Наличие миграции в префиксе само по себе не
означает, что fence снят.

Для освобождения вызовите `apply_next` с тем же набором (Rust и TypeScript;
в оболочке — та же команда применения). Клиент повторяет тело именно этой, уже
применённой миграции: это важнее следующей миграции и ответа
`NothingToApply`. Сервер дописывает только `FenceReleased`, DDL не повторяется.
Затем снова прочитайте `status`: успешный ответ может вернуть сохранённый
результат и без снятия fence. Прежде чем продолжать, убедитесь, что fence снят;
следующую миграцию применит следующий вызов. Пока fence не снят, `plan` отвечает
`InDoubt` и направляет к `apply_next`; если раннер ещё жив, все вызовы отвечают
`InProgress` — дождитесь его.

Для незавершённой операции есть два пути:

* **Возобновление.** Вызовите `apply_next` с тем же набором. Для совпадающей незавершённой миграции клиент передаёт прежнее тело, ожидаемого предшественника и поколение fence из `status`. Сервер отказывает при живом владельце, иначе при захвате нового поколения сверяет записанные намерения. Доказанный эффект не повторяется. Если эффект нельзя доказать или безопасно завершить, сервер отказывает. Отдельной операции reconcile нет.
* **Вмешательство оператора** требуется, когда reconciliation не может
  доказать или безопасно завершить эффект (например,
  `schema_migration_postcondition_failed`). При `MigrationError::UnknownOutcome { attempt, .. }` вызовите `resolve_unknown_apply(&attempt, &set)` с исходным набором. По одному `status` резолвер сначала проверяет `in_flight`: совпадение ID и ординала попытки даёт вердикт `InDoubt` (и тогда, когда миграция применена, но fence не снят: вызовите `apply_next`). Иначе ошибка `status` (в том числе `MigrationError::InProgress` или `MigrationError::InDoubt`) имеет приоритет над вердиктами. Исключение: если проверенный префикс доказывает применение попытки, код 61 не мешает вернуть `Applied`; код 60 остаётся ошибкой. Без ошибки доказанное применение даёт `Applied`, а при отсутствии доказательства чужая запись `in_flight` даёт `UnmatchedUnresolved`. В остальных случаях результат — `ReadyToApply` при подтверждённой готовности к повтору или `EvidenceUnavailable` при нехватке доказательств. Если сервер записал
  `Refused` и освободил fence, предыдущие операции не откатываются и база
  снова принимает записи; сверьте каталог с телом миграции. При `in_doubt`
  не меняйте тело и не выполняйте DDL вручную; если эффект установить
  нельзя, восстановите согласованную резервную копию.

### Restore до/вместо обновления схемы

Онлайн-копирование ждёт завершения уже запущенной миграции. Если копирование начинается или идёт, новый или возобновляемый `apply` может получить `tx_conflict` **до первой записи этой попытки в журнал**. Дождитесь окончания копирования и перечитайте `status`. Если в восстановленном журнале осталась незавершённая операция без владельца, возобновите её по процедуре выше.

Ориентируйтесь на восстановленный журнал. Отсутствующие в нём миграции можно применить заново только при действующем допуске. Исторические checksum тел с `one_of`, `foreign_key` или `unique` распознаются, но заново применить эти тела нельзя. После `status` клиентский `plan` проверяет все неприменённые тела, а `apply_next` — только следующее при новом запуске. При отказе соответствующий запрос PLAN или APPLY не отправляется. Для новых тел также запрещены ограничения `scalar` и `compare`.

Восстанавливайте системный каталог с журналом, схему и данные из одной копии. При подозрении на смешение копий проверьте данные и восстановите согласованный комплект, даже если `status` не показывает расхождений.

Логический экспорт не переносит правила схемы и журнал миграций. При непустом журнале онлайн-экспорт отказывает, а офлайн-экспорт сообщает о пропуске журнала. Для нового импорта нужен пустой или отсутствующий каталог. Импорт создаёт базу, репозитории и таблицы, восстанавливает данные и настройки доступа, но не исходную идентичность базы. Слияния с существующим каталогом нет.

### Допущенные виды операций (версия 1)

Версия 1 допускает **только DDL, без DML**. Закрытый набор видов операций
тела миграции (`model/operation.rs` в `shamir-query-types`):

* таблицы: `CreateTable`, `DropTable`, `RenameTable`;
* индексы: `CreateIndex`, `DropIndex`, `RenameIndex`; для функционального индекса обязателен `functional_op`: встроенная операция `lower`, `upper`, `trim` или `length`; `functional_args` не допускается (`crates/query/shamir-query-types/src/admin/types/schema_migration/model/operation.rs:43-67`);
* схема таблицы: `SetTableSchema`, `AddSchemaRule`, `RemoveSchemaRule`;
* функции: `CreateFunction`, `DropFunction`, `RenameFunction`,
  `CheckFunction`, `AlterFunction`;
* валидаторы: `CreateValidator`, `DropValidator`, `RenameValidator`,
  `BindValidator`, `UnbindValidator`.

Клиент проверяет модель при построении набора, сервер — при приёме тела. При включённой административной проверке операции над функциями и валидаторами, кроме удаления, требуют прав администратора. Исключение — `CreateFunction` и `CheckFunction` с `lang=shamir`, исходным текстом и без WASM-модуля: достаточно `Execute` на `compiler://`, причём для `CreateFunction` нужны пустые `net_grants` и `secret_grants`. Иначе возможен `permission_denied` ещё до проверки HMAC. Обычная авторизация цели сохраняется.

`plan` для следующей миграции и `apply` до записи в журнал отклоняют с `hmac_required` операции `DropTable`, `DropIndex`, `DropFunction`, `DropValidator`, а также `CreateFunction` с `security=definer`, непустым `secret_grants` или `replace=true` и `CreateValidator` с `replace=true`.

`BindValidator` и `UnbindValidator` должны указывать ограждённую базу. Даже после успешного `plan` операция `BindValidator` при `apply` откладывается с `schema_migration_operation_deferred`: нельзя безопасно проверить все существующие строки перед привязкой. `AlterFunction` меняет только режим `optimize`.

### Таблица стабильных кодов ошибок

Ниже — числовые коды отказов. В `WireFault` нет текста сервера и ординала. `status` может вернуть код в поле `error` типизированного результата вместе с позицией и префиксом. Клиент миграций не повторяет запросы автоматически.

| Код | Значение | Действие оператора |
|---|---|---|
| `schema_migration_in_progress` (60) | Обычная запись, DDL или `CallOp`: целевая база в `reserved` или `live` (как и прежде; `Lifecycle` само по себе это правило не меняет). Для `STATUS`/`PLAN` и свежего валидного `APPLY` на новую миграцию `Lifecycle` также даёт этот код; тот же отказ даёт удерживаемый live-раннер или резерв. Специальный повтор уже применённого ordinal обрабатывается отдельно; пока поколение закреплено за живым раннером/резервом, повтор также отказывается с этим кодом. Для `APPLY` с операциями над функциями или валидаторами либо с непустым `function_dependencies` этот код также означает, что общесерверная блокировка занята, даже если fence целевой базы свободен | Проверьте миграции и в других базах сервера. Дождитесь завершения конкурирующей операции и повторите запрос |
| `schema_migration_in_doubt` (61) | Обычная запись, DDL или `CallOp`: у цели маркер `in_doubt` (как и прежде). Для `STATUS`/`PLAN` vacant-слот с собственным хвостом `Applied` без `FenceReleased` также означает `in_doubt`: fence всё ещё принадлежит применённой миграции. Свежий `APPLY` новой миграции при таком хвосте получает тот же код; идентичный повтор уже применённого ordinal идёт отдельным путём подтверждения/освобождения. Для неразрешённой миграции несовпадающий `APPLY` может быть отклонён раньше как `predecessor_mismatch` или `checksum_mismatch`; совпадающий resume не обходит валидацию и foreign preflight. Для `PLAN` отказ также возможен при консервативной гонке, когда освобождение завершилось между чтением журнала и снимком слота: повторите `status`/`plan`. Исключение жизненного цикла — только чужая диспетчеризация: `RENAME`/`DROP` ограждённой цели, отличной от обслуживающей базы, возвращает этот код и при `reserved`/`live`; если цель — сама обслуживающая база, отказ приходит раньше, на входе в батч, с её текущим кодом состояния (`in_progress` при `reserved`/`live`, тот же `in_doubt` при маркере) | Дождитесь активного apply; иначе проверьте `status`. Если исход коммита не доказан или маркер сохраняется после неподтверждённого освобождения, выполните контролируемое переоткрытие и сравните `status`. Следуйте процедуре восстановления выше |
| `schema_migration_checksum_mismatch` (62) | Не совпал присланный checksum тела либо ID/checksum тела не совпали с уже применённым ordinal | Новая миграция: исправьте checksum, ординал тот же. Уже применённая: верните исходное тело, сверьте префикс через `status`, изменения внесите новым ординалом. Незавершённая: верните то же тело и продолжите её под тем же ординалом. Само несовпадение не требует восстановления базы |
| `schema_migration_gap` (63) | Дублирующийся ID, пропуск/перестановка ordinal, исчерпанный префикс либо `PLAN` без неприменённой миграции | Исправить набор/сверить журнал; если все миграции уже применены — план не требуется |
| `schema_migration_predecessor_mismatch` (64) | Ожидаемый predecessor не совпал с журналом | `status`, сверить префикс; apply не повторять вслепую |
| `schema_migration_follower_read_only` (65) | Любая application-schema операция (status/plan/apply) на follower/replica | Выполнять на primary |
| `schema_migration_durability_unavailable` (66) | При открытии: повреждение durable-журнала миграций, обнаруженное валидацией истории при старте — как отнесённое к базе, так и неатрибутируемое, либо физический ключ строки журнала не является 16-байтовым record id (строгий скан раздела журнала) — прерывает открытие всего ShamirDb/сервера; код виден в диагностике старта, не как wire-ответ. В рантайме: тот же код от `status`/`plan`/`apply` при повреждении, маршрутизируемом на одну базу (конверт с пригодным ключом), при неатрибутируемом конверте (могут отказать все читатели), а также при обычных отказах чтения/записи/синхронизации хранилища — сам по себе он не означает повреждение | При открытии: полный restore `data_dir` из верифицированного консистентного backup (журнал, схема и данные восстанавливаются вместе) и повторный запуск; каталог вручную не править. В рантайме: не спешите с restore — диагностируйте доступность хранилища, затем заново прочитайте `status`; apply не повторять вслепую; при незавершённых durable-намерениях состояние может вместо этого быть in-doubt |
| `schema_migration_postcondition_failed` (67) | Не выполнено постусловие операции либо ещё до исполнения `apply` не удалось найти одну из функций объявленной зависимости. В последнем случае `plan` может вернуть `UnresolvedDependencies` в `recovery_summary` | Проверьте регистрацию обеих функций и право чтения каждой (отказ в доступе — отдельная ошибка). При нарушении постусловия сверьте каталог; восстановление нужно при подтверждённом расхождении |
| `schema_migration_identity_mismatch` (68) | Целевая identity не совпала с обслуживаемой либо `BindValidator`/`UnbindValidator` целится вне fenced DB scope | Проверьте target/`reported_target` и binding scope; не подменяйте цель |
| `schema_migration_operation_deferred` (69) | Операция отложена как небезопасная (сейчас `BindValidator`) | Убрать из ещё не применённой миграции; сервер пишет `WARN` с классификацией `request refused; classified as a wire fault` и причиной в поле `cause` |

### Старый сервер / новый клиент

Сервер, который не знает операцию миграции, отвечает кодом `unsupported_operation`; клиент сообщает `MigrationError::UnsupportedServer` — обновите сервер. Код `invalid_request` означает другое (запрос отвергнут как неверный) и приходит как `MigrationError::Server`. Клиент решает по коду, текст сообщения он составляет сам.
При непустой голове журнала пустой `applied` или нулевой `fence_generation` в типизированном ответе дают `PrefixCoverage::Unverified`. Для такого префикса `apply_next` возвращает `ShapeMismatch`, если поколение нулевое или `checksum_validation` равно `Valid`, иначе — `JournalUnverified`. Перехода на DDL без журнала нет.

### Контекст: шелл R5

`shamir-server shell` использует тот же протокол; R1c поставляет клиентские API. Порядок работы оператора приведён ниже.

## Административный шелл: рабочий маршрут оператора

Поля результатов, требуемые права, пределы ответов и таблица типизированных кодов выхода собраны в [справочнике команд оболочки](#справочник-команд-оболочки) ниже; этот раздел описывает порядок действий оператора.

`shamir-server shell` — удалённый клиент, а не способ открыть каталог сервера. Интерактивный режим запускается без команды и требует TTY на stdin и stdout; пакетный режим выполняет ровно одну команду после `--`. Для команды, разобранной и дошедшей до вывода, пакетный ответ — одна LF-завершённая запись JSON Lines v1, даже при TTY, — если запись на stdout удалась: при неудачной записи полная запись не появляется, а код выхода становится 1. `-- help`/`--help` и команда, не разобранная как таковая, вывода на stdout не дают. `op` в записи — метка команды, а не индикатор отправки: локальный отказ после разбора может нести непустой `op`. `--output-version 1` — только локальная проверка версии. История команд отсутствует. Интерактивное приглашение и диагностика идут в stderr.

### 1. Профиль и проверка pin

Профили создаются оператором вручную как строгие `.ktav` файлы в каталоге профилей оболочки. На Unix каталог профилей и обычный файл профиля должны принадлежать пользователю оболочки и иметь права ровно `0700` и `0600` соответственно; на Windows нужны тот же владелец и защищённая DACL с единственной разрешающей записью полного доступа для него. Флаги ACE каталога — ровно `OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE`, файла — `0`. Символические ссылки запрещены; обычный файл профиля должен иметь ровно одну жёсткую ссылку на обеих ОС. На Windows также запрещены точки повторной обработки. Иначе — `insecure_profile`. Разрешены только адрес, транспорт, имя пользователя, key id, pin, SNI и база маршрутизации; секреты в профиль не помещаются. Pin `SHA256(server_pub_key)` нужно сверить через доверенный внеполосный канал. Отсутствующий или несовпадающий pin — отказ; режима принятия нового хоста нет. Если pin отсутствует, оболочка отказывает (`missing_pin`, код 6), перед этим пытается подключиться до проверенного challenge — секрет не читается и не отправляется — и пишет в stderr `server presented pin: <64 hex>` только если удалось получить pin. Сверьте значение по доверенному каналу и добавьте `pin: <64 hex>` в профиль. `profile list` и `profile show` локальны: первая выводит имена, вторая — поля профиля и лишь наличие pin.

Для TLS-TCP/WSS SCRAM и IPC используется версия 2 протокола рукопожатия. Сервер отклоняет приветствие версии 1 до поиска пользователя или запуска Argon2id, а затем закрывает соединение после `auth_init`, не отправляя challenge или другие байты приложения. До запуска Argon2id и отправки `client_proof` клиент проверяет подпись challenge и ограничения KDF. Если pin настроен, ключ подписанта должен совпадать с pin либо подтверждаться закреплённой цепочкой ротации; проверка выполняется до отправки proof. Несовпадение подписи или идентичности прекращает аутентификацию до отправки прикладных данных, производных от пароля. TOFU (первичное доверие) реализуется SDK, а не оболочкой; pin сохраняется только после окончательной проверки идентичности. При замене pin остановитесь и проверьте его через доверенный канал; автоматически принимать новое значение нельзя. При несовпадении pin оболочка сообщает `pin_mismatch` (`server identity pin does not match the verified pin in the profile`); в batch код выхода 6, интерактивно ввод продолжается.

```sh
shamir-server shell -- profile list
shamir-server shell -- profile show prod
```

### 2. Подключение

Укажите профиль и используйте свежую аутентификацию. Для переключения профиля в уже работающей интерактивной сессии используйте `connect NAME`; `connect` без имени использует профиль запуска, а не обязательно текущий. Команда сначала закрывает старую сессию, поэтому при ошибке нового подключения прежняя уже потеряна. Поддерживаются TLS-TCP + SCRAM, native WSS + SCRAM, QUIC + SCRAM и локальный IPC + SCRAM; `--auth key` поддерживается для аутентификации ключом. TLS-TCP/WSS SCRAM проверяет прикладной pin; IPC опирается на границу ОС плюс SCRAM и pin. API-токены, HTTP password login, token-транспорты и browser-профиль удалены; plaintext-сетевого режима и возобновления сессии нет. Никакого автоматического переподключения с повтором операции нет.

```sh
shamir-server shell --profile prod --secret-prompt -- connect
shamir-server shell --profile prod --secret-prompt -- ping
```

Для SCRAM секрет передаётся только одним источником за запуск: интерактивный скрытый prompt (без эха), `--secret-stdin`, Unix-only `--secret-fd N` или `--secret-env SHAMIR_SHELL_PASSWORD` (принимается только это имя переменной). Batch не спрашивает пароль без явного `--secret-prompt`. `--secret-stdin` читает stdin; TTY нельзя использовать как stdin/fd вместо prompt. `--secret-fd` на Windows отвергается, используйте `--secret-stdin`. Значение env может быть видно процессам того же пользователя. `--password` в argv запрещён. Для `--auth key` нужен только `--key-file PATH` или скрытый prompt; `--secret-stdin`, `--secret-fd` и `--secret-env` дают `key_source_required`, а `--key-file` вместе с prompt — конфликт источников. У `key enroll` два разных секрета: `--secret-prompt` спрашивает пароль входа, а новый ключ берётся из `--key-file` самой команды. Секреты не печатаются ни в stdout, ни в stderr; источники ограничены общим пределом чтения.

Для `--auth key` укажите в профиле `username` и `kid`, иначе — `invalid_profile`. Файл `--key-file` содержит ключ: ровно 64 шестнадцатеричных знака (пробелы и перевод строки по краям допустимы). На Unix обычный файл должен принадлежать текущему пользователю или root, без прав группы и остальных; на Windows допустимы текущий пользователь, SYSTEM и Administrators. При небезопасных правах оболочка отказывает до чтения (`insecure_key_file`) и подсказывает в stderr, как исправить права и при необходимости владельца.

### 2.1. Смена пароля

```sh
shamir-server shell --profile prod --secret-prompt -- password change --active-keys keep_active --yes
```

`--active-keys` обязателен, значения по умолчанию нет: `keep_active` оставляет ключи входа действующими, `revoke_all` отзывает все; без флага или с другим значением — `active_keys_required` (6), ничего не читается и не отправляется. Нужно подтверждение (`yes` интерактивно, `--yes` в batch). Пароли читаются только скрытым prompt (текущий, новый и новый повторно; несовпадение — `password_mismatch`) или, в batch, из `--secret-stdin`: три строки — пароль входа, текущий пароль, новый пароль. `--secret-env`, `--secret-fd` и argv для них не принимаются (`password_source_required`, `secret_on_argv_refused`). С `--auth key` используйте prompt. Сервер завершает все сессии учётной записи, включая эту: в интерактивном режиме следующая команда отвечает `primary_login_required`, выполните `connect` и введите новый пароль.

### 3. Ping и каталог

Начните с `ping`, затем используйте каталог: `db list`, `repo list`, `repo describe REPO`, `table list REPO`, `table describe REPO TABLE`, `table schema REPO TABLE`, `index list REPO TABLE`, `function list [FOLDER]`. Команды пакетного batch-пути (включая каталог) требуют в профиле базу маршрутизации с правом Read; команда дополнительно проверяется сервером по ACL своей цели. `repo describe` требует superuser и Read на репозитории. Сервер остаётся единственным источником решения о правах.

```sh
shamir-server shell --profile prod --secret-prompt -- ping
shamir-server shell --profile prod --secret-prompt -- db list
shamir-server shell --profile prod --secret-prompt -- repo describe main
shamir-server shell --profile prod --secret-prompt -- table describe main invoices
shamir-server shell --profile prod --secret-prompt -- table schema main invoices
shamir-server shell --profile prod --secret-prompt -- index list main invoices
shamir-server shell --profile prod --secret-prompt -- function list
```

### 4. Состояние и репликация

`status` показывает состояние сервера, наблюдённую при загрузке эпоху и исход штампа, uptime, роль и телеметрию с оговорками; `version show` — версию и состояние штампа. `replication subscriptions` показывает записи подписок, а не живой лаг.

```sh
shamir-server shell --profile prod --secret-prompt -- status
shamir-server shell --profile prod --secret-prompt -- replication subscriptions
```

### 5. Просмотр данных

`data head DB REPO TABLE N` возвращает ограниченный первый набор в порядке серверного сканирования — порядок не гарантирован; `N=0` локально отклоняется, а запросы больше 100 ограничиваются 100 строками. `data count DB REPO TABLE` возвращает число и доступный признак пути подсчёта. `data get DB REPO TABLE KEY [SCOPE]` делает точное чтение по Base58 RecordId; `SCOPE` (32 шестнадцатеричные цифры, инкарнация словаря хранилища) можно не указывать — клиент узнаёт его сам. Для всех трёх сервер применяет ACL; незнакомые/закрытые таблицы не раскрывают существование.

```sh
shamir-server shell --profile prod --secret-prompt -- data head billing main invoices 10
shamir-server shell --profile prod --secret-prompt -- data count billing main invoices
shamir-server shell --profile prod --secret-prompt -- data get billing main invoices KEY
```

### 6. Права

`user list`, `group tree [--db DB]`, `group members` и `rights show PATH` — просмотр; точное право просмотра (серверное `Manage` на корне ресурсов) и права изменений (superuser, `Manage` на цели, подпись текущей сессии) перечислены в [справочнике](#справочник-команд-оболочки). Изменения `chmod PATH MODE`, `chown PATH OWNER`, `chgrp PATH GROUP` требуют подтверждения: интерактивно `yes`, в пакетном режиме `--yes`; без подтверждения запрос не отправляется. Синтетический `root` изменять нельзя. Владение таблицей открывает изменение правил её схемы (группе это не выдаётся: `chgrp` и биты mode дают только доступ к данным), право на `compiler://` — компиляцию исходников ([этаж 4](./04-access.md)).

```sh
shamir-server shell --profile prod --secret-prompt -- user list
shamir-server shell --profile prod --secret-prompt -- group tree --db billing
shamir-server shell --profile prod --secret-prompt -- group members
shamir-server shell --profile prod --secret-prompt -- rights show db:billing
shamir-server shell --profile prod --secret-prompt -- chmod db:billing 0750 --yes
shamir-server shell --profile prod --secret-prompt -- chown db:billing alice --yes
shamir-server shell --profile prod --secret-prompt -- chgrp db:billing devs --yes
```

`db:billing` — селектор базы: он же выбран, чтобы пример не содержал разделителя пути. Слэш-форма `billing/main/invoices` адресует таблицу (база-хранилище-таблица); все формы селекторов — в [справочнике](#справочник-команд-оболочки).

### 7. Активность и отмена

`activity sessions` и `activity requests` показывают страницы с ограничениями; область по умолчанию — собственные строки, `--all` запрашивает расширенный просмотр (право `ActivityView` с действием `Manage` проверяет сервер). `activity cancel REQUEST_ID` — кооперативный запрос отмены, не доказательство завершения целевой операции; подтверждение обязательно (`--yes` в batch). Отмена чужого запроса требует `ActivityView` с действием `Manage` независимо от соединения: повторное подключение тем же непривилегированным пользователем право не даёт. Отдельное соединение — операционная рекомендация (управляющий запрос не конкурирует за слоты с целевой работой), а не условие авторизации. Поля, пагинация и исходы отмены — в [справочнике](#справочник-команд-оболочки).

```sh
shamir-server shell --profile prod --secret-prompt -- activity sessions
shamir-server shell --profile prod --secret-prompt -- activity requests --limit 20
shamir-server shell --profile prod --secret-prompt -- activity sessions --all
shamir-server shell --profile prod --secret-prompt -- activity cancel 42 --yes
```

### 8. Копии и расписание

`backup start --to DIR` передаёт абсолютное назначение серверу без локальной обработки; команда node-local и требует подтверждения (`--yes` в batch). `backup status` — чтение статуса, `backup cancel` без id отменяет текущий прогон и требует подтверждения. На follower запуск и отмена отклоняются `online_backup_follower_read_only`; статус доступен. Для проверки уже созданного снимка используйте объясняющую команду `backup verify SNAPSHOT`: оболочка не запускает её, а показывает ручную `shamir-server backup-verify SNAPSHOT` (проверка хеширует содержимое и не является дешёвой).

```sh
shamir-server shell --profile prod --secret-prompt -- backup start --to DIR --yes
shamir-server shell --profile prod --secret-prompt -- backup status
shamir-server shell --profile prod --secret-prompt -- backup cancel --yes
shamir-server shell -- backup verify SNAPSHOT
shamir-server shell --profile prod --secret-prompt -- backup schedule show
```

`backup schedule show` — команда только для чтения: она проецирует живую секцию `schedule` того же ответа состояния копий, которую обычная команда `backup status` не показывает (внутренний ключ `schedule` оболочка там отбрасывает, поэтому вывод `backup status` при активном расписании не меняется). Секции нет — успешный результат `state: "schedule_not_configured"`. Секция есть — `state: "configured"` и поля оболочки: `enabled`, `interval_seconds` (десятичная строка), `window` (строка или `null`), `keep_last` — **число удерживаемых копий** (десятичная строка), а не срок хранения, `run_on_start`, `next_run`, `last_run` (`null` или `started_at`, `result`, `stage`, `reason`) и `runs` — восемь десятичных счётчиков. Команда не меняет конфигурацию.

### 9. Версии

`version show` показывает версию и штамп; `version stamp` — ту же проекцию состояния штампа. Все команды `schema-migration status|plan|apply --database-id ID` требуют `ID` — Base58 RecordId: пустое значение, строка длиннее 22 байт или неверный Base58 локально отклоняются как `invalid_record_id` (код 1). `status` требует `Read` на базе, `plan` и `apply` — `Manage`; на follower все три команды отклоняются. `version migrate` только объясняет ручной план/применение `format-migrate`; оболочка миграцию не выполняет.

```sh
shamir-server shell --profile prod --secret-prompt -- version show
shamir-server shell --profile prod --secret-prompt -- version stamp
shamir-server shell --profile prod --secret-prompt -- schema-migration status --database-id ID
shamir-server shell -- version migrate
```

### 10. Объясняющие offline-команды

Оболочка никогда не запускает offline операции: только печатает ручное руководство и сообщает `executed: false`. `backup restore`, `backup snapshot`, `export logical`, `import logical`, `diag integrity` объясняют серверные `restore`, `backup`, `logical-export`, `logical-import`, `doctor`; `backup verify` объясняет отдельный `backup-verify`. Операции, открывающие каталог данных (restore, snapshot, doctor и format-migrate), требуют прав ОС; где указано в руководстве, сервер должен быть остановлен. Restore заменяет каталог данных, doctor с `--apply` чинит его на месте. Для логического импорта применяется только offline `logical-import` в новый/пустой каталог.

```sh
shamir-server shell -- backup restore
shamir-server shell -- backup snapshot
shamir-server shell -- export logical
shamir-server shell -- import logical
shamir-server shell -- diag integrity
```

Перед экспортом seed и просмотром или снятием удержаний остановите сервер. Экспорт доступен только на Unix, каталог `--out` не должен существовать, системные базы и hybrid-репозитории не экспортируются; отказ также при `resync_required`, без зафиксированных записей или при 64 действующих удержаниях экспорта в хранилище (в последнем случае освободите удержание или задайте `--hold-hours 0`). `shamir-server replication-seed-export --db DB --repo REPO --out DIR [--hold-hours HOURS]` создаёт seed и удерживает нужный журнал; значение по умолчанию — 72 часа, диапазон — 0–720 включительно (0 — без удержания). `shamir-server replication-seed-holds --db DB --repo REPO [--release ID]` показывает удержания; `--release ID` снимает указанное удержание, из-за чего реплике может понадобиться новый seed. `shamir-server replication-seed-verify DIR [--manifest-digest SHA256]` проверяет артефакт; указанный digest сверяется с вычисленным, несовпадение завершается ошибкой.

Также доступны `diag wal` и `diag durability REPO` как удалённые просмотры, не offline-модификации:

```sh
shamir-server shell --profile prod --secret-prompt -- diag wal
shamir-server shell --profile prod --secret-prompt -- diag durability main
```

### 11. Онлайн-экспорт

`export online start DATABASE [--repo REPO] [--table TABLE] [--schema-only] [--include-artifacts] [--yes]` запускает экспорт; для `table` обязателен репозиторий. Сервер не поддерживает `include_artifacts` и отклоняет эту опцию. Запуск требует суперпользователя и прав Read/Manage на включённую область. В интерактивном режиме команда возвращает квитанцию, а задание продолжает работать в той же сессии; `export online status` и `export online cancel [--yes]` доступны только в этой интерактивной сессии. В пакетном режиме `start` удерживает сессию. У запуска и запросов статуса общий дедлайн — 55 секунд. Первый опрос идёт сразу, затем между опросами оболочка ждёт секунду. Дедлайн не прерывает эту паузу, поэтому ожидание может превысить 55 секунд. Интерактивная квитанция содержит `export_id` — непрозрачную локальную метку, а не пригодный для отдельной сессии идентификатор доступа. Операции экспорта исключают системную базу `__system__`. Ошибка самого запроса статуса завершает вызов сразу и данных о задании не содержит. Терминальное состояние задания — успешный результат оболочки (код 0): `data.phase` принимает значения `done` (с меткой `artifact_name`), `failed` (с причиной в `failure`) или `cancelled`, а код 0 при `failed` не означает, что артефакт есть. Пакетные `status` и `cancel` отклоняются до отправки запроса с кодом `export_session_only`, код завершения 1 и `op: null`. Каждый пакетный вызов открывает отдельную сессию; задание принадлежит сессии, в которой его запустили. При таймауте пакетный `start` завершается с кодом 7, а при закрытии соединения задание получает сигнал отмены; при принудительном завершении процесса сигнал уходит так же. Это не гарантия отмены: задание, уже прошедшее проверку публикации, может опубликовать артефакт, и код 7 не доказывает, что артефакта нет. Сессия помнит базу задания, запущенного в ней: интерактивные `status` и `cancel` адресуют именно её; пока задание в сессии не запущено, они используют базу маршрутизации профиля. Идентификатора для последующего управления нет; файл не передаётся по протоколу, оператор получает его вне оболочки.

```sh
# Команды внутри одной интерактивной сессии:
export online start billing --yes
export online status
export online cancel --yes

# Отдельный batch-вызов ожидает терминальный статус:
shamir-server shell --profile prod --secret-prompt -- export online start billing --yes
```

Стабильные типизированные отказы оболочки: `online_export_already_running` (код 5), `permission_denied` для серверного `export_scope_denied` (код 4), `online_export_unavailable` (включая ненастроенный экспорт; код 5), `online_export_not_found` (код 5), `export_session_only` (только пакетные `status`/`cancel`; код 1). Причину и фиксированное сообщение выбирает оболочка; текст сервера не воспроизводится. Полный контракт областей, квитанций и серверных ошибок приведён выше в разделе «Online export job». Онлайн-импорта нет: `import logical` только объясняет ручную офлайн-команду `logical-import`, которая импортирует в новый/пустой каталог.

### 12. Коды завершения

Коды завершения и их слои (локальный отказ, проводной код и его типизация) сведены в [справочнике](#справочник-команд-оболочки). Две оговорки: код 6 — отказ политики оболочки или неподдерживаемая комбинация, он **не доказывает**, что запрос не был отправлен (сервер может ответить `not_supported` на отправленный запрос); код 7 — неизвестный исход (таймаут или соединение, потерянное после отправки записи: `outcome_unknown`), он не доказывает и того, что запрос был отправлен (бюджет `data head` может истечь до записи кадра), а дедлайн не вытесняет синхронную работу — проекция одной записи и финальная проверка вывода доводятся до конца.

### 13. Что делать, если…

* **Не подключается:** проверьте адрес, транспорт, доступность сервера и соответствие транспорта профилю; не переключайтесь на plaintext.
* **Pin mismatch:** остановитесь и сверяйте pin с доверенным каналом; не принимайте новый ключ автоматически.
* **Permission denied:** проверьте личность/ACL и требуемое право на целевой ресурс.
* **Копия отклонена на follower:** запускайте `backup start`/`backup cancel` на лидере, не повторяйте их на follower; `backup status` остаётся чтением локального узла.
* **Export busy:** в интерактивной работе проверьте `export online status` в той же сессии. Повторный `start` в batch не ждёт завершения уже идущего задания: конкурентный запуск сразу получает `online_export_already_running`.

### 14. Изменения, подтверждения и документы

Всякая команда, меняющая состояние, требует подтверждения: интерактивно `yes`, в пакетном режиме `--yes`; без него запрос не отправляется (`confirmation_required`, 6). Исключение — `tx begin`: он открывает транзакцию и подтверждения не требует. `data apply` из stdin требует `--yes`, даже если документ окажется только читающим; файл `--file` с одними `query` подтверждения не требует. Подтверждение проверяется до подключения. Команда, уничтожающая данные, до вопроса пишет в stderr, что именно будет потеряно (`this destroys …`); с `--yes` вопроса нет. Подпись, которую сервер требует у разрушительных операций, оболочка ставит сама.

Запрос, запись, пакет и миграция читаются как один JSON-документ из `--file PATH` или, в пакетном режиме, из stdin (после строки пароля при `--secret-stdin`); интерактивно — только из `--file` (`document_required`). При stdin документ читается и проверяется уже после подключения/входа, поэтому неверный документ не предотвращает попытку входа. Предел документа — 16 МиБ. Неизвестный ключ или неверная форма файла — `invalid_document` с причиной в stderr до подключения. Имена полей и таблиц пишутся как есть: клиент сам переводит их в идентификаторы сервера. `repo` в документе по умолчанию `main`.

Путь к полю — строка `"a.b"` или список `["a", "b"]`. Значения — JSON-скаляры и списки; двоичное значение — `{"$hex": "0a1b"}`; в записи допустимы и вложенные объекты.

Фильтр — объект с одним оператором: `eq`, `ne`, `gt`, `gte`, `lt`, `lte` (`[поле, значение]`); `in`, `not_in`, `contains_any`, `contains_all` (`[поле, [значения]]`); `contains` (`[поле, значение]`); `like`, `ilike`, `regex` (`[поле, шаблон]`); `is_null`, `is_not_null`, `exists`, `not_exists` (`поле`); `between` (`[поле, от, до]`); `fts` (`[поле, запрос, режим]`); `vector` (`[поле, [числа], k]`); `and`, `or` (`[фильтры]`); `not` (`фильтр`).

| Команда | Ключи документа |
|---|---|
| `data query` | `table`, `repo`, `where`, `select` (поля или агрегаты `{"count": "*"}`, `{"sum": "price", "as": "total"}`, также `avg`, `min`, `max`), `distinct`, `group_by`, `having`, `order` (поле или `{"field": …, "desc": true}`), `limit`, `offset`, `count_total`, `with_version`, `explain`, `as_of_version`, `as_of_timestamp`, `history` |
| `data insert` | `table`, `repo`, `rows` (список объектов) |
| `data update` | `table`, `repo`, `set`, `where` (без него — все записи), `returning` (`all`/`changed`/`unchanged`), `expected_version` |
| `data delete` | `table`, `repo`, `where` (обязателен), `returning` (bool, по умолчанию `false`), `expected_version` |
| `data upsert` | `table`, `repo`, `key` (поля, по которым ищется запись), `value` |
| `data apply` | `ops` — список `{"query": …}`, `{"insert": …}`, `{"update": …}`, `{"delete": …}`, `{"upsert": …}`, `{"call": {"function", "repo", "args"}}`; `transaction`, `isolation` (`snapshot`/`serializable`/`pessimistic`), `durability` (`buffered`/`synced`), `index_visibility` (`sync`/`async`), `limits` |

```json
{
  "table": "invoices",
  "where": {"and": [{"gt": ["total", 100]}, {"eq": ["state", "open"]}]},
  "order": [{"field": "total", "desc": true}],
  "limit": 20
}
```

### 15. Данные, транзакции и изменения

```sh
shamir-server shell --profile prod --secret-prompt -- data query billing --file query.json
shamir-server shell --profile prod --secret-prompt -- data query billing --file query.json --page-size 500
shamir-server shell --profile prod --secret-prompt -- data delete billing --file delete.json --yes
shamir-server shell --profile prod --secret-prompt -- data watch billing main invoices --events 5 --seconds 30
shamir-server shell --profile prod --secret-prompt -- changes main 0 --limit 100
shamir-server shell --profile prod --secret-prompt -- wait main 42 --timeout-ms 5000
```

`--page-size` читает один запрос через серверный курсор, не более 10 000 строк (`rows_truncated`); значение 0, а также `limit` или `offset` в документе — локальная ошибка использования. `data watch` подписывается на одну таблицу и собирает до `--events` изменений (1–1000) за `--seconds` (1–50) и отписывается; `--initial` сначала отдаёт имеющиеся записи. `--incarnations` добавляет инкарнацию таблицы в hex. Поле `ended` появляется, только если до лимита событий или времени получена причина завершения: `unknown_table` при удалении или переименовании таблицы, хранилища или базы, `dictionary_mismatch` при смене экземпляра хранилища или словаря. Потеря соединения даёт `connection_lost` (код 2). `changes` и `wait` используют хранилище базы профиля.

Целое в документе команды, которое не помещается в 64 бита (больше `u64::MAX` или меньше `i64::MIN`), отклоняется как `invalid_document`, а не округляется; число, записанное как вещественное (`1e30`), допустимо.

`wait REPO VERSION` по умолчанию ждёт до 10 000 ms; `--timeout-ms` принимает 0–50 000 ms включительно. Значение выше 50 000 локально отклоняется как ошибка использования, запрос не отправляется.

Интерактивная транзакция: `tx begin DB REPO [--isolation LEVEL]`, затем только обычные документные команды `data query/insert/update/delete/upsert/apply` той же базы идут внутри неё (`in_transaction: true`). `data head`, `count`, `get`, `watch` и запросы с `--page-size` в транзакцию не входят; обычная документная команда для другой базы отвечает `transaction_state`. Затем выполните `tx commit --yes` или `tx rollback --yes`. В пакетном режиме нет постоянной интерактивной сессии, поэтому `tx` отвечает `interactive_only`; атомарный пакет там — `data apply` с `"transaction": true`. Неизвестный исход фиксации — код 7, отказ фиксации — `transaction_aborted` (5). Если отклонённый пакет успел что-то накопить, следующие пакеты и `tx commit` отвечают `tx_rollback_only` (5): выполните `tx rollback` и начните заново.

### 16. Каталог, схемы, функции и валидаторы

```sh
shamir-server shell --profile prod --secret-prompt -- db create billing --yes
shamir-server shell --profile prod --secret-prompt -- repo create main --engine fjall --yes
shamir-server shell --profile prod --secret-prompt -- table create main invoices --file table.json --yes
shamir-server shell --profile prod --secret-prompt -- index create main invoices by_total --field total --sorted --yes
shamir-server shell --profile prod --secret-prompt -- schema set main invoices --file rules.json --yes
shamir-server shell --profile prod --secret-prompt -- table retention main invoices --max-count 10 --yes
shamir-server shell --profile prod --secret-prompt -- function create price --file price.wasm --yes
shamir-server shell --profile prod --secret-prompt -- validator bind guard main invoices --on insert,update --yes
```

Кроме `db`, все команды действуют в базе профиля. `db drop` и `repo drop` без `--cascade` сервер отклоняет, пока внутри есть хранилища или таблицы; у `table drop` `--cascade` вместе с таблицей убирает привязки валидаторов, схему и индексы, а внешний ключ другой таблицы блокирует удаление в любом случае. Документ схемы — `{"rules": [{"path": "email", "type": "string", "required": true}], "expected_version": 1}`; `schema add` читает одно правило; `table create --file` — `{"schema": [правила], "retention": {"max_count": 10}}`; правила из `create_table` действуют с самого создания: таблица появляется вместе с ними или не появляется вовсе. Проверки те же, что у `schema set`; у новой таблицы нет индексов, поэтому `unique` и `foreign_key` на саму себя отклоняются — добавьте их после индекса. Для `foreign_key` на другую таблицу нужны `Manage` на ней и индекс по одному полю верхнего уровня. Самоссылка с `ON DELETE CASCADE` запрещена и после создания индекса. Таблицу с правилами, как и после `schema set`, нельзя переименовать, и `logical-export` её не выгружает; таблицу, на которую ссылается `foreign_key`, нельзя ни переименовать, ни удалить. Ключи правила: `path`, `type`, `required`, `nullable`, `unsigned`, `unique`, `auto_now`, `auto_now_add`, `min`, `max`, `len`, `min_len`, `max_len`, `array_of`, `format`, `scalar`, `one_of`, `default`, `foreign_key` (`table`, `field`, `on_delete`, `on_update`), `compare` (`other`, `op`). `table buffer-set` читает `max_bytes`, `max_entries`, `ttl_ms`, `buffer-alter` — любое их подмножество (действуют только на репозиторий с буфером, [Этаж 3](./03-storage.md)); `repo alter --file` и `repo create --durability-file` — переопределение долговечности.

Модуль функции или валидатора берётся из `--file`; `function check` и `validator check` проверяют его без сохранения; `--replace` заменяет существующий. `function export` пишет модуль в `--out` и исходник в `--source-out` только в новые файлы (`output_file_refused`); `--source-out` создаёт файл только если у функции есть исходный текст, иначе в ответе `source: null`. Для текстовых исходников `function create/check` и `validator create/check` обязательно указывайте `--lang shamir`; экспорта валидатора сервер не предлагает.

### 17. Accounts, roles and groups

For account administration, the server resolves exact stored spelling first, then normalized login form; replies use the stored spelling. This applies to role grants/revokes, account flags and session kicking. `user drop` is exact-only: another spelling returns `not_found`, or `existed: false` with `--if-exists`. In the interactive shell without `--yes`, the account is resolved first and the operator types its actual stored name to confirm. Scripted `user drop NAME --yes` sends only `NAME` and does not resolve aliases locally. Use the spelling shown by `user list` or a startup warning for a legacy account. Before granting a key administration request, the server resolves `--user` exactly or by normalized login form, then operates on the stable account ID.

### 18. Эксплуатация и репликация

`activity transactions` и `activity cursors` показывают открытые транзакции и курсоры, `activity cancel-tx HANDLE` и `activity cancel-cursor ID` их отменяют. `shapes list REPO` и `shapes reset REPO` — статистика форм запросов. Обе команды `shapes` требуют `Manage` на `ActivityView`. `holds list REPO` и `holds cancel REPO ID` — удержания журнала для первой загрузки реплик (superuser; отмена пишется в аудит, [Этаж 9](./09-seed-recovery.md) §3.2). `ddl status REPO TABLE OP_ID` — состояние DDL-операции по `op_id` из ответа. `log`, `audit` и `metrics` — лог, журнал аудита и метрики узла (superuser), см. [Лог, аудит и метрики запросом](#лог-аудит-и-метрики-запросом).

Репликация: `replication publications`, `status`, `hello --node-id ID`, `pull DB REPO FROM`; `profile-create NAME --file profile.json` (`{"streams": [{"db": "billing", "repo": "main", "direction": …, "mode": …}]}`), `publication-create NAME --scope DB[/REPO[/TABLE]]` (обе ничего не заменяют: имя, занятое с другим содержимым, — `exists`, с тем же — успех; публикация не ограничивает, что отдаёт лидер: доступ реплики — это флаг `replicator` и право `r` на репозиторий, и `publication-drop` его не отнимает, [Этаж 8](./08-interconnect.md)), `subscription-create NAME UPSTREAM PUBLICATION PROFILE [--paused]`, `subscription-pause`/`resume`/`set-profile`, и соответствующие `drop`.

### 19. Миграции схемы приложения из файла

`schema-migration plan --database-id ID --file migrations.json` показывает план следующей миграции; если нечего применять, возвращает `nothing_to_apply: true`. `apply … --yes` применяет следующую миграцию или возвращает `applied: false`, если применять нечего; `status … --file` сверяет применённое с файлом (`coverage`). Команды с файлом, даже `status` и `plan`, без подтверждения регистрируют в словаре репозитория имена полей из файла, которых там ещё нет; для этого нужно право записи в словарь.

```json
{
  "migrations": [
    {
      "id": "0001-notes",
      "ordinal": 1,
      "name": "notes",
      "operations": [
        {"create_table": {"table": "notes", "schema": [{"path": "title", "type": "string"}]}}
      ]
    }
  ]
}
```

Операции: `create_table`, `drop_table`, `rename_table`, `create_index`, `drop_index`, `rename_index`, `set_schema`, `add_rule`, `remove_rule`, `create_function`, `drop_function`, `rename_function`, `check_function`, `alter_function`, `create_validator`, `drop_validator`, `rename_validator`, `bind_validator`, `unbind_validator`. Операции, которые сервер подтверждает подписью (удаления, замены и создание функции с `security: "definer"`), он внутри миграции отклоняет (`hmac_required`) — выполняйте их отдельными командами.

## Справочник команд оболочки

Краткий маршрут выше — операторский walkthrough; ниже собраны точные поля и ограничения. Пакетный вызов выполняет одну типизированную команду после `--`. Удалённые команды по умолчанию используют SCRAM; для входа по ключу укажите `--auth key` и задайте `kid` и `pin` в профиле. Авторизация через браузер отложена, возобновление сессии не поддерживается. ACL сессии сохраняется. Для разобранной команды, дошедшей до вывода, печатается одна LF-завершённая запись JSON Lines v1 — **если запись на stdout удалась**: неудачная запись оставляет без полной записи и даёт код выхода 1; `data` есть в каждой записи (`null` при ошибке). `op` — метка команды, не индикатор отправки: локальный отказ с профилем может нести непустой `op` (например, `op: "Status"` у `status`, отказавшего до подключения). `node` (роль и id) появляется только в успешном результате `status`, `version show`, `version stamp`; `diag wal` тоже имеет op `Status`, но у него и во всех остальных случаях `node: null`. Внутри `node` поле `node_id` может быть `null` (узел без присвоенного id). Команда и `op` — стабильные идентификаторы; код и фиксированное сообщение включаются только в запись ошибки. Серверные свободные тексты ошибок не воспроизводятся. `-- help` и `--help` печатают справку только в stderr и завершаются с кодом 0 без записи на stdout; команда, не разобранная как таковая, записи на stdout не даёт вовсе. См. [маршрут оператора](#административный-шелл-рабочий-маршрут-оператора).

### Состояние, подписки и просмотр данных

| Команда | Поля/результат схемы v1 | Авторизация и ограничения |
|---|---|---|
| `status` | `server_version` — строка; `format_epoch`, `uptime_ms` — десятичные строки; `stamp_outcome` — `created`, `adopted`, `unchanged`, `version_updated`, `inspected_stampless` или `inspected_older`; `role` — `follower` или `unknown`; `node_id` — строка или `null`; `gap_caveat`, `age_caveat` — фиксированные оговорки. `replication[]`: `db`, `repo`, `gap_versions_merged` (десятичная строка), `age` — всегда `null`, `receipt_age_ns` — десятичная строка или `null`. `repositories[]`: `db`, `repo`, `effective`, `stored`, `wal`; `effective` и `stored` — `{wal_commit` (`buffered`/`synced`), `wal_retention_max_bytes`, `changelog_retention_max_age_secs`, `changelog_retention_max_bytes` (десятичные строки), `on_wal_retention_exceeded` (`refuse_writes`/`declare_gap`), `replication_serve` (`durable`/`completed_reseed`), листья — `null` или значение}; **`stored` целиком `null`, когда переопределение не сохранено**. `wal`: `backend_mem` — булев; `watermark_w` (W), `recoverable_through` (R), `pending_versions` и счётчики `sync_*` — десятичные строки. `pending_versions=max(W−R,0)`. Если отложенных версий нет, `first_pending_version` и `first_pending_age_ns` равны `null`; иначе первая позиция — R+1, а возраст отсчитывается от наблюдения этой позиции, не от записи. Оба значения — десятичные строки; нулевой возраст возможен и при несопоставимых замерах. Без инициализированной WAL-группы счётчики и позиции нулевые; `backend_mem: false` не доказывает наличие данных на диске. Строка `replication` с `db: "(other)"`, `repo: "(other)"` — общий контейнер переполнения реестра наблюдений, идентичностей там нет. Ответ сверх этой проекции ограничен полным серверным лимитом результата (`result_too_large`, 5), когда лимит конечен, — то же для `version show`. | сервер требует суперпользователя (`permission_denied`, 4). Снимок состояния, не переизмерение штампа; `format_epoch` и `stamp_outcome` захвачены при запуске. Роль берётся из настроенного режима: `follower` только для ReadOnly, иначе `unknown`. Репликация — слитный неавторитетный агрегат, не live lag; возраст `age` неизвестен. |
| `version show` | `server_version`, `format_epoch`, `stamp_outcome`, `role`, `node_id` — те же смыслы и типы, что в `status`, без uptime и телеметрии; полный лимит результата `Status` (когда он конечен) применяется и здесь. | Сервер требует суперпользователя; версия/штамп наблюдены при загрузке. |
| `replication subscriptions` | `subscriptions[]`, только поля allowlist: `db`, `repo`, `name`, `state`, `installation_state` — строки; `state` — состояние подписки (например, `active`, `paused`), `installation_state` — только ход установки (`ordinary`, `installing`, `complete`); `recorded_identity`/`observed_identity` — `null` либо `{lineage_id, history_epoch}`, где lineage — ровно 16 байтов (в выводе массив из 16 десятичных строк), а `history_epoch` обязан присутствовать и не быть `null`; версии `upstream_bookmark`, `next_pull_version`, `local_consistent_version`, `certified_gap_first`, `certified_gap_through`, `source_history_epoch` — `null` или версия (десятичная строка); `next_pull_version` — bookmark + 1 либо `null` при переполнении. `source_lineage_id` — `null` или 16 байтов (десятичные строки); `artifact_digest` — `null` или строка. Типизированная проекция оболочки не содержит `seed_source_version` и `local_baseline_version` даже когда сервер заполнил их по квитанции установки. Общая карта может их показывать, если они присутствуют. Отсутствующее поле опускается, присутствующий `null` остаётся `null`; неизвестные поля записи отбрасываются, лишнее поле верхнего уровня или вложенное поле идентичности даёт `server_error` (5). Сервер читает весь каталог подписок, не фильтруя по базе маршрутизации; для каждой подписки выводит по строке на поток профиля с найденным локальным репозиторием. Если таких потоков нет, строка строится по записи каталога и в оболочке содержит только `name` и `state`: базы и репозитория в ней нет, ищите такую подписку по имени. Запись, которую нельзя так представить, завершает весь запрос ошибкой. Ошибка хранилища профиля завершает запрос ошибкой. | Сервер требует суперпользователя; проверяются `List` на корне и ACL базы маршрутизации; база профиля обязательна (batch-путь). Показывает записи, не живой лаг. |
| `data count DB REPO TABLE` | `count` — десятичная строка; `count_path` — `counter` (метка `__record_counter__` в статистике ответа, O(1)-счётчик), `scan` (статистика показала просканированные записи) или `unknown`; фиксированный `caveat` — только при `unknown`. | Серверный Read на базе и таблице; база профиля не нужна, потому что DB задана командой. |
| `data head DB REPO TABLE N` | `rows` — массив спроецированных записей; `rows_requested`, `rows_returned` — десятичные строки; `rows_truncated` — `true`, только когда сервер сообщил, что записи продолжаются (`has_next`), И запрос превысил жёсткий предел 100; `bytes_truncated` — проекцию остановил байтовый бюджет массива записей (бюджет выдачи, не ответа сервера); `rows_capped` — присутствует только при N > 100, фиксирует сам факт усечения запроса (N=150 даёт `rows_capped: true` при `rows_truncated: false` на последней странице); `caveat` — фиксированная оговорка о порядке. | Серверный Read. Порядок строк не гарантирован. Лимиты оболочки: не более 100 записей, 256 КиБ сериализованного массива спроецированных строк, дедлайн 5 секунд по монотонным часам на ожидание ответа и локальную проекцию. Дедлайн не вытесняет синхронную работу: одна запись проецируется целиком (стоимость одной записи ограничена только серверным лимитом результата), финальная проверка вывода доводится до конца, после чего дедлайн перепроверяется. N=0 — локальная ошибка использования. Исход при истечении — `head_wall_time` (код 7), неизвестен; повтор автоматически небезопасен. |
| `data get DB REPO TABLE KEY [SCOPE]` | Тело одной записи в схеме v1 (целые и Big/Dec — десятичные строки, байты — hex, строки санитизированы) либо `not_found` (5); не обёртка `record`. | Точный Base58 RecordId проверяется до соединения, 16–22 символа. Лимит имён `db`/`repo`/`table` — **физический** предел имени ключевого пространства хранилища (1..=255 UTF-8 байт, серверный), не логический предел DDL: имя длиннее существует, но не адресуется (проводной `invalid_request` сохраняется как `invalid_request` (5)). Ответ ограничен **полным закодированным MessagePack-ответом** (`max_result_size_bytes` → `result_too_large`, 5), не только телом записи; **упреждающее** резервирование байтового бюджета ответа (до чтения, с ожиданием, которое может припарковать запрос) происходит только когда **включены и общий бюджет, и конечный лимит результата**; если включён лишь общий бюджет, записи резервируются после чтения по размеру закодированного ответа и ожидание бюджета возможно перед возвратом, а проверка полного MessagePack-размера против лимита результата выполняется только при конечном лимите и успешном измерении (это ожидание бюджета, не видимости). Карантин проверяется повторно и при получении handle таблицы, закрывая гонку probe→lookup. Два этапа Database Read → Table Read выполняются повторно после ожидания бюджета ответа; отказ Database Read — `permission_denied` (4), отказ Table Read — `unknown_table` (5), закрытая и отсутствующая таблица неразличимы. Порядок шлюзов: absent/closed таблица получает фиксированный отказ **до** шлюза слота; таблица в карантинной repo может получить `server_busy` шлюза слота раньше, карантин (`resync_required`, 5, фиксированный текст без идентичностей) проверяется после шлюза слота. После второй проверки сервер заново разрешает родителей и сравнивает регистрацию **только если таблица ещё доступна**: обнаруженная замена — проводной `access_denied` → `permission_denied` (4); если таблица к этому моменту уже закрыта или отсутствует, вернётся `unknown_table` (5), а не отказ замены; отсутствующий родитель (после прохождения авторизации) — `unknown_db`/`unknown_repo`; проводной `server_busy` → оболочечный `server_busy` (5, retryable). Курсор не создаётся; припаркованный запрос не виден в activity requests и не отменяем оттуда. `SCOPE` — идентификатор словаря репозитория: ровно 32 шестнадцатеричные цифры (иначе локальный `usage`, 1); устаревший идентификатор — `dictionary_mismatch` (5). Без `SCOPE` SDK получает идентификатор сам и при смене словаря может повторить чтение один раз. После получения таблицы сервер повторно сверяет регистрацию и словарь до чтения. |

Порядок проверок и лимиты `data get` — в таблице выше; эти гарантии относятся к чтению данных, не ко всем операциям чтения: например, batch-admission может вернуть `server_busy` раньше проверки доступности.

### Права и изменение прав

| Команда | Доступ/права | Результат и предел |
|---|---|---|
| `user list` | База маршрутизации профиля; право `Manage` на корне ресурсов проверяет **сервер** (грубый шлюз суперпользователя эту операцию не блокирует: не-суперпользователь — владелец корня — допускается, не владелец получает `permission_denied`, 4) | `users[]`: имя, `principal64` (десятичная строка), `superuser`, `database` (строка или null). **`database` — не «база по умолчанию», а область делегирования владельца; `null` — область не задана.** |
| `group tree [--db DB]` | База маршрутизации; `Manage` на корне (как у `user list`) | `database_filter` — значение фильтра или `null`. Дерево: `resources`, `functions` и `principals`. **Локальный предел оболочки — только здесь**: не глубже 8 уровней и не больше 2000 узлов; превышение — `tree_too_large` (5). Это не серверный предел: ответ пакета сверх локальной проекции по-прежнему ограничен лимитом результата сервера (`result_too_large`, 5), и ответ приходит целиком (функции не фильтруются), поэтому большой каталог может дать `result_too_large` ещё до проекции. `--db` — фильтр, не изменение требуемого права. |
| `group members` | База маршрутизации; `Manage` на корне (как у `user list`) | `groups[]`: `{id, name, members[]}`; каждый участник — `{id, name}`, где `name` — строка **или `null`**; `id` — десятичные строки. **Своя проекция** того же ответа AccessTree без фильтра; ресурсное дерево и функции в выводе отсутствуют. Локальный предел 8 уровней/2000 узлов **не применяется**: группы и участники идут вне обхода дерева. Серверный лимит результата остаётся. |
| `rights show PATH` | База маршрутизации; `Manage` на корне (как у `user list`) | Выбирает локально один узел из ответа AccessTree; поля: `path` (нормализованная форма селектора), `name`, `kind`, `owner`, `owner_name`, `group`, `group_name`, `mode`, `setuid`, у функции также `builtin`; `owner` — десятичная строка; `group` — десятичная строка или `null` (ресурс без группы); `owner_name`/`group_name` — строка или `null`; `mode` — восьмеричная строка, дополненная до **не менее** четырёх цифр (`0o4755` печатается как `"4755"`, `0o750` — как `"0750"`). Путь не отправляется как ссылка на ресурс. |
| `chmod PATH MODE`, `chown PATH OWNER`, `chgrp PATH GROUP` | Routing database and confirmation (`--yes` in batch mode) before signing or sending; server checks superuser, `Manage` on the target and HMAC | Mutates one resource; synthetic root is refused locally (`root_mutation_refused`, 6, no request sent). The shell resolves a `chown` owner name from `user list`, exact stored spelling first and normalized login form second. `chgrp` requires an exact stored group name; a numeric-looking name is still a name. Unknown names are `unknown_principal` (5); malformed replies are `server_error` (5). Empty names, names over 256 bytes or control bytes are locally refused (`usage`, 1). MODE is 1–4 octal digits, max 7777 (`invalid_mode`, 1). |

Селектор `root` или `/` означает синтетический корень; `db:NAME` адресует базу даже с именем root; `function:NAME` — функцию, имя которой может содержать `/` и не длиннее 1024 байт; `compiler://` — компилятор исходников (только для `chmod`/`chown`/`chgrp`: в дереве доступа такого узла нет, `rights show compiler://` — `usage`); голые пути адресуют базу, хранилище или таблицу по числу компонентов, компонент таблицы — не длиннее 244 байт (предел физического имени хранилища минус суффикс `__history__`; созданная сегодня таблица несёт ещё суффикс идентификатора, поэтому реальный предел движка ниже). Селектор, не проходящий эти локальные правила, отклоняется с `usage` (1) до любого подключения; имена базы и хранилища непустые, только `[A-Za-z0-9_-]`, без локального предела длины; в имени функции запрещены управляющие байты ASCII. `rights show` проецирует только выбранный узел (потомки не входят в локальный предел узлов), хотя запрашивает всё дерево. Подпись прав — HMAC-SHA256 над каноническими байтами операции: дискриминатор, типизированная цель и новое значение. **База маршрутизации в подпись не входит и одноразового nonce нет**: тот же запрос с тем же ключом сеанса даёт тот же тег. Подпись вычисляется после подтверждения и не выводится.

### Активность

| Команда | Доступ/ограничения | Поля результата |
|---|---|---|
| `activity sessions [--all] [--limit N]` | По умолчанию `own`; `--all` требует серверного `ActivityView` с действием `Manage`. **Сессии узловые**: с `--all` видны сессии всех баз узла. `--limit` задаёт **размер страницы** (по умолчанию 50, максимум 50), всего максимум 100 строк и 10 страниц; обход прекращается при исчерпании любого предела, и `rows_truncated: true` означает отброшенные строки или невыбранное продолжение (например, `--limit 1` при 11 подходящих строках и неизменном листинге вернёт не больше `"10"` с `rows_truncated: true` — там усекает предел страниц, а не предел строк; запись может исчезнуть до показа, поэтому точное число строк не гарантируется). `--limit 0` — usage (1). | `kind`, `scope`, `rows[]`, `rows_returned`, `rows_truncated`. Строка session: `kind`, `session_handle`, `user`, `transport`, `created_at_ns`, `idle_ns`, `open_transactions`, `open_cursors` (счётчики и тайминги — десятичные строки). |
| `activity requests [--all] [--limit N]` | Целевая база; `own` по умолчанию, `--all` требует `ActivityView:Manage`. Пределы те же, что у `activity sessions`. | `rows[]`: `kind`, `request_exec_id`, `user`, `db`, `op_kind`, `state`, `elapsed_ns`, `session_handle` (десятичная строка или `null`). |
| `activity transactions [--all] [--limit N]` | База маршрутизации; права и пределы те же, что у `activity requests`. | `rows[]`: `kind`, `tx_handle`, `session_handle`, `user`, `state`, `idle_ns` (ID/время — десятичные строки). |
| `activity cursors [--all] [--limit N]` | Те же база маршрутизации, ACL и лимиты страниц, `--limit 0` — `usage` (1). | `rows[]`: `kind`, `cursor_id`, `session_handle`, `user`, `table`, `pinned_version`, `open_ns` (ID/версия/время — десятичные строки); для `table` применяется только очистка текста. |
| `activity cancel REQUEST_ID [--yes]` | База маршрутизации; подтверждение обязательно (`--yes` в пакетном режиме); ID — строгий ASCII decimal u64, иначе `usage` (1); отмена чужого запроса требует `ActivityView:Manage`. | `{outcome}`: `cancelled`, `already_finished`, `already_committing` или `not_cancellable`. |
| `activity cancel-tx TX_HANDLE [--yes]` | База маршрутизации; подтверждение обязательно (`--yes` пакетно); ID — строгий ASCII decimal u64; чужая транзакция требует `ActivityView:Manage`. | `{outcome}`: `cancelled`, `already_finished`, `already_committing`, `not_cancellable`. |
| `activity cancel-cursor CURSOR_ID [--yes]` | База маршрутизации; подтверждение (`--yes` пакетно) и формат ID; чужой курсор требует `ActivityView:Manage`. | `{outcome}`: `cancelled` или `already_finished`. |
| `logout [--others] [--yes]` | Подтверждение обязательно; завершает текущую сессию, `--others` — также остальные сессии учётной записи. | `sessions_ended` — десятичная строка. |
| `kick USER [--session HANDLE] [--yes]` | Superuser, HMAC and confirmation. USER is 1–64 bytes with no control characters; HANDLE is 1–20 ASCII digits within u64, otherwise `usage` (1). The server resolves USER by exact stored spelling first, then normalized login form; unknown user or foreign/unknown HANDLE returns `not_found` (5). Without HANDLE, ends all the user's sessions; with HANDLE, ends that session. | `sessions_ended` — десятичная строка. |

Для всех команд `activity` нужна база маршрутизации. Даже с `--all` запросы, транзакции и курсоры видны только в ней. Оболочка проверяет поля по отдельным правилам (`user` — каноническое имя логина: проходит PRECIS `UsernameCaseMapped` и совпадает со своей нормальной формой (имя `Alice` нормализуется в `alice` и поэтому заменяется), до 255 байт, без управляющих символов; `db` — `[A-Za-z0-9_-]` до 255 байт; `transport` — закрытый набор `tcp`/`ws`/`ipc`/`quic`; `op_kind` — `[a-z0-9_:]` до 64 байт), значение вне списка заменяется фиксированной строкой `<invalid>` — это правило показа, а не правило движка. В интерактивном REPL листинг печатается по строке на запись (`rows[0]`, `rows[1]`, …) с обрезкой значения до 200 символов плюс `...` (метка — до 32); пакетный вывод — прежние JSON Lines. `activity cancel` принимает только ASCII-десятичный ID: без знака, пробелов и префикса, не больше 20 цифр, в пределах u64 (`usage`, 1). Отменяемая работа может уже иметь частичные эффекты; timeout после отправки не доказывает, что операция не выполняется. Интерактивно отклонённое подтверждение (`confirmation_required`) запоминается на время сессии: обычное завершение (`exit`/`quit`/EOF) даст код 6. Прерывание (Ctrl+C, код 130) и ошибка чтения терминала возвращают свой код и запомненное 6 не отменяют, но и не обязаны воспроизводить.


### Лог, аудит и метрики

Все три команды требуют суперпользователя и базы маршрутизации профиля, хотя отвечают обо всём узле. Подтверждение не нужно. `--limit 0` — `usage` (1). `--from-ns` и `--through-ns` — наносекунды эпохи Unix, как в поле `time_ns`.

| Команда | Что читает | Поля результата |
|---|---|---|
| `log [--level LEVEL] [--target PREFIX] [--contains TEXT] [--from-ns NS] [--through-ns NS] [--limit N] [--after CONTINUATION]` | Одна страница кольца: новейшие строки первыми, с `--after` — более поздние в порядке записи. По умолчанию 100 строк, максимум 1024. | `records[]`: `seq`, `time_ns` (десятичные строки), `level`, `target`, `message`, `truncated`; `records_returned`, `lines_lost`, `restarted`, `truncated` (более старые подходящие строки не вошли), `damaged_lines`, `too_long_lines`, `continuation`. |
| `log --file …` | Файл лога от конца. Несовместимо с `--follow`. | Те же, но вместо `seq` — `offset`; `file_change`, если файл сменился. |
| `log --follow [--seconds S] …` | Последние строки и то, что появится за S секунд (по умолчанию 10, максимум 50), но не больше 10 000 строк (последняя страница помещается целиком); запрос повторяется раз в секунду. | Строки в порядке записи, без повторов; `lines_lost` — сколько строк сервер не успел сохранить между запросами. `ended` — почему сбор закончился: `seconds`, `lines` (набралось 10 000), `interrupted` (Ctrl+C) или код ошибки, например `connection_failed`. `busy_replies` — сколько раз сервер ответил `server_busy`: после первого ответа такой запрос повторяется через секунду, сбор продолжается. После первого ответа ошибка или Ctrl+C не отменяют собранное: оно выводится с кодом завершения 0, поэтому сценарий должен проверять `ended`. С `--after` и полученным `continuation` следующий вызов продолжает с того же места. |
| `audit [--user USER] [--event EVENT] [--result RESULT] [--from-ns NS] [--through-ns NS] [--limit N] [--after CONTINUATION]` | Журнал аудита, новейшие записи первыми. По умолчанию 100, максимум 1000. | `records[]`: `seq`, `time_ns`, `event`, `transport`, `user`, `ip_subnet`, `session_id_prefix` (hex), `result`, `details`; `records_returned`, `damaged_lines`, `too_long_lines`, `damaged_files`, `unreadable_files`, `continuation`. |
| `metrics [PREFIX] [--limit N]` | Текущие метрики. По умолчанию 1000 серий, максимум 10000. | `samples[]`: `name`, `kind`, `labels`, `value`, у гистограмм `buckets`, у сводок `quantiles`, у обеих `sum` и `count`; `samples_returned`, `total`, `truncated`. Бесконечность и NaN — `{"$nonfinite": …}`. |

`log --file` и `audit` делают до десяти запросов, пока не наберут нужное число записей. Если `continuation` не `null`, чтение не дошло до конца: передайте его в `--after`. Каждый запрос команды `audit` — отдельная запись в аудите сервера.

В интерактивном режиме строка лога выводится текстом: время в UTC, уровень, источник и сообщение. От сообщения остаётся около тысячи знаков, полное — в пакетном режиме. Ctrl+C во время `log --follow` заканчивает сбор, а не оболочку. Если сбор закончился потерей соединения, следующей командой должна быть `connect`.

### Коды завершения

| Код | Значение |
|---:|---|
| 0 | Команда выполнена, выведена справка или REPL завершён обычным `exit`/`quit`/EOF. Отказ подтверждения (`confirmation_required`) сохраняется до обычного выхода и меняет его код на 6. Код 0 сам по себе не доказывает, что результат записан. |
| 1 | Локальная ошибка использования, включая `invalid_record_id`, `export_session_only`, `invalid_document`, `document_required`, `interactive_only`, `transaction_state` и `usage`. |
| 2 | Ошибка соединения или транспорта. Если связь потеряна и исход записи неизвестен, код выхода — 7. |
| 3 | Ошибка аутентификации, включая `login_refused` и `primary_login_required`. |
| 4 | Отказ прав. Оболочка печатает `permission_denied` (проводные `access_denied` и `export_scope_denied` отображаются так же). |
| 5 | Типизированная ошибка сервера или операции, включая `unknown_table`, `not_found`, `server_error`, `tree_too_large` и `cancelled`. Код проводной таблицы печатается как есть; неизвестные строки — `server_error`. |
| 6 | Отказ политики оболочки или неподдерживаемая комбинация: неподтверждённая команда, root-мутация, `not_supported` и локальные отказы ниже. Неверный MODE даёт код 1. Код 6 не доказывает, что запрос не был отправлен: сервер может вернуть `not_supported` на отправленный запрос. |
| 7 | Неизвестный исход записи (`outcome_unknown`) или таймаут с неизвестным исходом (`timeout_outcome_unknown` / `head_wall_time`). Повтор небезопасен; `retryable: false`. |
| 130 | Прерывание. |

При неизвестном исходе записи оболочка сообщает `outcome_unknown`, выход 7, и не повторяет запрос. Если она получила серверный ответ-код, для которого SDK может безопасно ограничить значение стабильным `WireFaultCode`, поле `server_code` рядом с `code: outcome_unknown` содержит его метку; неизвестный peer-код не выводится. Сообщение в этом случае говорит, что сервер ответил отказом с возможными частичными эффектами, а не что ответ был потерян. `cancelled` сохраняет собственный код 5.

**Локальные отказы оболочки** (никогда не отправляются на провод):

| Ситуация | Код оболочки | Выход |
|---|---|---:|
| Некорректный KEY у `data get` | `invalid_record_id` | 1 |
| Неверный MODE у `chmod` | `invalid_mode` | **1** |
| Документ не читается или не той формы | `invalid_document` | 1 |
| Команде нужен `--file` (интерактивный режим) | `document_required` | 1 |
| `tx` в пакетном режиме | `interactive_only` | 1 |
| `tx commit`/`rollback` без открытой транзакции, повторный `begin`, команда другой базы внутри транзакции | `transaction_state` | 1 |
| Аргумент с секретом до разбора команды или справки: `--key`, `--key-hex`, `--password`, `--old-password`, `--new-password`, `--private-key`, `--seed` (включая форму `=`) | `secret_on_argv_refused` (только stderr) | 6 |
| Несколько селекторов `--secret-*`; вход SCRAM с `--key-file` оболочки; вход по ключу с `--key-file` и `--secret-prompt` сразу | `secret_source_conflict` | 6 |
| Вход SCRAM: в пакетном режиме не задан источник пароля или выбранный stdin/fd подключён к терминалу | `insecure_secret` | 6 |
| Windows `--secret-fd` при входе SCRAM (при входе по ключу и `key enroll` раньше срабатывает `key_source_required`) | `secret_fd_windows` | 6 |
| Unix `--secret-fd` больше `i32::MAX`; переменная окружения, отличная от `SHAMIR_SHELL_PASSWORD` | `usage` | 1 |
| Нет указанной переменной, в её значении есть CR/LF, ошибка чтения stdin/fd, пустой или не UTF-8 секрет; пустой ввод при скрытом запросе, в том числе ключа | `invalid_secret` | 6 |
| Секрет длиннее 4096 байт | `secret_too_long` | 6 |
| Не удалось скрыто запросить секрет | `secret_prompt_unavailable` | 6 |
| Вход по ключу или `key enroll`: указан stdin, fd или переменная окружения либо в пакетном режиме нет ни `--key-file`, ни `--secret-prompt`. В REPL скрытый запрос используется по умолчанию | `key_source_required` | 6 |
| Пустой путь, путь длиннее 4096 байт или управляющие символы | `usage` | 1 |
| Ошибка открытия/проверки приватности файла ключа или ошибка чтения | `invalid_secret` | 6 |
| Небезопасный владелец или права файла ключа (подсказка в stderr). Unix: обычный файл должен принадлежать текущему пользователю или root, без прав группы и прочих; Windows: проверяются владелец и ACL | `insecure_key_file` | 6 |
| Файл ключа пуст, больше 4096 байт или не в UTF-8; в файле или при скрытом вводе ключ после удаления краевых пробельных символов ASCII не состоит из 64 шестнадцатеричных цифр | `invalid_credential` | 6 |
| Для входа по ключу нет `kid` в профиле или `kid` не соответствует `[A-Za-z0-9_-]{1,64}` | `invalid_profile` | 6 |
| В профиле нет `pin` | `missing_pin` | 6 |
| В профиле записаны поля `password`, `secret`, `private_key`, `key_hex` или `seed` | `obsolete_profile_field` | 6 |
| `password change` без `--active-keys keep_active\|revoke_all` | `active_keys_required` | 6 |
| `password change` или создание пользователя в пакетном режиме без `--secret-prompt` и без `--secret-stdin` | `password_source_required` | 6 |
| При скрытом вводе повтор нового пароля отличается | `password_mismatch` | 6 |
| При смене пароля: меньше 12 или больше 1024 символов Unicode, только пробельные символы либо один повторяющийся символ | `password_policy` | 6 |
| Файл вывода `function export` уже есть или не пишется | `output_file_refused` | 6 |
| Неизвестное имя владельца/группы при мутации | `unknown_principal` | 5 |
| Селектор `rights`/мутации не разбирается; `--limit 0`; мутация прав или команда активности при профиле без базы маршрутизации | `usage` | 1 |
| Узел, выбранный `rights show`, отсутствует в полученном дереве | `not_found` | 5 |
| Подтверждение не получено | `confirmation_required` | 6 |
| Мутация адресует корень ресурсов | `root_mutation_refused` | 6 |
| Локальный предел `group tree` превышен | `tree_too_large` | 5 |
| Проекция записи глубже 32 уровней (отказ после получения ответа) | `projection_limit` | 5 |
| Таймаут с неизвестным исходом / `data head` deadline | `timeout_outcome_unknown` / `head_wall_time` | 7 |

При смене пароля подтверждение запрашивается до входа. После входа из stdin читаются две строки: текущий и новый пароли. Для создания пользователя нужна одна строка с новым паролем. Повтор нужен только при скрытом вводе.

**Повторять ли команду.** Ошибка содержит `retryable` (JSON boolean; stderr — `yes|no`) из SDK `is_retryable`; это не автоматический повтор. Отказы до разбора командной строки содержат только код и сообщение. `connection_failed`, `rate_limited`, `server_busy` дают `true`. Для `transaction_aborted` значение зависит от причины отката. Для `login_refused` значение `true` возможно только при отказе до получения запроса сервера на доказательство пароля; при неизвестном исходе записи значение всегда `false`. Поэтому `server_busy` в ответ на пакет из нескольких операций с записью оболочка показывает как `outcome_unknown` (выход 7): сверьте данные, прежде чем повторять. Так же она показывает отказ одной административной команды, если его код не доказывает, что ни один её шаг не выполнен: например, `invalid_request` на создание индекса.

**Проводной код → код оболочки** (код выхода — по коду оболочки, см. первую таблицу):

| Проводной код | Код оболочки | Выход |
|---|---|---|
| `not_found` | `not_found` | 5 |
| `unknown_table` | `unknown_table` | 5 |
| `unknown_db` | `unknown_db` | 5 |
| `resync_required` | `resync_required` | 5 |
| `result_too_large` | `result_too_large` (кроме `projection_limit` — это локальный код выше) | 5 |
| `permission_denied`, `access_denied`, `export_scope_denied` | `permission_denied` | 4 |
| `invalid_owner`, `hmac_mismatch`, `hmac_required`, `tx_rollback_only` | те же | 5 |
| `read_only_replica` | `read_only_replica` | 5 |
| `nesting_too_deep` (вложенность сверх предела сервера; команду нужно упростить) | `nesting_too_deep` | 5 |
| `cancelled` (целевой запрос был отменён другим оператором — не путать с успешным ответом отмены `data.outcome: cancelled`) | `cancelled` | 5 |
| `session_expired`, `session_invalidated` | `primary_login_required` | 3 |
| `rate_limited` | `rate_limited` | 5 |
| `not_supported`, `unsupported_operation` (в том числе ненастроенный экспорт и `online_export_unsupported`: по проводу они приходят этим кодом) | `unsupported` | **6** |
| `backup_already_running`, `backup_invalid_destination`, `backup_unavailable`, `backup_io_error`, `online_backup_follower_read_only`, `schema_migration_follower_read_only`, `online_export_already_running`, `online_export_unavailable`, `online_export_not_found` | те же | 5 |
| `schema_migration_in_progress`, `_in_doubt`, `_checksum_mismatch`, `_gap`, `_predecessor_mismatch`, `_durability_unavailable`, `_postcondition_failed`, `_identity_mismatch`, `_operation_deferred` | те же | 5 |
| Недопустимая область или форма онлайн-экспорта (в том числе несуществующий репозиторий) | `validation` | 5 |
| Внутренняя ошибка сервера | `internal`; при неизвестном исходе записи — `outcome_unknown` | 5; 7 |
| Любой прочий код таблицы проводных кодов (`unique_violation`, `tx_conflict`, `server_busy`, `invalid_request`, `unknown_repo` и др.) | тот же код с локальным текстом SDK | 5 |
| Строка, которой в таблице нет | `server_error` | 5 |

## Поиск и отмена зависшего запроса

Для отмены достаточно текущего соединения, если на нём есть свободное разрешение. На каждом соединении их ровно 32. Сервер получает разрешение до чтения кадра, поэтому при занятых разрешениях даже отмена ждёт. В этом случае откройте второе соединение с аутентификацией по паролю или ключу.

Отдельный лимит сеанса `security.query_limits.max_in_flight_requests_per_session` (по умолчанию 32) распространяется и на `ListActivity`: если слотов нет, сервер вернёт `server_busy`. `CancelRequest`, `CancelTx` и `CancelCursorAdmin` не занимают слот сеанса, не расходуют байтовый бюджет ответа и не ограничены заданным вызывающим размером результата. Транспортный предел и ограничение частоты (`rate_limited`) действуют и для них.

Запросите `ListActivity` в целевой базе. Для своих запросов достаточно `Own`; для просмотра чужих укажите `All`. Просмотр и отмена чужой работы требуют `ActivityView:Manage`. Для следующей страницы передайте `page.continuation`, не меняя `scope` и `kind` (иначе `invalid_request`). Сверьте узел, базу, сеанс, операцию и время. Для отмены нужен серверный `request_exec_id`, а не клиентский `rid`: сервер ищет цель на всём узле.

```rust
use shamir_client::{Client, ClientError};
use shamir_query_types::admin::activity::{
    ActivityKind, ActivityPage, ActivityRow, ActivityScope, CancelOutcome, ListActivityReq,
};

async fn list_own_requests(control: &Client, db: &str) -> Result<ActivityPage, ClientError> {
    control
        .list_activity(
            db,
            ListActivityReq {
                scope: ActivityScope::Own,
                kind: ActivityKind::Requests,
                limit: Some(64),
                continuation: None,
            },
        )
        .await
}

// selected — проверенная оператором строка из page.rows.
async fn cancel_selected_request(
    control: &Client,
    db: &str,
    selected: &ActivityRow,
) -> Result<Option<CancelOutcome>, ClientError> {
    match selected {
        ActivityRow::Request { request_exec_id, .. } => {
            let id = *request_exec_id;
            control.cancel_request(db, id).await.map(Some)
        }
        _ => Ok(None),
    }
}
```

| Исход (`CancelRequest`, `CancelTx`, `CancelCursorAdmin`) | Что означает и что делать |
|---|---|
| `cancelled` | Отмена принята. `CancelRequest`: цель может ещё выполняться. Ошибка `cancelled` исходного запроса возвращается до проверки размера результата. `CancelTx`: транзакция удалена из реестра, освобождение блокировок ожидалось до ответа; panic и отмена задачи журналируются как `warn`. Если ожидающий вызов сброшен, логирование не гарантировано; при закрытом допуске освобождение выполняется в рамках вызова, без владельца реестра — отдельно. Подготовленные изменения не публикуются. `CancelCursorAdmin`: курсор удалён из реестра; начавшийся `FetchNext` публикует страницу только если выиграл арбитраж, иначе получает `cursor_not_found`. Снимок освобождается после последней ссылки. |
| `already_finished` | Запрос отсутствует, завершён или уже отменён; проверьте ответ исходного запроса. Для транзакции и курсора дескриптор мог исчезнуть или быть заменён (замена не затрагивается); для курсора закрытие могло только начаться, удаление не гарантировано. |
| `already_committing` | Только `CancelRequest` и `CancelTx`. `CancelRequest`: запрос уже защищён от отмены — он вошёл в фазу фиксации или дошёл до запуска `Call` либо записывающей административной операции. `CancelTx`: на момент проверки транзакция уже начала фиксацию; дождитесь нормального исхода фиксации у владельца (если фиксация успела завершиться раньше отмены, ответ будет `already_finished`). Для курсоров не встречается. |
| `not_cancellable` | `CancelRequest` не прерывает `TxBegin` (`tx_open`) и `TxExecute`. `CancelTx` не ждёт освобождения контекста транзакции: если блокировку держит `TxExecute` или предварительное чтение при фиксации, дождитесь возврата и повторите отмену. Для курсоров этот исход невозможен. |

Отмена кооперативная: сервер проверяет её в контрольных точках и может
разбудить запрос в следующих ожиданиях, пока запрос не защищён от отмены:

| Статус | Какое ожидание можно прервать |
|---|---|
| `waiting_lock` | Ожидание блокировки строки, мьютекса записи в уникальный индекс до фиксации или мьютекса воспроизведения журнала (drainer). |
| `waiting_visibility` | Ожидание подтверждения видимости версии при чтении. |
| `waiting_budget` | Ожидание свободной ёмкости байтового бюджета: по истечении 30 секунд сервер возвращает `server_busy`, не `cancelled`. В оболочке это выход 5 и `retryable: true`, а для пакета из нескольких операций с записью — `outcome_unknown`, выход 7. |

При воспроизведении журнала отмена прерывает только ожидание мьютекса. Уже начатый проход завершается полностью.

Через `CancelRequest` отменяются только зарегистрированные пакеты с поддержкой отмены. Если сеанс завершился до начала выполнения пакета, пакет не запускается. Ответы `TxExecute` учитываются в доле сеанса в общем бюджете `max_inflight_response_bytes`; у `TxCommit` нет записи в реестре запросов. `Call` и записывающие административные операции переходят в защищённую фазу атомарным CAS непосредственно перед защищённым эффектом. Для части DDL подготовка и получение блокировок предшествуют CAS, поэтому отмена может запретить эффект, хотя подготовка уже шла. После CAS отмена не включается до конца пакета. WASM-вызов принудительно не прерывается; бюджет инструкций не ограничивает время ввода-вывода хоста.

На реплике (follower) применение потока репликации не регистрируется в
списке запросов и не отменяется. Незарегистрированный ID даст
`already_finished`, а не `not_cancellable`. Свои обычные пакеты на реплике
можно отменять по тем же правилам.

### Отмена открытой транзакции и курсора

**Отдельные операции.** `CancelTx` отменяет открытую интерактивную
транзакцию по её дескриптору `tx_handle`, а `CancelCursorAdmin` — курсор
по `cursor_id`. Каждая из трёх операций отмены, включая `CancelRequest`, должна быть единственной операцией самостоятельного нетранзакционного пакета; вложение в Batch/ForEach, транзакционный пакет, дополнительные операции, а также `when` или непустой `after` запрещены (`invalid_request`). Сеансовая команда `DbRequest::CancelCursor` всегда отвечает `CursorClosed`, в том числе для чужого или отсутствующего курсора, и закрывает только собственный курсор вызывающего.

Для управляющего соединения действует общий лимит `security.connection.max_active_connections` (по умолчанию 1000). Владелец может отменить простаивающую транзакцию на том же соединении по `tx_handle` из `TxOpened`.

Порядок для управляющего соединения и работы, выполняющейся на другом:

1. Подключитесь к тому же узлу и пройдите аутентификацию.
2. Для целевой базы вызовите `list_activity` с `ActivityKind::Transactions` или
   `ActivityKind::Cursors`, `scope: Own` для своих записей или `scope: All` для
   чужих (требуется `ActivityView:Manage`).
3. Возьмите `tx_handle` (`ActivityRow::Transaction`) или `cursor_id`
   (`ActivityRow::Cursor`) из строки.
4. Проверьте, что строка относится к нужной базе и узлу; затем отправьте
   `cancel_tx` или `cancel_cursor_admin` и разберите `CancelOutcome`. Владелец
   может использовать полученный при создании handle/id и вызвать отмену со
   своего соединения без просмотра активности.

```rust
use shamir_client::{Client, ClientError};
use shamir_query_types::admin::activity::{
    ActivityKind, ActivityPage, ActivityRow, ActivityScope, CancelOutcome, ListActivityReq,
};
use shamir_query_types::wire::CursorId;

async fn list_transactions(control: &Client, db: &str) -> Result<ActivityPage, ClientError> {
    control
        .list_activity(
            db,
            ListActivityReq {
                scope: ActivityScope::Own,
                kind: ActivityKind::Transactions,
                limit: Some(64),
                continuation: None,
            },
        )
        .await
}

// selected — проверенная оператором строка из page.rows.
async fn cancel_selected_tx(
    control: &Client,
    db: &str,
    selected: &ActivityRow,
) -> Result<Option<CancelOutcome>, ClientError> {
    match selected {
        ActivityRow::Transaction { tx_handle, .. } => {
            control.cancel_tx(db, *tx_handle).await.map(Some)
        }
        _ => Ok(None),
    }
}

async fn cancel_selected_cursor(
    control: &Client,
    db: &str,
    selected: &ActivityRow,
) -> Result<Option<CancelOutcome>, ClientError> {
    match selected {
        ActivityRow::Cursor { cursor_id, .. } => {
            control
                .cancel_cursor_admin(db, CursorId(*cursor_id))
                .await
                .map(Some)
        }
        _ => Ok(None),
    }
}
```

| Состояние строки `Transactions` | Что означает |
|---|---|
| `active` | Транзакция зарегистрирована и ещё не вошла в фиксацию. Строка не показывает, выполняется ли на ней запрос: пока контекст занят, `CancelTx` ответит `not_cancellable`; простаивающую транзакцию можно отменить. `TxBegin` (`tx_open`) отображается как строка `Requests`, а не `Transactions`; список `Transactions` показывает только зарегистрированные интерактивные транзакции, открытые через `TxBegin`. |
| `awaiting_commit` | Это наблюдение текущего состояния: фиксация началась, и транзакция остаётся в списке до конца фиксации. Оно не гарантирует исход более позднего `CancelTx`: при гонке отмена может увидеть `Committing` и ответить `already_committing` либо увидеть уже удалённую запись и ответить `already_finished`; фиксация сообщит владельцу свой обычный исход. |
| `expired_pending_reap` | Транзакция превысила абсолютный срок жизни или idle-TTL и ещё зарегистрирована. Reaper удалит её после повторной проверки. `TxExecute` продлевает idle-срок, но не абсолютный; при истечении абсолютного срока `TxExecute` удаляет транзакцию и отвечает `tx_expired`. |

**Что видит владелец.** После успешного `CancelTx` дескриптора больше не
существует: следующий `TxExecute`, `TxCommit` или `TxRollback` получает
`tx_not_found`. Подготовленные изменения не становятся видимыми. Отмена
удаляет запись и отбрасывает транзакцию. Обычно вызов ждёт освобождения блокировок; если эта задача завершается ошибкой, ошибка журналируется, но исход отмены уже может быть `cancelled`. При закрытом приёме задач блокировки освобождаются прямо в текущем вызове. Если ожидание отменено, защитный механизм запускает освобождение отдельно и пишет предупреждение. Без работающего runtime освободить блокировки нельзя; они снимутся при завершении процесса. Слот сеанса освобождается при
удалении записи, MVCC-снимок — при исчезновении последней ссылки на
транзакцию. Отменённая строка исчезает из списка.

**Завершение транзакции и блокировки.** Откат, уборка reaper'ом, закрытие
сеанса, отказы `tx_too_large` и лимитов, а также фиксация освобождают
удерживаемые блокировки. Освобождение привязано к хранилищу, в котором
транзакция их получила: переименование или замена репозитория не меняет
хранилище для освобождения. Если выполняющийся запрос ещё удерживает ссылку
на транзакцию, освобождение начнётся после его завершения. Повторное
освобождение безопасно и не снимет блокировку, уже полученную другой
транзакцией. Чтобы завершить простаивающую транзакцию до уборки reaper'ом,
используйте `CancelTx`.

**Освобождение при фиксации.** До передачи контекста механизму фиксации его
удерживает `ParkedCommitCleanup`. При отказе авторизации блокировки
освобождаются, а при отмене незавершённого вызова защитный механизм запускает
освобождение отдельно. После передачи контекста движок также освобождает
блокировки при отказах, включая исчезновение или замену исходного
репозитория. Освобождение асинхронное; без работающего runtime выполнить его
невозможно.

**Курсоры.** У `CancelCursorAdmin` возможны только `cancelled` и
`already_finished`; `not_cancellable` и `already_committing` к курсорам
не применяются. Отменённый курсор удаляется из реестра, а его
закреплённый снимок освобождается обычным путём drop, когда исчезает
последняя ссылка на курсор: `FetchNext`, уже получивший курсор до
удаления, держит снимок до своего возврата и либо успевает вернуть
страницу, либо проигрывает отмене и отвечает `cursor_not_found`.
Новый `FetchNext` владельца, начатый после удаления, получает
типизированный код `cursor_not_found`:
явное закрытие не оставляет tombstone, поэтому это не `cursor_expired`.
Сеансовая команда владельца `DbRequest::CancelCursor` на уже закрытый
или неизвестный курсор ошибкой не считается — сервер идемпотентно
отвечает `CursorClosed`, и клиентский `CursorStream::close()` возвращает
`Ok(())`. Курсор, который ни разу не появлялся в списке (у него нет
строки активности), не привязывается к пользователю и даёт
`already_finished`.

**Чего отмена не делает.** Транзакцию, уже вошедшую в фазу фиксации
(строка в состоянии `awaiting_commit`), отменить нельзя: `CancelTx`
вернёт `already_committing` (или `already_finished`, если фиксация успела
завершиться) и ждать фиксацию не будет — она завершится и
сообщит владельцу свой обычный исход. Пока `TxExecute` удерживает контекст транзакции,
`CancelTx` вернёт `not_cancellable`, не будет ждать и не прервёт его. Сам
`TxExecute` нельзя отменить через `CancelRequest`. Дождитесь возврата запроса,
затем повторите `CancelTx`. Пока запрос не завершился, его подготовленные
изменения остаются в той же транзакции.

**Права.** Отмена работы собственного пользователя (любого его сеанса)
требует только аутентификации; отмена работы другого пользователя — права
`ActivityView:Manage`, которое проверяется обычным путём авторизации, а не
через superuser-гейт: операции отмены исключены только из грубого
административного гейта, и это исключение само по себе ничего не
разрешает. Для `CancelRequest` отсутствующая строка отвечает
`already_finished`; существующая чужая строка требует `Manage`. Для
`CancelTx`/`CancelCursorAdmin` неизвестный дескриптор (а также tx, уже
исчезнувший к моменту ответа) может дать `already_finished` до проверки
прав; живая чужая цель без `Manage` даёт `permission_denied`. Ответы
различимы, поэтому непривилегированный вызывающий может различить некоторые
случаи существования живой чужой цели; ответ не раскрывает её владельца или
содержание. Дескрипторы не следует считать секретом или capability:
владелец получает `tx_handle` в `TxOpened`, `cursor_id` — в `CursorPage`, а
доступ к строке активности также может их показать. Cursor ID не всегда
отражён в активности: `CreateCursor` может вернуть id без регистрации
активного курсора, если все строки помещаются на первую страницу. Проверка
идентичности при удалении защищает замену под тем же id: такая гонка даёт
`already_finished`, не отменяя заменённый курсор. Метаданные активности
курсора фиксируются при `CreateCursor`.

Если аудит включён, сервер best-effort ставит в аудит отказы
`already_committing` и `not_cancellable` всех трёх операций, а для
`cancel_tx` и `cancel_cursor_admin` — успешную отмену (`cancelled`) чужой
работы; отказ авторизации и уже завершённая цель не аудируются. Успешная
отмена своей работы и успешный `CancelRequest` также не аудируются. События
называются `cancel_tx`, `cancel_cursor_admin` и `cancel_request`; запись
содержит целевой id и исход. Аудит не гарантирует запись: очередь ограничена
256 заданиями в целом и 32 на principal, а закрытие, насыщение или сбой
добавления могут отбросить задание. Ответ отмены не ждёт аудита. При
трёхсекундном drain отменяются только ещё не начавшие выполняться blocking
задания; уже запущенные продолжают работу.

**Метрика.** Каждый `CancelOutcome`, который вернула любая из трёх
операций отмены, увеличивает ровно одну серию счётчика
`shamir_cancellations_total{result="cancelled|already_finished|already_committing|not_cancellable"}`.
Отказ `permission_denied` и ошибки допуска и проверки запроса не считаются:
счётчик увеличивает только возвращённый `CancelOutcome`.
У счётчика четыре фиксированных значения `result`, нет меток пользователя
или сеанса; он ведётся на экземпляр сервера и экспортируется на `/metrics`.


## Статистика по формам запросов

Движок считает не тексты запросов, а **формы**: одна форма — один
канонический ключ из 128 бит, в который свёрнуто то, что определяет
работу операции, и ничего из того, что определяет её данные. В ответе
ключ приходит как 32 шестнадцатеричных символа нижнего регистра и три
счётчика: `executions`, `total_nanos`, `errors`. Ответ не содержит имён
таблиц и полей, значений фильтров или пользователей. Это не обещание
секретности: ключ — обычный 128-битный хеш, а не криптографическое
обезличивание; известные/подбираемые формы могут сопоставляться с ключом.
Имя таблицы участвует во входе хеширования и из ответа не восстанавливается
напрямую.

### Что учитывается и что нет

Учитывается исполнение **одной операции над данными**: только `Read`,
`Insert`, `Update`, `Delete` и `Set`. `Call`, административные операции и
все остальные виды в статистику не попадают вовсе — учёт стоит там же,
где снимается длительность операции над данными.

Операция, не дошедшая до своего исполнительного этапа после разрешения
таблицы и интернера, формой не становится: неизвестная таблица, отказ в
правах, ошибка разрешения репозитория, отказ проверки запроса (глубина
фильтра, шаблон, форма значений — проверка выполняется до запуска операции) не
оставляют ни строки, ни счётчика. Ошибки уже внутри исполнения
(например, несовпадение типа значения с полем), наоборот, попадают в
`errors`. Поэтому «в списке нет строки» **не** означает «такого трафика
не было»: это может быть трафик, падавший до таблицы, трафик другого
узла, трафик до перезапуска или до сброса, либо трафик, который
сворачивается в другую форму. Учёт — одна запись на исполнение,
синхронно, в той же точке, что и гистограмма длительности: `total_nanos`
— то же измерение, что попадает в `shamir_query_duration_seconds`.

### Что сворачивается в форму

* `Read`: поля и агрегаты (функция, поле, `count(*)`, число аргументов,
  `DISTINCT`), функции и выражения; `distinct`; структура и порядок `where`
  (операторы, пути, вложенность, длины списков `In`/`NotIn`/`Contains*`);
  `group by`/`having`; `order by` с направлением и размещением null; тип
  пагинации. `LimitOffset` учитывает наличие limit и нулевой/ненулевой offset;
  `Page` — нулевой/ненулевой page и page_size; `After` — наличие limit.
  Ненулевые значения пагинации сами по себе не входят.
* `Update`: `where` и рекурсивная структура `set`: порядок и числовые id
  ключей map, вложенность map/array, длины массивов, типы значений,
  executable и reflective keys. Значения scalar не входят; `Int` и `Uint`
  используют один тег. Глубина ограничена `MAX_FILTER_DEPTH`.
* `Delete`: только `where`. `Insert` и `Set`: вид операции и таблица.

Литералы фильтра сводятся к тегу типа. Не входят псевдонимы, имена параметров,
значения limit/offset и seek key, `count_total`, temporal selector,
`with_version` и `explain`. Поэтому `age = 5` и `age = 999` дают одну форму,
а `age = 5` и `age > 5` — разные. Дети `And`/`Or` и ключи `set` сохраняют
исходный порядок. Числовые id сегментов пути fold использует напрямую, без
поиска в словаре. Разные id дают разные входы хеширования, хотя коллизии
128-битного ключа возможны. Имя таблицы также входит в хеш.

### Строка `(other)` и вытеснение

На репозиторий отслеживается не более **256** строк. При заполнении новая форма учитывается в `(other)`; один поток, получивший
право на очистку, вытесняет наименее свежие строки до **224**, добавляя их счётчики в `(other)`. При спокойном
реестре сумма `executions` строк и `(other)` равна числу учтённых
исполнений. Конкурентный снимок формируется по возможности: он может пропустить запись,
а при резервном пути без защиты от повторного подсчёта — учесть её и в строке, и в `(other)`.

Разнообразные формы вытесняют детализацию, но не являются обещанием, что
отклонённый запрос будет учтён. Учёт начинается после разрешения таблицы и интернера: если имя функции или оператора доходит до исполнителя операции над данными, его свёртка может повлиять на ключ и запись при наблюдаемом исходе операции; если проверка отклоняет запрос раньше, записи формы нет. Это не отдельная строка
для каждого недопустимого имени и не гарантия его хеширования.

### Сброс

`reset_shape_stats` заменяет поколение реестра. Работа, уже привязанная к
старому поколению, может быть отброшена; новый реестр начинается пустым.
Сброс требует `ActivityView:Manage`. Сначала он занимает слот фиксации:
если запрос отменён раньше, сброс возвращает `cancelled` и ничего
не стирает; отмена после этого получает `already_committing`. При включённом
аудите сброс best-effort ставит отдельную audit-запись с именем репозитория;
ответ её не ожидает. Листинг не аудируется.

### Листинг и сброс из клиента

В Rust-клиенте доступны `Client::list_shape_stats` и
`Client::reset_shape_stats`; TypeScript-клиент предоставляет
`listShapeStats` и `resetShapeStats`. Каждая wire-операция выполняется
отдельно и возвращает типизированный `ShapeStatsPage` либо
`ShapeStatsReset`, не `Batch`.

Строки сортируются по убыванию `total_nanos`, затем по убыванию `executions`,
а при равенстве — по возрастанию `shape_hex`. Значение `limit` по умолчанию — 50, верхняя граница — 256;
ноль даёт `invalid_request`, продолжения нет. `truncated` отмечает только
обрезку по limit. Снимок конкурентных счётчиков best-effort, поэтому даже
страница без `truncated` может пропустить или дважды показать исполнение.

```rust
use shamir_client::{Client, ClientError};
use shamir_query_types::admin::shape_stats::{
    ListShapeStatsReq, ResetShapeStatsReq, ShapeStatsPage,
};

async fn top_shapes(
    control: &Client,
    db: &str,
    repo: &str,
) -> Result<ShapeStatsPage, ClientError> {
    control.list_shape_stats(
        db,
        ListShapeStatsReq { repo: repo.to_string(), limit: Some(20) },
    ).await
}

async fn clear_shapes(control: &Client, db: &str, repo: &str) -> Result<(), ClientError> {
    control.reset_shape_stats(
        db,
        ResetShapeStatsReq { repo: repo.to_string() },
    ).await
}
```

### Права, аудит и границы

* Обе операции требуют право `ActivityView` с действием `Manage`, проверяемое обычным путём авторизации; из грубого superuser-гейта они исключены, и это исключение само по себе ничего не разрешает. Своей области «только свои строки» у статистики форм нет: агрегат смешивает работу всех пользователей. Права проверяются раньше `limit` и разрешения репозитория. Неизвестная база даёт `unknown_db`, неизвестный репозиторий — `unknown_repo`, а не пустую страницу.
* Метрика `shamir_shapes_tracked{db,repo}` считает отслеживаемые строки без `(other)`, не больше 256; меток формы и пользователя нет.
* При включённом аудите сброс best-effort добавляет запись с именем репозитория; отказ очереди или ошибка добавления могут помешать её сохранению.
* Статистика хранится в памяти узла, не реплицируется и теряется при перезапуске. Каждый узел показывает только свой трафик. Обе операции считаются read-only, поэтому реплика может просматривать и сбрасывать собственные счётчики.
* В TypeScript-клиенте доступны `listShapeStats` и `resetShapeStats`. В оболочке это `shapes list REPO [--limit N]` и `shapes reset REPO [--yes]`; нулевой лимит списка отклоняется локально как `usage`, сброс требует подтверждения.

**Страница и лимиты.** Размер сериализованной страницы форм ограничен меньшим из двух чисел: `max_result_size` запроса и `max_result_size_bytes` сервера. Если предел превышен, страница целиком отклоняется с `result_too_large`, без частичного ответа. Обе операции занимают место среди одновременных запросов сессии и при его нехватке получают `server_busy`.

Листинг и сброс — единственная операция отдельного нетранзакционного пакета. Вложение в `Batch` или `ForEach` запрещено. Сброс и все три операции отмены также не допускают `when` и `after`. Нарушение этих правил — `invalid_request`.

## Лог, аудит и метрики из программы

Пакеты `@shamir/client` и `@shamir/client-node` читают лог сервера, журнал аудита и метрики методами `readLog`, `readAudit` и `serverMetrics`. Нужен суперпользователь. База только проводит запрос: ответ — о том узле, к которому подключён клиент.

```ts
import { LogRecord, ReadAuditRequest } from '@shamir/client';

const show = (lines: LogRecord[]) => {
  for (const line of lines) console.log(line.time_ns, line.level, line.target, line.message);
};

// Новейшие предупреждения и ошибки из памяти сервера, новейшие первыми.
const page = await client.readLog('app', { min_level: 'warn', limit: 50 });
show(page.records);
if (page.truncated) console.warn('более старые строки не вошли');

// Позже: то, что записано с тех пор, в порядке записи.
const newer = await client.readLog('app', { min_level: 'warn', continuation: page.continuation });
if (newer.restarted || newer.lost > 0) console.warn('между страницами есть пропуск');
show(newer.records);

// Все восстановления за сутки. Обход кончается только без continuation.
const request: ReadAuditRequest = {
  event: 'restore',
  from_time_ns: BigInt(Date.now() - 86_400_000) * 1_000_000n,
};
do {
  const audit = await client.readAudit('app', request);
  for (const record of audit.records) console.log(record.seq, record.user, record.result, record.details);
  request.continuation = audit.continuation;
} while (request.continuation !== undefined);

const metrics = await client.serverMetrics('app', { name_prefix: 'shamir_query_' });
for (const sample of metrics.samples) console.log(sample.name, sample.labels, sample.value ?? sample.count);
```

| Метод | `limit` без указания | Наибольший `limit` | Фильтры |
|---|---|---|---|
| `readLog` | 100 | 1024 | `source`, `min_level`, `target_prefix`, `substring`, `from_time_ns`, `through_time_ns` |
| `readAudit` | 100 | 1000 | `user`, `event`, `result`, `from_time_ns`, `through_time_ns` |
| `serverMetrics` | 1000 | 10000 | `name_prefix` |

* **Продолжение.** `continuation` — непрозрачный текст: его возвращают без изменений, с теми же фильтрами и тем же `source`. Пустая страница ещё может его иметь. У `readLog` из памяти он есть всегда и ведёт к новым строкам: для слежения запрос повторяют через паузу, а не до конца. У `serverMetrics` его нет: при `truncated: true` уточните начало имени или увеличьте `limit`.
* **`cursor_expired`.** Место, к которому вело продолжение, исчезло: файл ротировали или заменили. Начните обход заново без `continuation`. После перезапуска сервера `readLog` из памяти отвечает не ошибкой, а `restarted: true`.
* **Повтор строки.** Строка из памяти может прийти второй раз, если во время чтения ещё записывалась более ранняя. Её узнают по `seq` при том же `ring_id`.
* **Числа.** `seq`, `offset`, `time_ns` и `ring_id` — всегда `bigint`. Счётчики — `number`, а выше 2^53 `bigint`. Нынешнее время в наносекундах не помещается в `number`: задавайте его как `bigint`.
* **Проверка до отправки.** Текстовый фильтр длиннее 1024 байт, `limit: 0` и неизвестное поле отклоняет сам клиент. Каждая операция должна быть единственной в обычном пакете: рядом с другой операцией, в транзакции, во вложенном пакете, в цикле и в доставке подписки её не отправляют.
* **Обрыв связи.** Все три запроса можно повторять. Повторный `readAudit` оставит в журнале аудита ещё одну запись о чтении.

## Куда дальше

| Упёрся в… | Поднимайся на |
|---|---|
| «нужна децентрализация / P2P» | [Этаж 8 — Interconnect](./08-interconnect.md) |

### `[transactions]` — visibility policy

| Setting | Default | Meaning |
|---|---:|---|
| `visibility_ack_mode` | `"strict"` | `strict` or `bounded`; default for commits without override |
| `visibility_ack_timeout_ms` | `5000` | Default `bounded` budget; configuration rejects it above `max_visibility_wait_ms` |
| `max_visibility_wait_ms` | `30000` | Maximum explicit bounded wait; excessive values fail, never clamp |
| `allow_strict_visibility_wait` | `true` | Disabling explicit Strict waits does not disable the configured Strict default |
| `read_visibility_timeout_ms` | `5000` | AsOf wait for an allocated version, capped by remaining execution budget |

All millisecond values accept zero (immediate predicate check, not infinity)
and must fit `0..=4294967295`. Strict may wait indefinitely. Bounded applies
to explicit and implicit DML batches, including nested Batch/ForEach and
nontransactional batches over several repositories; a transactional batch over
several repositories is refused with `unsupported_operation` before it runs.
A top-level transactional batch reports its outcome in the response's
`transaction`. In a nontransactional batch inspect every write alias's
`receipt`, even when row results are suppressed: a receipt-less Call/admin
write fails closed.
`Pending` means committed, not a retry signal. A dependent read alias reports
`visibility_dependency_pending` with the awaited position and `skipped: true`
and does not execute; data-flow consumers stop, while unrelated operations
and later ForEach iterations continue. Same-connection order is not a fence.
Reconcile Pending with `WaitForVisibility`. It may answer `Pending` again: on a
timeout repeat it, on `reopen_required` the repository has to be reopened first.
Only after `Visible` open a new snapshot for reads. The call needs the right to
read the repository's dictionary and refuses a version not allocated yet.
Materialization is independent. The visibility wait budget excludes inner
commit work, admission, and network backpressure; post-ack soft pressure is
not a hard memory-admission guarantee.

`TxExecute` rejects `visibility_wait` anywhere in its batch tree with
`validation`: visibility waits are commit-only and belong on `TxCommit`.
An invalid `TxCommit` override returns `visibility_wait_invalid`; the check runs after ownership, rollback-only and
read-only staged-write refusals, and `begin_commit`. It consumes the owned
handle and drops staged work. Unsupported query version or ownership refusal
leaves the handle available. A bounded override nested inside a transactional
outer batch is invalid; it cannot replace the outer commit policy. Bounded
visibility also rejects independently committed Call/admin writes. An AsOf
read above the allocated-version high-water mark is refused immediately, with
no wait.

Wire query version is v5; other versions return `unsupported_query_version`.
See [PR1c migration](./PR1C-MIGRATION.md). Ktav uses the same transaction
keys (see `deploy/server.example.ktav`). TypeScript `ShamirClient` supports
visibility waits in `execute` and `txCommit`, and `waitForVisibility`.

Metrics: `shamir_visibility_ack_total`,
`shamir_visibility_ack_wait_seconds_*` (mode/result),
`shamir_visibility_pending_total` (reason/kind),
`shamir_visibility_read_wait_timeouts_total`,
`shamir_visibility_reconciliation_total`,
`shamir_visibility_reconciliation_wait_seconds_*`, and
`shamir_visibility_ack_waiters`. Pending acknowledgement emits a rate-limited
WARN with repository, target, visible-through, blocking version and elapsed
time. Pending remains committed, not aborted.
