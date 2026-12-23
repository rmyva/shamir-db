# SHAMIR-LANG-EXPRESSIVENESS — decision report

**Branch:** `numeric-fkqshlang-2210`  
**Integration baseline:** `09f966738`  
**Scope:** Fork, draft PR #335. Not upstream.  
**Status:** All eight questions decided. No outstanding owner-only decisions.

The governing direction is the owner's 20.12 decision to retain `shamir` and make it as complete as possible. Completeness means expanding the language without weakening deterministic execution, resource bounds, the numeric-wire contract, or the compiler's isolation.

This report distinguishes the **observed repository state** from the **decisions for implementation**. All evidence is from read-only inspection; no runtime behaviour was tested.

## Decision summary

| # | Subject | Decision | Disposition |
|---|---|---|---|
| 1 | Guest map keys | **C — context-aware grammar** | Required numeric-wire correction |
| 2 | B3 wire target | **B — numeric peer only** | Required integration prerequisite |
| 3 | String units | **A — Unicode code points** | Breaking change approved |
| 4 | Funclib import | **A — qualified name, single import** | Approved with host enforcement |
| 5 | Funclib coverage | **Qualified only; staged exposure** | Strings → math → reviewed remainder |
| 6 | Literal identifiers | **B — literal only, T012** | Breaking change approved |
| 7 | Recursion | **A — depth 128 with proven frame budget** | Conditional on safety gates |
| 8 | Generics and traits | **Defer** | Revisit after B and D |

For compactness, source paths below use these repository-relative prefixes:

- `L/` = `crates/wasm/shamir-lang/src/`
- `H/` = `crates/wasm/shamir-wasm-host/src/`
- `A/` = `crates/wasm/shamir-wasm-admission/src/`
- `F/` = `crates/query/shamir-funclib/src/`
- `D/` = `docs/dev-artifacts/design/`
- `R/` = `docs/dev-artifacts/reports/`

---

## 1. Guest map keys: which grammar should the guest enforce?

**Decision: C — context-aware key handling.** Implement the numeric grammar directly. Do not adopt generic string-or-integer acceptance as the contract, and do not introduce a new string-only intermediate implementation.

The binding grammar is:

| Context | Accepted map keys |
|---|---|
| Protocol DTOs and numeric variants | Unsigned MessagePack integer |
| Operation, binding and output slots | Unsigned MessagePack integer, within the declared namespace |
| Storage documents, recursively | Canonical `BIN K(F)` |
| Language-visible records and local named envelopes | UTF-8 strings |

For `K(F)`, require a nonzero published field ID encoded in the smallest applicable 1/2/4/8-byte little-endian representation. For protocol identifiers, reject signed integer markers even when their decoded mathematical value is positive. Select the grammar from the enclosing schema, never by inspecting the first key.

**Reason:** `D/field-id-wire.md:13–16` explicitly distinguishes unsigned grammar keys from binary document keys and prohibits key-based grammar inference. The current guest checks `TAG_STRING` or `TAG_I64` at `L/back/runtime/codec/decode/root.rs:867–881`, while `L/back/runtime/codec/decode/payload.rs:100–121` rejects binary keys. The conflict between `L/testsupport/vectors.rs:193–199` and the exception in `H/tests/runtime/lang/raw/codec_tests.rs:51–64` demonstrates that the existing generic oracle is no longer meaningful.

**Risk:** A permissive decoder could silently confuse an operation slot, a user field ID and a language property. Prevent that through explicit decode contexts, marker-level validation before scalar normalization, duplicate detection, and separate conformance vectors.

Required vector coverage:

- Valid unsigned protocol keys, including zero.
- Negative integers and positive integers encoded with signed markers.
- Valid canonical `K(F)` keys at every width boundary.
- Zero and nonminimal-width document IDs.
- Binary keys in protocol maps and integer keys in documents.
- String keys in numeric maps.
- Nil, float, mixed-domain and duplicate keys.
- Nested documents inside arrays.
- Unknown field IDs, including the permitted refresh-and-retry path.

Remove the host test's vector-specific exception when the contextual vectors replace it. A temporary existing host adapter may remain until the numeric guest cutover; it is not a new codec contract.

---

## 2. B3 wire target: v2’s name-keyed wire or the numeric peer?

**Decision: B — the numeric peer is the only target.** Amend the B3 design accordingly. Assign the conversion to the numeric-wire guest integration lane and make its completion a prerequisite for declaring B3 complete.

Preserve:

- Named fields in `shamir` source.
- Structural record identity.
- Human-readable diagnostics.
- The existing canonical structural `call_signature` grammar.

Replace:

- Named wire templates with numeric DTO templates.
- Named response traversal with slot-based traversal.
- Named document exchange with recursive `K(F)` encoding.
- The permanent named/numeric host-dispatch model with a single numeric guest exchange contract.

This does **not** mean converting table names, database names, function names or every string-valued operand into field IDs. Their owning specifications determine their representation.

**Reason:** The 15.12 owner record established numeric-only OQL/DDL and user-field exchange but initially exempted local WASM contracts (`R/2026-12-15-owner-decisions.md:8–21,33`). The later, more specific binding decision at `D/field-id-wasm-guest.md:5–9,49–53` requires the guest to become a numeric peer and ultimately eliminates string-based exchange, superseding `D/shamir-lang-v2-expressiveness.md:33`. The current branch has dictionary imports at `A/sanitizer.rs:87–102`, but `H/wasm/bindings/db.rs:200–203,244–266` still explicitly supports the named language guest through host-side lowering and reply conversion. Structural signature metadata remains a separate concern under `D/shamir-lang-call-refs-addendum.md:49–53`.

**Risk:** Removing the named adapter prematurely could break stored procedures, validators and checked calls even while ordinary numeric SDK requests continue working. Limit that risk with a coordinated cutover rather than permanent dual-mode support:

1. Complete guest dictionary acquisition, validation and field resolution.
2. Implement numeric requests, storage documents and responses.
3. Migrate validators and checked-call document handling.
4. Verify byte-level interoperability and negative rejection fixtures.
5. Remove the named execution path and its compatibility fixtures.

The review at `R/review-numeric-merges.md:165–171` correctly distinguishes a coverage ledger from an emitted-byte oracle. B3 must require actual byte conformance, not merely successful source compilation or builtin classification.

**Implementation ownership:** Follow `D/field-id-wasm-guest.md:318–327`. Do not create a second translator or competing implementation in the expressiveness lane. Reuse the numeric program's dictionary authority and conformance vectors.

---

## 3. String units: confirm the breaking code-point change

**Decision: A — adopt Unicode scalar values as the language's string indexing unit.** Approve the breaking change.

| Operation | Semantics |
|---|---|
| `len(s)` | Number of Unicode scalar values |
| `len(bytes)` | Number of bytes |
| `s[i]` | One-scalar `string`, zero-based |
| String slicing | Start and length in Unicode scalar values |
| `strings::substring` | Start and length in Unicode scalar values |
| `strings::index_of` | Zero-based scalar position, or `-1` |
| `strings::byte_length` | UTF-8 byte count |

Out-of-range direct indexing raises kind 2. Substring operations follow the existing funclib semantics: negative arguments fail, a past-end start yields an empty string, and excessive length truncates at the end.

No implicit normalization, grapheme-cluster indexing or new `char` primitive.

**Reason:** The existing byte-based language semantics are documented at `D/shamir-lang-design.md:151`, while `D/shamir-lang-v2-expressiveness.md:11` explicitly proposes a consistent code-point model. The actual OQL implementation already uses `.chars().count()`, `.chars().skip().take()` and scalar-position conversion at `F/functions/text/strings/core.rs:119–144,215–227`. Sharing this unit avoids a particularly undesirable database inconsistency in which the same string expression produces different positions in a stored function and its calling query.

**Risk:** Existing stored sources may use `len(s)` for protocol sizes, binary allocation or UTF-8 limits; those expressions would silently change meaning after recompilation. Require a migration note and source migration guidance directing such uses to `strings::byte_length`, with explicit recompilation review rather than silent reinterpretation.

Additionally, UTF-8 indexing is linear and repeated indexing can become quadratic. Charge actual traversal work, retain fuel and allocation limits, and include multibyte, combining-character and supplementary-plane cases in the differential fixtures.

For example, `"é"` has length 1 and byte length 2, while `"e\u{301}"` has length 2 and byte length 3. These are intentionally distinct without normalization.

---

## 4. Funclib exposure: confirm the single import and how a builtin is identified

**Decision: A — one qualified-name pure-compute import with a checked-in compiler signature table and host-side enforcement.**

Approve the ABI:

```text
shamir_host.scalar_call(
    name_ptr: i32,
    name_len: i32,
    args_ptr: i32,
    args_len: i32
) -> i64
```

The language spells a builtin `strings::lower`; the ABI carries the registry's canonical UTF-8 name `strings/lower`. The arguments are a bounded encoded argument sequence, and the result uses the established packed pointer/length convention.

The import must dispatch exclusively through an explicit reviewed builtin allowlist over `static_builtin()`. It must not provide access to arbitrary registered functions.

**Reason:** The registry is name-keyed: `F/registry.rs:150–153,193–219` provides lookup, invocation and name enumeration, not stable numeric slots. `FnEntry` contains arity and semantic flags but no static argument/result type schema (`F/registry.rs:88–109`), so a compiler signature table is genuinely necessary and cannot be reconstructed from the registry alone. The host already owns the implementation, and `D/shamir-lang-v2-expressiveness.md:13` explains why reproducing Unicode and other native builtin implementations inside the guest would consume code budget and create a second semantic authority.

**Risk:** An unrestricted name-based import would allow handcrafted WASM to bypass compiler restrictions, while a stale compiler table could introduce type or arity drift. Enforce the following as acceptance conditions:

- The compiler accepts only statically resolved, approved qualified names.
- The host independently checks the allowlist, arity, argument representation, types and result representation.
- No dynamic function-name expression or registry extension is exposed through this import.
- Charge host fuel before expensive processing, with input-dependent costing and bounded output.
- Preserve the existing 1 MiB string amplification ceiling and extend equivalent output checks to other applicable operations.
- Reject unsupported values rather than implicitly coercing them into a different language type.
- Map builtin errors into the existing typed guest error model.

The ledger test must enumerate `static_builtin().names()`, verify name coverage, arity and applicable purity/determinism flags, and use positive and negative invocation fixtures to verify static type claims. Registry enumeration alone cannot prove those claims.

Admission allowlisting, exact import-signature validation, linker registration, paired-list tests and compiler import-budget updates must land together. The existing admission list is at `A/sanitizer.rs:87–102`; the distinction between the compiler's generated-module ceiling and admission's larger ceiling is documented at `D/shamir-lang-design.md:459,490` and `D/shamir-lang-call-refs-addendum.md:55`.

**Numeric-wire clarification:** A qualified builtin name is a function identifier on a local compute ABI, not a document field key or OQL protocol member. A frozen numeric builtin-ID system is therefore neither required by FK1 nor justified by the present registry.

---

## 5. Funclib coverage and naming

**Decision: Qualified names only, staged exposure, and a total per-builtin classification ledger.**

The first implementation wave is deterministic, bounded string operations. The second is deterministic, representable numerical operations from `math`. The third begins with the deterministic civil-calendar subset, followed by individually reviewed families.

No bare aliases for imported funclib functions. Existing language primitives such as `len` remain language primitives; they are not aliases automatically generated from the registry.

### Binding category disposition

| Registry category | Decision | Admission condition |
|---|---|---|
| `strings` | **Wave 1** | Deterministic, bounded, non-regex operations; include both padding directions |
| `math` | **Wave 2** | Representable input/output types, defined overflow and non-finite behaviour |
| `datetime` | **Wave 3, civil subset** | Explicit input only; no clock, ambient timezone or locale |
| `null` | Staged after typing review | Preserve optional-type and missing-versus-nil semantics |
| `arrays` | Staged with Stage C/D | Typed homogeneous lists, allocation and work bounds |
| `cast` | Staged after conversion review | Explicit conversions with defined range and precision behaviour |
| `validate` | Staged, non-regex subset | Bounded work and deterministic formats |
| `encode` | Staged after amplification review | Checked input/output size ratios and fuel |
| `text` | Staged selectively | Individually costed operations; similarity functions withheld |
| `object` | Deferred | Structural record semantics and representable result types |
| `value_nav` | Excluded from current ABI | Requires a separately designed typed navigation model |
| `gen` | Excluded | Nondeterministic generation is not a pure-compute capability |
| `crypto` | Excluded | Separate capability, resource and security review required |

**Regex:** Excluded indefinitely under the current design, including regex operations registered outside `strings`. Reopening requires a separately approved bounded, fuel-metered implementation. It is not a promised subsequent wave, nor a permanent prohibition on all future designs.

**Datetime:** Approve deterministic civil-calendar operations as a future wave now. Exclude `now`, `age` and any equivalent operation that obtains an implicit current time. If elapsed time is needed, accept explicit timestamps as operands.

**Reason:** `F/lib.rs:56–80` registers all 13 categories, and `D/shamir-lang-v2-expressiveness.md:97` acknowledges that the original classification was incomplete. The clock dependency is explicit at `F/functions/datetime/core.rs:16–17,596–612`, similarity work is visible at `F/functions/text/text/core.rs:14–15,38–43`, and user-supplied regex compilation also occurs at `F/functions/text/validate/core.rs:16–18,412`. Qualified naming follows `D/shamir-lang-v2-expressiveness.md:15` and avoids collisions between registry folders and language identifiers.

**Risk:** Category-level approval alone could accidentally expose a newly registered function that reads ambient state, performs excessive native work, or returns an unsupported value. Make the ledger exhaustive at the individual function-name level: every name must be classified as enabled, staged or excluded with a reason, and an unclassified addition must fail CI.

Purity is necessary but insufficient. A deterministic operation that requires quadratic CPU work or excessive allocation is not approved merely because its registry flags say `pure` and `deterministic`.

---

## 6. Literal table rule and diagnostic code

**Decision: B — require compile-time string literals without constant folding and introduce `T012`.**

Apply a unified literal requirement to:

- Table arguments of `db_get`, `db_insert` and `db_query`.
- Table and alias arguments of all applicable `batch_*` operations.
- Alias selectors in response projections and reference operations.
- Statically selected checked-call function names, preserving any existing stronger restrictions.

Accept a direct string literal, optionally wrapped in transparent grouping parentheses. Reject variables, constant bindings, concatenations, function results, interpolation and every other computed expression, even where its value could theoretically be folded at compile time.

Examples:

| Expression in a table position | Result |
|---|---|
| `"users"` | Accepted |
| `("users")` | Accepted |
| `"us" + "ers"` | `T012` |
| `table_name` | `T012` |
| `strings::lower("USERS")` | `T012` |

Use `T012` consistently for violation of the literal-identifier rule. Preserve `T001` for ordinary type errors and `T010` for contextual result failures; avoid redundant cascaded diagnostics.

**Reason:** `L/sem/check/builtins/core.rs:326–355` currently checks the table expression for string assignability, not literal syntax. The batch mutation path already performs a literal check but reports `T001` at `L/sem/check/builtins/batch/mutation.rs:48–59`, and its literal helper accepts transparent groups at `:246–249`. The intended fail-closed requirement and its breaking nature are explicitly recorded at `D/shamir-lang-v2-expressiveness.md:79`.

**Risk:** Previously valid stored sources containing computed identifiers will fail compilation, and external consumers may currently classify every such failure as `T001`. Publish the diagnostic change, add CREATE and CHECK regression fixtures, and provide a predeployment inventory/check of stored sources before recompilation or artifact replacement.

Existing persisted artifacts require an explicit migration or invalidation policy: checking only newly submitted source must not be mistaken for enforcement over already compiled code.

The literal restriction is a static safety and auditability rule, **not an authorization mechanism**. Runtime repository scoping, principal authorization and gateway validation remain mandatory even for literal identifiers.

---

## 7. Recursion limit and host stack budget

**Decision: A — approve a maximum recursive depth of 128, subject to an enforced recursive-frame budget and a proven host stack budget.** Do not raise the async stack size as the initial solution.

Retain the existing nonrecursive chain limit of 64 and the prohibition on calling a marked entry recursively. The combined stack consumption of recursive frames, ordinary helpers and runtime calls must fit the host budget.

### Binding implementation rules

1. **Analyse recursive components.** Replace rejection-only cycle handling with strongly connected component analysis. Infer effects across each recursive component to a fixed point, and compute ordinary call-chain depth over the condensed graph.
2. **Bound recursive frames.** Introduce a separate compiler limit for recursive functions, accounting for emitted parameters, locals, compiler-generated temporaries, operand stack and call overhead. A source-local count alone is insufficient.
3. **Host owns the hard ceiling.** Configure `max_wasm_stack` explicitly through the shared engine configuration. Retain the current async-stack ceiling and reserve adequate capacity for host execution.
4. **Guest owns the early typed failure.** Count active recursive frames across direct and mutual recursion. Permit 128; reject entry into frame 129 with kind 2, `call depth exceeded`.
5. **Preserve module invariants.** Prefer a reserved runtime bookkeeping cell over an additional mutable global if this preserves the existing emitted-module policy without compromising integrity; otherwise explicitly revise the generated-module budget and its tests.
6. **Map residual stack traps.** Convert Wasmtime `StackOverflow` into the same typed depth error for compiled `shamir` execution, without conflating unrelated traps or masking fuel exhaustion.
7. **Gate activation on CI evidence.** Until the worst-frame suite demonstrates the budget, keep the existing recursion rejection enabled.

**Reason:** The current implementation reports `T008` at `L/sem/check/pass/calls.rs:165–181` and removes cyclic endpoints from subsequent analysis at `:12–14,183–209`, so enabling recursion requires more than deleting a diagnostic. The stack coupling and two-global conflict are documented in `D/shamir-lang-v2-expressiveness.md:96,99`; the actual shared configuration and trap handling are at `H/wasm/engine/wasm_engine.rs:313–339` and `H/wasm/wasm_function/call_exec.rs:478–485`. The generated module currently emits its globals at `L/back/emit/support/assemble.rs:147–148`, consistent with the two-global policy at `D/shamir-lang-design.md:490`. Lowering depth alone does not establish safety: 64 × 16 KiB is still 1 MiB before overhead, already greater than the cited 512 KiB default Wasm stack limit.

**Risk:** A nominal 128-frame limit can still fail early on large compiled frames, particular execution tiers, or platforms with different native stack layouts. Increasing async-stack allocation instead would also increase per-invocation memory pressure and reduce concurrency capacity.

The CI acceptance gate must cover:

- Exact depth 128 and rejected depth 129.
- Direct and mutual recursion.
- Worst admitted recursive frames with maximally live temporaries.
- Recursive functions reached through long nonrecursive helper chains.
- Runtime helper calls at maximum admitted depth.
- Both execution tiers and supported operating systems.
- Recursive effect propagation, including attempts to hide database effects.
- Fuel exhaustion independently of depth exhaustion.
- Residual stack-trap mapping.

**Budget decision:** Use the existing 512 KiB Wasm default as the initial explicit engineering target, not as a claim that it is sufficient. Establish the recursive-frame cap against that target in CI; a larger explicit Wasm budget may be adopted only with evidence of sufficient headroom beneath the async-stack ceiling. The final numeric frame cap is an engineering measurement, not an unresolved owner choice.

If the lane cannot establish the required bound, recursion remains disabled until corrected. It must not ship with an unproven 128-frame promise.

---

## 8. Generics/traits demand

**Decision: Defer user-defined generics and traits.** Keep Stage F outside the current expressiveness implementation sequence.

Continue with:

- Structural structs and transparent aliases.
- Contextually typed collection intrinsics.
- Typed list operations.
- Non-escaping lambdas lowered to direct helper calls.
- Existing static, structural checked-call signatures.

Reopen Stage F after B and D are complete and there is a concrete, demonstrated use case that those mechanisms cannot reasonably express.

**Reason:** `D/shamir-lang-v2-expressiveness.md:47–51,57–59` deliberately obtains higher-order collection operations without first-class function values, indirect calls or tables. Structural declaration support is already present at `L/sem/check/pass/declarations.rs:98–104`, while `D/shamir-lang-design.md:459,490–491` imposes tight function, table and generated-module constraints. The current evidence does not establish a production requirement sufficient to justify generic instantiation growth, resolver changes or dynamic trait dispatch.

**Risk:** Deferral may lead to repeated handwritten helper functions and limited reusable abstractions. Record real examples of such duplication during B–E implementation and use them to evaluate a later bounded, statically monomorphized generics design.

Generics and traits should not be treated as inseparable. A future design may approve bounded static generics without approving trait objects, function tables or indirect calls. Any proposal introducing dynamic dispatch requires its own admission and resource-budget review.

---

## Implementation handoff

The following ordering permits independent lanes to start without another owner decision.

| Lane | Work | Dependency |
|---|---|---|
| SHL-WIRE | Contextual codec, numeric guest, dictionary integration, B3 cutover | Numeric-wire program coordination |
| SHL-SAFETY | Literal identifiers, `T012`, CREATE/CHECK fixtures | Start immediately; precedes string concatenation release |
| SHL-STRING | Code-point length, indexing, slicing and migration semantics | Coordinate runtime helper ownership with SHL-WIRE |
| SHL-FUNC-ABI | Qualified syntax, compiler signature table, single import, host allowlist, exhaustive ledger | Start immediately |
| SHL-FUNC-STR | Reviewed non-regex string builtins | SHL-FUNC-ABI; align with SHL-STRING |
| SHL-FUNC-MATH | Reviewed numerical builtins | SHL-FUNC-ABI and string-wave acceptance |
| SHL-B | Preserve landed structural declarations; integrate numeric B3 | SHL-WIRE for B3 completion |
| SHL-C/D | Lists and non-escaping direct-call lambdas | Structural typing and shared resource accounting |
| SHL-E | Recursive component analysis, frame budget and host enforcement | Can begin design now; activation requires CI stack evidence |
| SHL-F | Generics and traits | Deferred |

The existing structural declaration work in commit `f1e52058c` should be retained, not reimplemented. The classification-ledger precedent from `dbbeac244` is useful for funclib inventory, but must be supplemented with behavioural and ABI conformance fixtures.

No lane should independently redefine the numeric-wire representation, introduce a second builtin registry, or widen the language's admission surface without the paired host changes.

## Recommendations overridden

**None of the eight primary recommendations are rejected.** All eight are adopted, with three binding clarifications:

- **#1:** Do not invest in a new temporary string-only implementation; retain only the existing transitional adapter until numeric cutover.
- **#5:** Regex exclusion is indefinite under the current design, not an irrevocable ban on a future bounded engine. The deterministic civil-calendar subset is approved for a subsequent wave.
- **#7:** Depth 128 is approved as a language target, not as an unconditional release promise. Actual frame and host stack budgets must be demonstrated before activation.

**Owner-only questions remaining:** None.

**Research execution:** Repository documents, review reports, source code and read-only Git history inspected. No files changed, no builds or tests executed, and no Git state modified.
