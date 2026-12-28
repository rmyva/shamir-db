# Lane #2618(b), second round — review-repair brief (27.12.2026)

Round 1 (commit 30ed956a8) landed the tolerant-success-reply contract; the review
refused it with 13 findings. This round repairs them. Verified in this worktree:

1. `read/receipts/base/backup_receipt.rs:393` — the skip arm excludes `other != 2`,
   but 2 is an op-kind VALUE; the envelope member ids are only 0 and 1. Key 2 is
   refused instead of skipped. Fix: guard on member ids only.
2. `admin/types/repl/seed_subscription/live_status.rs` (`SeedSubscriptionLiveStatus`)
   and `repository_row.rs` (`SeedLineageIdentity`, `SeedRepositoryLiveStatus`) keep
   `deny_unknown_fields`; reply id 8 payloads must skip unknown members. Remove the
   attrs, fix the doc comments, and update `wire-dictionary.json` (the scan pins
   serde attrs, so code and snapshot change together).
3. `admin/types/ddl/interner_ops.rs` — `DictionaryReceiptVisitor` refuses every
   unknown member id (the catch-all arm); the reply (record 21) must skip them; the
   request ops (60/61) stay strict. TypeScript already skips (query-record.ts).
4. Numeric row readers refuse unknown member ids: `read/core/results/query_record.rs`
   (`NumericPayload`) and TS `query-record.ts` `readNumericRow`. Both must skip an
   unknown id (drain the value) and refuse a duplicate. The three
   `queryrecord-reject-{full,projection,result}-unknown-member` vectors flip to
   accept with canonicalHex; the Rust oracle case `[81 18 82 00 07 02 01]` moves
   from the error list of `query_record_tests.rs` to an accept assertion.
5. Named decode of a reply does not exist in production: `wire_decode`
   (codec/entry.rs) is the only reply decode entry, wraps StrictIds, whose
   identifier visitor refuses string keys (strict_ids.rs) before any key is seen;
   `rmp_serde::from_slice` on reply DTOs appears only under `#[cfg(test)]`.
   Refuted with evidence; no new test required.
6. TS depth budgets are counted inconsistently per family; after unification every
   physical container costs one level and all family tests share one allowance:
   `SKIP_BUDGET = MAX_SKIP_DEPTH - 2` (envelope + payload map).
7. `wire_tests.rs`: the access-tree test prepends `84`/`85` instead of replacing
   the golden's `83`; the backup dup-known fixture declares 4 entries and holds 3
   plus a garbage key (`811b83 00 02 01 8100c3 01 01` is the fixture); the
   changes-since named test appends "extra" outside the declared map (fixmap 0x84
   must become 0x85). `export_cancel_receipt_tests.rs`: the nested map `82 02 91 01`
   declares two entries and holds one (`81 02 91 01`).
9. `typed-reply-families.test.ts`: the too-deep export frame is nestedArrays(254)
   with no wrapper — 254 containers, exactly the skip budget — so it decodes and the
   throw assertion fails; the at-limit/too-deep pair is recomputed from the unified
   budget.
10. `map-service-replies.test.ts` helpers assign `unknown`-typed entries where
    `WireValue`/`WireMapEntry` are required (tsc error).
11. `numeric_vectors.json` `typed-reply-backup-status-unknown-member.canonicalHex`
    drops the known member `11: nil`; it must be the accept twin's hex
    `811b820001018c...0bc0`.
12. `WIRE_BODY_CODEC.md` keeps the "does not fix the remaining receipts or the named
    encodings" caveat; the sentence is reduced to the version-negotiation statement.
13. `wire_numbers_check.py` compares the dictionary `numbering` and only direct
    payload types. Replaced: it now reads `CURRENT_QUERY_LANG_VERSION`
    (`crates/query/shamir-query-types/src/wire/db_message.rs`) at head and base,
    skips when the major changed or the base has no major, and walks the reply-type
    closure (TypedReplyDto variants -> field types -> nested fields/variant fields).

Sweep result (how: every `deny_unknown_fields` under shamir-query-types classified;
every receipts visitor's catch-all arm inspected; every c4k TS reader inspected):
remaining deny attrs are request ops (`*Op`, buffer-config ops, seed request files,
read request clauses) — requests stay strict. `ResourceRef`/`GroupRef`
(admin/access.rs:21,66) are shared request-operand/reply-payload enums whose deny
cannot become tolerant without weakening request strictness — left for an owner
decision, not repaired here. `admin/backup/receipts.rs` named DTOs have no decode
site (producer-only). The catalogue row (`catalogue_row.rs:9-14`, TS
`readCatalogueMap`) refuses unmodelled keys by documented design. Numeric row
envelope tags (second entry, unknown tag) stay refused.
