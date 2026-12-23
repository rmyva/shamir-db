# `shamir-lang`: in-process language design

**Status:** implementation and selected tests are present for the current compiler, runtime, validator, procedure, builder, and host-service surface. This document records the design and implementation evidence; it is not a claim that tests were run for this documentation update or that every acceptance criterion is established. Facts below are cited to repository paths; choices not implemented are explicitly marked design-only.

## 1. Surface syntax and complete grammar

**Decision:** a statically typed, expression-oriented subset with ASCII identifiers, UTF-8 strings, explicit types, braces, required semicolons, `@entry`, and postfix optional types (`T?`). It is not JavaScript or Rust. Postfix optional syntax avoids confusing `? T` with prefix unary operators and matches common typed-language notation. Function signatures always spell a return type.

Only an `@entry` declaration carries a kind keyword (`scalar`, `validator`, `procedure`); every other function is an `fn` helper, so an unmarked `scalar`/`validator`/`procedure` declaration is a syntax error (`S001`, expected `fn` or `@entry`), enforced by the grammar itself. A module has exactly one `@entry`. The lexer consumes the longest valid token; EBNF ranges use inclusive code point ranges and `ε` means empty.

```ebnf
module             = { function_decl }, EOF ;
function_decl      = entry_decl | helper_decl ;
entry_decl         = "@entry", function_kind, identifier,
                     "(", [ parameter_list ], ")", "->", type, block ;
helper_decl        = "fn", identifier,
                     "(", [ parameter_list ], ")", "->", type, block ;
function_kind      = "scalar" | "validator" | "procedure" ;
parameter_list     = parameter, { ",", parameter }, [ "," ] ;
parameter          = identifier, ":", type ;
type               = primitive_type, [ "?" ]
                   | "[", type, "]", [ "?" ]
                   | record_type, [ "?" ] ;
primitive_type     = "i32" | "i64" | "f64" | "bool" | "string" | "bytes"
                   | "null" | "Validation" | "Batch" | "Request" | "Response" ;
record_type        = "{", [ type_field, { ",", type_field }, [ "," ] ], "}" ;
type_field         = identifier, ":", type ;

block              = "{", { statement }, "}" ;
statement          = variable_decl | assignment | if_stmt | while_stmt
                   | range_for | list_for | return_stmt | break_stmt
                   | continue_stmt | throw_stmt | expression_stmt | block ;
variable_decl      = ( "let" | "const" ), identifier, [ ":", type ], "=", expression, ";" ;
assignment         = lvalue, "=", expression, ";" ;
lvalue             = identifier | postfix, ".", identifier | postfix, "[", expression, "]" ;
if_stmt            = "if", "(", expression, ")", block,
                     [ "else", block | "else", if_stmt ] ;
while_stmt         = "while", "(", expression, ")", block ;
range_for          = "for", "(", identifier, "in", expression, "..", expression, ")", block ;
list_for           = "for", "(", identifier, "in", expression, ")", block ;
return_stmt        = "return", [ expression ], ";" ;
break_stmt         = "break", ";" ;
continue_stmt      = "continue", ";" ;
throw_stmt         = "throw", expression, ";" ;
expression_stmt    = expression, ";" ;

expression         = conditional ;
conditional        = logical_or, [ "?", expression, ":", conditional ] ;
logical_or         = logical_and, { "||", logical_and } ;
logical_and        = equality, { "&&", equality } ;
equality           = comparison, { ( "==" | "!=" ), comparison } ;
comparison         = additive, { ( "<" | "<=" | ">" | ">=" ), additive } ;
additive           = multiplicative, { ( "+" | "-" ), multiplicative } ;
multiplicative     = unary, { ( "*" | "/" | "%" ), unary } ;
unary              = ( "!" | "-" | "+" ), unary | postfix ;
postfix            = primary, { call_suffix | field_suffix | index_suffix } ;
call_suffix        = "(", [ argument_list ], ")" ;
field_suffix       = ".", identifier ;
index_suffix       = "[", expression, "]" ;
argument_list      = expression, { ",", expression }, [ "," ] ;
primary            = identifier | qualified_name | integer | float | string | bytes | boolean
                   | "null" | "(", expression, ")" | list_literal | record_literal
                   | lambda ;
lambda             = ( "||" | "|", [ identifier, { ",", identifier } ], "|" ), expression ;
qualified_name     = ( identifier | "null" ), "::", identifier ;
boolean            = "true" | "false" ;
list_literal       = "[", [ argument_list ], "]" ;
record_literal     = "{", [ field_value, { ",", field_value }, [ "," ] ], "}" ;
field_value        = identifier, ":", expression ;

integer            = decimal_integer | hex_integer ;
decimal_integer    = ( "0" | nonzero_digit, { digit } ), [ integer_suffix ] ;
hex_integer        = "0", ( "x" | "X" ), hex_digit, { hex_digit }, [ integer_suffix ] ;
integer_suffix     = "i32" | "i64" ;
float              = digits, ".", digits, [ exponent ], [ "f64" ]
                   | digits, exponent, [ "f64" ] ;
exponent           = ( "e" | "E" ), [ "+" | "-" ], digits ;
digits             = digit, { digit } ;
nonzero_digit      = "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" ;
digit              = "0" | nonzero_digit ;
hex_digit          = digit | "a" | "b" | "c" | "d" | "e" | "f"
                   | "A" | "B" | "C" | "D" | "E" | "F" ;
letter             = "A".."Z" | "a".."z" ;
identifier         = ( letter | "_" ), { letter | digit | "_" } ;
string             = '"', { escaped_scalar | non_quote_scalar }, '"' ;
bytes              = 'b"', { byte_escape | byte }, '"' ;
escaped_scalar     = "\\", ( '"' | "\\" | "/" | "b" | "f" | "n" | "r" | "t"
                   | "u{", hex_digit, { hex_digit }, "}" ) ;
non_quote_scalar   = any_scalar - ( '"' | "\\" | newline ) ;
byte_escape        = "\\", ( '"' | "\\" | "n" | "r" | "t" | "0"
                   | "x", hex_digit, hex_digit ) ;
byte               = any_scalar where UTF-8 encoding has exactly one byte
                   and the scalar is not '"', "\\", or newline ;
any_scalar         = any Unicode scalar value except surrogate code points ;
newline            = U+000A | U+000D | U+000D U+000A ;
line_comment       = "//", { any_scalar - newline }, [ newline ] ;
block_comment      = "/*", { any_scalar except the first closing "*/" }, "*/" ;
whitespace         = whitespace_char, { whitespace_char } ;
whitespace_char    = U+0009 | U+000A | U+000D | U+0020 ;
```

Integer syntax forbids leading zeroes except `0`; for floats this restriction applies only to the integer part, while fractional and exponent digit sequences may contain leading zeroes. `\u{...}` contains one to six hex digits (leading zeroes allowed) and must encode one valid Unicode scalar. Raw U+0000..U+001F and U+007F are forbidden in strings and byte literals. CRLF is one newline; lone CR and LF are each one newline. Byte literals accept only one-byte unescaped scalars or listed byte escapes. Float literals that parse to NaN or infinity are rejected; runtime arithmetic may still produce non-finite f64 values.

**Reserved keywords:** `scalar`, `validator`, `procedure`, `fn`, `let`, `const`, `if`, `else`, `while`, `for`, `in`, `return`, `break`, `continue`, `throw`, `true`, `false`, `null`, and the primitive/opaque type names `i32`, `i64`, `f64`, `bool`, `string`, `bytes`, `Validation`, `Batch`, `Request`, `Response`. Builtin function names are also reserved throughout the module namespace; user declarations and bindings cannot shadow them. `args` is a reserved parameter name to avoid wrapper collision. `@entry` is a reserved annotation token, not an identifier.

| Precedence | Operators | Associativity |
|---|---|---|
| 1 (highest) | call, field, index | left |
| 2 | prefix `! - +` | right |
| 3 | `* / %` | left |
| 4 | `+ -` | left |
| 5 | `< <= > >=` | left; chaining rejected |
| 6 | `== !=` | left; chaining rejected |
| 7 | `&&` | left, short-circuit |
| 8 | `||` | left, short-circuit |
| 9 (lowest) | `?:` | right |

Assignment is a statement, not an expression. Parentheses group. Calls are only direct named calls: parser requires the call target be an identifier or a `folder::name` funclib builtin (section 4), so functions are not values and `f()()`/`(f)(x)` are rejected.

Simple statements, including `return`, `break`, `continue`, `throw`, declarations, assignments, and expression statements, end in `;`. `if`/`else`, `while`, and `for` require blocks. `else` accepts only a block or another `if`; it cannot directly contain an unbraced statement. A block itself may be a statement. `for (i in start..end)` is a half-open integer range: evaluate `start`, then `end`, exactly once, left-to-right, before entering the loop. For `for (i in start..end)`, range variable `i` is immutable and the half-open loop performs zero iterations when `start >= end`. Range bounds have identical i32 or i64 type; the loop increments by one, and continue executes that increment. Before increment, if current equals end minus one, exit instead; this prevents signed overflow at the upper bound. A list continue advances to the next element; a while continue rechecks its condition. Break exits only the innermost loop. Every condition is bool; operands and conditions evaluate left-to-right, with short-circuit logical operators. `for (item in list)` evaluates the list once, takes a lexical immutable snapshot/view, iterates in index order, and binds a fresh immutable item in a per-iteration scope; nested shadowing is legal. Lists are fixed-size immutable values, so iteration cannot be invalidated.

**Deliberately absent:** function values and closures (a lambda is not a value: section 2, "Lambdas"), classes, modules/imports, generics, type inference for function signatures, dynamic types/`any`, exceptions/try-catch, `do` expressions, switch, mutation of record/list elements, comprehensions, macros, indirect calls, arbitrary pointer operations, implicit casts, and mutable aggregates. `throw` is terminal and does not unwind/catch; it raises a user-visible error.

## 2. Type system, flow analysis, and numeric semantics

**Decision:** types are structural; records have named fields, immutable values, and a declared record type contains exactly its declared fields at typed language boundaries. A dedicated wire projection permits ignoring database metadata fields when materializing a declared record. Lists are homogeneous and invariant. `T?` admits implicit injection from `T` and the `null` literal; no other implicit conversions exist. The null literal may also have expected type `null`. `is_null(value: T?) -> bool` is defined; it does not refine types. `unwrap(value: T?) -> T` accepts optional inputs and raises kind 2 if null.

Record literals require an expected structural record type; duplicate/unknown/missing fields reject, fields evaluate in UTF-8 key order. Structural assignment is exact; width subtyping is absent and explicit projection is required. `i32`, `i64`, and `f64` are primitive `type` productions; `T?` applies to any primitive, list, or record type. The metavariables `Scalar`, `ScalarRecord`, and `Record` used in section 4's intrinsic-signature tables are specification shorthand only, not type productions or source tokens. There is no public dynamic `Value` type and no dynamic type construct at any language entry point. The runtime may use internal tagged cells for heterogeneous msgpack decoding; that implementation detail is not an exposed language value or type.

### Typed boundaries and mapping

Scalar entry params and results are limited to wire-safe types: i32, i64, finite f64, bool, string, bytes, optional forms, lists and records recursively; validator entry result is Validation, and its two record params are optional. Procedures use the same scalar/list/record wire types, never opaque values at the external boundary.

Procedure entries may declare bare `-> null`, which the compiler emits as `procedure(...)->null`; this intentionally widens only the procedure-entry result boundary, and scalar and validator rules are unchanged.

| Language type | Accepted MessagePack | Result / failure |
|---|---|---|
| `i32` | signed/unsigned integer representable in i32 | exact signed i32; reject floats/out-of-range |
| `i64` | signed integer or unsigned integer <= `i64::MAX` | exact i64; reject floats and larger u64 |
| `f64` | msgpack float only | finite values accepted; reject NaN/infinity at input and output (kind 3); integer rejected |
| `bool` | bool | exact |
| `string` | string | require valid UTF-8 (decoder rejects invalid); binary is not string |
| `bytes` | binary | exact; string is not bytes |
| `null` | MessagePack nil | exact; also injects into an expected optional type |
| `T?` | T or null; absent map key is treated as null only for optional record/parameter fields | typed optional; required missing key is invalid argument |
| `[T]` | array/list | recursively decode homogeneous items, reject whole value on mismatch |
| structural record | string-key map | require every nonoptional declared field; optional omitted becomes null; extra fields ignored in boundary projection; duplicate keys rejected |
| `Validation` | not accepted as input | constructed only by validation builtins |

`Validation` is likewise opaque; it is allowed only as a validator result or internal validator-helper value, never a wire input, optional, list element, or record field. Reject `null?` and opaque optional types semantically, even though grammar admits the suffix.

`Batch`, `Request`, and `Response` are opaque stage-2 values. They cannot be optional, list elements, record fields, wire parameters, or generic entry values; only matching stage/effect builtins may produce/consume them. Functions may accept/return opaque values internally when their stage/effects permit it. `T?` admits implicit injection from `T` and `null` only; no numeric promotion.

Typed output rejects non-finite floats (kind 3); finite negative zero is normalized. Runtime decoding is bounded to 32 containers as required by the SDK. `+` adds numbers, or joins two strings, two byte strings or two lists of one element type (section 2, "Strings" and "Lists"). `len(string|bytes|list)` returns `i32`; a string's length is its count of Unicode code points. Empty list literals require an expected list type. There is no implicit numeric promotion. Integer literals default to i64; an explicit `i32` or `i64` suffix selects that type, and an expected type may select i32 when the unsuffixed literal is representable. No implicit conversion except injection `T -> T?` and `null -> T?`. Explicit conversions only: `i32 -> i64`, `i32 -> f64`, `i64 -> f64` via named cast builtins `to_i64(i32)->i64`, `to_f64_i32(i32)->f64`, `to_f64_i64(i64)->f64`; they are not implicit and i64 conversion may round. Reverse casts are checked builtins `to_i32(i64)->i32`, `to_i32_f64(f64)->i32`, `to_i64_f64(f64)->i64`; reject nonintegral, NaN, infinities, and values outside [-2^31,2^31) and [-2^63,2^63), with exclusive upper bounds. The exact negative MIN literal is accepted in unary context. Numeric `+` and `-` are supported; `%` is integers only; `!` is bool; conditions require bool. There are no implicit numeric promotions; common numeric operators require identical operand types. Equality of optional values is permitted only when underlying types support equality; `null` compares only against optional/null. Structural/list equality is deep and type-identical. Ordering exists only for same-type numeric values and strings (lexicographic UTF-8 bytes); bool, bytes, optional, list, record ordering is a type error.

### Strings

The language has one string unit, the Unicode code point. This replaced the UTF-8 byte unit of the first release (a breaking change: recompiled sources that used `len` for byte sizes must use `strings::byte_length`). Nothing is normalized and there is no grapheme or `char` type: `"é"` has length 1, `"e\u{301}"` has length 2.

| Expression | Operands | Result |
|---|---|---|
| `a + b` | two `string` or two `bytes` | the same type, at most 1 MiB; a larger result raises kind 2 `size` before anything is allocated |
| `len(s)` | `string` | `i32` code points (`len(bytes)` stays the byte count) |
| `s[i]` | `string`, `i32` | `string` of the one code point at `i`; `i` outside `0..len(s)` raises kind 2 `bound` |
| `slice(s, start, len)` | `string`, `i32`, `i32` | `string`; a `start` past the end is empty, a long `len` stops at the end, a negative argument raises kind 2 `range` (the rules of `strings::substring`, which takes `i64`) |

Mixing families (`string + bytes`, `string + i64`, `string + string?`) is `T003`. `slice` and `reverse` also take lists (below); the builtin names of this and the next section are reserved. A concatenation or any other computed string is never a literal table or alias (`T012`).

These run in the guest without a host import. Each is linear in the bytes it walks or copies, and every byte is paid for in fuel (the copies are loops, not `memory.copy`), so indexing inside a loop over the same string is quadratic in its length.

### Lists

Lists stay immutable: every operation returns a new list and leaves its arguments unchanged. An element is copied shallowly, which immutability makes safe.

| Expression | Operands | Result |
|---|---|---|
| `a + b` | two `[T]` | the elements of `a`, then of `b` |
| `push(a, v)` | `[T]`, `T` | `a` with `v` appended (`a + [v]`) |
| `slice(a, start, len)` | `[T]`, `i32`, `i32` | the rules of the string `slice`: a `start` past the end is empty, a long `len` stops at the end, a negative argument raises kind 2 `range` |
| `set_at(a, i, v)` | `[T]`, `i32`, `T` | a copy with element `i` replaced; `i` outside `0..len(a)` raises kind 2 `bound` |
| `reverse(a)` | `[T]` | the elements in reverse order; `reverse(string)` reverses code points, as `strings::reverse` does |
| `sort(a)` | `[T]`, `T` one of `i32`, `i64`, `f64`, `string` | ascending and stable; strings by UTF-8 bytes; NaN after every number, `-0.0` equal to `0.0`. Another element type is `T003`. More than 100,000 elements raises kind 2 `size` before anything is allocated |
| `keys(r)` | a record | `[string]` of its field names in UTF-8 byte order, omitted optional fields included |

The `T` of `v` follows the usual assignment rules (`i64` into `[i64?]`, `null` into an optional list). An empty list literal takes its type from the expected result or from the other operand on its left (`[] + a` needs an annotation, `a + []` does not).

These run in the guest without a host import. The work is linear in the elements copied (`sort`: `O(n log n)`), paid in fuel by loops. List lengths have no cap of their own: allocation stops at the guest memory ceiling, where the call fails with the allocation trap, a compute error.

`push` gives its result spare capacity (twice the length, at least 4) and keeps, in front of the region, the number of elements written into it. Appending to the longest list over a region with room writes in place and allocates only the list cell; appending to any shorter one, or to a full region, copies. A write only ever lands in a slot that no existing list reaches, so every version keeps its value, and a loop `a = push(a, v)` allocates `O(n)` cells in all (at most about 100 bytes an element, against about `8n^2` bytes when every push copied). Other operations, `a + [v]` among them, always copy.

### Lambdas

`|a, b| expression` is allowed only as a direct argument of the four builtins below; anywhere else, parentheses included, it is `T001`. It is not a value: it cannot be bound, returned, stored or passed on. Parameters have no annotations; they take their types from the builtin. The body extends as far as an expression can, and `||` or `| |` is the empty parameter list, which no builtin accepts (`T004`). In operator position `||` stays logical or; a single `|` is not an operator.

| Call | Lambda | Result |
|---|---|---|
| `map(a, |x| y)` | `T -> U` | `[U]`; `U` is taken from the expected list type if there is one, and cannot be `null` or opaque |
| `filter(a, |x| c)` | `T -> bool` | `[T]`, the elements for which `c` holds |
| `fold(a, init, |acc, x| y)` | `(A, T) -> A` | `A`: the expected result type if `init` fits it (so `null` can start a `T?`), else the type of `init` |
| `sort_by(a, |x, y| c)` | `(T, T) -> i32` | `[T]`; `c < 0` puts `x` before `y`. Stable; at most 100,000 elements, as `sort` |

**Captures.** A body reads the bindings of the enclosing function and of enclosing lambdas. A captured binding never changes: reading a `let` that any statement of the function assigns again is `T001`. Nothing is mutated through a capture.

**Purity.** A body may not call a database, batch, stored-call or validator builtin, nor a function with such effects (`T007`). Pure functions, funclib builtins and other combinators are fine. Lambdas nest at most 8 deep (`B001`).

**Code.** A lambda is compiled to a function of its own, `(captures, parameters...) -> result`, and called directly by a generated helper that loops over the list; there is no function value, table or `call_indirect`. The captured values are copied once per call into one block of cells (an aggregate capture copies the 16-byte cell, not the data). `map` and `filter` allocate their result once; `sort_by` is the merge sort of `sort` with the lambda as its comparison. A comparison that is not a consistent order yields a fixed but unspecified permutation. Each lambda and its helper count against the 384 defined functions and the code budget (`B001`). Every element costs fuel. In a recursive function a lambda counts against the recursion depth of 128.

### Recursion

A function may call itself, directly or through others; with `CompileOptions::allow_recursion` turned off a call cycle is `T008`. At most 128 recursive frames (lambdas of recursive functions included) are active, the 129th raises kind 2 `call depth exceeded`, and the compiler refuses a recursive frame it estimates above 2,048 bytes (`B001`). The engine grants 512 KiB of Wasm stack (`WasmEngine::MAX_WASM_STACK_BYTES`) on both tiers and reports a native stack overflow as `wasm stack exhausted`.

**Stack bound.** The compiler estimates the frame of every emitted function (16 bytes per parameter, local, scratch and temporary, plus 384 bytes) and refuses (`B001`, naming the function) a module whose heaviest chain of non-recursive frames, plus 128 of its largest recursive frames when it recurses, exceeds `max_stack_bytes` (448 KiB, leaving 64 KiB of the engine stack to the entry wrapper and runtime helpers); a lambda adds 512 bytes for the helper that calls it. Modules compiled before the bound are not re-checked when loaded.

**CI evidence** (`shamir-wasm-host`, `tests/runtime/lang/control/recursion/`, and one test in `procedures/`): for direct recursion with the most live locals or parameters the frame ceiling admits, mutual recursion and recursion through a lambda, 128 frames succeed and 129 are refused, on both tiers, also on an engine with half the stack; so do 28-helper chains above and below a recursion, and guest helpers, `scalar_call`, `raise_error` and `db_get` at its bottom; on a 16 KiB stack the same frames end in the stack error; the longest admitted chain of 250-local functions runs on both tiers. The pull request matrix runs these in debug; the `recursion-release` job of `ci.yml` (weekly and manual runs, never the pull request matrix) runs them in the release profile on Linux, Windows and macOS, and the merge gate fails such a run when a leg is missing. A green run does not show every admitted frame shape: the frame figures are estimates, not measured bounds on native frames.

### Definite initialization, returns, scope, and mutation

All variables are explicitly `let` or `const`, initialized at declaration, and statically typed from initializer or optional annotation. `const` is immutable; `let` allows reassignment of its binding only, and its type never changes. Both shadow names in nested lexical blocks; same-scope duplicate parameters, locals, or record fields are errors. A declaration's initializer is resolved before the new binding becomes visible, so `let x = x;` uses an outer `x` or errors. Assignment requires a mutable `let` local, never a parameter, `const`, function, field, or list slot. Records/lists and all aggregate descendants are immutable; assignment to `r.field` or `xs[i]` always errors. Field access requires a statically present field; list indexing requires `i32`; a negative or out-of-range index raises kind 2. Optional field/index navigation is not special: check null first as specified below.

Every non-`null` function return type requires every reachable path to return a value. `return;` is permitted only for a function declared `-> null`, and `return expr;` must type-match the declared result. A function declared `-> null` may fall through; any other function may not. A `throw expr;` terminates its path and requires `string`; it does not count as a return. Constant conditions do not exempt unreachable branches from type checking. `break`/`continue` are legal only in loops. Definite assignment is structural because declarations require initializers; no uninitialized variable state exists. Flow analysis joins branches; a return in only one branch does not establish function completion.

All conditions are bool and evaluate left-to-right; `&&` and `||` short-circuit left-to-right. Range variables are immutable; a range with `start >= end` performs zero iterations. `is_null(value: T?) -> bool` is explicitly defined and performs no type refinement; `unwrap` is required to use the underlying value.

### Arithmetic

Integer overflow, division/remainder by zero, and `MIN / -1` or `MIN % -1` raise kind 2 through `raise_error`; none trap or wrap. Internal f64 follows IEEE-754 (including NaN and infinities); NaN comparisons follow IEEE rules and signed zero compares equal. At typed output boundaries, non-finite f64 is rejected with kind 3 because database-row `QueryRecord` decoding rejects non-finite values (`crates/query/shamir-query-types/src/read/core/query_record.rs:117-120`). `QueryValue` itself accepts f64 values including non-finite ones (`crates/foundation/shamir-types/src/types/value.rs:201-203`); the design deliberately enforces the stricter finite boundary for database consistency. Finite `-0.0` is normalized to `+0.0`. Canonicalization codec test: non-finite rejection and finite signed-zero normalization. Explicit conversion failures raise kind 2. String `+` is not concatenation; `+` is numeric only.

## 3. Entry points, effects, validation, and calls

Calls are only direct named calls. `fn` declarations are ordinary pure-or-effect-inferred helpers; exactly one `@entry` declaration is required and builtin names share the reserved global namespace.

| Kind | Required entry signature | Effects |
|---|---|---|
| scalar (MVP) | `@entry scalar name(p: T, ...) -> T { ... }` | pure computation; scalar intrinsics only |
| validator (MVP) | `@entry validator name(record: { ... }?, old_record: { ... }?) -> Validation { ... }` | pure computation; validator constructors only |
| `procedure` (stage 2, implemented at `Stage::Procedures`) | `@entry procedure name(p: T, ...) -> T { ... }` | database and typed batch builtins only |

Every helper is declared with `fn name(...) -> T`; helpers have no entry annotation. Effects are inferred from reachable calls. Entry kind is a capability ceiling; validator entries may call constructors and pure helpers, procedure entries may call pure helpers and procedure builtins, scalar entries only pure builtins. Calling another marked entry is rejected. No other native `FnEntry` is implicitly available; scalar user-function resolution uses the existing resolver catalog, which must be explicitly registered by the integration. No builtin name is made an external function import. Recursion is rejected by call-graph cycle detection unless `allow_recursion` is set (section 2, "Recursion"). Procedure entries compile at `Stage::Procedures`; standalone `CompileOptions::default()` remains `Stage::Mvp`. The DB `FunctionSource::Shamir` create and check paths explicitly set `Stage::Procedures` (`crates/engine/shamir-db/src/shamir_db/shamir_db/db/function/facade/source_gate.rs`, `facade/check.rs`).

Stage-2 checked `call` is a procedure-only intrinsic taking a compile-time target name and a named argument record. The compiler checks the record against the target's persisted compiler-emitted signature; arguments must contain exactly the declared names and types, and nullable parameters are still required to be present (they may contain nil). Procedure entries carry a canonical signature descriptor in `CompiledModule.signature`; scalar and validator entries carry `None`. Creation persists a procedure descriptor as `call_signature` MessagePack `Bin` alongside its artifact, and the compiler catalog includes only eligible stored Shamir procedures with coherent artifact metadata. Missing catalog/signature metadata fails closed. The `call_checked` host path shares the stage-2a nested-call runtime path and decodes the returned bytes with the shared guest codec. An actual encoded MessagePack nil is a valid nullable result; a missing/zero packed host result raises kind 4 (host-contract failure), not nil.

PROC-2c stage 3 (A1–A7, B0–B3) scalar read references are implemented in source for the narrow `const` annotated-record/direct-reference subset: direct `[n].field` references from an earlier read in the same known plan may feed only read-equality or insert values, with a statically known non-null scalar sink; the compiler emits `when` type/presence guards for all six scalar kinds (including the `i32` range check) and checks all `results` entries after every `db_execute` in a reference-bearing module. A skipped result raises kind 2 (`batch reference did not resolve to the expected scalar`); malformed response shapes raise kind 3. Production `compile` accepts this subset. The compiler metadata remains private; there is no public `QueryRef` type, engine DTO or ABI version change. Numeric requests use the sanctioned `db_execute` plus the guest dictionary imports (`db_dictionary`, `db_touch_fields`, `db_refresh`). Verified on landing (#535): the end-to-end tests in `crates/engine/shamir-db/tests/functions/gateway/shamir_lang/scalar_refs/` (value flow, planner order, ACL, skipped references) and the host runtime tests in `crates/wasm/shamir-wasm-host/src/tests/runtime/lang/procedures/scalar_refs_runtime_tests.rs` (all guard kinds, malformed response shapes) passed the full CI matrix. Pure moves A0 (`lower_record`) and B0 (`ordered_helper_functions`) are complete; B0 widens `pub(super)` visibility only.

The generated wrapper exports ABI `shamir_call(ptr:i32,len:i32)->i64`, decodes one msgpack envelope map, validates and projects typed parameters, invokes the entry, encodes its declared result, and packs output as `((out_ptr as u64)<<32)|out_len`. The generated wrapper raises kind 2 for checked arithmetic, bounds, unwrap, and invalid arguments; kind 3 for codec failures; kind 1 for `throw`; kind 4 for guest-detected host-contract failures; host-supplied traps propagate unchanged. Allocation exhaustion and invalid memory access trap. The SDK/host category mapping is verified in `crates/wasm/shamir-sdk/src/error.rs` and `crates/wasm/shamir-wasm-host/src/wasm/bindings/raise.rs`: 1 user, 2 invalid argument, 3 codec, 4 host. Generated wrapper has a terminal `unreachable` after the noreturn `raise_error` import as a defensive fallback.

### Positional and named call envelope

The existing facade does not normalize call argument names: `crates/engine/shamir-db/src/shamir_db/execute/core/function_invoker.rs` stores numeric keys `"0"`, `"1"`, … and an `args` list. A generated wrapper therefore supports two forms, with these exact rules:

* **Positional form:** numeric keys, when present, are authoritative. If `args` is also present it is redundant and ignored (including any equality comparison); this avoids NaN/non-reflexive-value mismatches. If there are no numeric keys, `args` supplies values. Numeric keys must be contiguous and exact arity. `args` reserved parameter name avoids wrapper collision. Mixing positional and named parameters rejects. Named form requires declared parameter names; optional parameters may be omitted. Unknown keys and duplicate MessagePack keys reject. The calling facade stores each positional argument under its numeric key and also copies the full argument list into `args` (`crates/engine/shamir-db/src/shamir_db/execute/core/function_invoker.rs:25-43`).

### Validator contract and operation envelopes

The validator's real adapter is `crates/engine/shamir-engine-validator/src/validator/execution/wasm_record_validator.rs`, not a database gateway: it materializes new/old records as QueryValue maps, substitutes `QueryValue::Null` for absent records, and invokes with params `record` and `old_record`. Deletion therefore has `record:null` and the previous value as `old_record`; insertion has a record and `old_record:null`. The language entry receives a typed projected record only when non-null; validators must declare nullable inputs (`record: { ... }?`, `old_record: { ... }?`) to handle insert/delete safely. Adapter fields such as real database `id` and other undeclared metadata are ignored during projection, while declared fields are checked; output remains typed, not dynamically exposed.

Opaque `Validation`, `Batch`, `Request`, and `Response` are rejected semantically when optional, fields, list elements or wire types; functions may use opaque values at their permitted stage/effect. Optional constructors permit only `T -> T?` and `null -> T?`; there is no numeric promotion. (overload selected by static checker): `accept() -> Validation`; `reject(field: string, code: string) -> Validation`; `reject_path(path: [string], code: string) -> Validation`; `record_error(code: string) -> Validation`; `with_error(value: Validation, field: string, code: string) -> Validation`; `with_record_error(value: Validation, code: string) -> Validation`; `stop(value: Validation) -> Validation`. The path form supports nested record fields; the one-field form is the one-segment shorthand. `accept` has no errors and `stop=false`; reject/record_error append one error and default stop=false; with_error/with_record_error append in order; stop preserves errors and sets stop=true. Calls with wrong types are compile errors. No raw list/map error representation is exposed.

Canonical result is msgpack `{ "errors": [ { "field": ["name"], "code": "name_required" } ], "stop": false }`; record-level error omits `field`. Empty errors accept; nonempty errors reject; stop halts subsequent validators. Exact shape agrees with SDK `Validation::into_value` in `crates/wasm/shamir-sdk/src/runtime/validation.rs` and decoder `crates/engine/shamir-engine-validator/src/validator/codecs/decode.rs` (which additionally accepts null, bare lists, string list items, and optional fields); compiler emits only the canonical shape.

## 4. Database stage and builtins

**Implementation status:** stage-2 direct procedure and typed builder intrinsics and checked stored-procedure `call` are implemented in source. PROC-2c stage 3 (A1–A7, B0–B3) scalar read references are implemented in source for the narrow `const` annotated-record/direct-reference read-equality or insert subset, with `T004`/`T007`/`T009`/`T010`. Production `compile` accepts the subset; `query_ref_field` lowers to a marker guarded by `when`, and every `db_execute` in a module containing references checks all response result entries: skipped results raise kind 2 with `batch reference did not resolve to the expected scalar`, while malformed shapes raise kind 3. The metadata is private; no public `QueryRef` API, engine DTO or ABI version change is introduced. Numeric requests use the sanctioned `db_execute` and dictionary imports (`db_dictionary`, `db_touch_fields`, `db_refresh`) beside the direct DB imports and `call_checked`; no named wire fallback remains in guest or host bindings. Verified on landing (#535): the end-to-end tests in `crates/engine/shamir-db/tests/functions/gateway/shamir_lang/scalar_refs/` (value flow, planner order, ACL, skipped references) and the host runtime tests in `crates/wasm/shamir-wasm-host/src/tests/runtime/lang/procedures/scalar_refs_runtime_tests.rs` (all guard kinds, malformed response shapes) passed the full CI matrix. Standalone `CompileOptions::default()` selects `Stage::Mvp`; the DB `FunctionSource::Shamir` create/check facade explicitly sets `Stage::Procedures` (`crates/engine/shamir-db/src/shamir_db/shamir_db/db/function/facade/source_gate.rs`, `facade/check.rs`).

` raise_error` is the sole MVP host import when an error path is reachable; no database or other capability imports are available. This design consistently uses kind 2 for checked arithmetic and unwrap errors, kind 3 for codec/output errors, kind 1 for explicit `throw`, and kind 4 for guest-detected host-contract failures; host-supplied traps propagate unchanged. OOM, invalid memory access and impossible invariants trap.

The host imports are exactly the signatures registered in `crates/wasm/shamir-wasm-host/src/wasm/wasm_function.rs` and implemented in `wasm/bindings/`:

| Import `(i32...) -> ...` in `shamir_host` | Wire payload and result | Language policy |
|---|---|---|
| `batch_put(i32,i32,i32,i32)->()` | UTF-8 key + msgpack value; synchronous | not exposed |
| `batch_get(i32,i32)->i64` | UTF-8 key; zero absent, otherwise packed msgpack value; async | not exposed |
| `global_set(i32,i32,i32,i32)->()` | UTF-8 key + msgpack value; synchronous | not exposed |
| `global_get(i32,i32)->i64` | UTF-8 key; zero absent, else packed value; async | not exposed |
| `call(i32,i32,i32,i32)->i64` | UTF-8 function name + msgpack parameter map; async | not exposed |
| `call_checked(i32,i32,i32,i32,i32,i32)->i64` | UTF-8 name + canonical expected signature + named MessagePack args; async | procedure call intrinsic |
| `db_get(i32,i32,i32,i32)->i64` | UTF-8 table + msgpack QueryValue key; zero missing, else packed record; async | stage 2 builtin |
| `db_insert(i32,i32,i32,i32)->i64` | UTF-8 table + msgpack QueryValue document; returns packed stored record; async | stage 2 builtin |
| `db_query(i32,i32,i32,i32)->i64` | UTF-8 table + optional msgpack QueryValue filter; zero filter length means no filter; result packed list; async | stage 2 builtin |
| `db_execute(i32,i32)->i64` | msgpack numeric BatchRequest -> packed BatchResponse bytes; async | stage 2 opaque builder API |
| `db_dictionary(i32,i32)->i64` | out window `(ptr,cap)` -> encoded `DictionarySnapshot` (`{1:BIN16 Inc, 2:watermark, 3:[[id,name]…]}`), async | guest field-name resolution |
| `db_touch_fields(i32,i32,i32,i32)->i64` | names blob (MessagePack array of names) + out window -> updated snapshot payload, async | guest field-name minting |
| `db_refresh(i64,i32,i32)->i64` | since watermark + out window -> snapshot delta payload, async | guest unknown-id refresh |
| `scalar_call(i32,i32,i32,i32)->i64` | canonical `folder/name` + MessagePack argument array -> packed MessagePack scalar; async | qualified builtins only |
| `raise_error(i32,i32,i32)->()` | kind, message pointer/length; terminal | generated wrapper/runtime only |
| `http_fetch(i32,i32)->i64` | msgpack request -> packed `[ok,payload]`; async; headers are pair lists `[name,value]` to preserve duplicates | not exposed |



Typed database builtins, no generic syntax:

| Builtin | Signature | Semantics |
|---|---|---|
| `db_get(table,key)` | `table:string`; key non-null scalar or scalar-valued predicate record (record fields may be optional scalars); required optional-record result context (`T010` if absent or invalid) | missing row null |
| `db_insert(table,document)` | document any statically typed wire record (nested records/lists allowed); required record result context (`T010` if absent or invalid) | returns stored record |
| `db_query(table,filter)` | filter null, scalar, scalar-field record, or optional scalar/scalar-field record; required list-of-record result context (`T010` if absent or invalid) | null means no filter |

#### Stage-2 intrinsic signatures and result descriptors

The following signatures use `Scalar`, `ScalarRecord`, and `Record` only as notation in this table; they are not grammar types or aliases available to source authors. `Scalar` is exactly the closed union `i32 | i64 | f64 | bool | string | bytes` (non-null; `null` is a separate filter case), and `ScalarRecord` is a structural record whose fields are each a `Scalar` or optional `Scalar`; a bare `null` is not a `ScalarRecord`. Builtin signatures are compiler intrinsic schemes resolved from actual argument types plus a required contextual result type; this is the sole polymorphic mechanism, with no generic syntax.

| Intrinsic | Exact typing rule |
|---|---|
| `db_get(table, key)` | `table:string`; key is a non-null `Scalar` or `ScalarRecord` (record fields may be optional scalars); required contextual optional-record result; absent/invalid shape is `T010` |
| `call(name, args)` | `name` is a compile-time string literal selecting an exact entry from the compiler's callable catalog; `args` is a named record with exactly the target's declared parameter names and types (nullable parameters are required); result type is exactly the declared target result type |
| `db_insert(table, document)` | document is a typed wire record (nested fields/lists allowed); required contextual record result; absent/invalid shape is `T010` |
| `db_query(table, filter)` | filter is null, `Scalar`, `ScalarRecord`, or optional `Scalar`/`ScalarRecord`; required contextual list-of-record result; absent/invalid shape is `T010` |
| `batch()` | `()->Batch` |
| `batch_tx()` | `()->Batch`; `transactional=true` follows the plan root to `db_execute` |
| `batch_id(batch,id)` | `(Batch,string)->Batch` |
| `batch_read(batch,alias,table,filter)` | `(Batch,string,string,Scalar|ScalarRecord|null)->Batch; no optional whole filter; record fields may be optional scalars` |
| `batch_insert(batch,alias,table,document)` | `(Batch,string,string,Record)->Batch` |
| `query_ref_field(plan,readAlias,index,field)` | Direct fields in a `const` local with an explicit record annotation, consumed once as the whole read-equality or insert value; `[n].field` literal path; same known plan root/history; statically typed non-null scalar sink among `i32`, `i64`, `f64`, `bool`, `string`, `bytes`. Existing diagnostics: `T004` arity/types, `T007` capability, `T009` invalid path/sink, `T010` unsupported context/provenance/use, `T012` non-literal producer alias. Production `compile` lowers the reference with a presence/type `when` guard (`string`, `bool`, `bytes`, `f64`, `int` for `i64`; `int` plus signed 32-bit bounds for `i32`). A post-execution response check is emitted module-wide for every `db_execute` in a module containing references. |
| `batch_update(batch,alias,table,predicate,set)` | `(Batch,string,string,Predicate,WireRecord)->Batch`; count-only update, non-empty non-null scalar equality predicate, non-empty `set` record, table `main` (PROC-2c stage 1) |
| `batch_delete(batch,alias,table,predicate)` | `(Batch,string,string,Predicate)->Batch`; count-only delete, same predicate rules (PROC-2c stage 1) |
| `request(batch)` | `(Batch)->Request`, supported read/insert/update/delete operations only |
| `db_execute(request)` | `(Request)->Response` |
| `response_rows(response,alias)` | `(Response,string)->[{...}]?`; required contextual optional-list-of-record result (`T010` if absent/invalid); no operation-kind check |
| `response_affected(response,alias)` | `(Response,string)->i64?`; reads `results[alias].stats.records_scanned` (the engine copies `WriteResult.affected` there): changed rows for update, removed rows for delete; a missing alias is null only under a valid `results` root, malformed or negative counts are kind 3 (PROC-2c stage 1) |
| `response_inserted(response,alias)` | `(Response,string)->[{...}]?`; required contextual optional-list-of-record result (`T010` if absent/invalid); no operation-kind check |
| `query_ref_field(plan,readAlias,index,field)` | Compiler intrinsic, not a source-level type signature. Checker support is limited to the preceding narrow subset; production lowering emits its marker and runtime guard. |

Table and alias arguments of the direct database, batch, mutation and response-projection intrinsics, the producer alias of `query_ref_field`, and the static `call` target must be a direct string literal (transparent grouping parentheses allowed); any other expression is rejected with `T012`.

```text
// Scalar read-reference source; production compile supports this checked subset.
@entry procedure scalar_refs(user_id: i64) -> null {
  const b0 = batch_read(batch(), "users", "users", { id: user_id });
  const row: { name: string } = { name: query_ref_field(b0, "users", 0, "name") };
  const b1 = batch_insert(b0, "audit", "audit", row);
  const response = db_execute(request(b1));
}
```

Each supported reference is lowered through the guest dictionary: `FieldIdOf` resolves the field name via `db_dictionary`/`db_touch_fields`, `QuerySlot` resolves the earlier read's alias to its operation slot, and the runtime builds the numeric `FilterValue::QueryRef` (`{8: {0: op, 1: [[Index], {Field: FieldId}]}}`) for the dependent filter or insert document. Its dependent operation carries a `when` presence/type guard for the expected scalar kind; `i32` also has inclusive signed 32-bit lower and upper bounds. A reference-bearing module checks every `db_execute` response across functions: it walks all `results` entries, and any `skipped: true` raises kind 2 with the stable message `batch reference did not resolve to the expected scalar`. Missing `results`, a non-map result entry, or a non-boolean `skipped` value raises kind 3. Engine pre-dispatch skipping and cascading data-flow skips make this check fail closed; they do not imply rollback—independent operations in a nontransactional batch may already have committed. Each invocation uses a fresh Store; no trap-cleanup guarantee is claimed. Under `batch_tx()`, a guarded reference skip is marked `abort_on_skip` and aborts the transaction before commit, as specified in `shamir-lang-atomic-execute.md`; this supersedes the nontransactional partial-commit caveat for that single execution only. Verified on landing (#535, #537) by the end-to-end and host runtime tests.

A context is supplied by an annotated local initializer, function return type, or enclosing typed binding for result-producing DB/projection intrinsics. For example, `let user: { id: i64, name: string }? = db_get("users", key);` and `let rows: [{ id: i64, name: string }] = db_query("users", null);` provide result contexts.

The exact result rules are contextual: direct `db_get(table,key)` yields an optional record, `db_insert(table,document)` a record, and `db_query(table,filter)` a list of records; both response projections yield an optional list of records. Missing context or a wrong result shape produces `T010` at the intrinsic call. `db_get` takes a non-null scalar or scalar-valued predicate record (fields may be optional scalars), never bare null. `db_query` takes null, a non-null scalar, a scalar-field record, or optional scalar/record; `Scalar` excludes null and `ScalarRecord` is a record whose fields are scalar or optional scalar. In contrast, `batch_read` accepts only statically null, non-null scalar, or scalar-field record; optional whole filters are rejected. Thus the direct query has an optional filter not available in the builder read. The generated guest `db_query` helper sends a zero-length filter for a null or runtime-null optional filter; the host interprets zero-length bytes as `None` (no filter), never as MessagePack nil. Nofilter means list of all records. If a selected record lacks a declared required field, has wrong scalar representation, or an optional/required boundary is incompatible, result decoding raises kind 3; extra fields are ignored. Predicate maps must contain scalar values only and are encoded in canonical key order. No other filter shape, arbitrary query expression, builder object, or dynamic result is accepted.

`db_execute` is not an arbitrary serialized object and cannot receive a Rust SDK builder object. It is staged as opaque language values `Batch`, `Request`, `Response` with explicit intrinsic subset:

The opaque query builder types are parameter-free source types with these exact intrinsic signatures:

```text
db_get(table, key) -> optional record   // key: non-null Scalar or ScalarRecord; result context required, otherwise T010
db_insert(table, document) -> record   // typed wire Record; result context required, otherwise T010
db_query(table, filter) -> [record]    // null | Scalar | ScalarRecord | optional Scalar/ScalarRecord; context required, otherwise T010
batch() -> Batch       // non-transactional root (default)
batch_tx() -> Batch    // transactional root; atomicity covers one db_execute only
batch_id(Batch, string) -> Batch
batch_read(Batch, string, string, Scalar | ScalarRecord | null) -> Batch  // optional whole filter not accepted
batch_insert(Batch, string, string, Record) -> Batch
request(Batch) -> Request
db_execute(Request) -> Response
response_rows(Response, string) -> [{...}]?  // contextual optional record-list; T010 if absent/invalid
response_inserted(Response, string) -> [{...}]?  // same projection/context rule
```

`Scalar` and `ScalarRecord` are metanotation from the preceding table and cannot be written as type names. Result descriptors for both response projections use the same contextual expected-type rule as direct DB builtins: the `Response` and alias are projected without remembering an operation kind; both use the same optional-list-of-record shape and an absent or invalid descriptor is `T010`. `request` passes the immutable typed plan through unchanged; alias uniqueness and the 50-operation cap are checked by the append helper. `db_execute` accepts only `Request`; it does not accept bytes, maps, BatchRequest-like records, or the Rust SDK builder value. Opaque types are never generic entry values or documents. Only read, insert, count-only update and count-only delete batch operations are supported (update/delete: PROC-2c stage 1, see `shamir-lang-call-refs-addendum.md` section 4). `query_ref_field` is a checker-supported intrinsic, not a source-declarable type signature; it yields a compile-time typed marker only in the annotated-const-record/direct-read-equality-or-insert subset in the preceding table. Its source form is illustrated in the source block above.

The language DB bridge is compiler-owned typed-plan lowering, not construction of a Rust SDK builder value or arbitrary raw BatchRequest maps/bytes. Native SDK `Batch` methods are `.query(alias, Query)` (not `.read`) and `.insert(alias, Insert)`; the compiler plan retains query operations in insertion order, permits at most 50 operations, and validates each appended alias as a unique ASCII identifier of 1–64 bytes (invalid or duplicate aliases raise kind 2). `batch_id` sets the request ID from the initial `0` to the trailing ASCII decimal-digit value of the supplied string (a string with no trailing digits reads as 0). The WASM runtime serializes the lowered typed builder representation as numeric MessagePack wire (`BatchRequest`/`BatchResponse`/DTOs keyed by unsigned integers and op slots; DVal documents use canonical `K(F)` BIN keys; returned rows are converted to language-visible field names through the guest dictionary). The oracle is native Rust builder construction followed by `to_msgpack` (numeric wire); direct raw-JSON construction is not an example or oracle. The direct `db_query`/`db_get` bridge remains the intentional exception: scalar/equality predicates use `QueryValue` for this WASM bridge.

### Qualified funclib builtins

A funclib function is called as `folder::name(args)` (`strings::lower(s)`; `null` is accepted as a folder although it is a keyword). The qualified form is the only form: there are no bare aliases, `len` and the other language primitives are unchanged, and a qualified name is not a value and never a literal table name (`T012`). The call is pure, so every entry kind and helper may use it.

The compiler's checked-in signature table (`SCALAR_SIGNATURES`, `sem/check/builtins/scalar/signature.rs`) is the whole callable set. The canonical registry name is the stable identity; no numeric builtin ids exist.

| Call | Arguments | Result |
|---|---|---|
| `strings::byte_length(s)` | `string` | `i64`, the UTF-8 byte length |
| `strings::length(s)` | `string` | `i64`, the code points |
| `strings::contains(s, needle)`, `starts_with`, `ends_with` | `string`, `string` | `bool` |
| `strings::index_of(s, needle)` | `string`, `string` | `i64`, the code point position, or `-1` |
| `strings::lower(s)`, `upper` | `string` | `string`, at most 1 MiB |
| `strings::trim(s)`, `ltrim`, `rtrim`, `reverse` | `string` | `string` |
| `strings::substring(s, start, len)` | `string`, `i64`, `i64` | `string`; a negative argument is kind 2 |
| `strings::concat(a, ...)` | one or more `string` | `string`, at most 1 MiB |
| `strings::replace(s, from, to)` | three `string` | `string`, at most 1 MiB; an empty `from` matches between every two code points |
| `strings::split(s, sep)` | `string`, `string` | `[string]`, at most 100,000 pieces; an empty `sep` is kind 2 |
| `strings::repeat(s, n)` | `string`, `i64` | `string`, at most 1 MiB; negative `n` is kind 2 |
| `strings::pad_left(s, width, pad)`, `pad_right` | `string`, `i64`, `string` | `string`, at most 1 MiB; `width` counts code points; `pad` must be one code point |
| `validate::is_email(s)`, `is_url`, `is_uuid`, `is_ipv4`, `is_phone` | `string` | `bool` |
| `math::abs(a)`, `neg`, `sign` | `i64` | `i64`; `abs` and `neg` of the minimum are kind 2 |
| `math::mod(a, b)` | `i64`, `i64` | `i64`, the remainder with the sign of `a`; `b = 0` is kind 2; `mod(MIN, -1)` is 0 (the operator `%` raises there) |
| `math::ceil(x)`, `floor`, `trunc`, `round` | `f64` | `i64`; `round` takes halves away from zero; a result outside `i64` is kind 2 |
| `math::sqrt(x)` | `f64` | `f64`; a negative `x` is kind 2 |
| `math::min(a, ...)`, `max` | one or more of one type, `i64` or `f64` | that type, one of the arguments |
| `math::clamp(x, lo, hi)` | three of one type, `i64` or `f64` | that type; `lo > hi` is kind 2 |
| `math::between(x, lo, hi)` | three of one type, `i64` or `f64` | `bool`, bounds included; `lo > hi` is kind 2 |

**Math rules.** The registry computes in decimals; the language has none, so a decimal result is turned into the declared `i64` or `f64` only when that keeps its value, and the call is refused (`out_of_range`) otherwise.

* Determinism. Enabled: decimal and integer arithmetic, `compare` (exact over floats) and `sqrt`, which IEEE 754 requires to be correctly rounded. `pow`, `exp`, `ln` and `log` call the platform math library, whose precision Rust does not specify, so they stay staged although the registry flags them deterministic.
* Exactness. A decimal holds 28 places, so funclib keeps a nonzero float result below `1e-11` in magnitude as a float (`sqrt` of a tiny argument among them), and `floor` and `ceil` keep the sign of an argument whose decimal form is zero. `abs`, `neg` and `sign` take only `i64` here: for floats use `x < 0.0 ? -x : x` and comparisons.
* NaN and infinities never cross the ABI: the guest encoder rejects them with kind 3 (`guest codec: nonfin`) and the host refuses them in a hand-written module. Negative zero travels as zero.
* Numeric type. `i64` or `f64` is chosen by the first argument (another type is `T003`); the others must match it, with no implicit conversion. `round` with decimal places and `log` with a base are not available.
* Bounded results. Each answer is one number or one boolean.


The five `validate` predicates match a fixed internal pattern with a linear-time engine over at most 1 MiB, so their work is bounded and their answer depends only on the input. The exclusion of regular expressions covers patterns supplied by the caller: `validate::matches` and the `strings` regex family take one and stay excluded.

Arguments are non-optional and never converted: a `T?` value must be unwrapped first (`unwrap` raises kind 2 on null), and the host refuses a nil argument of a hand-written module with kind 2 `null_argument`. No enabled function takes a `bool`; the kind exists in the ABI and both checkers. A variadic builtin (`strings::concat`, `math::min`, `math::max`) takes its fixed parameters and any number more of the last kind.

Diagnostics: unknown folder or name `N001`; a registered name that is not enabled `N003`, with the reason from the ledger; wrong argument count `T004`; wrong argument type `T001` or `T002`; a numeric builtin given neither `i64` nor `f64` `T003`; a qualified name that is not called `T004`.

**Ledger.** `SCALAR_LEDGER` (`sem/check/builtins/scalar/ledger.rs`) lists every other registry name as staged or excluded with a reason. A host test fails on a registry name in neither table, on a listed name the registry lacks, on an enabled entry whose arity or purity flags differ, and on an impure or nondeterministic function that is not excluded. Staged: `math::pow`, `exp`, `ln`, `log`, the civil-calendar part of `datetime`, `null`, `arrays`, `cast`, the other non-regex `validate`, `encode`, `object`, most of `text`. Excluded: regular expressions, `datetime::now`/`age`, `gen`, `crypto`, `value_nav`, the `text` similarity functions.

**What each staged function waits for.** One row per registry name the ledger stages.

| Function | Waits for |
|---|---|
| `math::pow` | a platform-independent implementation: it calls the platform math library |
| `math::exp` | a platform-independent implementation: it calls the platform math library |
| `math::ln` | a platform-independent implementation: it calls the platform math library |
| `math::log` | a platform-independent implementation: it calls the platform math library |
| `datetime::to_epoch_s` | the civil calendar wave: a signature over `i64` epoch milliseconds |
| `datetime::to_epoch_ms` | the civil calendar wave: a signature over `i64` epoch milliseconds |
| `datetime::from_epoch_ms` | the civil calendar wave: a signature over `i64` epoch milliseconds |
| `datetime::from_epoch_s` | the civil calendar wave: a signature over `i64` epoch milliseconds and its overflow refusal |
| `datetime::parse_rfc3339` | the civil calendar wave: a signature over `i64` epoch milliseconds and a review of the accepted forms |
| `datetime::format_rfc3339` | the civil calendar wave: a signature over `i64` epoch milliseconds and a result bound |
| `datetime::parse` | a work bound for a caller-supplied `strftime` pattern |
| `datetime::format` | an output bound for a caller-supplied `strftime` pattern |
| `datetime::year` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::month` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::day` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::hour` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::minute` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::second` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::weekday` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::is_weekend` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::add_secs` | the civil calendar wave: a signature over `i64` epoch milliseconds and the overflow rules |
| `datetime::add_days` | the civil calendar wave: a signature over `i64` epoch milliseconds and the overflow rules |
| `datetime::diff_secs` | the civil calendar wave: a signature over `i64` epoch milliseconds and the rounding rule |
| `datetime::start_of_day` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::start_of_week` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::start_of_month` | the civil calendar wave: a signature over `i64` epoch milliseconds and the year range |
| `datetime::truncate` | the civil calendar wave: a signature over `i64` epoch milliseconds and the set of unit names |
| `null::coalesce` | optional parameters (`T?`) in signatures, variadic |
| `null::if_null` | optional parameters (`T?`) in signatures |
| `null::nullif` | an optional result and the meaning of equality across types |
| `null::is_null` | nothing to add: the language has `is_null`; to be excluded or aliased |
| `arrays::length` | a decision: the language has `len` |
| `arrays::get` | a decision: the language has `a[i]` |
| `arrays::slice` | a decision: the language has the builtin of the same name |
| `arrays::sort` | a decision: the language has the builtin of the same name |
| `arrays::sort_desc` | list parameters in the ABI (today `reverse(sort(a))`) |
| `arrays::contains` | list parameters and an equality rule that matches `==` |
| `arrays::index_of` | list parameters and an equality rule that matches `==` |
| `arrays::distinct` | list parameters and an equality rule that matches `==` |
| `arrays::first` | list parameters and a generic element type; an empty list is an error |
| `arrays::last` | list parameters and a generic element type; an empty list is an error |
| `arrays::flatten` | nested list parameters and a generic element type |
| `arrays::join` | a `[string]` parameter and an output bound |
| `arrays::sum` | list parameters and a numeric result for a decimal |
| `arrays::avg` | list parameters and a numeric result for a decimal |
| `arrays::min` | list parameters (today `fold` with `math::min`) |
| `arrays::max` | list parameters (today `fold` with `math::min`) |
| `cast::to_int` | the conversion review: accepted source types and text forms |
| `cast::to_bool` | the conversion review: accepted source types and text forms |
| `cast::parse_int` | the conversion review: accepted text forms and range |
| `cast::to_float` | a float form of a decimal result that keeps its value |
| `cast::to_dec` | a float form of a decimal result that keeps its value |
| `cast::parse_float` | a float form of a decimal result that keeps its value |
| `cast::to_string` | the conversion review: the text form of each type |
| `cast::try_cast` | a result type that does not depend on a run-time string |
| `validate::is_ipv6` | a review of accepted forms and work bound |
| `validate::luhn` | a review of accepted forms and work bound |
| `validate::in_range` | a numeric signature and the decimal exactness rule |
| `validate::is_json` | a bound on JSON nesting and parse work |
| `validate::is_empty` | parameters of more than one type |
| `validate::len_between` | a review of its bound errors |
| `encode::base64_enc` | a `bytes` parameter and an output ratio bound |
| `encode::base64url_enc` | a `bytes` parameter and an output ratio bound |
| `encode::hex_enc` | a `bytes` parameter and an output ratio bound |
| `encode::base32_enc` | a `bytes` parameter and an output ratio bound |
| `encode::base64_dec` | a `bytes` result in the ABI |
| `encode::base64url_dec` | a `bytes` result in the ABI |
| `encode::hex_dec` | a `bytes` result in the ABI |
| `encode::base32_dec` | a `bytes` result in the ABI |
| `encode::url_encode` | an output amplification bound |
| `encode::html_escape` | an output amplification bound |
| `encode::json_escape` | an output amplification bound |
| `encode::url_decode` | a review of malformed input |
| `encode::to_json` | a parameter of any type and an output bound |
| `encode::parse_json` | a typed result: the language has no dynamic value |
| `object::keys` | nothing to add: the language has `keys`; to be excluded or aliased |
| `object::values` | a result type for record values of different types |
| `object::entries` | a result type for record values of different types |
| `object::has_key` | a record parameter |
| `object::get_path` | a typed navigation model |
| `object::merge` | a static rule for the record type of the result |
| `object::pick` | a static rule for the record type of the result |
| `object::omit` | a static rule for the record type of the result |
| `text::normalize_nfc` | a fuel model and an expansion bound |
| `text::normalize_nfkc` | a fuel model and an expansion bound |
| `text::slugify` | a fuel model and an output bound |
| `text::word_count` | a fuel model |
| `text::truncate_ellipsis` | a signature review of its length rule |

**ABI.** `shamir_host.scalar_call(name_ptr, name_len, args_ptr, args_len) -> i64` is imported only by a module that calls a qualified builtin; admission checks that exact signature.

* Name: the canonical UTF-8 `folder/name`, at most 64 bytes.
* Arguments: one MessagePack array, at most 1 MiB, with exactly the declared count (for a variadic builtin at least that many, at most 100,000) of `str`, integer (any width that fits `i64`), finite float64 or `bool` values, and no trailing bytes; the numbers of one `min`, `max`, `clamp` or `between` call are all integers or all floats. The guest encodes it in the shared argument buffer; a longer list is the encoder's kind-3 error.
* Result: `(ptr << 32) | len` of one MessagePack `str`, integer, float64, `bool` or array of `str` written through `shamir_alloc`; never zero. The guest decodes it and checks its type (kind 3 on a mismatch).
* Errors: a refusal by the host or by the function is `guest invalid argument: <name>: <code>`, the kind-2 form, with a funclib code (`arity`, `type_mismatch`, `out_of_range`, `decode_failed`, `unknown_function`) or `null_argument`. A name outside the allowlist is reported as `scalar_call: unknown_function`. Pointers or lengths outside the limits are a compute error prefixed `scalar_call:`.
* Fuel: the host takes `100 + args_len` before reading the arguments and the result bound before running the function: the exact result length for `concat`, `repeat`, `replace` and padding; the input length for the trims, `reverse` and `substring`; twice it for `lower`, three times for `upper`; the pieces and their headers for `split`; 9 for a number and 1 for a boolean. A result that cannot fit its ceiling is refused (`out_of_range`) before it is built. Not enough fuel is the ordinary fuel-exhaustion failure.

The host (`shamir-wasm-host`, `builtin/scalar_call/`) keeps its own allowlist over `static_builtin()` and checks name, lengths, encoding, arity, argument types, registry purity and the result type itself; it trusts nothing the compiler checked.

### Typed builder plan semantics

`batch_read` lowers to `Query::from(table)` and applies `.where_eq` for each static field in sorted-key order. Every predicate-record field, including a null-valued field, adds equality on that field; only a null whole filter means no filter. A null whole filter adds none. An empty predicate record therefore matches all records; `db_get` selects the first match. Typed `db_get` rejects a null chosen key. Scalar record fields may be null and encode nil equality; scalar-non-null typing disambiguates a non-null scalar key from a predicate record. `batch_insert` lowers to `Insert::into(table).row(document)`, exactly one row per operation. `request` passes the immutable typed plan through unchanged; alias uniqueness and the 50-operation cap are checked by the append helper; `db_execute` accepts only that `Request`, never raw bytes. `query_ref_field` supports only direct literal `[n].field` references to earlier reads inside the same known plan, placed in the eligible `const` annotated record and read-equality/insert sink subset in the intrinsic table. The generated guard makes a missing, null, wrong-kind, or out-of-range `i32` value skip its dependent operation before dispatch; the module-wide response check turns skipped or cascaded-skipped entries into kind 2. Unsupported shapes include nested batches, DDL, whole-row/list/column/nested-path references, write-produced references, update/delete references, and `batch_after`; other unsupported operations remain unavailable. Transactionality is selected only at the plan root by `batch()` or `batch_tx()`, not by a per-operation flag. Direct builtins use the host-context repository; builder `Query::from(table)` and `Insert::into(table)` use the explicit/default `main` table reference, not ambient repository context.

`db_execute` sets `CONTEXT_KEEP_ORDER_OFFSET` to 1 around the shared encoder call and resets it to 0 afterward (`crates/wasm/shamir-lang/src/back/emit/support/db/core.rs`). This preserves the `queries` aliases in builder-call order. Before dispatch the guest dictionary (`db_dictionary`/`db_touch_fields`/`db_refresh`) resolves every language field name to its numeric FieldId, and the request is numeric `BatchRequest` wire (unsigned integer keys/slots); the guest and the host binding accept only numeric wire, with no named request form. The host test `queries_keep_the_insertion_order_of_the_builder_calls` compares guest request values, typed DTO/query order, and bytes with native `shamir_query_builder::batch::Batch` (`crates/wasm/shamir-wasm-host/src/tests/runtime/lang/batch_tests.rs:151-192,355-391`); the real-gateway test `independent_queries_run_in_the_order_the_procedure_added_them` checks execution order (`crates/engine/shamir-db/tests/functions/gateway/shamir_lang/procedure_e2e.rs:119-140`).

### Exact DTO mapping

`BatchRequest` is numeric only: members `0` id, `2` transactional, `7` queries keyed by unsigned op slots, `8` return_all and `10` limits; `id` is 0 until `batch_id` sets it, `transactional` is `false` unless the plan root is `batch_tx()`, queries preserve builder insertion order, `return_all` is `true` and limits are the defaults. Optional members (`3` isolation, `4` durability, `5` index_visibility, `6` visibility_wait, `9` return_only, `13` scopes) are omitted; `scopes` is filled by the gateway facade from the invocation repository. Members `1` (`name`), `11` (`interner_epochs`) and `12` (`result_encoding`) are retired tombstones and are never emitted or accepted. DTO definition and serialization: `crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs`.

`BatchLimits` numeric members `0..=9` in declaration order are `max_queries=50`, `max_dependency_depth=10`, `max_execution_time_secs=30`, `max_result_size=10485760`, `max_nesting_depth=4`, `max_iterations=1000`, `max_total_queries=10000`, `max_total_work=1000000`, `max_page_size=100000`, `max_offset=1000000`. Each `QueryEntry` serializes `0` op, `1` return_result=true, optional `3` when (omitted when None) and `4` abort_on_skip (omitted unless true; set for transactional guarded operations); `2` after is omitted when empty. These DTO fields/defaults remain as declared; only the implemented language subset restricts operations.

A read operation serializes `TableRef` as the bare table string for the default `main` repository, `select` as `{0: [0], 1: false}` (`SelectItem::All` numeric 0), and the optional `where` equality filter at member `2`; default `group_by`, `order_by`, pagination, `count_total`, temporal, `with_version` and `explain` are omitted. An insert serializes `insert_into` as the bare table string and `records_idmsgpack` at member `2` as a one-element list of one BIN DVal document; `select`/`on_conflict` are omitted. An update serializes `update` (`0`), optional `where` (`1`) and normalized `set` DVal (`2`); a delete serializes `delete_from` (`0`) and required `where` (`1`). DVal maps use canonical shortest-width little-endian `K(F)` BIN keys (`1/2/4/8` bytes, nonzero canonical id); write-executable `FilterValue` markers are pre-encoded EXT type +1 payloads.

The equality filter is built at runtime as the numeric `Filter` representation (`Filter::Eq` = `{0: {0: IdPath array of FieldIds, 1: FilterValue}}`, `Filter::And` = `{19: {0: [filters]}}`, comparisons via `Filter::ValueCompare` `{23: {0: left, 1: cmp, 2: right}}`); it is not serialized directly from raw user data. `FilterValue` scalars/lists are wrapped as `{1:bool}`, `{2:i64}`, `{3:f64}`, `{4:BIN}`, `{5:str}`, `{6:[values]}`, null is bare `0`, and prebuilt dynamic-map markers (e.g. `QueryRef` `{8: {0: op, 1: steps}}`, `FnCall` `{9: {0: call}}`) pass through. Response projection returns null for a missing alias. A present response alias is decoded without tracking an operation kind: `response_rows` and `response_inserted` share the same result walk/helper and contextual record projection. Numeric response rows are tag-22 `{0: BIN DVal map}` documents decoded in document key mode (canonical `K(F)` BIN keys, duplicates rejected), converted to language-visible field names through the guest dictionary (an unknown id triggers one `db_refresh`), and then projected; tag 23/24 rows and malformed shapes raise kind 3. Missing alias returns null; a present alias projects the `records` list. Present malformed shapes or missing required fields raise kind 3; unsupported binary-ID rows reject. `result_encoding="name"` is not a wire member. Missing root `results` raises kind 3, never null. All typed DB builtins retain native gateway authorization. Direct calls and plans rooted in `batch()` (`transactional=false`) do not promise atomicity: a write may commit before result decoding fails, with no automatic rollback or retry. A plan rooted in `batch_tx()` is atomic only within its one `db_execute`; it does not extend across calls or direct DB builtins. Its isolation is Snapshot, with last-writer-wins concurrent writes; a timeout is not proof of rollback.

## 5. Guest runtime: first implementation milestone

**Decision:** implement runtime design before lexer/parser. Use a monotonic per-instance bump arena that never resets or frees until Store teardown. The host creates a fresh Store per call and destroys its linear memory on success, error, and cancellation (`wasm_function.rs`, AccountedStore lifecycle); per-call reset is unsafe because host imports may suspend and re-enter guest `shamir_alloc`. Re-entry is safe because allocator state is monotonic, no live allocation is invalidated, and allocator invokes no host imports. Host allocates input before `shamir_call`; all response allocations, final output and error scratch stay valid until instance teardown. A second `shamir_call` on the same instance is rejected; `shamir_alloc` remains allowed while call is active.

### Linear memory layout and allocation

Page size is 65,536 bytes. Address layout is fixed: guard `[0,64)`; error scratch `[64,1088)`; static data begins at 1088 and ends at `1088+S`, with `S <= 4 MiB`; workspace begins at `align8(1088+S)` and occupies `65,536 + cell_bytes` bytes, where `cell_bytes` covers decoder cell slots (`caps.cells * 16`), the encoder sort window (`caps.entries * 4`), and 16-byte reject scratch; heap begins at `align8(workspace_end)`. Minimum pages are `ceil((heap_base+65,536)/65,536)`; maximum is 1,024 pages (64 MiB), within host Store limits. memory.grow receives DELTA (target pages minus current pages), not total required pages. Every offset/length uses checked u64 before narrowing; ABI pointers/lengths are nonnegative i32 and ranges end at or below 2^31. `shamir_alloc(0)` returns a stable aligned address (the heap base); positive allocations align to 8 bytes. Publish the bump pointer only after successful growth. Allocation has no imports and is safe during serialized host-import re-entry.

There is no shadow stack: Wasm call frames are managed by the engine. The compiler uses a separate fixed 8 MiB native compiler-worker stack. Globals are only `heap_next` and `call_state`; cached heap end is refreshed from current memory size on each allocation. Host code must reacquire memory slices after guest calls/imports; no slice is retained across possible memory growth. Monotonic allocation means alignment padding only (no external fragmentation), but short-lived allocations survive for the whole call; fresh Store teardown reclaims all memory, so no leak across calls.

Runtime code budget: assembled code section <=64 KiB (`B001`, `back/emit/module.rs`); this is not a 64 KiB whole-module cap. The independent runtime-body budget is `max_runtime_bytes=64 KiB`; each function body is separately bounded by `max_function_body_bytes=1 MiB`; whole compiler output is capped at `max_output_bytes=8 MiB` (`api/options.rs`). Literal plus metadata static data together <=4 MiB (not 4 MiB plus metadata); admission data-segment bytes are separately capped at 4 MiB. Runtime helper emission remains dependency-based: mark ABI decoder, encoder, allocator, error raiser, operation imports, equality/ordering helpers reachable from generated functions; walk dependency graph in stable topological order; emit each marked helper once. On cycles in helper dependency metadata, compiler internal error. No WAT bytecode template is embedded: helper instructions are emitted via `wasm-encoder` functions, pinned at `=0.254.2` to match `wasmparser = 0.254.2` in admission.

### Values and layouts

Each cell uses stable tag numbers: 0 unused, 1 null, 2 bool, 3 i32, 4 i64, 5 f64, 6 string, 7 bytes, 8 list, 9 typed record, 10 pre-encoded executable FilterValue operand cell (runtime codec tag 10), 11 Batch, 12 Request, 13 Response, 14 internal dynamic map. Layout is 16 bytes: tag u32, auxiliary u32, payload u64. List payload is vector offset, auxiliary count; element descriptors live in compiler static metadata. Record payload is vector offset, auxiliary field count; descriptor (type id plus ordinary user-record field names/types in canonical name-sorted UTF-8 order; built-in `BatchRequest` and entry-template descriptors use wire-declaration order) is in static metadata, with payload low u32 offset/high u32 type id. Strings/bytes payload offset, auxiliary byte length; unused high bits zero. Optional is null tag or underlying cell; vectors immutable and never move. Lists may contain heterogeneous internal decoder cells; typed projection checks each item. Equality uses statically known types; runtime values do not infer types from user data.

### Codec contract

Decoder and encoder operate iteratively, not via recursive calls, with explicit frame stack and maximum nesting depth 32 matching the SDK value codec. The envelope itself counts as a container; depth check occurs before pushing any frame. Supported MessagePack values are nil, bool, signed/unsigned integer, f32/f64, str, bin, array and maps whose keys follow the context key mode (`CONTEXT_KEY_MODE_OFFSET`): RECORD mode admits only string keys, PROTOCOL mode only unsigned integer keys (signed markers reject at the opcode level even when mathematically positive), DOCUMENT mode only canonical `K(F)` BIN keys (nonzero little-endian field id in the minimal 1/2/4/8-byte width); payload values of any supported class stay accepted in every mode, BIN keys reject outside DOCUMENT mode, and duplicate keys reject in every mode (integers by numeric value across widths). f32 promotes exactly to f64. Positive integer values up to i64 max decode as signed i64; larger u64 reject (stricter than SDK's conversion to decimal string). Float-to-integer coercion is never performed. Extension/fixext, timestamp extensions, reserved marker, invalid UTF-8, keys outside the context grammar, duplicate keys, truncated values, trailing bytes after root, malformed lengths, and nested depth >32 reject as codec errors. Container counts and byte lengths are checked against limits before any allocation; no allocate-then-check. Decoding internal tagged cells does not expose dynamic public values.

**Decision:** use one shared iterative encoder for all values, selecting canonical map-key order by default and preserving dynamic-map insertion order only when a caller sets the keep-order flag around encoding: `db_execute` sets it for the `BatchRequest` encode, `emit_encode_cell` sets it for DVal document/marker encoding, and the M1 wrapper keeps `key_mode != RECORD` input order; each resets it immediately afterward. Ordinary user-record fields encode in canonical name-sorted UTF-8 order, matching their descriptors; built-in `BatchRequest` and entry-template DTO fields encode in wire-declaration order, and numeric `K(F)` document maps encode in normalized field order. Thus the `Request` DTO fields follow the fixed declaration order of section 4 and its `queries` aliases preserve builder insertion order; there are not two encoders or a separate DTO routine. Both shortest integer width and deterministic arrays apply; finite f64 uses float64 and normalizes negative zero. Non-finite output is kind 3. Strings use str, bytes use bin; pre-encoded executable operands (cell tag 10) emit the shortest EXT wrapper with type +1. Codec caps: depth 32 including envelope, 1,000,000 total cells, 100,000 entries per container, 1 MiB per string/bin, 8 MiB input and output, 64 KiB cumulative map-key bytes. At most 100,000 containers; cell budget accommodates both key and value cells for 100,000 map entries. Runtime decoder frames use a 64 KiB workspace reservation; cell slots, encoder sort window, and reject scratch additionally contribute to workspace size below the heap base (section 5 `layout.rs`). Duplicate-key detection is iterative linear scanning and charges guest execution fuel, not compiler fuel. Internal dynamic maps use tag 14 with payload pointer to `{keyCell,valueCell}` pairs and auxiliary count; typed record tag 9 stores low-32-bit pointer plus high-32-bit type descriptor. Decoding a dynamic map (tag 14) into a declared record projects to typed record (tag 9); tag 14 is internal and never public/wire output. Container counts and lengths are checked before allocation.

### Error bridge

Generated `raise_error(kind,ptr,len)` uses existing host import exactly, with kinds 1=user, 2=invalid argument, 3=codec, 4=host. Error UTF-8 is decoded lossily; invalid sequences and control scalars are replaced by U+FFFD; host message cap is 1,024 bytes with `[truncated]` marker when possible (`crates/wasm/shamir-wasm-host/src/wasm/bindings/raise.rs`). Invalid pointer/length, pointer arithmetic overflow, OOM, allocator exhaustion, or impossible runtime invariants trap; host imports may terminate with host-supplied traps; kind 4 is reserved for guest-detected host-contract failures; terminal call has `unreachable` fallback. Explicit `throw string` raises kind 1. Checked arithmetic errors use kind 2, codec errors kind 3.

Each helper parameter/result lowers to one Wasm value: i32/bool to i32, i64 to i64, f64 to f64, and optional/aggregate/opaque values to i32 cell offsets. IR uses typed virtual locals, explicit basic blocks and terminators (branch, conditional branch, return); structured source loops retain region IDs so the emitter can select br/br_if depths without unstructured jumps. Checked arithmetic is explicit in IR; lowering cannot silently replace it with wrapping Wasm arithmetic. IR and AST nodes live in flat arenas. Calls use lexical symbol indices, and the emitter allocates types/imports/functions/globals/data in stable index order.



## 6. Compiler architecture, API, tree, and host orchestration

**Decision:** `shamir-lang` is a runtime-free compiler crate. Its exact production dependencies are `shamir-wasm-admission`, `wasm-encoder = "=0.254.2"`, and `thiserror = "2.0"`; exact dev dependencies are `wat = "=1.254.2"`, `wasmparser = "=0.254.2"`, and `wasmprinter = "=0.254.2"` (`crates/wasm/shamir-lang/Cargo.toml`). The purity guard is a test, not a rust-guard rule: `api/tests/purity_tests.rs` walks the production `.rs` files (excluding the `tests` and `testsupport` directories) and scans them with the token-based scanner in `api/tests/purity_scanner.rs`, which skips comments, strings and raw strings. It rejects aliases of `std`/`core`/`alloc` (`use std as s`, `use std::{self as s}`, `use ::std as s`), every `extern crate`, the forbidden modules `process`, `fs`, `net`, `env` and `thread` under any import spelling (full path, grouped, renamed, glob, absolute), `Command::new`, and the `env!`/`option_env!` macros; one negative test per bypass family feeds a synthetic source to the scanner. The source-scan deviation from the structural rust-guard rule is implemented as token-scanner tests, not a rust-guard rule. The dependency-name test inspects only `[dependencies]` and checks names (not version pins); it excludes target-specific/build dependencies and does not inspect dependency re-exports (`api/tests/purity_tests.rs:69-86`).

`CompileOptions` contains `stage: Stage` (standalone default `Stage::Mvp`; the DB Shamir create/check facade explicitly selects implemented `Stage::Procedures`), named `CompileLimits`, and admission limits. Effective compiler limits are clamped to hard ceilings and any lower positive options; zero is rejected in production (`cfg!(test)` allows zero to exercise rejection). `ModuleReport` remains unchanged. `CompiledModule` is `{ wasm: Vec<u8>, report: ModuleReport, signature: Option<Vec<u8>> }`. `Span` byte ranges are half-open; line and Unicode-scalar columns are 1-based, and CRLF counts as one newline. Pipeline: lex, parse flat AST, resolve, effect/type/flow analysis, typed IR, emit, then `admit_module(&wasm, &AdmissionPolicy::Admission(options.admission))`. Compiler callbacks are pure; tier selection never changes emitted bytes.

`compile(source: &str, options: &CompileOptions) -> Result<CompiledModule, CompileError>` is the source compiler entry exported by `lib.rs` (which also re-exports runtime APIs). `CompileOptions { stage: Stage, limits: CompileLimits, admission: AdmissionLimits, callable_catalog: BTreeMap<String, Vec<u8>> }`. `CompiledModule { wasm: Vec<u8>, report: ModuleReport, signature: Option<Vec<u8>> }`. `CompileError` variants are `Diagnostics(Vec<Diagnostic>)`, `Admission(AdmissionError)`, `LimitExceeded { code: &'static str, span: Span, limit: u64, observed: u64 }`, and `InternalInvariant(String)`. `Diagnostic { code: &'static str, message: String, primary: Span, related: Option<RelatedSpan> }`; `RelatedSpan { span: Span, message: String }`; `Span { start_byte: u32, end_byte: u32, start: Position, end: Position }`; `Position { line: u32, column: u32 }`. Positions are 1-based Unicode-scalar columns; byte spans are half-open. `CompiledModule` is defined in `api/compile.rs`; the remaining public types live in their owning API files; api/mod.rs and lib.rs re-export the surface.
The host service accepts `engine: Arc<WasmEngine>, source: String, options: CompileOptions, limits: WasmLimits, mode: TierMode`; create returns `(WasmFunction, Vec<u8>, ModuleReport, Option<Vec<u8>>)` (the final item is the optional procedure signature) and check returns `ModuleReport`. Both validate limits and run through the single shared engine compile gate. The service sets `options.admission` from the engine's admission limits before compiler self-admission; create performs host admission and constructs the function ungated under that same service gate, while check runs its uncached tier-specific check without persistence. The one permit remains held until the fixed 8 MiB worker exits. Admission timeout starts after permit grant, rejects on expiry, and does not cancel the worker; the default Admission compile-time cap is 10 seconds (`crates/wasm/shamir-wasm-admission/src/types/limits.rs:62-85`). `AdmissionPolicy::Load` remains distinct and has no Admission timeout/caps. Check tier selection is exact: `Now` uses uncached Cranelift; `Auto` tries the fast tier when available and falls back to uncached Cranelift if fast compilation fails or the fast engine is unavailable; `Never` uses the fast tier when available, and a fast-tier compilation failure is an error without fallback; if the fast engine is unavailable, it uses uncached Cranelift (`crates/wasm/shamir-wasm-host/src/wasm/admission/gate/check.rs:51-74`).
The host public factories are `create_shamir_source(engine: Arc<WasmEngine>, source: String, options: CompileOptions, limits: WasmLimits, mode: TierMode) -> FnResult<(WasmFunction, Vec<u8>, ModuleReport, Option<Vec<u8>>)>` and `check_shamir_source(engine: Arc<WasmEngine>, source: String, options: CompileOptions, limits: WasmLimits, mode: TierMode) -> FnResult<ModuleReport>`. Both use one gate permit; check persists nothing and uses uncached tier-specific compilation. `shamir-wasm-host` has a normal non-optional `shamir-lang` dependency; this is not a feature-gated compiler dependency.

There is exactly one owned compile permit, acquired before launching the actual fixed 8 MiB `std::thread` worker. The gate begins its admission timeout after permit grant; timeout rejects the request but cannot cancel the worker, and the permit remains held until the worker exits. The service performs compiler self-admission and host admission under the same engine-derived policy, then uses an ungated admitted constructor, avoiding nested gates. The check path runs its uncached tier-specific check in the same single-gate service path. `run_gated_compile` is `pub(in crate::wasm)` and `WasmEngine::compile_permits` is `pub(crate)`. Stack size is not isolation: catch_unwind cannot protect stack overflow. Depth limits and flat arenas are real bounds.

The tree below is the original design's illustrative ownership layout, not a current file inventory. The implementation lives at `crates/wasm/shamir-lang/`; at the crate root, `back` is private, while `api`, `front`, and `sem` are `pub` with `#[doc(hidden)]`. `testsupport` is `pub` with `#[doc(hidden)]`, gated behind the `testsupport` Cargo feature, not `cfg(test)`, because the host crate consumes it through a dev-dependency. Imports live in file headers, never local `use` blocks; no new allow attributes; implementation stays with owning modules.

```text
crates/wasm/shamir-lang/
├── Cargo.toml
└── src/ [6]
    ├── lib.rs
    ├── api/ [7]
    │   ├── mod.rs
    │   ├── compile.rs
    │   ├── options.rs
    │   ├── compiled_module.rs
    │   ├── error.rs
    │   ├── diagnostic.rs
    │   └── span.rs
    ├── front/ [4]
    │   ├── mod.rs
    │   ├── lexer/ [4]
    │   │   ├── mod.rs
    │   │   ├── token.rs
    │   │   ├── scan.rs
    │   │   └── tests/ [2]
    │   │       ├── mod.rs
    │   │       └── lexical_tests.rs
    │   ├── parser/ [3]
    │   │   ├── mod.rs
    │   │   ├── parse.rs
    │   │   └── tests/ [2]
    │   │       ├── mod.rs
    │   │       └── parse_tests.rs
    │   └── ast/ [3]
    │       ├── mod.rs
    │       ├── node.rs
    │       └── tests/ [2]
    │           ├── mod.rs
    │           └── ast_tests.rs
    ├── sem/ [6]
    │   ├── mod.rs
    │   ├── resolve.rs
    │   ├── types.rs
    │   ├── effects.rs
    │   ├── flow.rs
    │   └── tests/ [5]
    │       ├── mod.rs
    │       ├── resolve_tests.rs
    │       ├── type_tests.rs
    │       ├── effect_tests.rs
    │       └── flow_tests.rs
    ├── back/ [6]
    │   ├── mod.rs
    │   ├── ir.rs
    │   ├── runtime/ [7]
    │   │   ├── mod.rs
    │   │   ├── alloc.rs
    │   │   ├── layout.rs
    │   │   ├── cell.rs
    │   │   ├── codec/ [5]
    │   │   │   ├── mod.rs
    │   │   │   ├── decode.rs
    │   │   │   ├── encode.rs
    │   │   │   ├── frames.rs
    │   │   │   └── tests/ [3]
    │   │   │       ├── mod.rs
    │   │   │       ├── decode_tests.rs
    │   │   │       └── encode_tests.rs
    │   │   ├── error.rs
    │   │   └── tests/ [5]
    │   │       ├── mod.rs
    │   │       ├── alloc_tests.rs
    │   │       ├── layout_tests.rs
    │   │       ├── cell_tests.rs
    │   │       └── error_tests.rs
    │   ├── emit/ [7]
    │   │   ├── mod.rs
    │   │   ├── module.rs
    │   │   ├── scalar.rs
    │   │   ├── validator.rs
    │   │   ├── procedure.rs
    │   │   ├── abi.rs
    │   │   └── tests/ [6]
    │   │       ├── mod.rs
    │   │       ├── module_tests.rs
    │   │       ├── scalar_tests.rs
    │   │       ├── validator_tests.rs
    │   │       ├── procedure_tests.rs
    │   │       └── abi_tests.rs
    │   ├── admission.rs
    │   └── tests/ [5]
    │       ├── mod.rs
    │       ├── runtime_tests.rs
    │       ├── emission_tests.rs
    │       ├── golden_tests.rs
    │       └── corpus_tests.rs
    └── testsupport/ [6]
        ├── mod.rs
        ├── fixtures.rs
        ├── msgpack.rs
        ├── wasm.rs
        ├── source.rs
        └── vectors.rs
```


## 7. Bounds, work accounting, and crash safety

Compiler hard limits and lowerable options are the named `CompileLimits` fields below; all are `usize` except `compile_fuel: u64`. Hard ceilings are: `max_source_bytes=1048576`, `max_tokens=200000`, `max_ast_nodes=200000`, `max_ast_depth=128`, `max_type_depth=128`, `max_functions=256`, `max_locals_per_function=1024`, `max_parameters=32`, `max_record_fields=128`, `max_single_literal_bytes=65536`, `max_total_literal_bytes=4194304`, `max_static_bytes=4194304`, `max_output_bytes=8388608`, `max_runtime_bytes=65536`, `max_function_body_bytes=1048576`, `max_ir_nodes_per_function=500000`, `max_ir_nodes=200000`, `max_call_chain=64`, `max_recursive_frame_bytes=2048`, `max_stack_bytes=458752`, `compile_fuel=20000000`. The per-function IR-node cap is compiler `B001`; emitted operator cap is a separate admission limit (default 500,000). Compiler self-admission failures return `CompileError::Admission` without a stable diagnostic code; the host compile adapter renders them as `B002`. Apply source limits to all declarations, including dead code. Options are clamped to hard ceilings and must be positive in production; test builds may exercise zero rejection cases. Diagnostics are fixed at 64 items and 1,024 bytes/message, not options.

Generated-module hard constraints (separate from source limits): at most 384 defined functions including ABI functions, 512 types, 4,096 locals, params+results <=33, 10 imports (`raise_error`, three direct DB operations, `db_execute`, `call_checked`, `scalar_call`, three dictionary imports), 3 exports (memory is not a function), 2 globals; no tables, elements, or start; one active data segment; block depth <=256. Guard before allocation/codegen and retain the function-body bound. Runtime-free admission still rejects unsupported Wasm reference-type features; this scalar read-reference subset does not use Wasm reference types.

Runtime fixed caps: input/output 8 MiB; string/bin 1 MiB each; cumulative map-key bytes 64 KiB; containers, list entries, and map entries each 100,000; total cells 1,000,000; depth 32 including envelope. Guest memory max 1,024 pages (64 MiB), including static data. Wire parameter type depth is <=30 containers: the standard facade envelope carries every positional value twice (numeric key and the redundant `args` list), so the deepest placement is envelope (1) + `args` list (1) + value (<=30) = 32; the cap of 32 is never raised to absorb it. Result type depth <=32 (the result root is the only container level it adds). Admission's observed default caps are separately authoritative:

| Admission limit (`limits.rs:62-85`) | Default |
|---|---:|
| module bytes | 8 MiB |
| functions / types | 20,000 / 5,000 |
| imports / exports | 64 / 64 |
| globals / locals | 1,000 / 10,000 |
| function body / operators | 1 MiB / 500,000 |
| block depth / branch targets | 256 / 4,096 |
| params + results | 128 |
| table min/max | 100,000 |
| element segments / items | 1,000 / 200,000 |
| data segments / bytes | 10,000 / 4 MiB |
| memory minimum | 1,024 pages |
| source bytes / compile time | 1 MiB / 10 s |
| concurrency | max(1, available cores / 2) |

Admission feature profile allows MVP, mutable globals, saturating float conversions, sign extension, multivalue, bulk memory, and partial `funcref` reference support; no `externref`, only `call_indirect` table operation. SIMD, threads, GC, exceptions, tail calls, 64-bit memory, multi-memory, and components reject. Actual Load skips the Admission contract/caps but retains parsing of feature/import sections; it is not the same policy.

| Resource | Hard compiler/runtime cap | Check point |
|---|---:|---|
| source bytes | `max_source_bytes` | before decoding/lexing |
| tokens | `max_tokens` | before token append |
| AST nodes/depth | `max_ast_nodes` / `max_ast_depth` | before append/nesting |
| type depth | `max_type_depth`; wire parameter <=31, result <=32 | before node/boundary |
| functions / locals / parameters | `max_functions` / `max_locals_per_function` / `max_parameters` | before append |
| record fields | `max_record_fields` | before AST/type allocation |
| generated functions / types / locals | 384 / 512 / 4,096 | before emission |
| params+results / imports / exports / globals | 33 / 10 / 3 / 2 | source validation/emission |
| block depth / tables / elements / start | 256 / 0 / 0 / absent | before emission/admission |
| literals: single / total | 65,536 / 4 MiB | before growth/append |
| static data / output / runtime code / body | 4 MiB / 8 MiB / 64 KiB / 1 MiB | before layout/write/emission |
| operators per function / IR nodes / call chain | 500,000 / 200,000 / 64 | IR nodes and per-function IR nodes (`max_ir_nodes_per_function`) before append (`B001`); emitted operators by self-admission (host renders `B002`); recursion rejected |
| decoder depth / cells / containers / entries | 32 / 1,000,000 / 100,000 / 100,000 | before allocation/frame |
| string/bin / map-key bytes | 1 MiB / 64 KiB | before allocation |
| codec input/output / guest memory | 8 MiB each / 64 MiB | before allocation/write/growth |
| compiler fuel | 20,000,000 | charge before work |

The reported performance run is linked at [WASM procedure path at scale: second-stage measurements](../perf/wasm-scale-second-stage-2026-11-09.md). Headline measurements: every measured source compiles in under 10 ms; the embedded runtime gives modules a floor of about 22 KB; 200 generated helpers (about 85 KB) are rejected with `B001`, while 100 helpers (about 54 KB) pass. This output cap is the assembled CODE section's 64 KiB limit, not a whole-module limit. Measured tier-up break-even was 17 calls for `int_sum`, 8 for `mem_scan`, and 2 for `collatz`; no gain was measured for `fib` or `f64_poly`, and the DB-bound procedure remained host-cost-bound. `hot_calls = 64` was kept. These were one-run measurements under a CPU quota; see report caveats before interpreting tails or estimates.
Fuzz/deep test acceptance: arbitrary UTF-8 input never panics; deep left-associated expressions, nested blocks/record/list/type constructs stop at caps; iterative AST/IR drop and formatting handle limit-sized trees; type equality is fuel bounded; recursive/mutual call cycles reject; malformed MessagePack never allocates beyond count/byte budget. For every limit, tests exercise 0 where meaningful, exactly limit, and limit+1. Cap tests are proposed acceptance criteria, not executed here.

Cumulative heap allocations never reset/free. Exact base addresses and minimum pages are specified in section 5; memory grows to exact required pages. No linear-memory stacks exist. Fresh Store teardown reclaims all bytes; re-entry remains safe because allocations are monotonic.

## 8. Stable diagnostics and existing error surface

**Decision:** stable diagnostic codes identify compiler diagnostic categories independent of wording. `Diagnostic` renders deterministic text as `CODE:line:column: message`; line/column 1-based, byte-span half-open, unicode scalar columns. Related duplicate location prints after the primary in stable order. Messages avoid hash-map order, addresses, debug formatting, and platform-specific paths. `CompileError::Admission` carries an `AdmissionError` without a stable diagnostic code; the host compile adapter renders it with `B002`. Its nested engine/parser text is retained only after sanitized deterministic formatting.

| Code | Category | Example trigger |
|---|---|---|
| `L001` | invalid character | unrecognized source scalar |
| `L002` | malformed literal/escape | overflow, bad escape |
| `L003` | unterminated construct | comment/string EOF |
| `P001` | expected token | missing delimiter/type |
| `P002` | declaration/entry | missing/duplicate entry |
| `P003` | syntax | malformed statement/expression |
| `N001` | unresolved name | unknown local/function/field |
| `N002` | duplicate binding | same-scope declaration |
| `N003` | builtin not enabled | registered funclib name outside the signature table |
| `T001` | type mismatch | expression/argument/return |
| `T002` | conversion | unsupported cast |
| `T003` | operation | invalid operator/type |
| `T004` | call | invalid arity/target |
| `T005` | flow | return/loop-control error |
| `T006` | mutation | immutable target |
| `T007` | effect | entry capability violation |
| `T008` | recursion | call cycle while recursion is turned off |
| `T009` | boundary | unsupported entry type |
| `T010` | context | ambiguous DB result descriptor |
| `T012` | literal identifier | non-literal table, alias or call target |
| `B001` | compiler limit | source/fuel/output/resource cap |
| `B002` | host-rendered self-admission | emitted module rejected; host adapter adds the code |
| `I001` | internal invariant | compiler invariant failed |
| `R001` | runtime label | runtime error label, not compile diagnostic |

Negative tests cover each code, with source spans at offending tokens; budget categories verify exact/over boundary. Existing facade `check.rs`, `source_gate.rs`, and `management.rs` map failures through `DbError::Function(String)` (for example `map_err(|e| DbError::Function(e.to_string()))`); no current structured compiler-diagnostic wire form exists. Future integration preserves stable code and rendered span text in that same deterministic string. Structured diagnostic fields are deferred to separate wire/API design; this design does not invent them.

## 9. Testing and acceptance plan

This section retains the detailed acceptance criteria. Tests for selected compiler, runtime, host, and DB behavior are present, but were not run for this documentation change; criteria not established by the identified evidence remain acceptance work. Tests use the host engine only in host-owned integration tests, avoiding a production dependency cycle. Compiler goldens compare normalized WAT and exact binary bytes: `wat` can assemble WAT but cannot disassemble arbitrary wasm, so test-only `wasmprinter` renders emitted bytes; expected WAT is independently pinned, assembled with `wat`, and compared to compiler bytes only where byte-for-byte encoding settings match. Also compare deterministic repeat compilation output. No golden may claim a `wat` round-trip itself is a disassembler.

* Lexer: token vectors/spans; Unicode columns and UTF-8 byte spans; every escape; malformed numeric/string/bytes/comments; arbitrary UTF-8 fuzz no panic; byte limits.
* Parser/AST: complete grammar examples, precedence, postfix optional, direct calls, `else` restriction, semicolons, nesting 0/limit/limit+1; iterative destruction and formatting of deep left-associated trees.
* Semantics: each type and conversion row, expected-type rules, `is_null(value: T?) -> bool` is defined without refinement; shadowing, assignment, structural records/lists, definite return, all stable codes, effect propagation, direct/mutual recursion, fuel-bounded type equality.
* Runtime codec: accepted guest vectors cover nil, booleans, integer forms and shortest-width canonicalization, f32 promotion, f64, strings, binary, heterogeneous arrays, canonical map-key order, the positional envelope, depth 32, and payload-value acceptance (signed/negative integers, floats, strings, binary, nil, bool, arrays) under each key context; rejection vectors cover extensions (including timestamp), reserved marker, invalid UTF-8, every key class outside its context (string, unsigned integer, signed/negative integer, BIN, nil, float), duplicates by value across integer widths and per context, truncation, trailing bytes, depth 33, array-entry cap, cumulative key-byte cap, string-length cap, u64 above i64::MAX, and non-finite f64. The host raw tests execute accepted/rejected vectors per key context (`crates/wasm/shamir-wasm-host/src/tests/runtime/lang/raw/codec_tests.rs`); the shared vectors are defined in `crates/wasm/shamir-lang/src/testsupport/vectors.rs`. Signed-zero normalization is the only behavior in this corpus without a vector; this is not a claim that every possible boundary is covered.
* Scalar execution: generated ABI input/output, checked arithmetic incl MIN/-1 division and remainder, NaN semantics, optional conversions, throw kind, pointer range failures; differential test against an independent small reference interpreter (not the compiler's evaluator), random bounded typed expressions.
* Validator execution: canonical accept/reject/record-level/stop msgpack; insertion (`record` nonnull, `old_record` null), update (both maps), deletion (`record` null, `old_record` map); extra persisted fields ignored by typed projection; missing declared field rejected; run adapter via `WasmRecordValidator` and assert engine decoder semantics.
* Stage 2: selected host procedure tests cover `db_get` row/null results, record-key predicates, `db_insert` returning the stored record, `db_query` equality and null/no-filter behavior, multiple calls in one execution, database-using helpers, and missing required/wrongly typed result fields as kind 3 (`crates/wasm/shamir-wasm-host/src/tests/runtime/lang/procedures/procedure_tests.rs:179-368`). Batch tests cover mixed request ID/insert/read operations and record/scalar/null filters against the native DTO oracle, missing alias as null, and missing `results` as kind 3 (`crates/wasm/shamir-wasm-host/src/tests/runtime/lang/batch_tests.rs:242-321`). The native DTO/value/query-order/raw-byte oracle is at `batch_tests.rs:151-192`, with the insertion-order case at 355-391; real-DB independent-query execution order is at `crates/engine/shamir-db/tests/functions/gateway/shamir_lang/procedure_e2e.rs:119-140`. These cited sources do not establish exact host-signature coverage, async allocator re-entry, or Store teardown; those remain acceptance work unless established by other evidence.
* PROC-2c stage 3 scalar-reference source implements the narrow `const` annotated-record/direct-reference read-equality or insert subset, its runtime type/presence guards (all six non-null scalar kinds, with an inclusive `i32` range check), and the module-wide response check after every `db_execute` in a reference-bearing module. A skipped result raises kind 2 (`batch reference did not resolve to the expected scalar`); missing `results`, non-map entries, and non-boolean `skipped` fields raise kind 3. Production `compile` enables the checked subset; the compiler metadata remains private. Verified on landing (#535): the end-to-end tests in `crates/engine/shamir-db/tests/functions/gateway/shamir_lang/scalar_refs/` (value flow, planner order, ACL, skipped references) and the host runtime tests in `crates/wasm/shamir-wasm-host/src/tests/runtime/lang/procedures/scalar_refs_runtime_tests.rs` (all guard kinds, malformed response shapes) passed the full CI matrix. No trap-cleanup guarantee is claimed; batches remain nontransactional, so independent operations may commit before a skipped-reference error, and each call runs in a fresh Store.

* Admission: every compiled corpus module passes runtime-free `admit_module`; disallowed import/section/export/feature rejection; module, body, operators, memory, data caps at 0/limit/limit+1.
* Host compile gate: compile permit acquired once, permit retained until real worker completion after timeout/caller cancellation; source compile + self-admit + host compile do not nest; blocking worker uses fixed 8 MiB stack; dry-run uses uncached engine and persists nothing.
* Stable diagnostics: every code has a negative fixture and exact rendered text/span; code stability checked independent of message wording changes.
* Property/fuzz suite: deterministic mutation fuzzing compiles each corpus mutation twice, checks deterministic results, and validates successful Wasm; 300 seeded arbitrary byte strings converted lossily to UTF-8 are required not to panic and to reject; oversized-source, deep, and wide inputs are rejected (`crates/wasm/shamir-lang/src/api/tests/fuzz_tests.rs:158-205`). Compile-limit boundary tests specifically cover `max_ir_nodes`, `max_ir_nodes_per_function`, `max_static_bytes`, `max_output_bytes`, `max_function_body_bytes`, `max_total_literal_bytes`, and `compile_fuel` (`api/tests/compile_tests.rs:148-252`): the first five check zero/minimum-pass/minimum-minus-one, total literal bytes also checks minimum-plus-one, and compile fuel checks zero/minimum/minimum-minus-one. Exhaustive testing of every cap and adversarial input remains acceptance work.

Runtime output-code cap is enforced at 64 KiB for the assembled CODE section; compiler static data is capped separately at 4 MiB. Performance headline measurements and their one-run quota caveat are in section 7 and the linked report. Other performance/resource targets remain acceptance criteria unless evidenced above.

## 10. Milestones (runtime first)

1. **Runtime and ABI foundation — implemented.** Runtime allocator, codec, and ABI emission live in `back/runtime/` and `back/emit/`; host raw codec tests cover vectors, canonical encoding, and second-call rejection.
2. **Lexer, AST, parser — implemented.** `front/lexer/`, `front/ast/`, and `front/parser/` contain the front end and owner-registered tests.
3. **Resolution and semantic analysis — implemented.** `sem/check/`, `sem/types.rs`, `sem/effects.rs`, and `sem/flow.rs` implement the type/effect/flow checks, with tests in `sem/tests/`.
4. **Typed IR and scalar emission — implemented.** `back/ir/`, `back/lower/`, `back/emit/`, and `api/compile.rs` provide lowering, verification, emission, and self-admission. Compiler API tests check deterministic output and limit rejection.
5. **ABI glue and validators — implemented.** `back/emit/support/validator.rs` and host `tests/runtime/lang/validator_tests.rs` implement and exercise the validator wrapper and constructors.
6. **Host source service and wiring — implemented.** `crates/wasm/shamir-wasm-host/src/wasm/admission/gate/lang_compile.rs` supplies create/check with a fixed 8 MiB worker and one compile gate. `shamir-db` dispatches `FunctionSource::Shamir` through `facade/source_gate.rs`, applying `Action::Execute` on `ResourcePath::WasmCompiler` and the source-size cap.
7. **Procedures and typed database stage — implemented subset.** M7a supplies direct `db_get`/`db_insert`/`db_query`; M7b supplies typed read/insert batch construction, execution, and response projections. Compiler typing/lowering, the native `Batch` DTO oracle, and real-gateway insertion-order tests are present. Count-only builder update/delete (`batch_update`, `batch_delete`, `response_affected`) are implemented (PROC-2c stage 1; host byte-oracle tests and real-gateway tests with Invoker/Definer). Stage-2 checked stored-procedure `call` is implemented and passed CI on landing (#533). PROC-2c stage 3 semantic checking, marker lowering, all-six-kind runtime guards and module-wide post-`db_execute` skipped-result checks are implemented for the narrow documented subset, and production `compile` accepts it; verified by CI on landing (#535). `batch_after` and update/delete returning modes remain deferred (`shamir-lang-call-refs-addendum.md`).
8. **Hardening and conformance — implemented coverage.** `api/tests/fuzz_tests.rs`, `api/tests/purity_tests.rs`, and host `tests/runtime/lang/raw/codec_tests.rs` add deterministic mutation fuzzing, the token-based source-scan/dependency test, and raw guest conformance without widening the surface. The purity test is token-based (`api/tests/purity_scanner.rs`, see section 6); its presence does not establish every original acceptance criterion.


## Worked examples

### Scalar

```text
fn add(a: i64, b: i64) -> i64 { return a + b; }
@entry scalar sum(a: i64, b: i64) -> i64 {
  return add(a, b);
}
```

Named input `{"a":3,"b":5}` MessagePack: `82 a1 61 03 a1 62 05`; result `08`. Positional input `{"0":3,"1":5,"args":[3,5]}`: `83 a1 30 03 a1 31 05 a4 61 72 67 73 92 03 05`; result `08`. Numeric keys are authoritative and redundant `args` is ignored (its value is still depth-counted and skipped without materialization). These are manual vectors, not executed.

The same module namespace includes `fn` helpers, which are not exports or entries.

### Typed validator

```text
@entry validator require_name(
  record: { name: string }?,
  old_record: { name: string }?
) -> Validation {
  if (is_null(record)) {
    return record_error("record_required");
  }
  let current: { name: string } = unwrap(record);
  if (current.name == "") {
    return reject("name", "name_empty");
  }
  return accept();
}
```

Insertion input with name `Ada`: `82 a6 72 65 63 6f 72 64 81 a4 6e 61 6d 65 a3 41 64 61 aa 6f 6c 64 5f 72 65 63 6f 72 64 c0`. Accept output: `82 a6 65 72 72 6f 72 73 90 a4 73 74 6f 70 c2`.

Empty-name input: `82 a6 72 65 63 6f 72 64 81 a4 6e 61 6d 65 a0 aa 6f 6c 64 5f 72 65 63 6f 72 64 c0`. Error output: `82 a6 65 72 72 6f 72 73 91 82 a4 63 6f 64 65 aa 6e 61 6d 65 5f 65 6d 70 74 79 a5 66 69 65 6c 64 91 a4 6e 61 6d 65 a4 73 74 6f 70 c2` (`name_empty` is 10 bytes; `record_required` is 15 bytes).

Deletion input: `82 a6 72 65 63 6f 72 64 c0 aa 6f 6c 64 5f 72 65 63 6f 72 64 81 a4 6e 61 6d 65 a3 41 64 61`. Output: `82 a6 65 72 72 6f 72 73 91 81 a4 63 6f 64 65 af 72 65 63 6f 72 64 5f 72 65 71 75 69 72 65 64 a4 73 74 6f 70 c2`. Missing required `name` is a kind-2 typed decode failure, not a `name_empty` validation error. These are manual vectors, not executed.

Emitted module sketch: `Type; Import(raise_error); Function; Memory(min=computed,max=1024); Global(heap_next,call_state); Export(memory,shamir_alloc,shamir_call); Code; Data(1); Custom(shamir.abi=[01 00 00 00], shamir.origin=UTF-8 "shamir-lang")`. No start, table, or element section.

Decisions with close alternatives: structural rather than nominal records (no type declarations); nullable projection rather than public dynamic Value (static checking); explicit unwrap rather than flow narrowing (no alias analysis); checked integers rather than wrapping (data integrity); finite wire floats rather than preserving NaN/Infinity (row compatibility); per-instance bump arena rather than free-list (re-entry and immutable aliases); generated helpers rather than embedded binary runtime (deterministic indexing/DCE); typed IR rather than direct AST emission (checked semantics); typed builder subset rather than raw wire (schema conformance); runtime-first milestones rather than parser-first (ABI risk first).



## Non-goals

No closures, classes, generics, dynamic `Value`/`any`, arbitrary MessagePack dynamic language value, exceptions/try-catch, imports, WASI, component model, multi-module linking, hot reload, optimizer passes, arbitrary host capabilities, scalar-to-procedure effect escalation, HTTP, globals, batch scratch, or custom database query AST in MVP/stage 2. The checked stored-procedure `call` intrinsic is supported in stage 2; dynamic/function-value calls are not. Stage 3 supports the narrow `const` annotated-record/direct-reference subset described in section 4 through production `compile`; its guards and module-wide post-`db_execute` checks are implemented and verified by CI on landing (#535). No `batch_after`, whole-row/list/column/nested-path references, write-produced references, update/delete references, or update/delete returning modes. `db_execute` supports only the explicit typed intrinsic subset, not Rust builder values or raw wire maps. No TypeScript or Rust source compilation changes; `lang="shamir"` source create/check wiring and procedure execution are implemented. No changes to ABI v1, engine fuel/epoch/memory policy, validator scheduling, admission feature set, or existing structured wire error shape. Update/delete returning modes remain deferred (`shamir-lang-call-refs-addendum.md`); count-only update/delete are implemented.

## Verified against the code

The following implementation facts and discrepancies are verified against source and tests.

- `Security::Definer` evidence has two distinct parts. The combined `ALL_PATHS_SOURCE` procedure uses `db_insert`, `db_get`, and `batch_read` + `db_execute`; the restricted caller succeeds with the owner's table rights and gets `Int(30)` (`crates/engine/shamir-db/tests/functions/gateway/shamir_lang/definer_e2e.rs:18-27,213-224`). Separately, `INSERT_SOURCE`, `GET_SOURCE`, and `BATCH_READ_SOURCE` are each tested as Definer (success) versus Invoker (denied); insert denial is CREATE, while get and batch-read denial are READ. Assertions check `DbError::Function` text for `compute error`, gateway `permission denied`, and the exact table/action (`.../shamir_lang/definer_e2e.rs:29-46,187-271`). `map_wasm_error` classifies downcast `wasmtime::Trap` values at lines 976-982, but for a non-Trap host-import error its fallback at line 983 returns `FunctionError::Compute(format!("{context} trap: {e:#}"))`; the rendered text contains the word `trap`, but the host-import error did not downcast as a Wasmtime trap (`crates/wasm/shamir-wasm-host/src/wasm/wasm_function.rs:957-983).
- Compiler API is implemented and re-exported from `crates/wasm/shamir-lang/src/lib.rs`; `CompileError::InternalInvariant` contains `String` (`api/error.rs`). `Stage::Procedures` is implemented; default remains `Stage::Mvp` (`api/options.rs`).
- Runtime code budget enforcement is on assembled CODE section (64 KiB), not the whole module; compiler output cap is 8 MiB, runtime-body cap is 64 KiB, and static data is capped separately at 4 MiB (`crates/wasm/shamir-lang/src/back/emit/module.rs`, `api/options.rs`, `back/runtime/layout.rs`).
- Admission defaults (8 MiB module, 20,000 functions, 5,000 types, 64 imports/exports, 1,000 globals, 10,000 locals, 1 MiB body, 500,000 operators, depth 256, 1,024 memory pages, source 1 MiB, 10 seconds): `crates/wasm/shamir-wasm-admission/src/types/limits.rs` lines 62-85; policy distinction in `types/policy.rs`.
- Host module uses fresh Store and async imports can call allocator/write response; guest ABI packed result: `crates/wasm/shamir-wasm-host/src/wasm/wasm_function.rs` lines 10-18, 38-42, plus invocation/Store implementation later in the same file; exact import registrations lines 211-250.
- All 11 sanctioned import names: `crates/wasm/shamir-wasm-admission/src/sanitizer.rs` lines 87-99. Exact host functions: `wasm/bindings/{batch,globals,call,db,http,raise}.rs`; HTTP pair-list header encoding in `bindings/http.rs` lines 40-70, 87-106.
- SDK dynamic internal Value variants and nesting 32: `crates/wasm/shamir-sdk/src/api/value.rs` lines 22-49; parameter map shape/accessors: `runtime/params.rs` lines 6-42; raise-error categories in `error.rs` lines 3-10, 74-83.
- Validator adapter actual `record`/`old_record` envelope, null substitution, and materialized QueryValue: `crates/engine/shamir-engine-validator/src/validator/execution/wasm_record_validator.rs` lines 58-76. Validator output canonical SDK shape: `crates/wasm/shamir-sdk/src/runtime/validation.rs` lines 9-16, 146-177. Decoder accepts null/list/map, optional stop, string/error map items and field path list: `crates/engine/shamir-engine-validator/src/validator/codecs/decode.rs` lines 27-71, 83-121.
- Existing call facade stores `"0"`, `"1"`, ... and `"args"`, without normalizing names: `crates/engine/shamir-db/src/shamir_db/execute/core/function_invoker.rs` lines 25-43.
- `db_execute` forwarding facts: `crates/wasm/shamir-wasm-host/src/wasm/bindings/db.rs` lines 191-199. SDK equality-filter restrictions and query-builder API: `crates/wasm/shamir-sdk/src/api/db.rs` lines 5-13, 78-123, 152-204.
- Measured second-stage performance and run caveats: [report](../perf/wasm-scale-second-stage-2026-11-09.md). Every measured source was under 10 ms; module floor about 22 KB; 200 helpers (about 85 KB) rejected at `B001`, 100 (about 54 KB) passed; CODE section cap is 64 KiB, not whole module; tier break-even 17/8/2 calls for int_sum/mem_scan/collatz; no measured gain for fib/f64_poly or DB-bound work; `hot_calls=64` retained. One-run CPU-quota caveat applies.
- Error import pointer validation/message cap/UTF replacement/kinds: `crates/wasm/shamir-wasm-host/src/wasm/bindings/raise.rs` lines 4-49, 51-84.
- Host service is implemented in `crates/wasm/shamir-wasm-host/src/wasm/admission/gate/lang_compile.rs`; both the database create route (`source_gate.rs`) and check route (`check.rs`) call `authorize_shamir_source`, applying `Action::Execute` on `ResourcePath::WasmCompiler` and the source-size cap (`crates/engine/shamir-db/src/shamir_db/shamir_db/db/function/facade/source_gate.rs:14-31,84-98`; `facade/check.rs:32-48`). Both routes explicitly compile with `Stage::Procedures` (`source_gate.rs:89-92`; `check.rs:37-46`). The service holds a single gate across compile/self-admission/host admission, uses engine-derived admission limits, and timeout does not cancel the worker (`gate/compile_gate.rs`, `gate/lang_compile.rs`).
- `DbError::Function(String)` mappings: `crates/engine/shamir-db/src/shamir_db/shamir_db/db/function/facade/check.rs`, `facade/source_gate.rs`, and `db/function/management.rs`; no structured compiler-diagnostic wire form is established there.
- User-facing function kinds and validator model: `docs/guide-docs/guide/05-functions.md` lines 13-22; scalar resolution precedence and dispatch: `crates/query/shamir-funclib/src/scalar_resolver.rs` lines 79-135.
- Matching `wasmparser` dependency is pinned `=0.254.2` in `crates/wasm/shamir-wasm-admission/Cargo.toml` (reported by source search). ABI D4 and stage boundaries: ADR lines 142-167.
- One shared encoder preserves dynamic-map order only when a caller sets the keep-order flag (`db_execute`, `emit_encode_cell`, or a protocol/document M1 wrapper) and resets it afterward; ordinary user-record descriptors/cell layout use canonical UTF-8-name-sorted order, built-in `BatchRequest` and entry-template DTO fields use wire-declaration order, and numeric/document maps keep their constructed order while the flag is set. Map-key handling is context-aware per `CONTEXT_KEY_MODE_OFFSET` (record string keys, protocol unsigned integer keys, document canonical `K(F)` BIN keys) in the decoder; the guest dictionary helpers live in `back/emit/support/db/dict.rs` and the document/normalize/filter helpers in `back/emit/support/db/doc.rs` (`crates/wasm/shamir-lang/src/sem/types.rs:84-97`, `back/lower/types.rs:616-618`, `back/emit/support/projection.rs`, `back/runtime/codec/encode.rs`, `back/batch/template.rs`, `back/emit/core/module.rs`).
- ABI export names/types and ABI section version/origin limits: `crates/wasm/shamir-wasm-admission/src/abi.rs`.
- Batch request and response DTOs: `crates/query/shamir-query-types/src/ops/batch/req/batch_request.rs` and `batch_response.rs`; the operation enum supports more than the language subset (`ops/batch/ops/batch_op.rs`).
- The 65,536-byte workspace reservation is the decoder-frame stack, not the entire workspace: cell slots, encoder sort window, and reject scratch add to its size so decoded cells remain below heap base (`crates/wasm/shamir-lang/src/back/runtime/layout.rs`).
- Error-message sanitation/truncation is host-side: guest validates the full range and forwards declared length; host applies the 1,024-byte clamp and `[truncated]` marker (`crates/wasm/shamir-wasm-host/src/wasm/bindings/raise.rs`).
- Static data starts at offset 1088 (64-byte guard plus 1,024-byte error window), origin tag is `shamir-lang`, and static data has its own 4 MiB cap. The assembled CODE section is separately capped at 64 KiB; compiler output and admission module have separate 8 MiB limits.
- The compiler implementation, public source compile API and `InternalInvariant(String)` are in `crates/wasm/shamir-lang/src/{lib.rs,api/compile.rs,api/error.rs}`; source compilation is a public API in addition to runtime entry points. `Stage::Procedures` exists and is implemented; `CompileOptions::default()` still selects `Stage::Mvp` (`api/options.rs`).
- Procedure typing and lowering are implemented in `crates/wasm/shamir-lang/src/sem/check/builtins.rs` and `back/batch/lower.rs`: direct DB intrinsics require contextual result shapes with `T010`; `Scalar` excludes null; `ScalarRecord` fields may be optional scalars; direct query accepts an optional whole filter, builder read does not; response projections share the optional-record-list context and do not remember operation kind.
- Batch operation limits and aliases are enforced in `crates/wasm/shamir-lang/src/back/emit/support/db/core.rs`; DTO oracle coverage compares decoded guest/native values, typed request/query order, and raw bytes in `crates/wasm/shamir-wasm-host/src/tests/runtime/lang/batch_tests.rs:151-192`, with explicit insertion-order oracle at lines 355-391. Real DB independent-query execution order is covered in `crates/engine/shamir-db/tests/functions/gateway/shamir_lang/procedure_e2e.rs:119-140`. These fixtures establish tested behavior, not all proposed boundary/error cases.

## Not verified / deferred

Stage 3 scalar-reference semantic checking, guarded lowering, and module-wide post-`db_execute` skipped-result checks are implemented in source for the narrow subset described in section 4. Production `compile` accepts this checked subset. The compiler metadata remains private; no public `QueryRef` API is added. Verified on landing (#535): the end-to-end tests in `crates/engine/shamir-db/tests/functions/gateway/shamir_lang/scalar_refs/` (value flow, planner order, ACL, skipped references) and the host runtime tests in `crates/wasm/shamir-wasm-host/src/tests/runtime/lang/procedures/scalar_refs_runtime_tests.rs` (all guard kinds, malformed response shapes) passed the full CI matrix. The purity guard is a token-based source scan inside the crate's tests; a rust-guard rule is not implemented. Selected existing test evidence does not establish every original acceptance criterion; remaining unestablished bounds and edge cases remain acceptance work.

Expressiveness roadmap (strings and funclib builtins, struct types, list operations, lambdas, recursion, generics): see [shamir-lang-v2-expressiveness.md](shamir-lang-v2-expressiveness.md).
