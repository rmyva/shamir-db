Read-only review of `dd0c329e4`: no files were changed and no build, test or package command was run.

## 1. Status of the v2 language features

Status is against the current compiler and guest runtime. “Owner” names the current file or the file/directory where the work must land.

| v2 item | Status | Evidence and owner |
|---|---|---|
| **A1** `+` for string/bytes/list | **missing** | `check_arithmetic` accepts numeric operands only (`crates/wasm/shamir-lang/src/sem/check/pass/expression.rs:492-530`); lowering handles numeric arithmetic only (`back/lower/expressions/expr.rs:259-350`). String/bytes `+` belongs in those files plus the new runtime helper layer. List `+` is deferred to Stage C per v2. |
| **A2** code-point length/indexing/slice | **missing** | `len(string)` is the byte length: `CellLen` reads the cell auxiliary length (`back/emit/scalar/insts.rs:332`). Indexing accepts lists only (`sem/check/pass/expression.rs:87-107`; `back/lower/expressions/expr.rs:846`). No `slice`/`substring`. `back/runtime` owns the new string-walk helpers. |
| **A3** funclib via one host import | **missing** | The language has 33 reserved builtins (`sem/effects.rs:3-87`) and no `scalar_call` import. Admission’s allowlist has no `scalar_call` (`crates/wasm/shamir-wasm-admission/src/sanitizer.rs:87-102`); the host linker has no registration (`crates/wasm/shamir-wasm-host/src/wasm/wasm_function/linker.rs`). The v2 `registry_slot` idea does not match the name-keyed funclib registry. |
| **A4** qualified names and category ledger | **missing** | No `folder::name` call syntax (`front/lexer/token.rs` has no `::` token; calls remain plain identifiers). The existing coverage ledger is for `BatchOp`, not funclib (`crates/wasm/shamir-lang/tests/ledger/`). The funclib ledger test must live in `shamir-wasm-host` tests. |
| **A5** NULL/error parity | **missing** | No staged funclib builtin exists yet. The rule belongs with the A3 checker in `sem/check/builtins/` and the host dispatcher. |
| **B1** `struct`/`type` grammar | **missing** | Modules parse only function declarations (`front/parser/declarations.rs:8`); `front/ast/ty.rs` has no named alias/struct declaration. |
| **B2** structural named structs, aliases, defaults | **partly** | Anonymous structural records, sorted fields, deep equality and caps exist (`sem/types.rs`, `back/lower/expressions/record.rs`, `back/emit/support/value/eq.rs`). Named reusable structs, transparent `type` aliases and literal defaults are missing. |
| **B3** field names vs FieldId | **partly / blocked** | Language source and diagnostics use names, but there is no host dictionary translation in the compiler path. Batch templates and response helpers are still name-keyed (`back/batch/template.rs`, `back/emit/support/db/core.rs`). Dictionary imports now exist in admission/SDK/host (`db_dictionary`, `db_touch_fields`, `db_refresh`), but the `shamir-lang` guest is not yet the numeric peer described by `field-id-wasm-guest.md`. v2 B3’s “wire bytes remain name-keyed” conflicts with that design. |
| **B4** contextual `struct`/`type` | **missing** | Neither is recognized as a declaration head today; they lex as ordinary identifiers. That is the right starting point for contextual support in the parser, without reserving them. |
| **C** list operations | **missing** | Existing list literals/for/index/len/equality are only infrastructure. `push`, list `+`, `slice`, `set_at`, `reverse`, `sort`, `keys` are all absent from `sem/effects.rs` and `sem/check/builtins/`. Runtime supports live in `back/runtime`. |
| **D** lambdas and combinators | **missing** | Calls are direct named calls only (`front/parser`); AST has no lambda; no capture/non-escape analysis; `map`/`filter`/`fold`/`sort_by` are absent. |
| **E** recursion | **missing** | Cycles are rejected with `T008` (`sem/check/pass/calls.rs:127,175`); effects and chain checks skip cyclic functions. No `max_wasm_stack` in the host config (`wasm/engine/wasm_engine.rs:313`); only fuel/interrupt traps are mapped specially (`wasm/wasm_function/call_exec.rs:478-485`). |
| **F** generics/traits | **missing, out of scope** | No generics in `sem/types.rs`; v2 explicitly defers this. |
| Security 1: typed values only | **done for current surface** | Typed `db_*`/`batch_*` signatures exist. A1 must keep concatenation flowing only to scalar sinks. |
| Security 2: literal table/alias | **missing** | `db_get`/`db_insert`/`db_query` accept any string expression (`sem/check/builtins/core.rs:330-350`). Batch table/alias literal checks exist only in the mutation family and report `T001` (`sem/check/builtins/batch/mutation.rs:53-58`). |
| Security 3: bounded work | **partly** | Runtime fuel, memory and output caps exist; recursion/stack budget, new aggregate caps and host funclib fuel are missing. |
| Security 4: no unreviewed imports | **partly** | Dictionary imports were added; `scalar_call` is absent and needs the paired allowlist/linker change. |
| Security 5: per-stage oracles | **partly** | Existing compiler/codec fuzzing exists; funclib/list/lambda differential oracles and the new budget vectors do not. |

### Map-key divergence observed

The current guest is neither “string-only” nor the numeric-wire grammar:

- `decode/root.rs:867-883` accepts a map key whose cell is **string or any i64**. That includes negative and signed-width integer keys.
- `decode/payload.rs:100-121` rejects a BIN key.
- `testsupport/vectors.rs:193-199` says a fixint key must reject as `key`; host tests special-case that vector and accept the integer key (`crates/wasm/shamir-wasm-host/src/tests/runtime/lang/raw/codec_tests.rs:51-75`).
- Design §3/§9 still say non-string map keys reject (`shamir-lang-design.md:328,543`).
- Authoritative numeric wire: protocol-map keys are unsigned integer markers (`shamir-query-types/src/wire/preflight/numeric_caps.rs:117`), while storage/row maps use canonical BIN `K(F)` keys (`wire/preflight/raw_cursor/storage.rs:18-24`).

So the vector, the design, the guest decoder and the numeric wire currently disagree in three different ways. This is owner question 1 and a prerequisite for the wire lane.

## 2. Lane plan

Current layout facts that affect the split: `back/lower` and `front/parser`/`front/ast` are already at 7 direct entries; `back/runtime`, `back/emit/support`, `sem/check`, `builtins` have room. Use one new `ops/` subfolder for string/list helpers instead of one sibling folder per stage, and put new lowering code inside `back/lower/expressions/`. The v2 errata’s claim that `back/runtime` and `back/emit/support` are already at 7 is not true on this head: each has 5 direct entries, but adding three sibling folders would still exceed the limit.

Lanes below list every file/folder they may write. Concurrent lanes do not share a file. Where stages reuse shared dispatch files, the later lane waits for the earlier lane to merge.

### L-T — Struct and alias declarations (B1, B2, B4)

**Goal:** named structural records, transparent aliases, constant-literal defaults, named construction, contextual `struct`/`type`.

**Owned files:**  
`front/ast/{expression.rs,function.rs,node.rs,ty.rs,mod.rs}`, `front/ast/ids.rs` if a new declaration id is unavoidable; `front/parser/{declarations.rs,parse.rs,types.rs,expressions.rs}`; `sem/types.rs`; `sem/check/pass/{declarations.rs (new), resolve.rs, entry.rs, expression.rs}`; `back/lower/expressions/record.rs`; `back/lower/types.rs`; tests in `front/parser/tests/parse_tests.rs`, `sem/tests/type_tests.rs`, `back/lower/tests/lowering_tests.rs`.

**Observable acceptance:** a `struct` and a `type` alias compile and execute; two separate structs with identical layouts are assignment-compatible and equal; defaults work only for omitted fields and only from compile-time literals; malformed, duplicate, unknown and missing fields fail at compile time; existing sources using `struct`/`type` as identifiers still compile; deep equality and existing record wire encoding are unchanged; diagnostics name fields, never numbers; no new import or runtime capability.

**Order:** starts now, with no owner answer. Must finish before L-A because both touch the front AST/parser and `sem/check/pass/expression.rs`. Can run in parallel with L-S and L-E.

### L-S — Literal table/alias guard (security item 2)

**Goal:** make every table/alias argument of `db_get`, `db_insert`, `db_query` and `batch_*` a literal string before string concatenation makes computed names expressible.

**Owned files:**  
`sem/check/builtins/core.rs`; `sem/check/builtins/batch/{mutation.rs,metadata.rs,projection.rs,reference.rs}`; `sem/check/builtins/mod.rs` if one shared literal helper is added; `sem/tests/diagnostic_tests.rs`; batch tests under `sem/check/builtins/batch/tests/`.

**Observable acceptance:** non-literal table/alias arguments fail at compile/check time, including through CREATE and CHECK; literal strings (and existing parenthesized-literal behavior) still compile; no constant folding is introduced; the chosen diagnostic is identical across direct `db_*` and `batch_*`; negative fixtures pin the error path; the regular `shamir_lang` probes still compile; no computed table name can reach the wire after A1.

**Order:** waits for owner question 6. Can run parallel with L-T and L-E. Must finish before L-A because L-A edits `sem/check/builtins/core.rs`.

### L-E — Recursion with host-owned stack limit (E)

**Goal:** lift `T008`; define recursive effect inference and call-chain/depth treatment; emit a guest depth counter as the typed fast path; enforce the real limit with a host `wasmtime` stack budget.

**Owned files:**  
`sem/check/pass/calls.rs`; `sem/effects.rs` if recursive effect propagation changes its representation; `back/ir/ops.rs`; `back/lower/expressions/call.rs`; `back/lower/driver.rs`; `back/emit/support/assemble.rs` (third global); `back/emit/core/helpers.rs` if helper indices move; host `wasm/engine/wasm_engine.rs` and `wasm/wasm_function/call_exec.rs`; recursion tests in `sem/tests/effect_tests.rs`, `back/lower/tests/lowering_tests.rs` only if not owned by L-T, and host engine/runtime tests.

**Observable acceptance:** direct, mutual and deep recursion compile and match an independent Rust reference interpreter; recursion stops with the typed kind-2 depth error at the documented limit; a worst-case recursive frame does not cause a native stack trap at the allowed depth; any residual `StackOverflow` trap maps to the same typed error; the non-recursive chain cap remains 64; recursive `@entry` calls remain rejected; effect inference and depth accounting are defined for cycles; deterministic double compilation passes; fuel bounds the analysis and run.

**Order:** waits for owner question 7. Can run parallel with L-T and L-S. L-E and L-W both touch `back/emit/support/assemble.rs` and `back/emit/core/module.rs` if W needs imports; run **L-E before L-W** (or vice versa, never simultaneously).

### L-W — Wire boundary, B3 and map-key contract (B3 + map-key divergence)

**Goal:** one explicit key grammar at the guest boundary, aligned with the authoritative numeric codec; field names remain the language surface, while host/dictionary translation handles numeric ids. This is the language-owned part of the numeric-wire guest work, not a second implementation of it.

**Owned files:**  
`back/runtime/codec/decode/{root.rs,payload.rs,reject.rs}`; `back/runtime/codec/encode.rs`; `back/runtime/codec/encode/sort.rs`; `back/batch/{template.rs,lower.rs}`; `back/emit/support/db/core.rs`; `back/emit/core/module.rs`; `back/emit/support/assemble.rs`; new `back/runtime/dict/*` if dictionary-table decoding is needed in the guest; `testsupport/vectors.rs`; `testsupport/tests/reference.rs`; host `wasm/bindings/db.rs` and numeric-wire fixtures; `shamir-wasm-host` raw/batch/procedure tests; `shamir-db` `functions/gateway/shamir_lang/**` numeric-wire tests; relevant wire sections of `shamir-lang-design.md` and v2 B3.

**Observable acceptance:** the map-key vectors, design and decoder agree; positive and negative tests cover string, unsigned integer, signed/negative integer, BIN, nil, float and duplicate keys in the correct context; the guest builds the numeric request and decodes numeric replies through the slot/dictionary path; language-visible records still use names; no FieldId appears in source or diagnostics; the existing named fallback is deliberately removed or kept only as explicitly decided; the numeric-wire guest tests become green; if the numeric-wire program already owns this conversion, this lane is reduced to rebase/verification and does not duplicate it.

**Order:** waits for owner questions 1 and 2. If full numeric-wire guest work is in scope, it also waits for L-E (shared assembler/module files) and must finish before L-A (same shared files). Can run alongside L-T/L-S only for the map-key/vector part that does not touch the assembler.

### L-A — Strings, indexing and funclib (A1–A5)

**Goal:** implement string/bytes concatenation, code-point string semantics, qualified calls, the one pure-compute funclib import, and the staged funclib coverage with differential/fuzz oracles.

**Owned files:**  
`front/lexer/{token.rs,scan.rs}` for `::`; `front/parser/expressions.rs` and `front/ast/expression.rs` for qualified call targets; `sem/effects.rs`; `sem/check/builtins/core.rs` and new `sem/check/builtins/text/*`; `sem/check/pass/expression.rs`; `back/ir/ops.rs`; `back/lower/expressions/expr.rs`; `back/runtime/{mod.rs,ops/mod.rs,ops/text/*}`; `back/emit/core/module.rs`; `back/emit/scalar/insts.rs`; `back/emit/support/{assemble.rs,ops/mod.rs,ops/text/*}`; admission `src/{abi.rs,sanitizer.rs}`; host `wasm/wasm_function/linker.rs`, new `wasm/bindings/scalar.rs` plus `bindings/mod.rs`, and the funclib ledger/differential tests in `shamir-wasm-host`; `shamir-lang` testsupport oracle and budget/fuzz tests.

**Observable acceptance:** `+` is binary and family-checked for strings/bytes (and list later in C); mixing families is `T003`; `len(string)` and `s[i]` use code points; `byte_length` retains bytes; `s[i]` returns a one-code-point string and out-of-range is kind 2; `slice`/`substring` share char semantics; string growth checks the 1 MiB cap before allocation and charges fuel; qualified `folder::name` calls are reserved at module scope; no bare aliases; selected funclib builtins are byte-exact against `ScalarRegistry::call` over fixed and seeded random vectors; null arguments raise kind 2; arity uses the registry bounds; arbitrary UTF-8 through lexer/parser/builtins never panics; the import allowlist and linker paired-registration test stay green; the classifier test enumerates all funclib categories with explicit staged/excluded reasons; code-budget tests cover 0/limit/limit+1; the compiler has no new dependency and no runtime query text.

**Order:** waits for owner questions 3, 4 and 5. Must wait for L-T, L-S, L-E and L-W because it reuses their front-end, builtins, assembler/module and runtime files. L-C waits for L-A.

### L-C — List operations (C)

**Goal:** add the immutable list operators on top of the A conventions: `push`, list `+`, `slice`, `set_at`, `reverse` (list and string), `sort`, `keys`.

**Owned files:**  
`sem/effects.rs`; `sem/check/builtins/core.rs`; new `sem/check/builtins/list/*`; `sem/check/pass/expression.rs`; `back/ir/ops.rs`; `back/lower/expressions/expr.rs`; `back/lower/types.rs`; `back/runtime/ops/mod.rs` and new `back/runtime/ops/list/*`; `back/emit/core/module.rs`; `back/emit/support/ops/mod.rs` and new `ops/list/*`; `back/emit/support/value/eq.rs` if sort comparison is shared; testsupport differential reference and list/lambda-facing tests.

**Observable acceptance:** each operation has a differential oracle against a Rust reference in `testsupport`; empty-list and `i32` MIN boundary cases; `set_at` and slice bounds raise kind 2; `sort` rejects non-orderable element types with `T003`, checks the 100 000-element limit before sorting and charges O(n log n) work; `keys(record)` returns canonical sorted strings; list `+` is same-T only; aggregate-allocation counter hits the documented cap and surfaces the existing allocation-exhaustion compute error; deterministic double compilation; no new host import.

**Order:** no new owner question. After L-A because of shared builtins/IR/runtime/emit conventions. L-D waits for L-C.

### L-D — Lambdas and combinators (D)

**Goal:** non-escaping lambdas only as direct arguments of `map`, `filter`, `fold`, `sort_by`, lowered to anonymous named helpers with direct calls only; no function values, tables or `call_indirect`.

**Owned files:**  
`front/lexer/{token.rs,scan.rs}` for lambda delimiters; `front/parser/expressions.rs`; `front/ast/expression.rs`; `sem/effects.rs`; `sem/checks` capture/non-escape checking in `sem/check/pass/expression.rs` and a new `sem/check/lambda.rs` if needed; `back/lower/expressions/{call.rs,mod.rs}` and new `back/lower/expressions/lambda.rs`; `back/lower/driver.rs`; existing `back/emit` helper path only; lambda/combinator tests and differential fuzz fixtures.

**Observable acceptance:** lambdas compile only in the four allowed argument positions; any other position is `T001`; captures are references to immutable outer cells; capturing a reassigned `let` is `T001`; `db_*`/effectful calls inside a lambda are `T007`; `map`/`filter`/`fold`/`sort_by` match an independent reference interpreter; a non-transitive comparator produces a deterministic but unspecified order; direct helper calls only (no tables/indirect calls); function-count and code-budget pressure handled; fuel tests; `| |` vs `||` parsing does not break existing logical-or expressions.

**Order:** no new owner question. After L-C. L-F only if the owner answers question 8.

### L-F — Generics/traits (F)

**Goal:** design-only unless the owner identifies a concrete demand. No code lane, no file ownership, no start date. Revisit only after B and D are complete.

**Order:** waits for owner question 8.

**Serial order summary:** `L-T` starts immediately; `L-S` and `L-E` can start in parallel as soon as their owner answers arrive; `L-W` follows the owner wire decisions and `L-E`; then `L-A` after `L-T`, `L-S`, `L-E`, `L-W`; then `L-C`; then `L-D`. `L-F` is deferred.

## 3. Owner questions

1. **Guest map keys: which grammar should the guest enforce?**  
   **Context:** the guest currently accepts string or any signed integer map key and rejects BIN keys (`decode/root.rs:867-883`, `decode/payload.rs:100-121`), while the rejection vector expects the integer key to fail (`testsupport/vectors.rs:193-199`), the design says non-string keys fail, and the authoritative numeric codec uses unsigned integer keys for protocol maps and BIN field-id keys for storage rows. The host test currently special-cases the disagreement.  
   **Options:** (A) restore a string-only guest codec and translate everything host-side; (B) keep the current “string or signed integer” generic acceptance and update docs/vectors; (C) make key handling context-aware: unsigned integer protocol keys, BIN `K(F)` storage keys, string keys only for language-visible records.  
   **Recommendation:** **C.** Do not treat one generic map-key rule as universal. Replace the misleading `map_non_string_key` vector with context-specific vectors (unsigned protocol key, signed negative key, BIN storage key, BIN in protocol, nil, float, duplicate). If the numeric wire is not ready yet, use A temporarily; do not bless B in the design.

2. **B3 wire target: v2’s name-keyed wire or the numeric peer?**  
   **Context:** v2 B3 says wire bytes stay name-keyed with no descriptor change. `field-id-wasm-guest.md` and the 17.12 owner decision say the guest becomes a numeric peer and string exchange is removed. The branch already carries dictionary imports in admission/SDK/host, but `shamir-lang` still emits name-keyed batch templates and name-keyed response walks.  
   **Options:** (A) keep name-keyed wire for v2 and defer the numeric conversion; (B) adopt the numeric peer as the only target and make the language lane rebase on it; (C) support both modes.  
   **Recommendation:** **B.** Keep names only in the language surface, update v2 B3 to point at the numeric-wire guest design, and do not build a second named/numeric dual mode. If the numeric-wire program already owns the conversion, make this a required prerequisite/integration lane rather than duplicate implementation.

3. **String units: confirm the breaking code-point change.**  
   **Context:** today `len(string)` returns UTF-8 bytes and `s[i]` is list-only. v2 says use code points everywhere: `len(s)` becomes character count, `s[i]` returns a one-character string, and slice/substring use character positions; `byte_length` keeps bytes.  
   **Options:** (A) adopt the v2 code-point rule; (B) keep `len(s)` as bytes and add separate char-based operations; (C) expose both units explicitly in every string call.  
   **Recommendation:** **A.** One string unit for the language, with `len(bytes)` and `byte_length` for byte semantics. This is a deliberate breaking change and should be recorded in the design and migration notes; the O(n) UTF-8 walk is acceptable under the existing work accounting.

4. **Funclib exposure: confirm the single import and how a builtin is identified.**  
   **Context:** v2’s `scalar_call(registry_slot, ...)` names a slot the name-keyed registry does not have. The compiler must know each builtin’s arity and static types without adding a funclib dependency, while the host already has the real registry.  
   **Options:** (A) one host import carrying the qualified name and argument bytes, with a checked-in compiler signature table verified against the host registry by a ledger test; (B) a generated frozen numeric builtin-id table; (C) reimplement selected builtins in guest code.  
   **Recommendation:** **A.** Approve one pure-compute import such as `scalar_call(name_ptr, name_len, args_ptr, args_len) -> i64`, with the compiler’s static signature table checked by a host test enumerating `static_builtin()`; reject C because Unicode tables and determinism would be duplicated. Charge fuel host-side and keep the existing output cap. This needs the paired admission allowlist and linker registration in one change.

5. **Funclib coverage and naming.**  
   **Context:** the registry has 13 categories, not the six listed in v2. `gen` and time-based `datetime` functions are non-deterministic; `text` has quadratic similarity work; regex, crypto and value-navigation need separate capability or resource decisions. v2 also proposes qualified `folder::name` with no bare aliases.  
   **Options:** expose all categories at once; stage strings, then numeric, then explicitly review the rest; or allow bare aliases to shorten common calls.  
   **Recommendation:** **qualified names only**, stage **strings first**, then **numeric**, and make the ledger test classify every category as staged or explicitly excluded with a reason. Exclude `gen`, non-deterministic datetime functions, crypto, value navigation and current regex until a bounded/fuel-metered design exists; decide the datetime civil subset separately. Confirm whether regex remains permanently excluded pending such an engine.

6. **Literal table rule and diagnostic code.**  
   **Context:** `db_get`/`db_insert`/`db_query` currently accept any string expression, and batch table/alias checks are partial and report `T001`. String `+` would otherwise make `"us" + "ers"` a table name.  
   **Options:** (A) leave the rule as is; (B) require a literal string with no constant folding, use a distinct `T012`, and fail at CREATE/CHECK; (C) require a literal string but reuse `T001` for consistency with the existing batch check.  
   **Recommendation:** **B** for safety, with all table/alias checks unified on one code. This is intentionally breaking for stored sources with computed table names; they must fail closed at compile/check time. If the owner wants fewer diagnostic changes, **C** is the acceptable alternative, but the semantic rule should not be weakened.

7. **Recursion limit and host stack budget.**  
   **Context:** recursion is currently rejected (`T008`). `wasmtime`’s default `max_wasm_stack` is 512 KiB and its default async stack is 2 MiB; a worst frame of 1,024 locals at 16 bytes is 16 KiB, so 128 frames is 2 MiB before overhead. Setting “depth 128” without a frame or stack budget is therefore not safe.  
   **Options:** (A) keep depth 128 but impose a recursive-frame locals budget and set `max_wasm_stack` from a measured worst-case frame below the async-stack ceiling; (B) lower the depth to 64 for a simpler worst-case budget; (C) keep 128 and raise the async stack size.  
   **Recommendation:** **A**, with the exact host budget proven by a CI worst-frame test; choose **B** if a per-function recursive frame cap is unacceptable. In either case the host owns the stack limit and maps residual stack traps to the same typed error; the guest counter remains the typed fast path.

8. **Generics/traits demand.**  
   **Context:** v2 leaves generics/traits open, while traits would imply the function-value/abstract-call machinery Stage D deliberately avoids. No concrete demand was found in the evidence available here.  
   **Options:** defer; or name a concrete use case and reorder Stage F after B and D.  
   **Recommendation:** **defer**. Revisit only after structs and lambdas are implemented, and do not introduce function tables or indirect calls without a separate design and admission review.
