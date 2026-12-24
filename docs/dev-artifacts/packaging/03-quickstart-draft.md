# Quick start (draft for the site)

> **Status: draft.** CI runs this page from top to bottom against a real server
> (`.github/actions/docs/quickstart`) and checks the results named in its `expect` comments.
> The download step waits for the first release.

Ten minutes from nothing to a database that stores documents, finds text, compares
vectors and reports changes. You need one file and no other software.

## 1. Get the server

```bash
# After the first release: unpack the archive for your system.
# Until then, from source (Rust 1.95):
git clone https://github.com/shamir-db/shamir-db && cd shamir-db
cargo build --release -p shamir-server
export PATH="$PWD/target/release:$PATH"
```

## 2. Start it

Save as `quickstart.ktav`:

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
        kind: tcp
        addr: 127.0.0.1:7331
        profile: tls_exporter
    }
]

tls: {
    cert_path: /tmp/shamir-quickstart/cert.pem
    key_path:  /tmp/shamir-quickstart/key.pem
}
```

```bash
printf '%s\n' 'quick-start-password' | shamir-server --config quickstart.ktav --bootstrap-password-stdin
```

The first start makes the data folder, a certificate, the database `default` and the
administrator `admin` with this password. Leave it running and open a second terminal.

## 3. Connect

The same file is also the client. It reads whom to call from a profile that only you
can read:

```bash
umask 077
mkdir -p ~/.config/shamir-shell/profiles
cat > ~/.config/shamir-shell/profiles/local.ktav <<'KTAV'
address: 127.0.0.1:7331
transport: tls
username: admin
database: default
KTAV
shamir-server shell --profile local --secret-prompt -- ping
```

The first call is refused, on purpose: the shell does not know this server yet. It
prints the key the server showed:

```text
server presented pin: 5f0c…
```

This is your own machine, so accept it, and call again:

```bash
echo 'pin: <the 64 characters>' >> ~/.config/shamir-shell/profiles/local.ktav
shamir-server shell --profile local --secret-prompt
```

You are now in the interactive shell.

## 4. Store some documents

A table needs a name and nothing else:

```text
table create main books --yes
```

Save as `books.json`:

```json
{
  "table": "books",
  "rows": [
    {"title": "Moby-Dick", "year": 1851, "about": "A captain hunts the white whale", "v": [0.9, 0.1, 0.0]},
    {"title": "Walden", "year": 1854, "about": "Two years alone by a pond", "v": [0.1, 0.9, 0.1]},
    {"title": "The Sea-Wolf", "year": 1904, "about": "A cruel captain and his schooner", "v": [0.8, 0.0, 0.3]}
  ]
}
```

```text
data insert default --file books.json --yes
```

## 5. Ask

Save as `old.json`:

```json
{
  "table": "books",
  "where": {"lt": ["year", 1900]},
  "order": ["year"]
}
```

```text
data query default --file old.json
```

<!-- expect: Moby-Dick, Walden; not: The Sea-Wolf -->

You get *Moby-Dick* and *Walden*. A query is a document too: there is no query text to
quote or escape.

## 6. Search in the text

```text
index create main books by_about --field about --kind fts --tokenizer stemmed_en --yes
```

Save as `captains.json`:

```json
{
  "table": "books",
  "where": {"fts": ["about", "captains", "and"]}
}
```

```text
data query default --file captains.json
```

<!-- expect: Moby-Dick, The Sea-Wolf; not: Walden -->

Both captains are found, although the word was "captains": the index knows English
endings. The best match comes first.

Other conditions can stand next to it. Save as `later.json`:

```json
{
  "table": "books",
  "where": {
    "and": [
      {"fts": ["about", "captains", "and"]},
      {"gt": ["year", 1900]}
    ]
  }
}
```

```text
data query default --file later.json
```

<!-- expect: The Sea-Wolf; not: Moby-Dick, Walden -->

## 7. Search by likeness

`v` stands for an embedding from a model of yours.

```text
index create main books by_v --field v --kind vector --dim 3 --metric cosine --yes
```

Save as `near.json`:

```json
{
  "table": "books",
  "where": {"vector": ["v", [1.0, 0.0, 0.1], 2]}
}
```

```text
data query default --file near.json
```

<!-- expect: Moby-Dick, The Sea-Wolf; not: Walden -->

The two nearest books come back, the nearest first.

## 8. Watch it change

In the first shell:

```text
data watch default main books --seconds 30 --events 1
```

<!-- expect: Typee -->

Save as `more.json`:

```json
{
  "table": "books",
  "rows": [
    {"title": "Typee", "year": 1846, "about": "Four months on an island", "v": [0.4, 0.4, 0.2]}
  ]
}
```

Insert it from a second shell. The first one prints the new book at once.

```text
data insert default --file more.json --yes
```

## Clean up

`quit`, stop the server with Ctrl+C, and delete `/tmp/shamir-quickstart` and the
profile.

## Next

- Use it from [TypeScript](../../guide-docs/guide/00-quickstart.md),
  [Node](../../guide-docs/guide/node-client.md) or
  [Rust](../../guide-docs/guide/rust-client.md)
- [OQL reference](../../guide-docs/reference/OQL.md),
  [DDL reference](../../guide-docs/reference/DDL.md)
- [What it does not do](../../guide-docs/KNOWN_LIMITATIONS.md), before you trust it
  with data you cannot lose
