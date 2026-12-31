בְּשֵׁם יהוה הָרַחֲמָן וְהַחַנּוּן

[Русский](./ru/04-access.md)

# Floor 4 — Access: Shomer (users, groups, rights)

**When to climb here:** more than one type of user.

Up to this floor a single bootstrap admin did all the work, and it can do
everything. But the product grows: ordinary users, analysts and read-only bots
appear. Access has to be separated.

**Shomer** (שׁוֹמֵר, "guard") is the access control subsystem of ShamirDB.
The model is POSIX-style DAC: an owner, a group and mode bits (`rwx`) on
resources in a hierarchical tree. The semantics of `chmod`/`chown`/`chgrp` are
the familiar ones.

## 1. Users

### Creation

A user is created with `client.createScramUser`:

<!-- ts-declare serverPin: Uint8Array -->
<!-- ts-declare serverCa: string -->
<!-- ts-declare ownerId: bigint -->
<!-- ts-declare bobPrincipalId: bigint -->
```ts
const created = await client.createScramUser('alice', 'alice-password', []);
created.name;    // 'alice'
created.user_id; // Uint8Array(16)
```

The name is stored in lower case and in its common Unicode form, exactly as the
login looks for it: `Alice` is stored as `alice`, and `created.name` says so. For account administration, the server first tries the exact stored spelling, then the normalized login form; replies that include the account name use its stored spelling. This resolution also applies to role grants/revokes, account flags, key administration and session kicking. `drop_user` is exact-only: a different spelling returns `not_found`, or `existed: false` when `if_exists` is used. In the interactive shell, `user drop` resolves the account and asks you to type its actual stored spelling; scripted `user drop NAME --yes` sends only `NAME`, and the server still requires an exact match. To remove a legacy account, use its exact stored spelling from `user list` or a startup warning. If the user name is already taken, creation returns `user_exists`; a name with a space or control character is `invalid_username`. `internal` means that the server cannot say whether the user was stored: look at the list before trying again.

The server assigns the user a random 64-bit `principal64` (a projection of the
16-byte `user_id`, NOT a hash of the name). This ID is used in `chown`,
`addGroupMember`/`removeGroupMember` and so on. The client cannot compute it
locally: it has to resolve the name with `client.resolvePrincipal(username)` (a
real round trip to the server catalogue):

```ts
const ownerId = await client.resolvePrincipal('alice'); // bigint
await Batch.create('chown-db')
  .add('ch', admin.chown(client, admin.refDatabase('mydb'), ownerId))
  .execute(client, 'mydb');
```

### Connecting

Each user connects separately: SCRAM authentication, TLS 1.3. The session is
bound to the principal:

```ts
import { connect } from '@shamir/client';

const alice = await connect({
  host: '127.0.0.1',
  port: 7331,
  username: 'alice',
  password: 'alice-password',
  tls: { ca: serverCa }, // your CA; omit for a public certificate
  origin: 'https://127.0.0.1',
  trustedPin: serverPin, // SHA256 of the server key, obtained from a trusted source
});
```

With a private CA pass its certificate (PEM) in `tls.ca`; for a publicly trusted
certificate leave `tls` out. In Node, `rejectUnauthorized: false` on the default
transport (`ws-browser`) is accepted for loopback hosts only; `transport: 'tcp'`
and `'ws-native'` bind the session to the TLS channel.

### Roles

A role is a string label on a user; there is no "role" object with a set of
permissions (`CreateRole`/`DropRole` are removed). Labels are set when the user
is created (`roles`) and through `grantRole`/`revokeRole` (HMAC-gated: the
connected `client` is passed as the first argument):

```ts
import { admin, ddl, Batch } from '@shamir/client';

await Batch.create('grant')
  .add('g', admin.grantRole(client, 'analyst', 'alice'))
  .execute(client, 'default');

await Batch.create('revoke')
  .add('r', admin.revokeRole(client, 'analyst', 'alice'))
  .execute(client, 'default');
```

Rights on resources are not set by roles. They are set by Shomer
(owner/group/mode, §2–§5).

`superuser` and `replicator` are not roles. They are flags of the account, and
each has a call of its own: `client.setSuperuser(name, on)` and
`client.setReplicator(name, on)`. The server refuses these two names in `roles`,
in `grantRole` and in `revokeRole` with `invalid_request`, and changes nothing.
An account for a replica is made in two steps:

```ts
await client.createScramUser('replica', 'replica-password', []);
await client.setReplicator('replica', true);
```

A user is stored together with its roles. After a refusal there is no user
without them.

### Introspection

```ts
const resp = await Batch.create('ls')
  .add('u', ddl.listUsers())
  .execute(client, 'default');
```

## 2. POSIX modes: `chmod`, `chown`, `chgrp`

Every resource in the Shomer tree (database, store, table, function) carries
metadata: **owner** (a user id), **group** (a group id), **mode** (9 bits
`rwx|rwx|rwx`).

### Resources and addressing

A resource is built with `admin.ref*`:

| Resource | Call |
|---|---|
| Database | `admin.refDatabase('mydb')` |
| Repository | `admin.refStore('mydb', 'main')` |
| Table | `admin.refTable('mydb', 'main', 'users')` |
| Function | `admin.refFunction('my_fn')` |
| Function folder | `admin.refFunctionFolder(['reports', 'daily'])` |
| Function namespace | `admin.refFunctionNamespace()` |
| Source compiler (`compiler://`) | `admin.refCompiler()` |

### chmod — change the mode

```ts
import { admin, Batch } from '@shamir/client';

await Batch.create('chmod-tbl')
  .add('cm', admin.chmod(client, admin.refTable('ptest', 'main', 'secret'), 0o700))
  .execute(client, 'ptest');
```

`0o700` = `448` = `rwx------` (the owner only).

| Mode examples | Octal | Meaning |
|---|---|---|
| `rwxrwxrwx` | `0o777` (511) | full access for everyone |
| `rwx------` | `0o700` (448) | the owner only (default for new objects) |
| `rwxr-x---` | `0o750` (488) | owner: everything, group: read and traversal |
| `r--r--r--` | `0o444` (292) | everyone only reads |

### chown — change the owner

```ts
await Batch.create('chown-db')
  .add('co', admin.chown(client, admin.refDatabase('analytics'), ownerId))
  .execute(client, 'default');
```

`owner` is the user's `principal64` (`await client.resolvePrincipal(name)`). The shell's `chown` resolves an owner name from `user list`, exact stored spelling first and normalized login form second; it sends the resolved numeric ID to the server.

### chgrp — assign a group

```ts
await Batch.create('chgrp-tbl')
  .add('cg', admin.chgrp(client, admin.refTable('gtest', 'main', 'shared'), 3))
  .execute(client, 'gtest');

// null — remove the group:
await Batch.create('chgrp-remove')
  .add('cg', admin.chgrp(client, admin.refDatabase('mydb'), null))
  .execute(client, 'default');
```

`group` is the numeric ID of the group. `null` removes the group.

### What needs `r` together with `w`

`r` and `w` are different rights, but a write whose reply contains the contents
of the table, or depends on them, needs both:

| Operation | Needs |
|---|---|
| `insert` | `w` |
| `insert … on_conflict` | `w` and `r` |
| `upsert` | `w`; without `r` the reply contains only the value that was passed |
| `update`, `delete` | `w` and `r` |

## 3. Groups

A group is a set of users. The administrator creates it:

```ts
const resp = await Batch.create('mkgrp')
  .add('mk', admin.createGroup(client, 'devs'))
  .execute(client, 'gtest');

const groupId = resp.results.mk.records[0].group_id;
```

### Adding and removing members

```ts
await Batch.create('add-bob')
  .add('am', admin.addGroupMember(client, admin.groupName('devs'), bobPrincipalId))
  .execute(client, 'gtest');

await Batch.create('rm-bob')
  .add('rm', admin.removeGroupMember(client, admin.groupId(1), bobPrincipalId))
  .execute(client, 'gtest');
```

A group is addressed by name or by ID:

| Form | Call |
|---|---|
| by name | `admin.groupName('devs')` |
| by ID | `admin.groupId(1)` |

### Deleting a group

```ts
await Batch.create('dropgrp')
  .add('dg', admin.dropGroup(client, admin.groupName('devs')))
  .execute(client, 'gtest');
```

## 4. How it works together: a typical scenario

**Task:** give the developers (bob) access to the table `shared` and deny it to
everyone else (carol).

```ts
import { ddl, admin, Batch, connect } from '@shamir/client';

// 1. Create the database and the table (as admin)
await Batch.create('setup-db')
  .add('mk', ddl.createDb('gtest'))
  .execute(client, 'default');

const gtest = client.db('gtest');
await gtest.run(ddl.createRepo('main'));
await gtest.run(ddl.createTable('shared', { repo: 'main' }));

// 2. Create the group
const grpResp = await Batch.create('mkgrp')
  .add('mk', admin.createGroup(client, 'devs'))
  .execute(client, 'gtest');
const groupId = grpResp.results.mk.records[0].group_id as number;

// 3. Add bob to the group (bobPrincipalId = await client.resolvePrincipal('bob'))
await Batch.create('add-bob')
  .add('am', admin.addGroupMember(client, admin.groupName('devs'), bobPrincipalId))
  .execute(client, 'gtest');

// 4. The database and the repository are private by default: open the path to the table
await Batch.create('traverse')
  .add('db', admin.chmod(client, admin.refDatabase('gtest'), 0o755))
  .add('st', admin.chmod(client, admin.refStore('gtest', 'main'), 0o711))
  .execute(client, 'gtest');

// 5. Assign the table to the group
await Batch.create('chgrp')
  .add('cg', admin.chgrp(client, admin.refTable('gtest', 'main', 'shared'), groupId))
  .execute(client, 'gtest');

// 6. Set mode 0o750: owner rwx + group r-x + other ---
await Batch.create('chmod')
  .add('cm', admin.chmod(client, admin.refTable('gtest', 'main', 'shared'), 0o750))
  .execute(client, 'gtest');
```

Result:

| User | Access | Why |
|---|---|---|
| admin (owner) | ✅ allowed | owner → bits `rwx` (0o700 portion) |
| bob (member of `devs`) | ✅ allowed | group → bits `r-x` (0o050 portion) |
| carol (not in the group) | ❌ read: `unknown_table` (exit 5); write: `access_denied` (exit 4) | other → bits `---` (0o000 portion) |

A denial of access to a table when **reading data** arrives with the code
`unknown_table`, the same as for a table that does not exist, so that the ACL
does not serve as an existence oracle (details in `07-operations.md`, the
section about the administrative shell). The same denial for `DescribeTable` and
`GetTableSchema` is masked as `unknown_table` with a fixed table-unavailable
reply for a closed or missing table. The check of the parent database stays
separate: a denied `Database Read` still gives `access_denied`.
**Writes and DDL** keep their own denial rules.

### Rights are bound to the table, not to the name

Rights move together with the table on `rename_table`, and the freed name is
left without a record and therefore open. For this reason a batch remembers
which table each name meant at the moment of the rights check. If before the
operation runs the table was dropped and created again, or another table was
renamed to this name, the operation is not executed: the denial is
`access_denied` ("the authorized table registration changed during the
request"). The same holds for `drop_table`, `rename_table`, index operations,
buffer and history retention settings, `describe_table` and `get_table_schema`.
A repeated request checks the rights again. A batch that runs
DDL itself may change its own names: then the rights on the new table under the
name are checked again. `create_table` with `if_not_exists` does not grant the
right to read an already existing table.

### The default is private

A new database, repository, table, function, function folder and validator get
`mode: 0o700`: only the creator (and the administrator) has access, and others
are let in through `chmod`/`chgrp`.

Open by default (`0o777`) are the function namespace `fn://`, folders that exist
only as part of a function name, and catalogue records saved without a mode. The
source compiler `compiler://` is System, `0o700`, that is, the superuser only
until access is granted (see below).

A name without a catalogue record is open only while nothing runs under it: for
example, a batch checks rights before it creates its table itself. A table or
repository that already runs on the server without a catalogue row (between
registration and the writing of the row, or during a rename) is closed to everyone except the superuser. The exception is
registrations through the engine API (`DbInstance::create_table`,
`DbInstance::add_repo`): they never have a row, and they are open. Only objects
created by `ShamirDb` methods or by queries have rights.

### Which right opens what: sources and schema rules

The superuser can do everything listed here without being granted rights.

| Action | Required right | Grant | Revoke |
|---|---|---|---|
| Compile `lang = "shamir"` on the server: `create_function`, `check_function` with the `source` field | `x` on `compiler://` (plus `Create` on `fn://`, open by default) | `chown compiler://` to the user; or `chgrp` + `chmod 0o710` to a group; or `chmod 0o701` to everyone | `chown` back to `0` (System) or the administrator; `chmod 0o700`; remove from the group |
| Change the schema rules of a table: `set_table_schema`, `add_schema_rule`, `remove_schema_rule` | be the owner of the table (`Manage`); mode bits, including `w` on the data, do not give this; this right cannot be granted to a group | `chown` the table to the user | `chown` the table to another owner or to `0` |

```ts
const aliceId = await client.resolvePrincipal('alice');
await Batch.create('grant')
  .add('c', admin.chown(client, admin.refCompiler(), aliceId))
  .add('t', admin.chown(client, admin.refTable('billing', 'main', 'invoices'), aliceId))
  .execute(client, 'billing');

// revoke
await Batch.create('revoke')
  .add('c', admin.chown(client, admin.refCompiler(), 0))
  .add('t', admin.chown(client, admin.refTable('billing', 'main', 'invoices'), 0))
  .execute(client, 'billing');
```

In the shell: `chown compiler:// alice --yes`,
`chown billing/main/invoices alice --yes`; in the Rust client:
`client.chown(db, res::compiler(), id)` and `res::table(..)`. `chmod`, `chown`
and `chgrp` themselves are executed over the network by the superuser.

* **This right is not granted to a group.** `Manage` (schema rules and other
  operations of the object's owner) belongs only to the owner and the superuser:
  there is no mode bit for it, and the owner is always one user (`chown` accepts
  a user, not a group). `chgrp` with `chmod 0o770` opens the table data to a
  group, but not its rules. The reason: the rules restrict the writers, and a
  group right based on `w` would let them lift these restrictions themselves.
* The same rule applies to a direct operation and to an application schema
  migration (`plan`, `apply`, resumption of an interrupted one). A database
  manager who does not own the table can neither change nor remove its rules
  through a migration; the rules of a table that the migration creates itself
  belong to the author of the migration.
* `foreign_key` also requires ownership of the table it references (inserts
  check its values, `restrict` blocks deletes in it). Without ownership the
  `access_denied` denial is the same for a table that exists, one that does not
  and one without an index. `set_table_schema` replaces the rules as a whole,
  so this also applies to the keys that it keeps. The same holds for a key in
  the `schema` of `create_table`.
* The right on `compiler://` covers only the `shamir` language, compiled inside
  the server. Rust source is no longer accepted at all: the server does not run
  a compiler for it — build the module yourself and upload a ready `.wasm`
  (that upload, `net_grants`, `secret_grants`, renaming, `alter_function`, and
  the binding and unbinding of validators stay superuser-only).
* Grant this right as a right to execute code: the grantee's function, called by
  another user, works by default with the caller's rights.
* An interactive transaction (`TxExecute`) accepts these operations from the
  superuser only.

## 5. Hierarchy and traversal

Resources form a tree:

```
/                              ← root
├── databases/
│   └── <db>/                  ← Database
│       └── <store>/           ← Store (repo)
│           └── <table>/       ← Table
│               ├── records    ← inherits the table mode
│               └── indexes    ← inherits the table mode
├── functions/                 ← FunctionNamespace
│   └── <function>             ← Function
├── users/
└── groups/
```

Access to a deep resource needs `x` (execute/traverse) on every ancestor, like
`x` on directories in POSIX. To send batches, the database itself also needs
`r`: give the user of one table `r-x` on the database, `--x` on the repository
and the rights on the table. This is enough for a transaction too: `tx_commit`
checks again the rights that its batches need, and does not require `w` on the
database. `tx_begin` and `call` require `x` on the repository; a closed
repository answers the same way as a missing one.

Foreign keys act on behalf of the schema: `cascade` and `set_null` change the
child table without checking the writer's rights on it, and a `restrict` denial
names that table and field.

`admin.accessTree()` (floor 3) shows the current tree with owners and modes.

## 6. Business access through procedures

Functions (WASM procedures, [floor 5](./05-functions.md)) can run with
**definer** rights (setuid): the function runs on behalf of its owner, not of
the caller. This makes it possible to:

* give a user access to data **only** through a procedure;
* hide the implementation (a private function → `other` has no `x`);
* delegate limited rights without exposing the table.

Such a function runs only in the database for which it was created: a call from
another database gets `access_denied`. `chown` of a function makes it `invoker`
and removes `setuid`, so that the previous owner's code does not start working
on behalf of the new one.

The global variables of functions (`ctx.global_*`) are shared by the whole
process and are not separated by owner: any module reads and overwrites the keys
of others, and one module can take up the whole common limit (64 MiB and 16,384
entries). Do not keep in them anything that other functions must not see.

## What is important to know now (in small doses)

* **Field names are shared per repository.** The names of all fields of a
  repository are visible to everyone who can read or write at least one of its
  tables (or read the repository itself); the data of closed tables is not.
  Field numbers are small and consecutive, so some of the names of one
  dictionary cannot be hidden. If the names themselves are secret, keep such
  tables in a separate repository.
  * Clients read the dictionary (`InternerDump`) and extend it
    (`InternerTouch`) themselves; a superuser is not needed. Without rights on
    the repository and on its tables the dictionary is not given out.
  * Registering new names requires the write right on the repository or on any
    of its tables. Such a writer can use up the repository's name limit, just as
    it could by writing records before numeric field ids existed.
* **Shomer is DAC.** Access is determined by owner/group/mode on resources; to
  "give access to several people", use groups. Roles are string labels on users;
  there is no "role" object with permissions.
* **Admin bypasses all checks.** The bootstrap admin (and any `Actor::System`)
  passes by the Shomer gate.
* **`admin.accessTree()` is read-only.** It does not change rights, it only
  shows them.
* **Deleting a user (`admin.dropUser(client, username)`) is HMAC-gated**, like
  all destructive operations (floor 2).

**Replicator and repository rights.** An account with the `replicator` flag and
`r` on a repository receives the whole change stream of that repository: every
table, whatever the mode of the table. A publication does not limit it. Grant it
only to a replica that may hold all of that data.

**Dropping a user.** A user who still owns databases, repositories, tables,
functions, function folders, groups or validators is not dropped. The refusal
says how many of each kind; change their owner (`chown`) first.

## Where to go next

| Stuck on… | Climb to |
|---|---|
| "the logic is moving into the DB, WASM functions are needed" | [Floor 5 — Functions](./05-functions.md) |
| "full-text or vector search is needed" | [Floor 6 — Search](./06-search.md) |
