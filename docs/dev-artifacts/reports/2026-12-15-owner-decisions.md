# Owner decisions 2026-12-15: numeric scope and authentication

Answers to the open questions Q1-Q7 of `2026-12-14-numeric-only-plan.md` (section 5) and the
new question Q8, as given by the owner on 2026-12-15. Binding.

## Principle

1. The OQL and DDL channel is numeric only. Requests carry the static language keys as
   numbers; replies to OQL/DDL requests (results, errors, subscription pushes) are numeric
   too, because a third-party consumer could not use them anyway without the client mapping
   rules. There is one version of OQL/DDL on the wire, no named variant. Client libraries
   map names to numbers; the server needs no mapping.
2. Plain objects are returned only by the service and monitoring REST endpoints, which are
   not OQL/DDL. They stay as they are.
3. User data keys (field names chosen by the user) never travel over the network as text
   either. The user writes text keys in the query; the client interner maps them to numeric
   ids by the rules downloaded from the server (field map), and the server works with ids
   only. Replies carry ids and the client de-interns. The `name` result encoding, named
   `values` rows and any text field key on the wire are therefore retired like every other
   named form. Scope of table, database and index identifiers is an open question (see
   `2026-12-15-intern-scope.md` once produced).

## Derived answers

| Question | Decision |
|---|---|
| Q1 outer envelope (request, response, error, push roles of the OQL/DDL channel) | Numeric: part of the OQL/DDL channel (lane B4). |
| Q2 authentication | Asymmetric key login plus password login (SCRAM, kept), both issuing a session token with nonce and rotation. API tokens are removed. Before 0.1.0. Auth messages are not OQL/DDL: the current SCRAM wire stays as is until the new design lands. |
| Q3 health/ready, Prometheus, `/info` | Service and monitoring endpoints: plain objects as they are, no change. |
| Q4 napi JS-to-addon buffers | OQL/DDL parts are numeric, as everywhere; nothing else changes. |
| Q5 shell output, SDK property names | Readable names for people; hidden named byte round trips removed. |
| Q6 replication Pull events | Numeric: server-to-server channel carrying OQL/DDL operations (lane B5). Stored history and seed artifacts are not changed. |
| Q7 WASM, catalogue, journal, HMAC, ticket local contracts | Not part of this program; unchanged. |
| Q8 optimized (id-keyed) writes | Not an optimization any more: id-keyed records and id result encoding become the only form. The token-client restriction is moot because API tokens are removed. |

## Consequences

1. Lanes B4 (numeric envelope roles) and B5 (replication event interior) are unblocked.
2. No further investment in numeric token login or token binding: those paths are removed
   with the API tokens.
3. A new authentication program starts before 0.1.0: design first (asymmetric key login,
   session token with nonce and rotation, browser story, API token removal plan), then
   implementation lanes.

## Authentication program: owner answers (2026-12-15)

Design: `auth-key-design` report (asymmetric key login and password login both issue a rotating,
proof-of-possession session; API tokens removed before 0.1.0).

1. Keys: Ed25519; browsers without Ed25519 in WebCrypto log in by password (SCRAM) over WSS,
   no silent fallback to a weaker method. No new dependency (P-256 not chosen).
2. REST: sessions are obtained only through the WebSocket login; REST calls use one-use nonces
   issued over that control connection. No separate pure-HTTP login.
3. Server restart ends all sessions; clients log in again. No resume ticket across restarts.

## Finding on user field keys (INTERN-SCOPE report, 2026-12-15)

The numeric codec numbers the grammar, not the user's fields. Field references in filters,
selects, order/group, DDL, schemas, validators, errors, subscription payloads and replication
bindings still travel as text today; only literal records (`records_idmsgpack`) and id-encoded
results use interner ids, and the Name result encoding is still the default. Removing every
text key is a separate large program (about nine lanes). See
`orch/artifacts/report_intern-scope-2210.md`.

## Field-key program: owner answers (2026-12-15)

1. Timing: done together with the current numeric candidate (one flag day, no landing of the
   candidate before the field-key work is in it).
2. New field names: the SDK asks the server to register a field the dictionary does not know
   (the existing touch/registration mechanism). Names travel only in registration, dictionary
   download/refresh and replication field bindings.
3. Database, repository and table names stay text. Index field paths are field ids like every
   other field path (index names as identifiers: text unless a reason is found; to be flagged).

## Field-key program: answers on documents and dictionary access (2026-12-15)

1. `to_json` / `parse_json` over documents on the network channel: not needed. They are refused
   there (typed refusal); a JSON text is user data and may stay a string, but no feature is
   built around it.
2. Dictionary access: the repository dictionary is issued to every principal that has access
   to the repository (read or write), not to read-only principals only. Recommendation to
   examine in lane L2: truncate the issued dictionary to the repositories and tables the
   principal may access.
