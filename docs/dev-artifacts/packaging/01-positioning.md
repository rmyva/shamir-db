# Описание и преимущества

Готовые тексты даны по-английски: сайт, README и карточки пакетов читают прежде всего
не по-русски. Русская версия стоит рядом там, где она нужна.

## 1. Одно имя

Сейчас в публичных текстах встречаются `ShamirDB`, `S.H.A.M.I.R. Database`,
`S.H.A.M.I.R. DB`, `SHAMIR DB`, а язык запросов в `ARCHITECTURE.md` и комментариях
назван ещё и `SDBQL`.

| Где | Имя |
|---|---|
| в любом тексте | **ShamirDB** |
| один раз, на странице «О проекте» и вверху README | S.H.A.M.I.R.: Secure, High-performance, Asynchronous, Modular, Interconnected Repository |
| пакеты, команды, адреса | `shamir-db`, `shamir-server`, `@shamir/client`, `shamir-client` |
| язык запросов | **ShamirDB OQL** при первом упоминании, дальше OQL; `SDBQL` убрать |

Два имени заняты, и это надо сказать прямо, иначе читатель решит, что понял:

1. **Shamir** в поиске означает «схема разделения секрета Шамира». В FAQ нужен
   ответ: «ShamirDB не имеет отношения к Shamir's Secret Sharing».
2. **OQL** есть у стандарта ODMG, Mendix, Apache Geode и Eclipse MAT, и у всех это
   текст вида `SELECT … FROM …`. У нас ровно наоборот: текста нет. Имя оставляем (это
   решение проекта, `roadmap/PLAN.md` §3), но справочник начинается с оговорки.

## 2. Описание по длине

**Одна строка** (карточка GitHub, crates.io, npm):

> Document database in one Rust binary: transactions, full-text and vector search, live queries, WASM functions.

**Заголовок и подзаголовок сайта:**

> **One binary. Your documents, your search, your live updates.**
> ShamirDB is a self-hosted document database written in Rust. Transactions, full-text
> and vector search, change subscriptions and WebAssembly functions come in one server,
> and a query is an object, never a string.

**Абзац** (README, каталоги, письма):

> ShamirDB is a self-hosted document database written in Rust. One server binary keeps
> your records with ACID transactions, finds them by field, by words and by vector
> similarity, pushes changes to subscribed clients, and runs your WebAssembly functions
> next to the data. Queries are typed objects built in TypeScript or Rust: there is no
> query text to concatenate or parse. It is young: one node, no automatic failover, no
> SQL, and the first release has not been made yet.

**По-русски:**

> ShamirDB — документная база данных на Rust для своего сервера. Один бинарник хранит
> записи с ACID-транзакциями, ищет по полям, по словам и по близости векторов, сообщает
> клиентам об изменениях и выполняет ваши WASM-функции рядом с данными. Запрос — это
> объект, а не строка. Проект молодой: один узел, нет автоматического переключения при
> сбое, нет SQL, первый выпуск ещё не сделан.

Последнее предложение не убирать. Оно отсеивает тех, кому продукт не подойдёт, и
делает остальные обещания достовернее.

## 3. Для кого

| Подходит | Почему |
|---|---|
| приложение на своём сервере, TypeScript или Rust, один узел | один процесс вместо базы, поискового движка, векторной базы и брокера событий |
| поиск по смыслу рядом с обычными данными | вектор, текст и фильтр по полям в одном запросе, без синхронизации между системами |
| интерфейс, который обновляется сам | подписка на запрос прямо из браузера |
| правила доступа и проверки, которые нельзя обойти | права на каждой таблице, правила схемы и функции внутри сервера |

| Не подходит | Что взять |
|---|---|
| нужна работа без остановки при отказе узла, шардирование | PostgreSQL с репликацией, распределённые базы |
| отчёты на SQL, BI-инструменты, готовые ORM | PostgreSQL |
| база внутри мобильного приложения или одного файла | SQLite |
| кеш в памяти | Redis |
| данные, потеря которых недопустима, до выпуска 1.0 | зрелая система |

Страница «When to use ShamirDB» по образцу SQLite («Appropriate Uses»): сначала где
подходит, потом где лучше другое, в конце короткий список вопросов для выбора.

## 4. Преимущества и чем они подтверждены

Каждая строка на сайте должна иметь доказательство в репозитории. Третий столбец
обязателен рядом с преимуществом, а не в сноске.

| Преимущество (EN) | Доказательство | Граница, о которой сказать |
|---|---|---|
| **One server instead of four.** Documents, text search, vector search and live updates share one process and one copy of the data | `guide/01`, `06`, `08`; живые тесты `e2e-fts`, `e2e-vector`, `e2e-subscriptions` | один узел |
| **A query is an object.** Nothing to concatenate, nothing to parse | `roadmap/PLAN.md` §3; [OQL](../../guide-docs/reference/OQL.md) | нет SQL и инструментов вокруг него. слова «инъекции невозможны» — только с уточнением, см. §5 |
| **Several steps, one round trip.** Read, decide, loop and write in one batch, atomically if you ask | `guide/01` §2; тесты `for_each`, `when`, `sequencing` | одна транзакция работает в одном репозитории |
| **Transactions with a choice.** Snapshot, serializable or pessimistic; one batch or a whole session | `guide/02`; `transactions` в `shamir-engine` | `serializable` не замечает новых строк в просмотренном диапазоне |
| **It says no instead of guessing.** A query the server cannot answer as asked is refused with a code | `CHANGELOG.md`, `guide/01` §4 | это заметнее всего при переносе чужого кода |
| **Your code runs beside the data.** WebAssembly functions from Rust or the built-in `shamir` language, in a sandbox with limits | `guide/05`; `shamir-wasm-admission` | загрузку модулей по сети делает суперпользователь |
| **Rights like files.** Owner, group and mode on every database, table and function | `guide/04` | имена полей репозитория видны всем, кто работает с любой его таблицей |
| **Sign-in worth the name.** TLS 1.3, SCRAM with Argon2id, a pinned server key, key login; no password ever reaches the server in clear | `AUTH_PROTOCOL.md`, матрица клиентов | **шифрования данных на диске нет** |
| **The same features in every client.** Rust, TypeScript in Node and browsers, a native Node package and a shell | `guide/client-matrix.md`: на каждую клетку есть тест | другие языки пока не поддержаны |
| **Backup without stopping.** Online copies with checksums, a schedule, logical export and import | `guide/07` §8 | восстановление на момент времени не поддержано |
| **Time travel.** Read a record as of a version, or its history | `guide/03`, `e2e-data.test.ts` (раздел versioning) | история хранится, только если её включить |

Для главной страницы хватит **четырёх**: один сервер вместо четырёх, запрос как объект,
несколько шагов за одно обращение, код рядом с данными. Остальные идут на страницу
возможностей.

## 5. Чего не обещать

| Нельзя | Почему | Можно |
|---|---|---|
| «Injection is impossible» | до 23.12.2026 непроверенный JSON в TypeScript и Node мог стать выражением; исправлено, но целый фильтр, принятый снаружи, остаётся на совести приложения | «There is no query text to inject into, and a value from outside is never taken for an expression» |
| «fast», «10× faster than …» | сравнений с другими базами не проводили | числа из `KNOWN_LIMITATIONS.md` §11 с условиями: 1 млн строк записан за 27 с, прочитан целиком за 0,66 с; один прогон на машине GitHub |
| «< 50 MB binary» (`ARCHITECTURE.md`, `CLAUDE.md`) | это цель; измеренного размера в репозитории нет | измерить на сборке выпуска и назвать число |
| «ACID» без уточнения | по умолчанию подтверждение переживает падение процесса, но не потерю питания | «ACID transactions; choose `synced` to survive power loss» |
| «Decentralized», «P2P», «Chat» | кода нет, `guide/08` говорит об этом прямо | «Interconnected» только в расшифровке имени |
| «Replication» как преимущество | экспериментальная, без индексов на реплике и без переключения | раздел «Experimental» |
| «Production-ready» | нет долгого прогона памяти и проверки переполненного диска | «young, tested hard, not yet proven» |
| «encrypted» без уточнения | шифруется соединение, но не диск | «encrypted connections» |

Сильная, но честная замена красивым числам: рассказать, **как** проверяют. В полном
прогоне перед влитием PR 723 на Linux было 14 869 библиотечных и 1 889 интеграционных
тестов, те же наборы идут на Windows, отдельно живые тесты клиентов; есть проверка на
убитый процесс и публичный список ограничений со ссылками на код. Числа брать из
свежего прогона, а не из этого файла.

## 6. Сравнение

Таблица на сайте только о том, что можно проверить по документации обеих сторон. Перед
публикацией каждую клетку о чужом продукте сверить с его сайтом и поставить дату:
здесь они **не проверены** и поэтому не заполнены.

| | ShamirDB | PostgreSQL | MongoDB | SQLite | SurrealDB |
|---|---|---|---|---|---|
| форма | сервер, один файл | | | | |
| модель | документы | | | | |
| язык | объект, построитель | | | | |
| текстовый и векторный поиск внутри | да | | | | |
| подписка на изменения из браузера | да | | | | |
| несколько узлов, переключение при сбое | нет | | | | |
| шифрование на диске | нет | | | | |
| зрелость | до первого выпуска | | | | |

Строки «нет» оставить: по ним таблице верят.

## 7. Карточки, которые видят раньше сайта

| Место | Сейчас | Поставить |
|---|---|---|
| описание репозитория на GitHub | «… Repository (Rust **embedded** DB)», а README говорит «network server» | строка из §2 |
| темы GitHub | `embedded-database`, `storage-engine`, … | `database`, `document-database`, `vector-search`, `full-text-search`, `realtime`, `wasm`, `rust`, `typescript`, `self-hosted` |
| сайт в карточке | пусто | адрес сайта |
| `@shamir/client` в `package.json` | «ShamirDB TypeScript client (WS + SCRAM-Argon2id + msgpack) — Node + Browser.» | «TypeScript client for ShamirDB, a document database with search and live queries. Node and browsers.» |
| `shamir-client` (Node) | «… TLS 1.3 + SCRAM-Argon2id, native binding …» | «Native Node.js client for ShamirDB.» |

## 8. Что в README неверно уже сейчас

Проверено 23.12.2026 на `47cc5ddbc`:

1. «35 Rust crates»: сейчас в `crates/` 44 крейта (в `CLAUDE.md` указано 43).
2. «Backups are offline-only», «Not available yet: online backup»: копия на работающем
   сервере есть (`guide/07` §8).
3. «TypeScript client currently uses the browser profile: no channel binding, no
   identity pinning»: в Node есть TCP и WebSocket с привязкой к TLS, ключ сервера
   проверяется всегда (`guide/client-matrix.md`).
4. «Session resumption tickets»: `client-matrix.md` описывает повторное подключение по
   состоянию сессии; формулировку сверить.
5. «CREATE INDEX … ~140–160 s at 100k rows»: более новые замеры в
   `KNOWN_LIMITATIONS.md` §11 для sorted дают 20,6 с на 1 млн строк.
6. Раздел «Suggesting moves» о внутреннем инструменте `rust-guard` стоит в README
   посреди пользовательского текста: место ему в `CONTRIBUTING.md`.
7. Нет ни одного примера запроса.
