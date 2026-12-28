# Numeric Wire Semantics

This document specifies how integer values are represented across the
ShamirDB wire boundary (msgpack), focusing on the `u64` promotion contract.

## The `u64 > i64::MAX` contract (FG-1)

A msgpack `uint64` value (`0xcf` marker) received by the server is decoded
according to its magnitude:

| Magnitude             | Decoded as                          | Notes                           |
|-----------------------|-------------------------------------|---------------------------------|
| `u64 <= i64::MAX`     | `Value::Int(i64)` / `QueryValue::Int` | Unchanged — plain integer.    |
| `u64 > i64::MAX`      | `Value::Big(BigInt)` / `QueryValue::Big` | Lossless promotion to arbitrary-precision. |

Before FG-1, the decoder silently wrapped via `value as i64` (sign-flipping
`u64::MAX` to `-1`) or clamped to `i64::MAX`. Both were silent data
corruption; both are now replaced by lossless promotion to the existing
`Big` variant.

## Wire representation and stored form

- **`Value::Big(b)`** and **`QueryValue::Big(b)`** with
  `i64::MAX < b <= u64::MAX` serialise as a msgpack `uint64` (`0xcf`), the form
  a decode reads them from. This is also the one stored form of such an integer,
  whatever kind of write produced it.
- Any other `Big` serialises as a plain decimal **string**.

Earlier versions wrote every `Big` as a string, so `update` and upsert stored an
integer above `i64::MAX` as a string while `insert` stored a number. Such rows
keep the string until they are written again.

## Filter literals (`lit_u64` / `litU64`)

Because `FilterValue` has no `Big` wire variant (by design — adding one
would require a new serde tag, comparison-resolution wiring, and a matching
TS type), values above `i64::MAX` are represented as their exact decimal
**string** at the filter-literal boundary:

| Builder              | Input          | Output                           |
|----------------------|----------------|----------------------------------|
| Rust `lit_u64(v)`    | `v <= i64::MAX` | `FilterValue::Int(v as i64)`    |
| Rust `lit_u64(v)`    | `v > i64::MAX`  | `FilterValue::String(v.to_string())` |
| TS `litU64(v)`       | safe integer                | `number`             |
| TS `litU64(v)`       | larger                      | `bigint`             |

A TypeScript `bigint` above `i64::MAX` is sent as that decimal string inside a
filter or condition, stored as the number where it is a written value, and
refused everywhere else (`$fn` argument or `$cond` branch of a written value,
`bind`, `for_each` list, call parameter, schema `default`): the text could end
up stored. Pass the decimal text there if it is only compared.

The engine's cross-type comparison layer bridges `Big`↔`Str` in
`FilterNode::Compare` / `Filter::ValueCompare` (`compare_values`, see below),
`Between`, `In`/`NotIn` and the index planner: an equality with such a string
looks up both the string and the number in a hash or unique index, and a range
with it reads both the strings and the large integers of a sorted index.

A sorted index answers what a scan answers: integers and floats are ordered and
bounded by value in ranges, `ORDER BY` with a limit, keyset pages, `min` and
`max`, although their index keys sit apart. `count(*)` counts a row once when
several members of an `In` match it.

## Filters and ORDER BY over a stored `uint64`

`scalar_at` returns `None` for a stored integer above `i64::MAX`: `ScalarRef`
has no `Big` variant. `FilterNode::Compare`, `Between`, `In` and `NotIn` then
materialise the one leaf (`RecordRef::materialize_at`, off the hot path) and
compare it with `compare_values`, whose `Big`↔`Str` arm compares numerically
when the string operand parses as an integer. Sorted indexes encode it with the
unsigned sort tag, after every signed integer.

ORDER BY (`apply_order_by_qv`) has a `Big` sort-key variant; its `Int`, `F64`
and `Dec` cross-type comparisons are exact, as in `compare_values`.
A row that still holds the integer as a string sorts and compares as a string
against another string.

## Computed decimals

A numeric row has no decimal type. A decimal computed by the query travels as a
number: `avg`, `stddev` and `variance` always as `f64`; `sum`, `range`,
functions and expressions as an integer when the value is one exactly, else as
`f64`. A stored decimal picked by a query (`min`, `max`, a plain field) is not
converted and is refused.
