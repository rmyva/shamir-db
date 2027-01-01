בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

# Floor 0 — Quickstart: a KV store in 5 minutes

[Русский](ru/00-quickstart.md)

Goal: start a server, create an account, create a table in the default store, and
write and read values by key. That is all — from there it works like an ordinary
key-value store. You need nothing from the upper floors yet.

## 1. Start the server (one binary)

There are no ready binaries yet — build from source:

```bash
cargo build --release -p shamir-server
PW='change-me-admin'
printf '%s\n' "$PW" | ./target/release/shamir-server --config db.ktav --bootstrap-password-stdin
```

* On first start the server itself creates: the data directory, a self-signed TLS
  certificate, the durable store `default` → repository `main`, and the bootstrap
  admin `admin` with the given password.
- **Without `--bootstrap-password`,** the server generates a one-time token, writes it to `data_dir/bootstrap_token.txt` (or `--bootstrap-token-path`) and logs only the path at WARN. The token stops working after first login; set a known password in that same token-authenticated session. A failed account flush can leave both the token file and record because the account may already have been durably written. On a later boot, an orphan record can be replaced only if its tracked file is absent or if the file is at the default path and still matches the recorded digest. Changed or unrelated file contents are preserved and make bootstrap refuse. An existing account/token owner is never overwritten.

The TS client connects over WebSocket to the browser profile
(`/shamir/v1/browser`, `tls_no_export`), so the minimal `db.ktav` for this
quickstart is as follows (comments in Ktav are whole lines only, `##`; on Windows
substitute an absolute path with forward slashes):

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

The server generates a missing cert/key itself (self-signed). The full example is
`deploy/server.example.ktav` and [floor 7](./07-operations.md).

## 2. Connect with a client

The `@shamir/client` package is not yet published to npm — build it from the
repository and link it locally (the client itself does TLS 1.3 + SCRAM-Argon2id):

```bash
cd crates/client/shamir-client-ts && npm ci && npm run build
# in your project:
npm i /path/to/shamir-db/crates/client/shamir-client-ts
```

```ts
import { connect, filter, write, ddl } from '@shamir/client';

const client = await connect({
  host: '127.0.0.1',
  port: 7333,
  username: 'admin',
  password: 'change-me-admin',
  tls: { rejectUnauthorized: false }, // local development only: the certificate is not verified
  origin: 'https://127.0.0.1',
  // The server pin (an Ed25519 key) is always checked: without `trustedPin` an unknown
  // server is rejected. Here the local server is accepted on the first connection;
  // in other cases pass `trustedPin`.
  acceptNewHost: true,
});

// Get a handle bound to the database you need — use it from here on
const db = client.db('default');
```

## 3. Create a table in the default store

The store `default` and the repository `main` **already exist** (durable, created
at start) — you do not need to create them. Only create the table:

```ts
await db.run(ddl.createTable('kv', { repo: 'main' }));
```

## 4. PUT / GET by key

`write.upsert` — upsert by key (PUT); `db.query` — read (GET).

```ts
// PUT
await db.run(write.upsert('kv', { id: 'user:42' }, { id: 'user:42', name: 'Алиса', score: 7 }));

// GET (filtering by the key)
const rows = await db.query('kv').where(filter.eq('id', 'user:42')).rows();
console.log(rows[0].name); // 'Алиса'

await client.close();
```

That is all. This is a working KV store that survives an ordinary restart
(guarantees on a crash are below and on floor 2).

## What is worth knowing already (a small dose)

* **Records are documents** (MessagePack, nested structures), not only flat pairs.
  The key is the field or fields by which you address a record.
* **`field` is a path to a field.** A top-level field can be written as a string —
  `filter.eq('id', …)` — which is the same as the one-segment path `['id']`. For a
  nested document give the path as an array: `['address', 'city']` →
  `record.address.city`. A string and a one-element array are the same thing.
* **The default durability is `buffered`**: the acknowledgement comes quickly, the
  data is flushed to disk in the background (nominally every 250 ms, with no hard
  maximum) and reliably at an ordinary server stop. Killing the process
  (`kill -9`, OOM) does not lose acknowledged writes: the file WAL has already been
  accepted by the operating system; the `crash_kill_acked_*` test checks this (Unix,
  both modes). On a power loss or an OS crash, acknowledged writes from that window
  can be lost. For "must not lose" there is `durability: "synced"` — that is
  [floor 2](./02-durability.md).
* **One account = the bootstrap admin.** Creating ordinary users and groups and
  granting rights is [floor 4](./04-access.md). Until then the admin can do
  everything.

## Where next

| You hit… | Go up to |
|---|---|
| "KV is not enough, I need queries/indexes" | [Floor 1 — Queries](./01-queries.md) |
| "this data must not be lost" | [Floor 2 — Durability](./02-durability.md) |
| "I need several stores" | [Floor 3 — Stores](./03-storage.md) |
| "I need backups" | [Floor 7 — Operations](./07-operations.md) |
| "there are many users, I need rights" | [Floor 4 — Access](./04-access.md) |
