בס״ד

לכבוד הקדוש ברוך הוא — *for the glory of the Holy One, blessed be He*

# ShamirDB

[![CI](https://github.com/shamir-db/shamir-db/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/shamir-db/shamir-db/actions/workflows/ci.yml)
[![Supply-chain checks](https://github.com/shamir-db/shamir-db/actions/workflows/supply-chain.yml/badge.svg?branch=master)](https://github.com/shamir-db/shamir-db/actions/workflows/supply-chain.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](LICENSE-MIT)
[![Rust 1.95.0](https://img.shields.io/badge/rust-1.95.0-orange.svg)](rust-toolchain.toml)

S.H.A.M.I.R.: Secure, High-performance, Asynchronous, Modular, Interconnected Repository. Not related to Shamir's Secret Sharing.

ShamirDB is a self-hosted document database written in Rust. One server binary keeps your records with ACID transactions, finds them by field, by words and by vector similarity, pushes changes to subscribed clients, and runs your WebAssembly functions next to the data. Queries are typed objects built in TypeScript or Rust: there is no query text to concatenate or parse. It is young: one node, no automatic failover, no SQL, and the first release has not been made yet.

*По-русски:* ShamirDB — документная база данных на Rust для своего сервера. Один бинарник хранит записи с ACID-транзакциями, ищет по полям, по словам и по близости векторов, сообщает клиентам об изменениях и выполняет ваши WASM-функции рядом с данными. Запрос — это объект, а не строка. Проект молодой: один узел, нет автоматического переключения при сбое, нет SQL, первый выпуск ещё не сделан.

## Project status

Alpha (`0.1.0-alpha.1`). **Not recommended for production data.** The API, the wire protocol and the on-disk format can change incompatibly before the first stable release, and there is no in-place upgrade between pre-release versions (move data with logical export and import). No binaries or packages are published: you build from source.

## Is it for you?

| Fits | Does not fit (take instead) |
|---|---|
| your own server, TypeScript or Rust, one node | staying up when a node fails, sharding (PostgreSQL with replication, a distributed database) |
| search by meaning next to ordinary data | SQL reports, BI tools, ready-made ORMs (PostgreSQL) |
| an interface that updates itself, from the browser too | a database inside a mobile app or a single file (SQLite) |
| access rules and checks enforced inside the server | an in-memory cache (Redis) |
| experiments and new applications | data you cannot afford to lose before 1.0 (a mature system) |

## Why ShamirDB

| Advantage | Its limit |
|---|---|
| **One server instead of four.** Documents, [text and vector search](docs/guide-docs/guide/06-search.md) and [live updates](docs/guide-docs/reference/OQL.md#live-queries) share one process and one copy of the data. | One node. Live delivery is best effort: a gap is announced, not repaired. |
| **A query is an object.** There is no query text to inject into, and a value from outside is never taken for an expression. | No SQL and none of the tools around it. Never pass a whole filter that came from outside. |
| **Several steps, one round trip.** Read, decide, loop and write in one [batch](docs/guide-docs/reference/OQL.md#batches), atomically if you ask. | A transaction works in one repository. |
| **Your code runs beside the data.** [WebAssembly functions](docs/guide-docs/guide/05-functions.md) from uploaded modules or the built-in `shamir` language, in a sandbox with limits. | Over the network, uploading modules and compiling `shamir` source are for superusers (the compiler right is grantable). |

Also: [snapshot, serializable or pessimistic transactions](docs/guide-docs/reference/OQL.md#transactions) (`serializable` does not notice rows newly inserted into a scanned range), [owner, group and mode on databases, tables and functions](docs/guide-docs/guide/04-access.md), TLS 1.3 with SCRAM-Argon2id and a pinned server key, [online backup](docs/guide-docs/guide/07-operations.md) of a running server.

## A query

`db` is `client.db('shop')`; the second request uses the result of the first in one round trip:

```ts
import { filter } from '@shamir/client';

const open = await db.query('orders')
  .where(filter.eq('state', 'open'))
  .andWhere(filter.gt('total', 100))
  .orderByDesc('total')
  .limit(20)
  .rows();

const resp = await db.batch()
  .add('user', db.query('users').where(filter.eq('email', 'ann@example.com')))
  .add('orders', db.query('orders').where(
    filter.eq('user_id', filter.queryRef('@user', '[0]._id')),
  ))
  .run();
console.log(open, resp.results.orders.records);
```

## Quick start

Build the server (Rust 1.95.0) and save the configuration as `db.ktav` (on Windows use absolute paths with forward slashes):

```bash
cargo build --release -p shamir-server
```

```ktav
data_dir: /tmp/shamir-quickstart

kdf_defaults: {
    memory_kb: 19456
    time: 2
    parallelism: 1
    argon2_version: 19
}

listeners: [
    {
        kind: ws
        addr: 127.0.0.1:7333
        path: /shamir/v1/browser
        profile: tls_no_export
        browser_origin_allowlist: [
            https://127.0.0.1
        ]
    }
]

tls: {
    cert_path: /tmp/shamir-quickstart/cert.pem
    key_path:  /tmp/shamir-quickstart/key.pem
}
```

```bash
printf '%s\n' 'change-me-admin' | ./target/release/shamir-server --config db.ktav --bootstrap-password-stdin
```

Build the TypeScript client and add it to your project:

```bash
(cd crates/client/shamir-client-ts && npm ci && npm run build)
npm i /path/to/shamir-db/crates/client/shamir-client-ts   # in your project
```

```ts
import { connect, ddl, filter, write } from '@shamir/client';

const client = await connect({
  host: '127.0.0.1',
  port: 7333,
  username: 'admin',
  password: 'change-me-admin',
  tls: { rejectUnauthorized: false }, // local development only
  origin: 'https://127.0.0.1',
  acceptNewHost: true, // trust this server's key on first contact; otherwise pass `trustedPin`
});
const db = client.db('default');

await db.run(ddl.createTable('books', { repo: 'main' }));
await db.run(write.insert('books', [{ title: 'Walden', year: 1854 }]));
console.log(await db.query('books').where(filter.lt('year', 1900)).rows());
await client.close();
```

Next: the [step-by-step guide](docs/guide-docs/guide/00-quickstart.md), the [OQL](docs/guide-docs/reference/OQL.md) and [DDL](docs/guide-docs/reference/DDL.md) references, the [Rust](docs/guide-docs/guide/rust-client.md) and [Node](docs/guide-docs/guide/node-client.md) clients. The server binary also has a shell client (`shamir-server shell`).

## What it does not do

The full list, with references to the code, is in [known limitations](docs/guide-docs/KNOWN_LIMITATIONS.md). The main ones:

- One write node: no failover, no sharding. Replication is experimental and not for production data.
- No SQL, no `JOIN` (use a batch), no transactions across repositories.
- **No encryption at rest.** Connections are encrypted; encrypt the volume yourself.
- By default an acknowledged write survives a process crash but not a power loss; ask for [`synced`](docs/guide-docs/guide/02-durability.md) to survive that.
- No point-in-time recovery; restoring a backup needs a stopped server.
- The audit log covers sign-in events and a few administrative operations only.
- No long-running memory test and no full-disk test.
- No comparative benchmarks. One internal run (2026-12-06, hosted-Linux CI runner, not repeated; embedded engine without server or network, built with `opt-level = 1`, not the release profile) loaded 1,000,000 rows in 27 s and fully scanned them in 0.66 s. Details: [§11](docs/guide-docs/KNOWN_LIMITATIONS.md#11-scale-and-performance-envelope).

## How it is tested

Young, tested hard, not yet proven. [CI](.github/workflows/ci.yml) runs library and integration tests of the affected crates on Linux and Windows before a merge, with a weekly macOS run; live tests of the TypeScript and Node clients against a real server when a change reaches them; a test that kills the server process and checks that acknowledged writes survive; loom model checks; and tests that inject disk errors.

## Documentation and contributing

- [Documentation index](docs/README.md), [protocol specification](docs/guide-docs/client-server-protocol-spec/README.md), [security and data protection](docs/guide-docs/security/data-protection.md), [roadmap](docs/dev-artifacts/roadmap/ROADMAP.md)
- [CONTRIBUTING.md](CONTRIBUTING.md) has the workspace layout and the checks to run. Report security problems as [SECURITY.md](SECURITY.md) says, not in a public issue.

## License

Licensed under either of the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)) or the MIT license ([LICENSE-MIT](LICENSE-MIT)) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
