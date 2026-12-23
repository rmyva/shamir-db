בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# План первого релиза

Дата: 2026-11-11. Статус: **план**; ход выполнения — в разделе 7. Каждое
направление проходит обычный цикл проекта: документ дизайна, независимое
ревью, бриф, реализация, полный прогон CI, посадка.

Этот документ отвечает на вопрос «чего не хватает СУБД до первого релиза, если
смотреть на неё глазами человека, привыкшего к зрелым СУБД» и раскладывает
ответ на направления. Детализация лежит рядом:

| Файл | Направление |
|---|---|
| [`01-versioning-and-migrations.md`](01-versioning-and-migrations.md) | R1. Версионирование системной и пользовательской частей, модули миграций |
| [`02-online-backup-and-encryption.md`](02-online-backup-and-encryption.md) | R2. Резервная копия без остановки сервера, шифрование копий, расписание |
| [`03-logical-dump-restore.md`](03-logical-dump-restore.md) | R3. Логический экспорт и импорт |
| [`04-observability.md`](04-observability.md) | R4. Метрики движка, операционные представления, отмена запроса, трассировка |
| [`05-admin-cli.md`](05-admin-cli.md) | R5. Административная оболочка |
| [`06-deferred-and-non-goals.md`](06-deferred-and-non-goals.md) | Отложенное после релиза и то, что СУБД делать не будет |

## 1. Исходная точка

Функциональное ядро для первого релиза уже широкое: транзакции MVCC/SSI, WAL и
настраиваемая долговечность, индексы (hash, sorted, векторные, полнотекстовые),
TTL, подписки и `changes_since`, экспериментальная репликация, хранимые процедуры
(WASM и язык `shamir`), ACL и SCRAM, TLS, audit log, ограничение частоты и числа
соединений, журнал медленных запросов, `/healthz`, `/readyz`, `/metrics`,
`/info`, `explain` в query builder.

Не хватает в первую очередь не функций, а **эксплуатационной части**: того, что
позволяет доверить СУБД данные надолго и пережить с ними обновление версии.

## 2. Принципы

1. **Релиз — это обещание совместимости.** Начиная с первого релиза данные
   пользователя обязаны переживать обновление бинарника. Поэтому версионирование
   и миграции (R1) идут первыми и считаются критичными: без них любое следующее
   изменение формата становится несовместимым.
2. **Сначала эксплуатация, потом новые возможности.** Резервная копия, перенос
   данных и наблюдаемость важнее очередной функции языка запросов.
3. **Шифрование данных на диске — не задача СУБД** (решение владельца,
   2026-11-11). Доступ к каталогу данных ограничивают политики ОС и файловой
   системы; действующая модель описана в
   [`guide-docs/security/data-protection.md`](../../guide-docs/security/data-protection.md).
   СУБД защищает то, что покидает машину: **резервные копии шифруются
   автоматически** (R2).
4. **Версии не поднимаются и зависимости не добавляются без отдельного решения.**
   Там, где направление требует новой зависимости, это явно помечено как решение
   владельца.
5. **Запросы строятся только через query builder** — это относится и к
   миграциям схемы приложения, и к инструментам экспорта и импорта.

## 3. Направления и приоритеты

| ID | Направление | Приоритет | Зависит от | Объём |
|---|---|---|---|---|
| R1a | Штамп формата каталога данных, правила запуска, политика совместимости | блокер релиза | — | малый |
| R1b | Каркас модулей миграций системной части, журнал выполнения, тест совместимости | блокер релиза | R1a | средний |
| R1c | Журнал миграций схемы приложения (пользовательская часть) и инструмент в клиентах | блокер релиза | R1a | средний |
| R2a | Резервная копия без остановки сервера | блокер релиза | R1a | большой |
| R2c | ~~Автоматическое шифрование резервных копий~~ — снято решением владельца 2026-11-16: копии и экспорт шифрует пользователь своими средствами | снято | — | — |
| R2d | Расписание копий, политика хранения, метрики копирования | важно | R2a | малый |
| R3 | Логический экспорт и импорт | блокер релиза | R1a | средний |
| R4a | Метрики движка, хранилища, WAL, индексов, функций | важно | — | средний |
| R4b | Операционные представления и отмена запроса | важно | — | средний |
| R4c | Трассировка (OTLP) | после релиза либо за флагом сборки | R4a | средний |
| R5 | Административная оболочка | важно | R1–R4 (команды) | средний |
| R6 | Атомарный батч `db_execute` в языке `shamir`: транзакционный батч и откат при несработавшей скалярной ссылке | блокер релиза | — | средний |
| R7 | Проверить и обеспечить долговечность подтверждённых записей системного каталога (права, группы, мета функций) | блокер релиза | — | малый |
| R2b | Восстановление на момент времени | после релиза | R2a | большой |
| — | Автоматическое переключение лидера, статистика планировщика, квоты | после релиза | — | см. файл 06 |

## 4. Порядок работ

Волны подобраны так, чтобы внутри волны работы не пересекались по файлам и шли
параллельно.

0. **Волна 0 (по итогам ревью спринта, уже в работе).** R6 (атомарный батч
   процедур) и R7 (долговечность записей каталога).
1. **Волна 1.** R1a (штамп и правила запуска) и R4a (метрики движка).
2. **Волна 2.** R1b (каркас миграций и тест совместимости) и R2a (онлайн-копия).
3. **Волна 3.** R1c (журнал миграций приложения), R2d (расписание копий),
   R3 (экспорт и импорт).
4. **Волна 4.** R4b (представления и отмена запроса), R5 (оболочка).

R1a идёт первым, потому что форматы копии (R2) и экспорта (R3) записывают в свои
манифесты эпоху формата и версию схемы приложения.

## 5. Ворота первого релиза

Релиз возможен, когда одновременно выполняется всё перечисленное:

- каталог данных несёт штамп формата; бинарник отказывается открывать данные
  более новой эпохи и не изменяет данные более старой эпохи без явной команды
  оператора;
- существует хотя бы один проверенный в CI путь «данные предыдущей эпохи →
  текущая» (первый релиз фиксирует эпоху, с которой начинается обещание);
- резервная копия снимается без остановки сервера, восстанавливается на чистую
  машину, и это проверяется тестом под нагрузкой записи;
- логический экспорт одной версии загружается следующей;
- оператор видит задержки запросов, размер данных и WAL, состояние копий и
  репликации в `/metrics` и может найти и отменить зависший запрос;
- документация эксплуатации (`guide-docs/guide/07-operations.md`) описывает
  обновление версии, копирование и восстановление по шагам, включая то, как
  шифровать копии и экспорт средствами пользователя.

## 6. Решения по умолчанию (владелец может изменить)

Это продуктовые развилки. Чтобы план не зависал, для каждой записан вариант по
умолчанию; он действует, пока владелец не решит иначе.

1. **С какой эпохи начинается обещание совместимости.** По умолчанию: с формата
   на момент первого релиза. Данные более ранних сборок переносятся только
   логическим экспортом и импортом (R3).
2. **Шифрование копий.** Снято (решение владельца 2026-11-16): СУБД не шифрует
   ни копии, ни экспорт; это делает пользователь своими средствами.
3. **Нужен ли текстовый язык запросов в оболочке.** По умолчанию: нет, оболочка
   административная; интерактивные запросы к данным остаются за клиентскими
   библиотеками до отдельного решения. Подробности в файле 05.
4. **Откат версии.** По умолчанию: откат формата на месте не поддерживается,
   откат выполняется восстановлением копии, снятой перед обновлением.

## Release archives and support boundaries

The release reference for installation, recovery, and limits is English; the existing Russian user guides remain available. The release workflow builds archive targets `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, and `x86_64-pc-windows-msvc` (`.github/workflows/release.yml:427–460`). These are archive build targets, not a runtime compatibility floor. State a runtime floor only after ABI inspection and execution on the claimed floor. Report measured workloads and conditions, not an SLA, a hardware minimum, or a maximum row count; do not extrapolate a measured limit from unrun scenarios.

Before any release decision, rehearse packaging and recovery on the candidate without publishing it. The rehearsal is evidence for acceptance, not authorization to tag, set a version, or publish. Setting any version, publishing an RC or release, and acquiring/versioning a CI comparison tool remain owner decisions.

The macOS leg of the package check (`.github/workflows/package-artifacts.yml`, target `aarch64-apple-darwin`) is not built on pull requests (owner decision 2026-12-14) — run it before a release by dispatching that workflow, or as part of the release rehearsal; both build all three archive targets without publishing.

The SCRAM protocol document records the current order: `client_proof` is sent before `auth_ok` and its `identity_sig` arrives (`crates/client/shamir-client/src/client/handshake/scram.rs:125–138`). The release end state requires verifying server identity before releasing the proof. Do not silently change the current handshake or start the held rollout; any protocol-version change remains an owner decision.

Release acceptance retains third-party license texts for shipped contents; an SBOM does not replace those texts. It also requires hostile-input coverage using existing facilities, crash/isolation evidence, and a final independent review. The full candidate CI run is the release evidence; strict serial landing remains in force. These are acceptance requirements, not claims that the evidence is already complete.

The release scope does not add a shutdown-wide work registry or durable source-history retention. A seed is a point-in-time artifact, not a history pin; if a follower cannot catch up to the source, the operator must reseed using the documented recovery procedure (`docs/guide-docs/guide/09-seed-recovery.md:5–15,55–65`). Conflict-select remains a typed-builder API (`crates/query/shamir-query-builder/src/write/ops/insert.rs:84–98`); macro sugar is deferred.

Wire-dictionary policy: retain named compatibility until Rust/TypeScript parity, actual consumer rollout, and the legacy probe are green. Do not keep a permanent second codec or flip unconditionally on current evidence. Typed replies stay in result slots with pinned IDs; preserve `in_doubt_reason`, reserve the unimplemented seed reply ID, and keep string-valued DSL exceptions narrow. A complete HTTP body selects its own codec; only bodyless requests use the request selector. Operand IDs use fixed snapshot-tracked allocation, per-slot grammar, and literal-only id-keyed rows; preserve unrelated user keys. Keep generated TypeScript tables in source with drift checks and explicit push roots. TypeScript accepts safe integral numbers up to `Number.MAX_SAFE_INTEGER` exactly and requires `bigint` for larger u64 inputs. Detailed implementation and status remain with #416.


## 8. Status on 2026-11-26

Прогресс меряется воротами раздела 5, а не числом закрытых задач. Реализация
всех направлений релиза посажена в `master`; открыта приёмка ворот (REL-GATE).

| Направление | Состояние |
|---|---|
| R1a | посажено (штамп формата, правила запуска; #576, #577) |
| R1b | посажено (каркас миграций, команда `format-migrate`, тест совместимости, эталонный каталог предыдущей эпохи; #585, #586, #588, #599) |
| R1c | посажено (модель миграций схемы, журнал, применение, клиенты Rust и TypeScript, приёмка на перезапуске и гонках; #589 … #624, исправления забора #621, #639) |
| R2a | посажено (точка согласованности в движке, движок копии, админ-операции, восстановление, приёмка под нагрузкой записи; #594 … #623) |
| R2d | посажено (расписание, хранение, метрики и правила оповещений, чтение состояния расписания; #626, исправления #633, #636, #644, #646) |
| R3 | посажено (кодек, офлайн-экспорт и импорт, бюджеты, онлайн-экспорт как админ-операция); прогон набора на 1 ГиБ идёт в REL-GATE |
| R4a | посажено (метрики движка, хранилища, WAL, запросов, индексов, функций, нагрузки; руководство по метрикам, панель Grafana, правила оповещений) |
| R4b | посажено (активность #620, отмена запроса #627, отмена транзакций и курсоров #645, статистика форм #649) |
| R4c | после релиза, не начато |
| R5 | посажено (шесть PR по [`../design/admin-shell.md`](../design/admin-shell.md): #622 … #663, включая расписание копий и онлайн-экспорт в оболочке) |
| R6 | посажено (#537, PROC-ATOMIC) |
| R7 | посажено (#320, #536) |

The engine split is outside the release gate, but the decision is to finish it; measure its CI impact separately as #1924 and handle #2038/#2040 after the cut. These are sequencing decisions, not a new product vote. Protocol-version changes and new dependency edges still require an owner decision.

**Осталось до релиза (REL-GATE).**

1. Прогон набора дампа на 1 ГиБ в ручном или плановом запуске CI
   (`SHAMIR_LOGICAL_DUMP_LARGE=1`, только для `workflow_dispatch` и
   `schedule`); после зелёного прогона руководство перестаёт называть бюджеты
   непроверенными.
2. Прогон CI по всему workspace (`scope=workspace`) после посадки выноса слоя
   транзакций.
3. Сверка руководства эксплуатации с кодом по шести воротам раздела 5.
4. Теги, установка версии и публикация — только по слову владельца.

Решения владельца от 2026-11-17:

1. В первый релиз входит весь план: операционные представления и отмена
   запроса (R4b), расписание копий (R2d), административная оболочка (R5).
   Трассировка (R4c) — после релиза.
2. Сборка и тесты идут только в CI; круги CI сокращаются мелкими PR и сверкой
   сценария с кодом за один заход.
3. Пробуждение реплики по событию журнала (LONGPOLL-NOTIFY) и замер CI после
   нарезки движка — после релиза.
4. Процесс: одновременно не больше трёх исполнителей; на финише не больше двух
   PR; посадка строго по очереди, потому что каждая посадка требует от
   остальных PR полного прогона CI заново.
5. Нарезка движка на крейты идёт параллельно релизным направлениям: R2a шаг 2
   не ждала её; вынос слоя транзакций ждал R2a шага 1 и метрик запросов (оба
   посажены) и идёт сейчас.
