# Named request form — A1 draft replacement

`shamir-query-named` is a strict, synchronous conversion boundary. It parses a named JSON `DbRequest`, computes repo-qualified `wanted()` field-name sets with read/write intent, and emits numeric MessagePack using only the caller's `Names`. It performs no dictionary dump/touch or other I/O. Missing read names are lowered into the reserved absent-ID range; missing write names are refused. The supplied 16-byte incarnation must match any request scope.

## Request shape

A request is `{ "op": "<DbRequest variant>", ...payload members... }`. Root variants and payload members are closed against `wire-dictionary.json`. Batch ops use one discriminator key, named aliases lower to per-body zero-based numeric slots, and nested batch/for_each inherit the outermost scope list. `scopes` are `[repo, Inc16]` entries and are numeric BatchRequest member 13. Tombstones `interner_epochs`, `result_encoding`, and INSERT `values` are rejected.

Field paths are nonempty arrays of text segments only; a key such as `"42"` is looked up as text, never interpreted as an id. Database, repository, table, index, user and function identifiers remain text. INSERT bytes use `records_idmsgpack` (member 2), as unpadded base64url in the request JSON boundary.

## Values and expressions

Plain integers must fit ±(2^53−1). Exact values use a one-key tag: `$i64`, `$u64`, `$big`, `$dec`, `$f64`, `$bin`, `$set`, or `$map`. `$i64`, `$u64`, `$big`, and `$dec` accept exact strings; `$f64` is one of `NaN`, `Infinity`, `-Infinity`, `-0`, or a finite numeric text. `$bin` uses unpadded base64url. A one-key tag map is recognized only in value positions; escaped user maps are represented via `$map`.

Filter expression markers `$query`, `$param`, `$fn`, `$expr`, `$cond`, `$event`, and `$ref` are meaningful only in expression positions. Expression strings/identifiers are never dictionary lookups except `$ref` field paths. Unknown expression markers, wrong shape, duplicate JSON keys, trailing JSON, excessive depth/count, bad field path, missing write names, and stale/mismatched incarnation refuse with path, observed shape and expectation context.

## Opaque HMAC

HMAC fields (`hmac`) are opaque strings and are not parsed, normalized, re-encoded, validated for hex, or used to infer a request. They continue to be checked by the existing server HMAC gate over its canonical request form. This crate must not compute, compare, or fabricate a confirmation tag.

## Encoding

Numeric map keys and enum discriminants follow generated tables. QueryValue tags follow the numeric QueryValue table; field paths map through explicit `Names` into positive FieldIds. If no name-to-id entry exists for a write, encoding fails before bytes are returned. No hash, guessed counter, dictionary request, or fallback to named wire is allowed.

Generated structs/enums and member indices are in `src/tables/generated.rs`, generated from the protocol dictionary by `scripts/generate_tables.py`. The exceptions in that script cite #2832 for custom BatchRequest, QueryEntry, BatchOp, SelectItem, and DVal schedules.

## Status and deviations

The A1 implementation covers strict root parsing, batch/read/write/filter structure, table refs, scope validation, scalar tags, fields and values. The complete TS bridge semantics are not yet represented in the Rust lowering: complex DDL adapters, field/output-slot projection rewrites, complete call/subscription payload mapping, extension-1 executable operands, and all per-type exact byte fixtures remain follow-up parity work. No runtime `include_str!` dictionary ingestion is used; `include_str!` is used only for the named test fixture.
