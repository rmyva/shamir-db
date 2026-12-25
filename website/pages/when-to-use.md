---
title: When to use ShamirDB
---

ShamirDB is young: one node, no automatic failover, no SQL, and the first release has not been made yet. Start here to see whether that is enough for you.

## Where it fits

| Fits | Why |
|---|---|
| An application on your own server, TypeScript or Rust, one node | One process instead of a database, a search engine, a vector database and an event broker |
| Search by meaning next to ordinary data | Vector, text and field filters in one query, with nothing to synchronise between systems |
| An interface that updates itself | A subscription to a query, straight from the browser |
| Access rules and checks that cannot be bypassed | Rights on every table, schema rules and functions inside the server |

## Where something else is better

| You need | Take |
|---|---|
| To keep working when a node fails, or sharding | PostgreSQL with replication, or a distributed database |
| SQL reports, BI tools, ready-made ORMs | PostgreSQL |
| A database inside a mobile application or a single file | SQLite |
| An in-memory cache | Redis |
| Data you cannot afford to lose, before version 1.0 | A mature system |

## Questions to decide by

1. Is one node enough, with recovery by hand after a failure?
2. Can your application build queries in TypeScript or Rust instead of writing SQL?
3. Can you encrypt the disk yourself? ShamirDB does not encrypt data on disk.
4. Can you move data by export and import if the format changes before the first release?

One "no" means: take something else for now. The details are in the [list of limitations](/limitations/).

## The name

ShamirDB has nothing to do with Shamir's Secret Sharing.
