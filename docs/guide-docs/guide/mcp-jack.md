בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Агент без соединения: слушатель mcp-jack

Как дать агенту доступ к базе по [mcp-jack](https://www.npmjs.com/package/mcp-jack): включить слушатель, завести агенту учётную запись и ключ, сделать первый запрос и выключить всё обратно.

**Когда это нужно.** Агент (MCP-клиент, скрипт, задача по расписанию) подписывает каждый запрос своим ключом и не держит соединения. Обычной программе удобнее клиент с соединением: он быстрее, умеет подписки и проверен дольше.

**Состояние — экспериментальное.** Независимого аудита у mcp-jack не было, слушатель по умолчанию выключен. Не открывайте его в интернет: оставьте его в своей сети.

Настройки, поведение при потерянном ответе и подтверждения подробно описаны на [этаже 7](./07-operations.md#experimental-mcp-jack-configuration), протокол — в [TRANSPORT_JACK.md](../client-server-protocol-spec/TRANSPORT_JACK.md). Здесь — порядок действий.

## 1. Включить слушатель

Добавьте в конфигурацию сервера:

```ktav
security: {
    jack_listener: {
        enabled: true
        addr: 192.0.2.10:7444
        audience: db.example.com
    }
}
```

`audience` — имя вашего сервера, любое постоянное. Агент подписывает его в каждом запросе, поэтому запрос к одному серверу не годится для другого. Проверьте настройки — сервер при этом может работать:

```sh
shamir-server --config /etc/shamir/server.ktav check
```

## 2. Узнать ключ сервера

Агент верит только ответам, подписанным ключом сервера, и должен знать его заранее. Команда работает на остановленном сервере, у которого уже есть данные (хотя бы один запуск), и сама создаёт ключ, если его ещё нет:

```sh
systemctl stop shamir-server
shamir-server --config /etc/shamir/server.ktav jack-public-key
systemctl start shamir-server
```

Нужна строка `public key (base64url)`. Это не секрет, но передать её надо так, чтобы её не подменили. В логе после запуска появится `mcp-jack listener bound`. Если порт занят, сервер не запустится и назовёт причину.

## 3. Учётная запись агента: наименьшие права

Не давайте агенту ключ администратора. Заведите ему отдельную учётную запись: тогда в аудите видно, что сделал он, и отключить его можно одного. Права даёт группа — вот чтение одной таблицы `shop/main/orders` и ничего больше (команды [оболочки](./07-operations.md#административный-шелл-рабочий-маршрут-оператора), профиль администратора — `prod`):

```sh
shamir-server shell --profile prod --secret-prompt
```

```text
user create agent --yes
group create agents --yes
group add agents agent --yes
chgrp db:shop agents --yes
chmod db:shop 0750 --yes
chgrp shop/main agents --yes
chmod shop/main 0710 --yes
chgrp shop/main/orders agents --yes
chmod shop/main/orders 0750 --yes
```

`0770` на таблице разрешит и запись. Остальных таблиц агент не видит: на чтение ответ `unknown_table`, как если бы их не было. Но имена всех полей репозитория он прочитать может; если они секретны, держите такие таблицы в отдельном репозитории. Как устроены права — [этаж 4](./04-access.md).

## 4. Ключ агента

Ключ — 32 случайных байта в файле, который читает только агент:

```sh
(umask 077; openssl rand -out agent.seed 32)
shamir-server shell --profile prod --secret-prompt -- key enroll --user agent --key-file agent.seed --yes
```

Команда напечатает `kid` — по нему ключ потом отзывают. Каждому агенту — свой ключ: у ключа одна сессия и одна открытая транзакция. Один ключ не должен действовать у двух учётных записей, иначе слушатель не обслужит ни одну. Тем же ключом можно войти и по обычному протоколу.

## 5. Первый запрос

Агенту передают четыре вещи: адрес, `audience`, ключ сервера и свой файл ключа.

```sh
npm install mcp-jack
```

```js
// first.mjs
import { readFileSync } from 'node:fs';
import { ClientUserKey, client } from 'mcp-jack';

const caller = client.clientFromProfile(
  {
    url: 'http://192.0.2.10:7444/mcp',
    aud: 'db.example.com',
    serverPublicKey: process.env.SERVER_KEY, // строка public key (base64url)
  },
  new ClientUserKey(readFileSync('agent.seed')),
  { encryption: 'required' },
);

console.log(await caller.callTool('request', { op: 'ping' }));
// { kind: 'pong' }
```

`http` здесь не ошибка: шифрует и подписывает сам mcp-jack.

У сервера один инструмент, `request`, и он принимает любой запрос базы. Собирают их теми же билдерами, что и для обычного клиента: `toNamedRequest` превращает запрос в JSON с именами, `fromNamedReply` — ответ в значения. Полный пример с повторами и разбором отказов — в [руководстве клиента TypeScript](../../../crates/client/shamir-client-ts/docs/README.md#without-a-connection-the-named-form-for-mcp-jack); его проверяет живой тест `crates/client/shamir-client-ts/src/__tests__/engine/surface/jack/e2e-mcp-jack.test.ts`.

## 6. Что должна уметь программа агента

1. **Разобрать отказ по `outcome`.** `not_applied` — ничего не сделано, `applied` — сделано всё, `unknown` — неизвестно: сначала прочитать, потом дослать недостающее. [Что делать в каждом случае](../client-server-protocol-spec/TRANSPORT_JACK.md#8-три-исхода).
2. **Считать обрыв записью с неизвестным исходом.** Клиент mcp-jack ждёт 15 секунд, запрос может идти дольше и продолжится без него. [Порядок действий](./07-operations.md#experimental-mcp-jack-configuration).
3. **Подтверждать опасное.** `drop_*`, `chmod`, `grant_role` и подобные выполняются только со словом `confirm` (`toNamedRequest(…, { confirm: true })`). Без него отказ `hmac_required` перечислит, что надо подтвердить. Решает человек или правило программы, а не модель сама.
4. **Не держать состояние, пока думает.** Транзакция без запросов живёт 30 секунд, курсор — 60. Вместо них — один транзакционный пакет и страницы по ключу (`Query.after`).
5. **Помещаться в пределы.** Запрос и ответ — до 1 МиБ, запросов одного ключа одновременно — 16. Больше данных читают частями. Все пределы — в [справочнике](../LIMITS_REFERENCE.md#experimental-mcp-jack-settings).

Подписок нет: изменения опрашивают операцией `changes_since`.

## 7. Если не работает

Причину отказа агент видит не всегда: до проверки подписи сервер отвечает одинаково на любой чужой запрос. Точная причина — в метрике `shamir_jack_connections_total`, у каждой своя метка `result`:

```sh
shamir-server shell --profile prod --secret-prompt -- metrics shamir_jack_
```

| Что видит агент | Метка `result` | Что проверить |
|---|---|---|
| Нет соединения | — | Есть ли в логе `mcp-jack listener bound`; адрес, порт, межсетевой экран |
| Соединение закрыто без ответа | `gate_refused`, `connection_limit`, `address_active_limit`, `address_rate_limit` | Слишком много соединений: общих, с этого адреса или больше 3000 запросов в минуту |
| 401 | `auth_unknown_key` | Ключ не зарегистрирован или отозван: `key list --user agent`. Растёт `shamir_jack_ambiguous_keys_total` — ключ действует у двух учётных записей, лог назовёт обе |
| 401 | `auth_timestamp` | Часы агента и сервера расходятся больше чем на 30 секунд |
| 401 | `auth_signature` | `aud` не совпадает с `audience`, или посредник по пути меняет запрос |
| 403 `encryption_required` | `auth_encryption_required` | У клиента не включено `encryption: 'required'` |
| `unknown_server_key` | `served` | Агент закрепил другой ключ: сверьте с `jack-public-key`. После `replace-server-key` ключ новый |
| Истекло время ожидания | `dispatch_cut` или `served` | Запрос дольше, чем ждёт клиент |
| Ответ `kind: "error"` | `served` | Отказала база: `code` и `message` в ответе, коды — в [справочнике](../reference/ERRORS.md) |
| `access_denied`, `unknown_table`, `permission_denied` | `served` | Прав нет: `rights show shop/main/orders`, `group members` |
| `tx_already_open` | `served` | Прежняя транзакция этого ключа ещё не кончилась |

Что агент делал — в аудите и в списке активности (`transport: jack`):

```sh
shamir-server shell --profile prod --secret-prompt -- audit --user agent --limit 20
shamir-server shell --profile prod --secret-prompt -- audit --event jack_reply_lost
shamir-server shell --profile prod --secret-prompt -- activity sessions --all
```

`auth_success` — ключ начал сессию или пришёл из новой сети, `jack_reply_lost` — ответ на запись до агента не дошёл, `outcome` говорит, выполнена ли она.

## 8. Выключить

Одного агента — сразу и без перезапуска. Его сессия кончается, открытая транзакция отменяется, следующий запрос получает 401:

```sh
shamir-server shell --profile prod --secret-prompt -- key revoke KID --user agent --yes
```

Весь слушатель — `enabled: false` и перезапуск. Порт закрыт, выполняющиеся запросы сервер ждёт до 5 секунд, открытые транзакции отменяет. Ключи агентов при этом остаются действительными для обычного входа: ненужные отзовите. Ключ сервера остаётся в каталоге данных, и после включения агентам не нужно закреплять новый.
