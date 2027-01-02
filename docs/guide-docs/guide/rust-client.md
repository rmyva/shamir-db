בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Rust-клиент (`shamir-client`)

Как войти на сервер из Rust, проверить его личность, писать и читать по именам полей, вести транзакции, подписывать опасные операции и разбирать ошибки. Какие способы входа и транспорты есть — в [`client-matrix.md`](./client-matrix.md). Запросы собираются билдерами из `shamir_client::builder`.

Для распространения используйте `shamir-client-bundle-<tag>.tar.gz`, а не отдельный `.crate`. До распаковки возьмите [`deploy/VERIFY.md`](../../../deploy/VERIFY.md) из доверенного тега релиза и проверьте архив: сначала контрольную сумму, затем подпись `.bundle` с точным адресом workflow релиза для этого тега и издателем `https://token.actions.githubusercontent.com`. Контрольная сумма выявляет повреждение, но не подтверждает издателя; подпись проверяет издателя. В `.release-meta` указаны тег и ревизия исходников, а во внутреннем `RELEASE-MANIFEST` — тег и ревизия; эти сведения об упаковке не заменяют проверку подписи. После успешной проверки распакуйте bundle и подключите `crates/client/shamir-client` как path dependency. Подробнее — в `deploy/VERIFY.md` и [политике совместимости](../COMPATIBILITY_POLICY.md).

## Вход по паролю

<!-- rust-declare password: Vec<u8> -->
<!-- rust-declare pin: [u8; 32] -->
<!-- rust-declare options: shamir_client::ConnectOptions -->
<!-- rust-declare confirm_with_user: fn([u8; 32]) -> Result<(), std::io::Error> -->
<!-- rust-declare old_password: Vec<u8> -->
<!-- rust-declare new_password: Vec<u8> -->
<!-- rust-declare addr: std::net::SocketAddr -->
<!-- rust-declare other: shamir_client::Client -->
<!-- rust-declare admin: shamir_client::Client -->
<!-- rust-declare handle: u64 -->
<!-- rust-declare key: shamir_client::RecordId -->
<!-- rust-declare debit: shamir_client::BatchRequest -->
<!-- rust-declare credit: shamir_client::BatchRequest -->
<!-- rust-declare kid: String -->
<!-- rust-declare seed_hex: String -->
<!-- rust-declare trusted_pin: [u8; 32] -->

```rust
use shamir_client::{Client, ConnectOptions};
use zeroize::Zeroizing;

let mut options = ConnectOptions::new(
    "127.0.0.1:7331".parse()?,
    "localhost".into(),
    "alice".into(),
    Zeroizing::new(password),
);
options.trusted_pin = Some(pin);
let client = Client::connect(options).await?;
client.ping().await?;
```

Таймауты одинаковы во всех SDK: `None` — значение по умолчанию, `Some(Duration::ZERO)` — без ограничения. Подключение (`connect_timeout`) — 10 с, всё рукопожатие (`handshake_timeout`) — 30 с, запрос (`request_timeout`) — 35 с. У [долгой операции](./client-matrix.md#дедлайны-и-исход-commit) (построение индекса, миграция, очистка истории; `is_long_operation`) без заданного `request_timeout` дедлайна нет.

`connect_ws`, `connect_plain` (только loopback), `connect_ws_browser` и `connect_local` — те же правила на других транспортах; `connect_key*` — вход по ключу Ed25519, пин для него обязателен.

## Незнакомый сервер

Без `trusted_pin` и без `accept_new_host` вход по паролю возвращает `ClientError::UnknownServer { presented_pin }` — после проверки подписи challenge и до отправки чего-либо, производного от пароля. Сверьте отпечаток по доверенному каналу и повторите вход с ним.

```rust
let client = match Client::connect(options.clone()).await {
    Err(ClientError::UnknownServer { presented_pin }) => {
        confirm_with_user(presented_pin)?; // ваша проверка
        Client::connect({
            let mut retry = options;
            retry.trusted_pin = Some(presented_pin);
            retry
        })
        .await?
    }
    other => other?,
};
let pin = client.server_pub_key_pin(); // тот же отпечаток: сохраните его
```

## Смена пароля

```rust
use shamir_client::{ActiveKeysChoice, ClientError, CloseCause};

client
    .change_password(
        Zeroizing::new(old_password),
        Zeroizing::new(new_password),
        ActiveKeysChoice::KeepActive, // или RevokeAll; значения по умолчанию нет
    )
    .await?;
// Сервер завершил все сессии учётной записи, эту тоже.
assert!(matches!(
    client.ping().await,
    Err(ClientError::ConnectionClosed(CloseCause::PasswordChanged, _))
));
// Дальше — новый Client::connect с новым паролем.
```

- `KeepActive` оставляет ключи входа действующими, `RevokeAll` отзывает все.
- Новый пароль: от 12 до 1024 символов, не одни пробелы и не один повторённый символ; иначе `ClientError::InvalidPassword` и ничего не отправлено.
- Неверный старый пароль — `ClientError::Db` с кодом `access_denied`.
- В сессии, открытой bootstrap-токеном, `old_password` — сам токен: так администратор один раз задаёт первый пароль.
- Оба пароля и производные ключи затираются на всех путях.
- Таймаут или отмена после проверочного запроса оставляют исход неизвестным: войдите и выясните, какой пароль действует.

## Переподключение

`reconnect`, `reconnect_ws`, `reconnect_plain`, `reconnect_local` и `reconnect_ws_browser` продолжают сессию на новом соединении без пароля. Новый клиент помнит имя учётной записи: `change_password` и регистрация ключа (`begin_auth_key_enrollment` → `auth_key_enrollment_transcript(None, …)` → `add_auth_key`) работают на нём без `for_user`; привязка канала берётся от нового соединения.

Чтобы продолжить сессию после того, как клиента не стало, выгрузите состояние:

```rust
use shamir_client::ReconnectOptions;

let state = client.reconnect_state();
client.disconnect().await;
// `addr` — адрес сервера; `ConnectOptions` здесь не подходят.
let next = state
    .reconnect(ReconnectOptions::new(addr, "localhost".into()))
    .await?;
```

`ReconnectState` живёт только в памяти, в `Debug` ничего не показывает и стирается при `drop`. После выгрузки `close` только закрывает соединение. Состояние работает один раз: сервер меняет handle при каждом переподключении, использованное или старое состояние даёт `PrimaryLoginRequired`, а после `logout` библиотека отклоняет его сама. Транспорты те же: `reconnect`, `reconnect_ws`, `reconnect_plain`, `reconnect_local`, `reconnect_ws_browser`.

## Завершение сессии

```rust
let ended = client.logout(false).await?;          // своя сессия; `client` поглощён
let ended = other.logout(true).await?;            // своя и все остальные сессии пользователя
let ended = admin.kick_sessions("bob", None).await?;           // все сессии bob, только superuser
let ended = admin.kick_sessions("bob", Some(handle)).await?;   // одна: session_handle из list_activity
```

`logout` забывает секреты сессии и закрывает соединение даже тогда, когда сервер выход не подтвердил (тогда это `Err`).

`close` тоже завершает сессию и сразу освобождает её место (на учётную запись их 16). Исключение — клиент, который уже вызвал `reconnect`: сессия перешла к преемнику, и `close` закрывает только соединение. `disconnect` всегда только закрывает соединение: сессия держит место, пока не кончится по своим правилам. Так же ведёт себя `drop`.

## Поддержание сессии

Соединение, по которому 10 минут нет запросов, сервер рвёт, а сессию без запросов 15 минут — завершает. Клиент, который только держит подписки, сам шлёт `ping` после трёх минут тишины. `client.set_keepalive(Some(period))` меняет период, `set_keepalive(None)` выключает. Процесс из-за этих `ping` не задерживается.

Если сервер закрыл вход без ответа, ошибка называет причину: ограничение частоты входов (10 в секунду на диапазон адресов), блокировку после неудачных попыток или предел в 16 сессий на учётную запись.

## REST

Если на сервере включён `security.rest_listener`, `Client::open_rest_session(authority)` открывает по этому соединению REST-сессию для запросов без состояния по HTTPS:

```rust
use shamir_client::DbRequest;

let rest = client.open_rest_session("db.example.com:7443").await?;
rest.ping().await?;
let reply = rest.request(&client, &DbRequest::Ping).await?;
```

- Каждый запрос берёт одноразовый nonce по соединению `client`; закрытие соединения, `reconnect`, `logout` и kick завершают REST-сессию.
- Сертификат слушателя закреплён отпечатком, названным сервером по этому соединению; `RestSession::with_trust` заменяет это доверием к своему CA.
- `execute_named(&client, db, |batch, names| …)` пишет и читает по именам, как `Client::execute_named` (подписки через REST не выдаются).
- `execute(&client, db, batch)` принимает батч с уже переведёнными в номера именами и отдаёт строки с номерами, как `Client::execute`. Оба забывают словари, которые DDL батча вывел из употребления.
- `prepare` и `send` разделяют подпись и отправку; подготовленный запрос действует один раз и не дольше 30 секунд.
- `ClientError::RestStatus { status, .. }` — отказ сервера; `ClientError::RestOutcomeUnknown` — запрос ушёл, ответ потерян: запись могла примениться, клиент её не повторяет.

## Запись и чтение по именам: подключение и схема

По проводу ходят номера полей (field id) из словаря репозитория, а не имена. Приложению знать это не нужно. Зависимости примеров: `shamir-client`, `tokio`; `serde` — для разбора строк в структуры, `futures` — для курсоров, `shamir-types` — для макроса `mpack!`.

```rust
use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::{Client, ConnectOptions};
use zeroize::Zeroizing;

let mut options = ConnectOptions::new(
    "127.0.0.1:3742".parse()?,
    "localhost".into(),
    "admin".into(),
    Zeroizing::new(b"secret".to_vec()),
);
options.accept_new_host = true; // TOFU; дальше передавайте trusted_pin
let client = Client::connect(options).await?;

let mut db = Batch::new();
db.create_db("db", ddl::create_db("shop"));
client.execute("default", db.try_build()?).await?;

let mut schema = Batch::new();
schema.create_repo("repo", ddl::create_repo("main"));
schema.create_table("users", ddl::create_table("users").repo("main"));
client.execute("shop", schema.try_build()?).await?;
```

## Запись: один вызов `execute_named`

Замыкание наполняет батч. Везде, где билдер просит словарь, передайте `names.repo("<репозиторий>")` (таблицы без явного репозитория лежат в `main`). Клиент сам загрузит словарь, зарегистрирует новые имена, переведёт их в номера и отправит батч.

```rust
use shamir_client::builder::write::{doc, insert};
use shamir_types::mpack;

let reply = client
    .execute_named("shop", |batch, names| {
        let main = names.repo("main");
        let ann = doc()
            .set("name", "Ann")?
            .set("age", 41)?
            // Вложенные объекты и списки: ключи на любой глубине — имена полей.
            .set_literal("address", mpack!({ "city": "Riga", "tags": ["a", "b"] }));
        batch.transactional();
        Ok(batch.try_insert("add", insert("users").row(ann), &main)?)
    })
    .await?;
```

То же для всего, что несёт имена: ключи `set`/`update`, цели `on_conflict`, пути индексов и схем, фильтры, сортировка, группировка.

```rust
use shamir_client::builder::write::{doc, update, upsert};
use shamir_client::builder::filter;

client
    .execute_named("shop", |batch, names| {
        let main = names.repo("main");
        let change = update("users")
            .scoped(main.clone())
            .where_(filter::eq(&main, "name", "Ann")?)
            .set(doc().set("age", 42)?);
        batch.try_update("change", change)?;
        let put = upsert("users")
            .scoped(main)
            .key(doc().set("name", "Bob")?)
            .value(doc().set("age", 30)?);
        Ok(batch.try_upsert("put", put)?)
    })
    .await?;
```

Замыкание вызывается один раз, если кэш клиента знает все имена батча, и дважды (сбор имён, затем сборка), если какого-то имени или словаря в нём нет. Повтор после `dictionary_mismatch` (условия — ниже, в «Словарь и повторы») вызывает его заново тем же порядком. В любом случае оно должно собирать один и тот же батч и не иметь побочных эффектов.

## Чтение: строки с именами

`reply.response` — обычный `BatchResponse`: полные строки лежат под именами полей, проекции — под объявленными псевдонимами или именами полей, на любой глубине, включая вложенные батчи и `for_each`. Строка записи (полная или проекция) несёт ещё её id в `_id`; поле с тем же именем имеет приоритет.

```rust
use shamir_client::builder::response::BatchResponseExt;
use shamir_client::builder::{select, Query};

#[derive(serde::Deserialize)]
struct Adult {
    who: String,
    city: String,
}

let reply = client
    .execute_named("shop", |batch, names| {
        let main = names.repo("main");
        let city = select::field(main.as_ref(), ["address", "city"])?;
        let adults = Query::from("users")
            .with_scope(main.clone())
            .where_gt("age", 18)
            .select([select::named("who", "name"), select::unnamed(city)]);
        let total = select::sum(main.as_ref(), "age", 0)?;
        let totals = Query::from("users")
            .with_scope(main)
            .select([select::named("years", total), select::unnamed(select::count_all(0))]);
        Ok((batch.try_query("adults", adults)?, batch.try_query("totals", totals)?))
    })
    .await?;

let (adults, totals) = &reply.handles;
let adults: Vec<Adult> = reply.response.rows_as(adults)?; // who, city
let totals = reply.response.rows(totals); // years, count
```

Подписи колонок:

1. `select::named("псевдоним", item)` — объявленный псевдоним (в `q!` — `as`). В одном списке `select([..])` элементы одного типа: рядом с `named` остальные оборачиваются в `select::unnamed`.
2. Без псевдонима: имя поля (для пути — последний сегмент), `count`, `sum_<путь>`, имя функции, `expr`.
3. Две колонки с одной подписью — ошибка до отправки.

Результат `call` приходит одной строкой своего алиаса. Поле, которое никто никогда не записывал, ни с чем не совпадает; права на запись для такого чтения не нужны.

## Курсор и чтение по ключу

```rust
use futures::StreamExt;

let mut cursor = client
    .open_cursor_named("shop", 100, |names| {
        Ok(Query::from("users")
            .with_scope(names.repo("main"))
            .order_by_asc("age"))
    })
    .await?;
while let Some(row) = cursor.next().await {
    println!("{:?}", row?.get_value_str("name"));
}

// `key` — RecordId из поля `_id` прочитанной строки.
let record = client.get_record_named("shop", "main", "users", key).await?;
```

Курсор отдаёт все строки запроса. Запрос с `limit`, `offset`, `page` или `after` отклоняется до отправки; чтобы остановиться раньше, вызовите `cursor.close()`. Требования к keyset-чтению и поведение курсоров см. в [Pages](../reference/OQL.md#pages).

## Подписки

```rust
use shamir_client::builder::batch::subscribe::{SourceBuilder, Subscribe};
use shamir_client::NamedPushData;

let reply = client
    .execute_named("shop", |batch, names| {
        let adults = filter::gt(&names.repo("main"), "age", 18)?;
        let source = SourceBuilder::table("users").filter(adults).build();
        Ok(batch.subscribe("sub", Subscribe::source(source).build()))
    })
    .await?;

let mut subscription = client.named_subscription(&reply, &reply.handles)?;
while let Some(push) = subscription.next().await {
    if let Some(NamedPushData::Change(change)) = push?.data {
        println!("{} {:?}", change.table, change.value);
    }
}
```

Подписка держится за таблицу, а не за имя. Если её удалили или переименовали
(или удалили репозиторий либо базу), приходит `NamedPushData::ReactiveError` с
`unknown_table`, затем поток заканчивается. Ещё не доставленные изменения
удалённой или переименованной таблицы получает только суперпользователь,
остальные источники подписки дочитываются. `dictionary_mismatch` в этом месте означает, что под
именем репозитория оказался другой экземпляр. `Subscribe::...incarnations()` добавляет в `change.incarnation`
16 байт инкарнации таблицы, а `client.changes_since_with_incarnations` — то же
поле в записи журнала; по нему видно, что после повторной подписки или чтения
журнала под прежним именем оказалась другая таблица.

`client.name_record(db, repo, dictionary, bytes)` называет поля в сырых записях (`value` событий `changes_since`, репликация). `dictionary` — инкарнация словаря, под которым запись сделана: поле `dictionary` события репликации или значение, которое возвращает `client.changes_since_with_dictionary`. Запись называется только этим словарём; если репозиторий с тех пор заменён, это ошибка, а не чужие имена. `None` (старый сервер) называет запись по закэшированному словарю.

## Низкоуровневый путь

Для биндингов и инструментов остаются номера:

1. `execute`, `execute_with_grants` — отправить батч и получить ответ с номерами.
2. `execute_with_touch` — отправить уже переведённый батч и назвать строки ответа. Имён он не регистрирует.
3. `dump_repo`, `refresh_repo`, `touch_fields`, `repo_scope` — словарь вручную.
4. `prepare_named` и `name_response` — две половины `execute_named`, если батч нужно отправить другим способом.
5. Номера полей принимаются только вместе с объявленным словарём, иначе `unknown_repo_scope` и ничего не выполнено. Если словарь этого репозитория у клиента есть, а батч его не объявляет (фильтр без `.scoped`, правила, добавленные обычным методом `Batch`), клиент отказывает сам, до отправки. Словарь из `repo_scope` несёт репозиторий, поэтому готовое значение из него не получить: `build` запроса, записи, индекса (и конструкторы `hash`, `vector`, …) и правила схемы отказывают с `DictError::ScopeWouldBeDropped`. Регистрируйте через `try_query`, `try_insert`, `try_update`, `try_upsert`, `try_delete`, `try_create_index`, `try_create_index_with` (любой конструктор индекса), `try_add_schema_rule`, `try_remove_schema_rule`; правила полей — через `create_table_scoped` и `set_table_schema_scoped` (так же возвращаются и правила прочитанной схемы, в `execute_named` — со scope `&names.repo("main")`). Receipt rules привязаны к базе, репозиторию и инкарнации исходного словаря; клиент отклоняет их в другом scope или после замены словаря до отправки. Для переноса используйте name-based `shamir-query-named`/`NamedReply` или перечитайте схему в целевом scope; подробности — в [Schema rules](../reference/DDL.md#schema-rules). `execute_named` не повторяет `dictionary_mismatch` для пакета с typed schema rules. Если объявляете scope вручную (`batch.scope_auto(&scope)`, список scopes курсора), переводите через `dict::Detached(&scope)`:

   ```rust
   use shamir_client::builder::ddl;

   let scope = client.repo_scope("shop", "main").expect("словарь загружен");
   let mut batch = Batch::new();
   batch.try_create_index_with("i", &scope, |scope| {
       ddl::create_index("users_name", "users").hash(scope, vec![vec!["name".to_string()]])
   })?;
   ```

   У `names.repo(..)` внутри `execute_named` этого ограничения нет: словарь объявляет клиент.

## Словарь и повторы

1. Неизвестный номер в ответе — одно обновление словаря, затем ошибка `ClientError::Protocol`; номер вместо имени не возвращается. Ответ называется только тем словарём, под которым он получен: если репозиторий успели заменить, это ошибка, а не имена из нового словаря.
2. Чтение и подписка объявляют словарь репозитория, включая `SELECT *` и подписку без фильтра. Клиент сам объявляет словари, полученные при входе; `resolve_field` и `field_name` видят их без дампа. Для client-declared scope клиент может перечитать словарь и повторить запрос один раз, когда сервер пометил отказ как внешний dictionary fence (`dictionary_mismatch` с `repo`).
3. Не считайте всякий `dictionary_mismatch` доказательством, что пакет ничего не сделал. Маркированный внешний fence доказывает отказ до исполнения и допускает одну безопасную попытку после обновления словаря. Немаркированный отказ в пакете с `call` мог возникнуть внутри функции после записи; исход неизвестен, повтор запрещён. Объявленный вами словарь (`batch.scopes`, `scope_auto`) клиент не подменяет.
4. Удаление, переименование и создание репозитория или БД, отправленные этим клиентом, сразу сбрасывают его кэш.
5. Если другой клиент удалил и создал репозиторий заново, внешний fence помечается сервером как `dictionary_mismatch` с `repo`. `execute_named` обновляет словарь и повторяет один раз только при client-declared scope и если пакет не несёт typed schema rules с numeric field ids. После обычного `execute` пакет с номерами соберите заново с новым словарём. Правила из `SchemaGetReceipt` привязаны к исходным базе, репозиторию и инкарнации словаря: используйте их только там и до замены словаря; для нового scope перечитайте схему и постройте правила заново. Для name-based обмена используйте `shamir-query-named`/`NamedReply`.
6. Подписка на поле, которого ещё нет ни в одной записи, у учётной записи без права записи отклоняется (`ClientError::Db`, код `unknown_field`, с именем поля): она скомпилировалась бы раз и навсегда и не совпала бы ни с чем. Запишите сначала одну запись с этим полем или подпишитесь учётной записью с правом записи. Разовое чтение такого поля по-прежнему просто ничего не находит.
7. Ответы административных операций (`create_table` и другие) приходят с именами полей, как в TypeScript: `{created_table, repo, created, existed}`. `create_index` с `if_not_exists` для уже существующего индекса отвечает `{created_index, table, repo, created: false, existed: true}`.
8. Ошибка, пришедшая уже после ответа сервера (на этапе именования), означает, что батч выполнен: не повторяйте запись вслепую.

## Интерактивные транзакции

```rust
use shamir_client::{CommitResult, IsolationLevel};

// `debit`, `credit` — BatchRequest из билдера; транзакция на один репозиторий.
let tx = client
    .transaction("shop", "main", Some(IsolationLevel::Serializable))
    .await?;
tx.execute(debit).await?;
tx.execute(credit).await?;
let CommitResult::Committed { visibility, .. } = tx.commit(None).await?;
```

- `transaction` возвращает `Transaction`: `execute`, `commit`, `rollback`, `handle`, `snapshot_version`, `isolation`. `?` из `execute` уронит область, и транзакция откатится.
- То же по «сырому» номеру: `tx_begin`, `tx_execute`, `tx_commit`, `tx_rollback`. Номер действует только в своей сессии. Переподключённый клиент (`reconnect`) — та же сессия и может продолжить по номеру.
- В сессии не больше одной открытой транзакции.
- Отклонённый пакет, успевший что-то накопить (запись, индекс, резерв уникальности), оставляет транзакции только откат: следующие `execute` и `commit` отвечают `tx_rollback_only` (не повторяемо, действие `rollback_and_restart`) — откатите и начните заново. Пакет, отклонённый до накопления, транзакцию не портит.

### Откат при `drop`

`Transaction`, брошенная без `commit` и `rollback` (ранний `?`, паника, отменённый future), откатывается **по мере возможности**: `drop` не может ждать, поэтому клиент шлёт откат перед следующим своим запросом или в `close()`. До этого сервер держит транзакцию и её блокировки, не дольше своего предельного срока жизни. Так же и при потере соединения: разрыв сам по себе ничего не фиксирует и не откатывает. Нужно освободить сразу — вызовите `rollback()`.

### Параметры

| Что | Где задаётся |
|---|---|
| изоляция: `Snapshot` (по умолчанию), `Serializable`, `Pessimistic` | `transaction` / `tx_begin` |
| ожидание видимости (`VisibilityWait`) | `commit` / `tx_commit`; в пакете внутри транзакции сервер его отклоняет |
| лимиты и предельное время выполнения | `limits` пакета, переданного в `execute` |
| таймаут одного запроса (очередь к писателю, отправка и ожидание ответа — один бюджет) | `ConnectOptions::request_timeout` (по умолчанию 35 с, у долгой операции — нет; `Some(Duration::ZERO)` — без ограничения) |
| `durability` | поля у интерактивной транзакции в протоколе нет: значение `durability` пакета внутри неё сервер не применяет; действует настройка репозитория |

Транзакция из одного пакета без интерактивности — `execute_transactional`. При обычном abort Rust возвращает `ClientError::TransactionOutcome`; если в пакете есть административная операция, Rust возвращает `ClientError::Db` с неизвестным исходом, потому что откат её не отменяет. TypeScript/Node оставляют aborted reply; named form отражает неизвестный outcome, если административные эффекты могли пережить откат.

### Исход `commit`

| Результат | Что случилось |
|---|---|
| `Ok(CommitResult::Committed { .. })` | зафиксировано; `visibility` и предупреждение о durability — внутри |
| `Err(ClientError::TransactionOutcome(info))`, `info.status == Aborted` | отменено; причина — `error.abort_reason()` |
| `Err(..)` и `error.is_outcome_unknown() == true` | неизвестно: не повторяйте запись, пока не сверите состояние |
| managed `Transaction::commit()` с отказом `tx_not_found`, `tx_wrong_db` или `access_denied` | эта единственная попытка не дошла до применения commit; набор изменений не применён |
| низкоуровневый `client.tx_commit()` или named-form commit с `tx_not_found`, `tx_wrong_db` или `access_denied`; любой commit с `timeout` | исход неизвестен; сверяйте данные, не повторяйте запись вслепую |

По умолчанию SDK ничего не повторяет; managed `Transaction::commit()` откатывает оставшийся открытым handle после доказанного отказа до commit. Низкоуровневый `tx_commit` и named-form запрос не имеют этого контекста: `tx_not_found`, `tx_wrong_db` и `access_denied` там неизвестны, как и любой timeout commit.

## Подтверждение опасных операций

Сервер требует у разрушающих операций (удаления, миграции, права, пользователи, группы, история, замена функций и валидаторов) метку HMAC от ключа сессии. Ключ не покидает клиента: операцию подписывает `sign_op`.

```rust
use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;

let mut batch = Batch::new();
batch.id(1);
batch.op("drop", client.sign_op("shop", ddl::drop_table("old_items").if_exists())?);
client.execute("shop", batch.try_build()?).await?;
```

- `sign_op(db, op)` принимает билдер разрушающей операции (вызывать `.hmac(..)` не нужно) или готовый `BatchOp`, в том числе вложенный пакет или цикл `for_each`: метки получают все операции внутри. Операция без метки возвращается без изменений.
- `hmac_tag_hex(canonical)` — та же метка для канонической формы, собранной вне `sign_op`; `send_request` отправляет готовый `DbRequest` как есть (для биндингов; подпись на вызывающем).
- `db` — та база, на которой пакет выполнится. Метка действует только в этой сессии.
- `chmod`, `chown`, `chgrp`, `create_scram_user`, `set_superuser`, `set_replicator` подписывают сами.

```rust
client.set_superuser("operator", true).await?;
client.set_replicator("follower", true).await?;
```

Обе операции — только для суперпользователя; последнего суперпользователя снять нельзя; сессии изменённой учётной записи заканчиваются.

## Без подключения: запросы по именам через mcp-jack

Программа, которая подписывает каждый запрос через [mcp-jack](https://crates.io/crates/mcp-jack), не держит соединения и не знает словарей. Запрос она собирает теми же билдерами; крейт `shamir-query-named` (в том же архиве, `crates/query/shamir-query-named`) превращает его в текст JSON с именами полей и читает ответ. Сети и рантайма в нём нет. Сам текст описан в [`NAMED_FORM.md`](../../../crates/query/shamir-query-named/NAMED_FORM.md).

mcp-jack не проходил независимого аудита; его слушатель — экспериментальный и по умолчанию выключен ([настройка](./07-operations.md#experimental-mcp-jack-configuration)). Библиотеки ShamirDB от `mcp-jack` не зависят: добавьте его в программу сами.

Открытие JACK-сессий ограничено фиксированным окном в одну секунду: не более 2 в секунду на ключ и 50 в секунду на подсеть.

```toml
[dependencies]
shamir-query-named = { path = "../shamir/crates/query/shamir-query-named" }
mcp-jack = { version = "0.1", features = ["client-http"] }
serde = { version = "1", features = ["derive"] }
# Без этой feature JSON-ответ внутри mcp-jack теряет последний знак у части дробей.
serde_json = { version = "1", features = ["float_roundtrip"] }
```

Подключение к слушателю — один раз на программу:

```rust,ignore
use std::sync::Arc;
use std::time::Duration;

use mcp_jack::client::{Client, ClientError, HttpTransport, InMemorySigner, Profile};
use mcp_jack::encryption::Encryption;

let profile = Profile {
    url: "http://db.example.com:7444/mcp".into(), // `addr` слушателя
    aud: "db.example.com".into(),                 // его `audience`
    server_public_key,                            // печатает `shamir-server .. jack-public-key`
    kid: String::new(),
    name: String::new(),
};
// 32 байта: ключ входа пользователя базы (`add_auth_key`).
let signer = InMemorySigner::from_seed(&std::fs::read("login-key.seed")?)?;
// По умолчанию клиент ждёт 15 с, а сервер выполняет запрос и дольше.
let transport = HttpTransport::builder()
    .timeout(Duration::from_secs(120))
    .build()?;
let jack = Client::from_profile(&profile, Arc::new(signer), Arc::new(transport))?
    .with_encryption(Encryption::Required);

// Инструмент у сервера один — `request`. Вызов блокирующий: в async-программе
// он идёт через `tokio::task::spawn_blocking`.
let ask = |arguments: &str| -> Result<String, ClientError> {
    let reply = jack.call_tool_raw_str("request", Some(arguments))?;
    Ok(reply.to_string())
};
```

Чтение. `OfflineNames` стоит на месте словаря: имена в нём известны все, сервер переведёт их сам.

<!-- rust-declare ask: fn(&str) -> Result<String, std::io::Error> -->
<!-- rust-declare compare_both_accounts: fn() -> Result<(), std::io::Error> -->

```rust
use shamir_query_named::{builder, from_query_value, to_named_request, Confirm};
use shamir_query_named::{NamedReply, OfflineNames, OfflineRequest};

#[derive(serde::Deserialize)]
struct Adult {
    name: String,
    age: i64,
}

let names = OfflineNames::new();
let main = names.repo("main");
let mut batch = names.batch();
let adults = builder::Query::from("users")
    .with_scope(main)
    .where_gte("age", 18);
batch.try_query("adults", adults)?;

let request = OfflineRequest::execute("shop", batch)?;
let arguments = to_named_request(request, Confirm::No)?;
let reply = NamedReply::parse(&ask(&arguments)?)?;
if let Some(adults) = reply.result("adults") {
    for record in adults.records() {
        let adult: Adult = from_query_value(record)?;
        println!("{} {}", adult.name, adult.age);
    }
}
```

Запись с разбором исхода:

```rust
use shamir_query_named::builder::write::Update;
use shamir_query_named::Outcome;

let names = OfflineNames::new();
let main = names.repo("main");
let balance = |id: &str, value: i64| -> Result<Update, Box<dyn std::error::Error>> {
    Ok(Update::table("accounts")
        .scoped(main.clone())
        .where_(builder::filter::eq(&main, "id", id)?)
        .set(builder::write::doc().set("balance", value)?))
};
let mut transfer = names.batch();
transfer.transactional();
transfer.try_update("from", balance("a", 60)?)?;
transfer.try_update("to", balance("b", 140)?)?;
let transfer = to_named_request(OfflineRequest::execute("shop", transfer)?, Confirm::No)?;

let max_execution_time_secs = 60; // use security.query_limits.max_execution_time_secs on the server

for attempt in 1.. {
    let outcome = match ask(&transfer) {
        // No verified answer: this includes every unsigned status, including 503.
        // A write's outcome is unknown; the status/body is not proof it did not run.
        Err(_) => Outcome::Unknown,
        Ok(reply) => match NamedReply::parse(&reply) {
            Ok(_) => Outcome::Applied,
            Err(error) if error.is_retryable() && attempt < 5 => {
                // This is a verified signed not_applied refusal: retry is allowed.
                std::thread::sleep(std::time::Duration::from_millis(100 << attempt));
                continue;
            }
            Err(error) if error.outcome() == Outcome::NotApplied => return Err(error.into()),
            Err(error) => error.outcome(),
        },
    };
    if outcome != Outcome::Applied {
        if outcome == Outcome::Unknown {
            // After an uncertain write outcome, do not read or retry until 30 seconds for signature acceptance + 30 seconds for clock skew + `security.query_limits.max_execution_time_secs` + 30 seconds of margin have elapsed from signing (150 seconds with the default 60-second execution limit).
            std::thread::sleep(std::time::Duration::from_secs(
                30 + 30 + max_execution_time_secs + 30,
            ));
        }
        compare_both_accounts()?; // reconcile, then send only what is missing
    }
    break;
}
```

| `outcome()` | Что осталось на сервере | Что делать |
|---|---|---|
| `NotApplied` | ничего | подписанный ответ доказывает, что запись не применена; если `is_retryable()` — можно послать тот же запрос ещё раз после паузы, иначе сначала исправить то, что называет `code` |
| `Applied` | всё; не удался только более поздний шаг, например показ ответа | продолжать как после успеха и не посылать снова |
| `Unknown` | nothing, part or all | After an uncertain write outcome, do not read or retry until 30 seconds for signature acceptance + 30 seconds for clock skew + `security.query_limits.max_execution_time_secs` + 30 seconds of margin have elapsed from signing (150 seconds with the default 60-second execution limit). Then read the affected data and send only what is missing. |

- `NamedReplyError::Refused` — отказ сервера: `code`, `message`, `outcome`, `retryable`, а в `reply` весь ответ, с отклонёнными полями по именам в `details` и номером `request_id` для журнала аудита. `outcome` и `retryable` — слова сервера, а не вывод из кода: он знает, каким был запрос.
- `NamedReplyError::Unreadable` — это не ответ базы. К этому времени запрос уже выполнен, поэтому исход у него `Unknown`. Так же относитесь к ошибке самого вызова: после записи любой неподписанный ответ, включая HTTP 503, оставляет исход неизвестным; статус и тело не доказывают, что запись не выполнялась. После записи с неизвестным исходом не читайте и не повторяйте, пока от момента подписи не прошло 30 секунд на приём подписи + 30 секунд на расхождение часов + `security.query_limits.max_execution_time_secs` + 30 секунд запаса (150 секунд при пределе выполнения 60 секунд по умолчанию). Затем сверяйте затронутые данные и отправляйте только недостающее. Предпочитайте безопасную идемпотентную запись или `expected_version`. Подписанный `NotApplied` — отдельный исход и разрешает повтор только при `is_retryable()`.
- Значения точные: целое сверх `i64` — `QueryValue::Big`, байты — `Bin`, дробное остаётся дробным и без дробной части. `from_query_value` отдаёт целое сверх `i64` текстом, а остальные числом, поэтому столбец, где бывает и то и другое, читают через `record.get("balance")` или как `#[serde(untagged)]` enum из `i64` и `String`. Результат вложенного батча даёт `nested`, одного прохода цикла — `nested_in_turn`.

Операции, которые требуют [подтверждения](#подтверждение-опасных-операций), подписать нечем: ключа сессии у программы нет. На место метки встаёт `UNSIGNED`, а подтверждает их `Confirm::Yes` — все такие операции запроса, на любой глубине. Без него сервер ответит `hmac_required`. Готовая метка в текст не попадает никогда.

```rust
use shamir_query_named::UNSIGNED;

let names = OfflineNames::new();
let mut batch = names.batch();
let old = builder::ddl::drop_table("old_items").hmac(UNSIGNED);
batch.op("drop", old.if_exists().build()?);
let request = OfflineRequest::execute("shop", batch)?;
NamedReply::parse(&ask(&to_named_request(request, Confirm::Yes)?)?)?;
```

Курсор, чтение по ключу и транзакция — тоже запросы: `OfflineRequest::create_cursor`, `get_record`, `tx_begin`, `tx_execute`, `tx_commit`, `tx_rollback`. Запросы без имён полей (`DbRequest::Ping`, всё из `builder::wire::admin`) отдаются в `to_named_request` как есть.

```rust
let opened = to_named_request(OfflineRequest::tx_begin("shop", "main", None), Confirm::No)?;
let opened = NamedReply::parse(&ask(&opened)?)?;
let handle = opened.number("tx_handle").ok_or("no transaction was opened")?;
let undo = to_named_request(OfflineRequest::tx_rollback("shop", handle), Confirm::No)?;
NamedReply::parse(&ask(&undo)?)?;
```

Журнал, аудит и метрики самого сервера — операции `builder::read_log`, `read_audit` и `server_metrics`, по одной в батче и только для суперпользователя. Строки журнала и записи аудита даёт `records()`, метрики — `get("samples")`.

```rust
use shamir_query_named::admin::observe::{LogLevel, ReadLogReq};

let names = OfflineNames::new();
let mut batch = names.batch();
let warnings = ReadLogReq {
    min_level: Some(LogLevel::Warn),
    ..ReadLogReq::default()
};
batch.op("log", builder::read_log(warnings));
let request = to_named_request(OfflineRequest::execute("shop", batch)?, Confirm::No)?;
let log = NamedReply::parse(&ask(&request)?)?;
for line in log.records() {
    println!("{:?} {:?}", line.get("time_ns"), line.get("message"));
}
```

Открытая транзакция живёт без вызовов 30 секунд, курсор — 60. Программе, которая думает дольше, подходит один транзакционный батч, а для страниц — `Query::after`.

- Скоуп одного репозитория в операции над другим, поле, которое прочлось бы как столбец вывода, шаг ссылки без имени — ошибка `to_named_request` с местом в запросе, до отправки. Полный список — в разделе 17 [`NAMED_FORM.md`](../../../crates/query/shamir-query-named/NAMED_FORM.md).
- Номера полей `OfflineNames` существуют только внутри программы. Батч из `names.batch()` не превращается в обычный запрос, а обычный батч не принимает этот словарь.
- `OfflineNames`, батч и `OfflineRequest` не `Send` (внутри `Rc`). В async-программе сначала получите текст, а `.await` и `spawn_blocking` — после.
- Контрольные суммы миграции схемы считаются по именам полей: `SchemaMigrationSet::checksums(&names.migration_dictionaries()?)`, с feature `crypto` крейта `shamir-query-named`.
- Подписки, экспорт, репликация, смена пароля и REST-сессии через mcp-jack не ходят.

## Вход по ключу в браузерном профиле

Слушатель `ws`, `profile: tls_no_export` (за прокси, который обрывает TLS). Ключ заранее добавлен к учётной записи (`begin_auth_key_enrollment`, `add_auth_key`), пин сервера обязателен.

```rust
use shamir_client::{Client, CredentialKey, KeyConnectOptions, WssTrust};

let mut options = KeyConnectOptions::new(
    addr,
    "db.example.com".into(),
    "app".into(),
    kid,
    CredentialKey::from_hex(&seed_hex)?,
    trusted_pin,
    String::new(),
);
options.origin = Some("https://app.example.com".into()); // из allowlist слушателя

let client = Client::connect_key_ws_browser(
    options,
    WssTrust::webpki_roots(),
)
.await?;
```

Переподключение такой сессии — `reconnect_ws_browser`. Остальные транспорты: `connect_key`, `connect_key_ws`, `connect_key_plain`, `connect_key_local`.

### Свой подписант

Ключ может не попадать в клиента: реализуйте `CredentialSigner` (`public_key` и асинхронный `sign`) и передайте `CredentialKey::from_signer(Arc::new(..))` туда же, куда ключ из seed, для любого транспорта.

```rust
use shamir_client::{CredentialSigner, SignFuture, SignerError};

struct Hsm {
    public_key: [u8; 32],
    // .. соединение с вашим HSM
}

impl Hsm {
    async fn sign_ed25519(&self, message: &[u8]) -> Result<[u8; 64], SignerError> {
        todo!("подписать `message` в HSM")
    }
}

impl CredentialSigner for Hsm {
    fn public_key(&self) -> [u8; 32] {
        self.public_key
    }

    fn sign<'a>(&'a self, message: &'a [u8]) -> SignFuture<'a> {
        Box::pin(async move { self.sign_ed25519(message).await })
    }
}
```

Подпись проверяется по открытому ключу до отправки (`InvalidCredential`). Ошибка подписанта — `ClientError::CredentialSigner` с ней в `source`; молчащий подписант обрывается по `handshake_timeout`, поэтому `sign` не должен блокировать поток. `CredentialKey::sign` (для подписи при регистрации ключа) асинхронный и возвращает `Result`.

## Ошибки

| Метод `ClientError` | Смысл |
|---|---|
| `is_retryable()` | тот же запрос (после отменённого `commit` — вся транзакция) может пройти со второй попытки |
| `client_action()` | что делать приложению: `ClientAction`, имена как у TypeScript (`as_str()`) |
| `is_outcome_unknown()` | запись могла быть применена; сначала сверьте состояние |
| `field_faults()` | отказы по полям отклонённой записи: код и путь из номеров полей |

Запрос с одноразовым доказательством (`ChangePasswordVerify`, `AddAuthKey`) в прежнем виде не повторяется: проходящий отказ на него приходит как `ClientError::ProofSpent` с отказом сервера в `source`. `change_password` можно вызвать заново — он берёт новый challenge; для `add_auth_key` сначала начните регистрацию заново.

`ClientError::ServerIdentityChanged` — ключ сервера не тот, что в пине, или подпись не сошлась. Проверенная подписанная смена ключа лежит в `rotation` (`previous_pin`, `new_pin`, `transition_until_ns`) и сама не принимается: сверьте `new_pin` по доверенному каналу и передайте его как `trusted_pin`.

`ClientError::QueryVersionIncompatible` — сервер и клиент не договорились о мажорной версии языка запросов. Сервер объявляет в каждом grant диапазон `[min, max]`; клиент выбирает наибольший общий мажор и шлёт его в `query_version` каждого запроса. Диапазоны не пересекаются или сервер диапазона не объявил — соединение не открывается: ошибка приходит до первого запроса и называет оба диапазона.

У `execute_named` текст ошибки называет эти пути и именами (`fields=[..]`) — по словарю, который объявил батч. Для причины отменённой транзакции есть `client.refused_field_names(&reply, fault)`.

Запись, не прошедшая схему, приходит с кодом нарушенного правила (`missing_required`, `type_mismatch`, `out_of_range`, `fk_violation`, …), а при разных нарушениях — `validation` со списком в `field_faults()`. Для создания `foreign_key` или `unique` без индекса — `fk_requires_index` и `unique_requires_index`.

Код `nesting_too_deep` означает «упростите запрос» (фильтр, вложенные батчи, документ), а не ошибку клиента: не повторяется, `client_action()` — `simplify_request`, предел называет текст ошибки (`limit=<n>`).

Таблица кодов — та же, что у TypeScript-клиента (`core/support/errors.ts`), и правило потерянного ответа то же. `RequestTimeout`, `ConnectionClosed`, `Server`, `RestStatus` и `RestOutcomeUnknown` несут `LostOutcome`: `NothingApplied` у чтения, идемпотентного закрытия и вызова, который не был отправлен, — тогда `is_outcome_unknown()` ложно, а таймаут ещё и `is_retryable()`. У записи — `Unknown`. Все вызовы после потери соединения возвращают `ConnectionClosed` с `NothingApplied`. `RestNotSent` — REST-слушатель недоступен, ничего не отправлено. `NotSent` — запрос отклонил сам клиент (пакет не собирается, имя нельзя перевести, словарь не прочитан): ничего не отправлено; `is_retryable()` ложно. Таймауты соединения и рукопожатия повторяемы.

`NotSent` говорит только о запросе вызывающего кода: он не ушёл, но prerequisite (например, dump словаря) мог быть отправлен. Если такой запрос уже получил ответ с ошибкой, `before_sending()` сохраняет её тип; `BeforeSending` сохраняет типизированную ошибку и цепочку `source`, а не объявляет ответ потерянным. Ошибка разбора prerequisite-ответа остаётся `Decode`; I/O / транспортные ошибки вложены как источник. `named_subscription` вызывается после ответа на batch: если в ответе нет выданной подписки, это `NamedSubscriptionUnavailable`, не `NotSent` и не неизвестный исход.

`ClientError::Db` тоже несёт `outcome`. Нетранзакционный пакет коммитит каждую операцию отдельно, а ошибка одна на весь пакет: если в нём есть запись и это не одна простая операция, отказ имеет неизвестный исход и не повторяется — `[вставка, переименование таблицы]` с `tx_conflict` вставку уже выполнил. Исключения — коды, которые сервер даёт только до первой операции. `result_too_large`, `cancelled`, `wal_durability`, `wal_requires_reopen` и `internal` неизвестны и для пакета из одной операции. Административная операция состоит из нескольких шагов: её отказ доказывает, что ничего не сделано, только кодом, который даётся до первого шага. `RestStatus` `408`/`429`/`503` на запись после `RestSession::with_trust` тоже неизвестен: прокси мог ответить после пересылки. Полное правило — в [`client-matrix.md`](./client-matrix.md#оставшиеся-различия-клиентов).
