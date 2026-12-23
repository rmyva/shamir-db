בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Этаж 1 — Запросы: фильтры, батчи, индексы

KV-хранилище с этажа 0 — уже работает. Но данные растут: нужны выборки
по полям, диапазоны, сортировка, индексы. Этот этаж — именно об этом.

Примеры ниже используют TS-клиент `@shamir/client`. Подключение — как
на этаже 0: `const db = client.db('default')`.

## 1. Фильтры: `where`

Каждый `db.query(table)` принимает необязательный `.where(filter.*)` —
фильтр, построенный через билдер. Вот основные операции.

### Сравнения

```ts
import { filter } from '@shamir/client';

// равно
const rows = await db.query('users').where(filter.eq('status', 'active')).rows();
```

| Метод | Смысл | Пример |
|---|---|---|
| `filter.eq(f, v)` | равно | `filter.eq('status', 'active')` |
| `filter.ne(f, v)` | не равно | `filter.ne('status', 'inactive')` |
| `filter.gt(f, v)` | больше | `filter.gt('age', 18)` |
| `filter.gte(f, v)` | больше или равно | `filter.gte('salary', 50000)` |
| `filter.lt(f, v)` | меньше | `filter.lt('age', 65)` |
| `filter.lte(f, v)` | меньше или равно | `filter.lte('score', 100)` |

Значение — строка, число, булев или `null` — Shamir сам приведёт тип.

### Проверка на null / существование поля

```ts
// поле отсутствует или равно null
db.query('users').where(filter.isNull('deleted_at'))

// поле присутствует и не null
db.query('users').where(filter.isNotNull('email'))
```

`filter.isNull` — поле отсутствует или равно `null`. `filter.isNotNull` — поле
присутствует и не null.

### `in_` / `notIn` — список значений

```ts
// поле входит в список
db.query('users').where(filter.in_('status', ['active', 'pending']))

// поле не входит в список
db.query('users').where(filter.notIn('status', ['banned']))
```

### `between` — диапазон включительно с обоих концов

```ts
db.query('users').where(filter.between('age', 25, 35))
```

Эквивалентно `age >= 25 AND age <= 35`. Обе границы включительны.

### `like` / `ilike` — шаблон строки

```ts
// LIKE
db.query('users').where(filter.like('email', '%@example.com'))

// Case-insensitive LIKE
db.query('users').where(filter.ilike('email', '%@EXAMPLE.COM'))
```

`%` — любая последовательность, `_` — один символ. `ilike` —
регистронезависимый вариант.

### `exists` / `notExists` — наличие поля у записи

```ts
db.query('users').where(filter.exists('email'))
db.query('users').where(filter.notExists('temp'))
```

### Комбинирование: `and`, `or`, `not`

```ts
// AND через andWhere
db.query('users')
  .where(filter.gte('age', 30))
  .andWhere(filter.lte('age', 50))

// AND + OR — вложенные комбинаторы
db.query('users').where(
  filter.and([
    filter.gte('age', 30),
    filter.lte('age', 50),
    filter.or([
      filter.eq('city', 'NYC'),
      filter.eq('city', 'LA'),
    ]),
  ])
)

// NOT
db.query('users').where(filter.not(filter.eq('status', 'deleted')))
```

Вложенность любая. `filter.and([...])` / `filter.or([...])` принимают массив,
`filter.not(f)` — один фильтр.

### Путь к полю: строка или массив

`field` принимает **два формата**:

* **Строка** — верхнее поле: `filter.eq('id', ...)` (частый случай).
* **Массив** — вложенный путь: `filter.eq(['address', 'city'], 'NY')` →
  `record.address.city`.

Для одноэлементного пути строка и массив — эквивалентны:
`'id'` === `['id']`.

```ts
db.query('users').where(filter.eq(['address', 'city'], 'NY'))
```

### Условные значения: `$cond`/`switch_case`

`filter.cond(ifFilter, then, orElse)` — тернарный оператор поверх
`FilterValue`: если `ifFilter` истинен для строки, значением становится
`then`, иначе — `orElse`. Ветки могут сами быть `$cond` (вложенность), что
даёт switch-case поверх произвольного числа условий:

```ts
import { filter } from '@shamir/client';

// tier по score: >=100 → vip, >=50 → regular, иначе newbie
db.query('users').where(
  filter.eq(
    filter.switchCase(
      [
        [filter.gte('score', 100), 'vip'],
        [filter.gte('score', 50), 'regular'],
      ],
      'newbie',
    ),
    'vip',
  ),
)

// эквивалентный ручной cond()
filter.cond(
  filter.gte('score', 100),
  'vip',
  filter.cond(filter.gte('score', 50), 'regular', 'newbie'),
)
```

`filter.switchCase(cases, defaultValue)` — сахар над `cond()`: список пар
`[условие, значение]` (первое истинное условие побеждает) плюс
`defaultValue`, свёрнутый в цепочку вложенных `$cond` справа налево — так
4+ ветки не требуют ручной вложенности скобок.

`filter.expr(op, args)` — арифметика/строки/логика/сравнение как значение
(`$expr`), а не как условие фильтра:

```ts
// age + score как значение (используется, например, внутри $cond-ветки
// или как аргумент filter.gte/eq)
filter.expr('add', [filter.ref('age'), filter.ref('score')])
```

**Где работает.** Условие `$cond` по полю строки работает там, где строка
есть (`where`, `select`, агрегаты); в значениях записи — только сравнения
значений, см. ниже. `$cond`/`$expr`/`$fn`/`$query`/`$param` вычисляются в
`where`-фильтрах, в аргументах `$fn` (`filter.fn(name, args)`), в `when`,
в `for_each`'s `over` — **и, с закрытием #641, также как значение внутри
`INSERT`/`UPDATE`/`SET`(upsert)**: `write.insert(...)`/`.update().set(...)`/
`write.upsert(...)` принимают любой `WriteValue` (Rust: `Doc::set(key, impl
Into<FilterValue>)`), и на вставке/апдейте движок резолвит любой встроенный
маркер `$query`/`$fn`/`$cond`/`$expr` к его РЕАЛЬНОМУ значению — вместо
буквальной записи маркера-объекта как значения поля.

```ts
import { filter, write } from '@shamir/client';

const resp = await db.batch()
  .add('user', db.query('users').where(filter.eq('name', 'alice')))
  .add('order', write.insert('orders', {
    // owner резолвится в РЕАЛЬНОЕ имя первой записи `user` при вставке —
    // не в буквальный объект { "$query": "@user", "path": "[0].name" }.
    owner: filter.queryRef('@user', '[0].name'),
    // band резолвится к "vip"/"regular" по значению total (никакого поля
    // записи не требуется — $cond/$expr внутри write-значения работают
    // только со значениями/queryRef/param, НЕ с $ref на ещё
    // не существующее поле того же документа — см. ограничение ниже).
    band: filter.cond(filter.valueGte(100, 50), 'vip', 'regular'),
    total: 100,
  }))
  .run();
```

**Что значение записи не может читать.** При вставке, `update`, `upsert`, в
`bind` под-батча, в списке `for_each` и в параметрах вызова строки таблицы
нет. Всё, что от неё зависит и раньше молча давало не то значение,
отклоняется до выполнения батча (код `validation`):

1. условие `$cond` по полю (`filter.eq`, `filter.gte`, `filter.isNull` и т.п.)
   — на любой глубине. Разрешены только сравнения значений (`filter.valueEq`,
   `filter.valueGte`, …) над литералами, `$query` и `$param`, а также их
   `and`/`or`/`not`;
2. `$ref` внутри такого сравнения;
3. `$ref` в параметре вызова (раньше функция получала `null`).

`$ref` в `insert`/`update`/`upsert` допустим только аргументом `$fn` и читает
поле ТОГО ЖЕ записываемого документа:
`{ name: 'EVE', low: filter.fn('strings/lower', [filter.ref('name')]) }`. Это не
поле уже хранимой строки: в `update.set` видны только поля самого `set`. Если
поля там нет или `$ref` стоит сам по себе, внутри `$expr` или в ветви `$cond`,
операция завершается ошибкой.

Маркер, который не резолвится (например `$query`-реф на несуществующий
алиас, или сам батч ссылается на такой алиас — что также ловится
планировщиком ДО исполнения), — это явная ошибка (`BatchError`,
код `malformed_marker`/`unbound_param` в зависимости от причины), а не
молчаливая запись мусора в таблицу.

**Известный баг: `$query`-реф внутри `$cond`-ветки в батчах.** Если
ветка `$cond` (в `then`/`else`) ссылается на результат другого запроса
того же батча через `$query`/`filter.queryRef`, планировщик батча
(`BatchPlanner`) раньше **не рекурсировал** в `$cond`/`$expr`/`$fn` при
извлечении зависимостей между шагами батча — зависимость на
`$query`-реф внутри `$cond`-ветки молча терялась (silent data loss), а
не падала с ошибкой. Это было отслеживается как **#642** и **закрыто**:
`BatchPlanner` теперь рекурсирует в `$cond`/`$expr`/`$fn` для WHERE/`when`
деревьев, и (с #641) — тем же самым разделяемым экстрактором — для
write-значений (`INSERT`/`UPDATE`/`SET`) тоже.

**Предупреждение о производительности.** `$cond`/`$expr` заметно
дороже плоского сравнения на каждой вычисляемой строке — резолвер
сегодня перекомпилирует условие фильтра (`compile_filter`) на каждую
эвалюацию, а не один раз на запрос. Измеренные числа (микробенч
`crates/engine/shamir-engine/benches/cond_expr_eval.rs`, 1000 записей/итерация,
QUICK-калибровка):

```text
cond_expr_eval/flat_literal_1000          135249 iters      7231.95 ns/op
cond_expr_eval/cond_2branch_1000            4797 iters    213004.36 ns/op
cond_expr_eval/cond_nested_3level_1000      1335 iters    829010.94 ns/op
cond_expr_eval/expr_add_two_fields_1000      784 iters   1378120.92 ns/op
```

Т.е. 2-ветвевой `$cond` — примерно **29x** дороже плоского литерала,
3-уровневый вложенный `$cond` (switch-case) — примерно **115x**, а
`$expr` с арифметикой над двумя полями — примерно **190x**. Причина и
план устранения — **#643**. Используйте `$cond`/`$expr` для
нечастых/некритичных по латентности фильтров и вычисляемых значений, а
не как замену вторичному индексу или как значение в горячем цикле
per-row сравнений.

## 2. Мульти-запросные батчи

Несколько операций — один round-trip. Алиасы — ключи в `.add(alias, ...)`;
результаты вернутся в `resp.results[alias]`. Алиас в пакете один (`a` и `@a` —
один и тот же): повтор отклоняется ошибкой `BatchAliasError`.

### Независимые операции

```ts
import { Query, write } from '@shamir/client';

const resp = await db.batch()
  .add('users',  db.query('users'))
  .add('orders', db.query('orders'))
  .add('seed',   write.insert('users', [{ name: 'Alice', score: 100 }]))
  .run();

resp.results.users.records;
resp.results.orders.records;
```

Чтения и записи вперемешку. Движок корректно упорядочит выполнение.

### Скрытие промежуточных результатов

`.add(alias, op, { returnResult: false })` — операция выполнится, но результат
не вернётся. Удобно для промежуточных записей:

```ts
const resp = await db.batch()
  .add('setup', write.insert('users', [{ name: 'Alice' }]), { returnResult: false })
  .add('read',  db.query('users'))
  .run();

resp.results.read.records; // ['Alice']
// resp.results.setup — отсутствует
```

### Зависимые запросы: `filter.queryRef`

Один запрос может ссылаться на результат другого через `filter.queryRef('@alias', path)`.

```ts
const resp = await db.batch()
  .add('user', db.query('users').where(filter.eq('name', 'alice')))
  .add('user_orders', db.query('orders').where(
    filter.eq('user_id', filter.queryRef('@user', '[0].id'))
  ))
  .run();

resp.results.user_orders.records; // заказы alice
resp.execution_plan;               // [['user'], ['user_orders']] — два этапа
```

`'[0].id'` — взять поле `id` из первой записи результата `user`. Планировщик
автоматически выстроит этапы: `user` → `user_orders`.

Краткая запись `path` поддерживает навигацию по результату:
`[0].field`, `[].field` (все элементы), `.count` / `.length`.

### `$query`/`queryRef` vs `after` — какое правило выбирать

Одной фразой: **`queryRef` создаёт ребро зависимости сам по себе** (движок
видит, что `user_orders` читает данные `user`, и automatически ставит его в
следующий этап) — **`after` нужен только там, где нет потока данных**, но
порядок всё равно важен. Классический случай — DDL перед DML: `create_table`
не возвращает ничего, что `insert` мог бы прочитать через `queryRef`, так что
единственный способ сказать «сначала создай таблицу» — явный `after`.

```ts
import { ddl, write, filter } from '@shamir/client';

const resp = await db.batch()
  .add('schema', ddl.createTable('users', { if_not_exists: true }))
  .add('seed', write.insert('users', [{ name: 'Alice', score: 100 }]), {
    after: ['schema'], // порядок only — insert не читает результат create_table
  })
  .add('scored', db.query('users').where(
    filter.gt('score', filter.queryRef('@seed', '[0].score'))
  ))
  .run();
```

Три этапа: `schema` → `seed` → `scored`. Ребро `seed` → `schema` пришло из
`after` (явный, `EdgeKind::Explicit`); ребро `scored` → `seed` пришло из
`queryRef` (`EdgeKind::DataFlow`) — движок обнаружил его сам, без всякого
`after`.

**Важно:** `after`-зависимость — это ТОЛЬКО порядок исполнения, не доступ к
данным. `after: ['seed']` без `queryRef` гарантирует, что `seed` выполнится
раньше, но ничего не даёт `scored` прочитать из результата `seed` — для этого
нужен `filter.queryRef`. Если нужно и то, и другое (порядок И данные) —
хватит одного `queryRef`: он сам одновременно и упорядочивает, и передаёт
данные. `after` в таком случае избыточен.

Для отладки `resp.execution_plan` (этапы) теперь сопровождается
`resp.edge_provenance` — картой `alias -> dep_alias -> "explicit" |
"data_flow" | "both"`, показывающей, каким именно механизмом появилось
каждое ребро зависимости. Поле опущено на wire, если зависимостей нет.

Батчи **не** исполняются параллельно потоками ОС внутри этапа — этапы
`execution_plan` остаются логической группировкой независимых запросов,
исполнение последовательное (см.
`docs/dev-artifacts/design/oql-01-stage-parallelism-adr.md`).

### Условное исполнение: `when`/`switch`

Каждый `.add(alias, op, { when: <Filter> })` — операция выполняется, только
если `when` вычисляется в `true`. Без `when` (или `when` отсутствует) —
поведение как раньше, op выполняется всегда. Это НЕ то же самое, что
`$cond`/`switch_case` из §1 «Условные значения» — там условие выбирает
одно из двух ЗНАЧЕНИЙ внутри уже выполняющегося запроса; `when` решает,
выполнится ли САМА операция целиком (INSERT/UPDATE/DELETE/DDL/Call/
под-батч) — см. ADR
`docs/dev-artifacts/design/oql-03-conditional-execution-adr.md`, Decision 1.

`when`-условия на основе СРАВНЕНИЯ ПОЛЕЙ записи (`filter.eq`/`filter.gt`/
`filter.gte`/`filter.lt`/`filter.lte`/`filter.ne`/`filter.fieldEq`) внутри
`when` не имеют смысла: `when` не исполняется против реальной строки — там
попросту нет записи, к чьему полю можно было бы обратиться. Использование
одного из этих вариантов внутри `when` теперь **явно отклоняется на этапе
планирования** (`BatchError::InvalidWhenFilter`), а не молча схлопывается в
фиксированный результат, как было до фикса задачи #651.

**Для сравнения значений внутри `when` используйте `filter.valueEq` /
`filter.valueNe` / `filter.valueGt` / `filter.valueGte` / `filter.valueLt` /
`filter.valueLte`** — сравнение ДВУХ независимо разрешаемых значений
(`$query`/`$fn`/`$param`/литерал), без привязки к полю записи. Канонический
сценарий «спиши со счёта, если баланс >= суммы» теперь работает напрямую:

```ts
import { write, filter } from '@shamir/client';

const resp = await db.batch()
  .add('balance_check', Query.from('accounts').where(filter.eq('owner', 'alice')).build())
  .add('debit', write.insert('ledger', [{ kind: 'debit', amount: 40 }]), {
    // balance_check[0].balance >= 40 — реальное сравнение по данным.
    when: filter.valueGte(filter.queryRef('balance_check', '[0].balance'), 40),
  })
  .add('decline', write.insert('ledger', [{ kind: 'decline', amount: 40 }]), {
    // Комплементарное условие: balance < 40.
    when: filter.valueLt(filter.queryRef('balance_check', '[0].balance'), 40),
  })
  .run();

resp.results.debit.skipped;   // false, если balance >= 40
resp.results.decline.skipped; // true,  если balance >= 40
```

`filter.isNull(field)` / `filter.isNotNull(field)` против заведомо
отсутствующего в схеме поля остаются легитимным паттерном внутри `when`
(проверка наличия/присутствия как guard, не сравнение значений) — они НЕ
затронуты фиксом #651 и продолжают работать как задумано.

### `switchCase` — несколько взаимоисключающих веток

`batch.switchCase([...cases], defaultCase)` — синтаксический сахар:
генерирует N `QueryEntry` с комплементарными `when`-фильтрами (`case1` →
`AND(NOT case1, case2)` → ... → `default = NOT any_case`), гарантируя, что
выполнится РОВНО одна ветка. Условия веток могут использовать
`filter.valueGte`/`filter.valueEq`/etc. (сравнение значений, #651) наравне с
`isNull`/`isNotNull`-guard'ами — оба паттерна легитимны, выбор зависит от
того, есть ли реальные данные для сравнения:

```ts
const handles = db.batch()
  .add('rank_check', Query.from('players').where(filter.eq('id', playerId)).build())
  .switchCase(
    [
      {
        alias: 'gold',
        op: write.insert('tier', [{ name: 'gold' }]),
        condition: filter.valueGte(filter.queryRef('rank_check', '[0].score'), 90),
      },
      {
        alias: 'silver',
        op: write.insert('tier', [{ name: 'silver' }]),
        condition: filter.valueGte(filter.queryRef('rank_check', '[0].score'), 50),
      },
    ],
    { alias: 'bronze', op: write.insert('tier', [{ name: 'bronze' }]) },
  );
```

Пример с `isNull`/`isNotNull`-guard'ами (presence-check вместо сравнения
значений) — см. `switch_three_branches_executes_exactly_one_over_real_wire`
в `crates/devtools/shamir-e2e/tests/batch/when.rs`.

### Каскадный skip

Если алиас `A` пропущен (`when` дал `false`), и алиас `B` имеет
`DataFlow`/`Both`-зависимость от `A` (реальная ссылка через `queryRef`, или
`A` упомянут в `when` самого `B`) — `B` тоже пропускается автоматически,
статус `skipped`, БЕЗ ошибки «cannot resolve». Это соответствует обычной
if/else-интуиции: код внутри непройденной ветки (включая всё, что читает
её вывод) просто не выполняется.

**Чисто `after`-зависимость НЕ каскадируется** — `after` это порядок
исполнения, не доступ к данным (см. §«`$query`/`queryRef` vs `after`»
выше). Если `B after A` и `A` пропущен, `B` всё равно выполнится (если у
`B` нет собственного `when` и нет `DataFlow`/`Both`-ребра на `A`) — просто
без гарантии порядка, поскольку упорядочивать больше не с чем. Подробности
— ADR `docs/dev-artifacts/design/oql-03-conditional-execution-adr.md`,
Decision 2.

### `skipped`-статус в ответе

`resp.results[alias].skipped` — булево поле (по умолчанию `false`,
опущено на wire когда `false`). Три разных состояния алиаса не путать:

- **выполнен, есть данные**: `skipped: false`, `records: [...]`.
- **выполнен, 0 совпадений**: `skipped: false`, `records: []`,
  `stats` присутствует (например `records_scanned > 0`).
- **пропущен `when`-условием (свой или каскад)**: `skipped: true`,
  `records: []`, `stats`/`pagination`/`explain` отсутствуют. Алиас всё
  равно фигурирует в `resp.execution_plan`/`resp.edge_provenance`
  (статические артефакты плана, не зависят от runtime-решения о skip).
- **отфильтрован `returnResult: false` / `returnOnly`**: алиас вообще
  ОТСУТСТВУЕТ в `resp.results` — не путать с `skipped: true`. Это два
  независимых механизма: `when` решает, выполнится ли операция;
  `returnResult`/`returnOnly` решает, попадёт ли её результат в ответ.

### Циклы: `for_each`

`for_each` — data-зависимый цикл внутри батча: `over` резолвится в список
РОВНО ОДИН РАЗ до начала цикла (это может быть `$query`-колонка-реф,
`$fn`-вызов, или литеральный массив), затем тело (`inner`, обычный
под-батч со своим скоупом) исполняется по одному разу на каждый элемент
списка, с текущим элементом, привязанным к именованному параметру
(`bind_row`) — читается внутри тела через `$param <bind_row>`. См. ADR
`docs/dev-artifacts/design/oql-04-loops-foreach-adr.md`.

У `for_each` нет и не было аналога бага #651 — канонический сценарий
(итерация по реальным строкам `$query`) работает как задумано и
подтверждён e2e-тестом. `when` (§ выше, Epic03) имел этот баг для
полевых сравнений и теперь исправлен через `filter.valueGte`/etc.

Рабочий пример (канонический сценарий, `$query`-колонка-реф как `over`) —
лифтован из `for_each_over_query_column_ref_inserts_one_audit_row_per_order_over_real_wire`
в `crates/devtools/shamir-e2e/tests/batch/for_each.rs`:

```ts
import { filter, write, Query } from '@shamir/client';

const b = db.batch();
b.transactional();

// читаем id всех заказов клиента "alice" — реальный $query
const ordersQ = b.add('orders_q', Query.from('orders').whereEq('customer_id', 'alice'));
const overRef = b.handle('orders_q').column('order_id'); // $query-колонка-реф

// тело цикла: один INSERT в audit_log на каждый order_id, order_id
// приходит из bind_row текущей итерации
const body = db.batch();
body.add('audit', write.insert('audit_log', [
  { order_id: filter.param('order_id'), note: 'audited' },
]));

b.forEach('loop', overRef, 'order_id', body);

const resp = await b.run();
resp.results.loop.value; // список per-iteration результатов, по одному на order
```

Ключевые гарантии и ограничения:

- **`over` резолвится один раз, не на каждой итерации.** Если `over` —
  вызов функции с недетерминированным результатом (`now()` и т.п.), он
  вычисляется однократно до старта цикла — список элементов фиксирован
  для всего цикла, а не пересчитывается на каждом шаге.
- **Лимит итераций**: `BatchLimits.max_iterations` (по умолчанию `1000`).
  Для динамического `over` (например `$query`-реф, число элементов
  которого заранее неизвестно) превышение лимита — ошибка, возникающая
  ДО итерации 0 (цикл не запускается частично).
- **Семантика ошибок**: в транзакционном батче падение на любой итерации
  откатывает ВЕСЬ батч (никаких частично применённых итераций). Вне
  транзакции (autocommit) — исполнение останавливается на первой
  упавшей итерации, но уже применённые предыдущие итерации НЕ
  откатываются.
- **Авторизация — пессимистичная.** Тело цикла авторизуется как единый
  шаблон один раз: `for_each` с write-телом требует write-грант
  независимо от реального числа итераций в рантайме (даже если итераций
  окажется 0).
- **Форма результата**: значение алиаса цикла — список per-iteration
  результатов (одна карта на итерацию). Поэлементная адресация вида
  `@loop[i].alias[j].field` сегодня НЕ реализована — сознательно
  отложена (см. ADR, Decision 2); если она вам нужна прямо сейчас, читайте
  `resp.results.loop.value` как обычный массив на стороне клиента.
- **#660 — исправлено**: транзакционный батч, у которого ЕДИНСТВЕННЫЙ
  верхнеуровневый элемент — голый `for_each`/под-батч, теперь корректно
  определяет свой repo-скоуп: `distinct_repos` рекурсивно проходит внутрь
  тел `Batch`/`ForEach` (тело исполняется внутри внешней транзакции, так
  что его repo участвуют и в cross-repo guard). Никаких обходных
  операций-«заглушек» больше не требуется.
- **#661 — исправлено**: тело `for_each`/под-батча (не помеченное
  собственным `transactional`), запущенное внутри уже открытой внешней
  транзакции, теперь ГЕНУИННО участвует в этой транзакции — записи каждой
  итерации/под-батча проводятся через тот же `TxContext`, а не коммитятся
  независимо через implicit per-op транзакцию. До фикса уже успешно
  выполненная запись итерации могла пережить откат внешней транзакции;
  теперь откат внешней транзакции откатывает и её тоже — гарантия
  «падение на любой итерации откатывает ВЕСЬ батч» выше теперь верна не
  только на уровне распространения ошибки, но и на уровне фактической
  durability записанных строк.
- **Производительность (Phase F, честно, не для victory lap)**: `for_each`
  несёт реальный оверхед на итерацию по сравнению с вручную написанным
  плоским батчем — ~1.5–1.6x медленнее для тела из одной операции
  (растёт слегка с ростом N, это не фиксированная стоимость, которая
  амортизируется). Используйте `for_each`, когда N по-настоящему
  data-зависимо/неизвестно на момент написания запроса; если N известно и
  фиксировано заранее, вручную сгенерированный плоский батч будет быстрее.

## 3. Вторичные индексы

Без индекса каждый `where` сканирует таблицу целиком (O(n)). Индекс
ускоряет конкретные паттерны доступа. Создаётся через `ddl.createIndex`:

### Обычный (hash) индекс

Ускоряет `filter.eq`-поиск по полю:

```ts
import { ddl } from '@shamir/client';

await db.run(ddl.createIndex('name_idx', 'users', [['name']]));
```

После этого `filter.eq('name', 'Bob')` пойдёт через индекс — O(log n)
вместо полного скана.

### Уникальный индекс

То же, что обычный, плюс constraint: дубль по полю → ошибка.

```ts
await db.run(ddl.createIndex('email_idx', 'users', [['email']], { unique: true }));
```

### Get-or-create: `insert … on_conflict select`

Если по уникальному индексу запись уже есть — вернуть существующую строку и
ничего не писать; иначе — обычная вставка:

```ts
const result = await db.run(
  write.insert('tags', [{ name: 'gold' }]).onConflictSelect(['name']),
);
const rows = result.records; // строка с `_id`: новая или уже существующая
```

`target` — ровно набор полей уникального индекса (или уникальное поле
схемы); каждая запись обязана нести поля `target`. Дубликаты одного `target`
внутри одной операции сводятся к первой записи, строки ответа идут в порядке
ввода. При неявном исполнении конкурентная вставка того же нового `target`
закрывается ограниченным серверным повтором (все получают один и тот же
`_id`); внутри интерактивной транзакции конкурентный победитель роняет
`commit` с `unique_violation`.

В Rust — `insert("tags").on_conflict_select(..)`. Отличие от `upsert`: тот
перезаписывает значение (`DO UPDATE`), а `on_conflict select` возвращает
существующую строку и ничего не пишет (`DO SELECT`).

### Sorted-индекс (для диапазонов, сортировки, MIN/MAX)

Ключевое отличие: **значения хранятся упорядоченно**. Это даёт O(log n)
для:

* диапазонов: `between`, `gt`/`gte`, `lt`/`lte` по одному полю;
* `orderByAsc` / `orderByDesc` + `limit` — первые/последние K без полной сортировки;
* `select.min` / `select.max` — O(1) из начала/конца индекса.

```ts
await db.run(ddl.createIndex('score_idx', 'users', [['score']], { sorted: true }));
```

> `unique: true` + `sorted: true` одновременно — **запрещено**.
> Sorted-индекс — только одно скалярное поле.

### Какой индекс для какого запроса

| Паттерн запроса | Нужный индекс |
|---|---|
| `filter.eq('email', …)` | обычный или `unique` по `email` |
| `filter.between('age', …)` | `sorted` по `age` |
| `orderByDesc('score')` + `limit(10)` | `sorted` по `score` |
| `select.min('score')`, `select.max('score')` | `sorted` по `score` |

## 4. Диапазоны, сортировка, лимиты

### BETWEEN + sorted-индекс

```ts
const rows = await db.query('users')
  .where(filter.between('age', 30, 35))
  .rows();
```

При наличии sorted-индекса по `age` — сканирование от 30 до 35,
O(log n + K), где K — число попавших записей.

### ORDER BY + LIMIT

```ts
const rows = await db.query('users')
  .orderByDesc('score')
  .limit(10)
  .offset(0)
  .rows();
```

* `orderByAsc(field)` / `orderByDesc(field)` — сортировка по одному полю.
* Порядок строк без явного `orderByAsc` / `orderByDesc` не является контрактом; если порядок важен, задайте сортировку явно.
* Строки с равными значениями сортировки (и строки без значения) идут по идентификатору записи в направлении последнего элемента `ORDER BY`: по возрастанию для `ASC`, по убыванию для `DESC`. Порядок один и тот же с индексом и без него, в транзакции, при чтении на версию и в курсорах, поэтому соседние страницы не теряют и не повторяют строки. Группы `GROUP BY` идентификатора не имеют.
* При sorted-индексе по `score` движок возьмёт 10 записей прямо
  из индекса — без сортировки всей таблицы.

### Что чтение отклоняет

Чтение не пропускает части запроса молча: неподдерживаемое сочетание — ошибка валидации.

* `history`: строки идут по версии (`order` самого `history`). `limit`, `offset` и `count_total` запроса применяются после `limit` из `history`. `ORDER BY`, `group_by`, `having`, агрегаты, `distinct`, keyset-пагинация и `explain` отклоняются.
* `asOf`: `with_version` и `explain` отклоняются.
* `history` и `asOf` не поддерживают векторный поиск.
* `vector_similarity` без готового индекса, внутри `or`/`not`, а также в `delete`, `update`, `when` и подписке отклоняется (см. [06-search.md](./06-search.md)).
* Вне `having` фильтр не может ссылаться на результат `select`; `_id` в фильтре недоступен. `computed` принимает `cmp` из `eq`, `ne`, `gt`, `gte`, `lt`, `lte` без `expr_args`.
* Keyset-ключ — только индексируемые скаляры (не список, не объект, не `NaN`). Курсор с `explain` не создаётся.
* Keyset-пагинация `after` требует `ORDER BY` с одним элементом на каждое значение ключа и не сочетается с `group_by`, агрегатами и `distinct`.
* `ORDER BY` сгруппированного запроса называет поле группировки (или путь внутри него), выбранное поле или выбранный результат (`count`, `sum_price`, алиас клиента). `_id` у группы нет.

### MIN / MAX

```ts
import { select } from '@shamir/client';

const qr = await db.query('users')
  .select([
    select.min('score', { alias: 'lo' }),
    select.max('score', { alias: 'hi' }),
  ])
  .ex();

const { lo, hi } = qr.records[0];
```

С sorted-индексом — O(1): берётся первая (min) и/или последняя (max)
запись.

### Постраничная навигация

```ts
// LimitOffset
const rows = await db.query('users')
  .limit(25)
  .offset(25) // вторая страница
  .rows();

// 1-based page helper
const rows2 = await db.query('users').page(2, 25).rows();

// С подсчётом общего числа записей
const qr = await db.query('users')
  .where(filter.gte('score', 50))
  .limit(25)
  .offset(0)
  .countTotal()
  .ex();

const total = qr.pagination?.total_count; // нужно для пагинации UI
```

`countTotal()` — вернуть общее число записей в ответе (нужно для
пагинации UI). Результат — в `qr.pagination.total_count`.

## Что важно знать уже сейчас (дозированно)

* **Индекс — overlay.** Данные живут в MVCC-сторе; индекс лишь
  ускоряет доступ. При crash он восстанавливается из WAL.
* **`Query.from` и `Query.withRepo`.** `db.query('users')` → таблица
  `users` в репозитории `main` (по умолчанию). Если нужна таблица
  из другого репозитория: `Query.withRepo('hot', 'sessions')`.
  Подробности — [этаж 3](./03-storage.md).
* **`select` по умолчанию — `SELECT *`.** Опускай его, пока не нужны
  агрегаты или проекции.
* **FTS, vector, functional-индексы** — отдельный зоопарк, им посвящён
  [этаж 6](./06-search.md). Здесь мы не касаемся `filter.fts`,
  `filter.vectorSimilarity` и `filter.computed`.

## Куда дальше

| Упёрся в… | Поднимайся на |
|---|---|
| «данные терять нельзя, нужны транзакции» | [Этаж 2 — Durability](./02-durability.md) |
| «несколько хранилищ, бэкап, миграции» | [Этаж 3 — Хранилища](./03-storage.md) |
| «нужен полнотекстовый или векторный поиск» | [Этаж 6 — Поиск](./06-search.md) |
