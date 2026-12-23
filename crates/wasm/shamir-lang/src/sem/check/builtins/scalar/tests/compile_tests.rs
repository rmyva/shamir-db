//! Modules with qualified builtins: the one added import, its signature and
//! the compiler's import budget. `compile` also verifies the IR and
//! self-admits the module, which validates the emitted operand stack.

use wasmparser::{Parser, Payload, TypeRef, ValType};

use crate::{compile, CompileOptions, CompiledModule, Stage};

fn compiled(source: &str) -> CompiledModule {
    let mut options = CompileOptions {
        stage: Stage::Procedures,
        ..CompileOptions::default()
    };
    options
        .callable_catalog
        .insert("remote".to_string(), b"procedure()->i64".to_vec());
    compile(source, &options).unwrap_or_else(|error| panic!("{source}: {error:?}"))
}

/// Imports as `(name, params, results)` in import order.
fn imports(wasm: &[u8]) -> Vec<(String, Vec<ValType>, Vec<ValType>)> {
    let mut types = Vec::new();
    let mut found = Vec::new();
    for payload in Parser::new(0).parse_all(wasm) {
        match payload.expect("valid wasm") {
            Payload::TypeSection(reader) => {
                for ty in reader.into_iter_err_on_gc_types() {
                    types.push(ty.expect("type"));
                }
            }
            Payload::ImportSection(reader) => {
                for import in reader.into_imports() {
                    let import = import.expect("import");
                    let (TypeRef::Func(index) | TypeRef::FuncExact(index)) = import.ty else {
                        panic!("non-function import {}", import.name);
                    };
                    let ty = &types[index as usize];
                    found.push((
                        import.name.to_string(),
                        ty.params().to_vec(),
                        ty.results().to_vec(),
                    ));
                }
            }
            _ => {}
        }
    }
    found
}

fn import_names(wasm: &[u8]) -> Vec<String> {
    imports(wasm).into_iter().map(|import| import.0).collect()
}

#[test]
fn a_module_without_qualified_builtins_keeps_one_import() {
    let module = compiled("@entry scalar probe(s: string) -> i32 { return len(s); }");
    assert_eq!(import_names(&module.wasm), ["raise_error"]);
}

#[test]
fn builtin_calls_share_one_exactly_typed_import() {
    let source = "@entry scalar probe(s: string, n: i64) -> bool {
                    let low = strings::lower(s);
                    let many = strings::repeat(low, n);
                    let size = strings::byte_length(many);
                    return size > 0 && strings::contains(many, \"a\");
                  }";
    let module = compiled(source);
    let found = imports(&module.wasm);
    assert_eq!(found.len(), 2);
    assert_eq!(found[1].0, "scalar_call");
    assert_eq!(found[1].1, [ValType::I32; 4]);
    assert_eq!(found[1].2, [ValType::I64]);
    for name in [
        "strings/lower",
        "strings/repeat",
        "strings/byte_length",
        "strings/contains",
    ] {
        assert!(
            module
                .wasm
                .windows(name.len())
                .any(|window| window == name.as_bytes()),
            "{name} is not in the module"
        );
    }
    assert_eq!(module.wasm, compiled(source).wasm);
}

#[test]
fn block_opening_and_nested_arguments_lower() {
    compiled(
        "@entry scalar probe(s: string, flag: bool) -> string {
           let out = strings::repeat(flag ? s : \"b\", flag && len(s) > 0 ? 2 : 3);
           while (strings::contains(strings::lower(out), flag || false ? \"a\" : \"b\")) {
             return strings::lower(strings::repeat(out, strings::byte_length(s)));
           }
           return out;
         }",
    );
}

#[test]
fn validators_and_procedures_may_call_builtins() {
    let validator = compiled(
        "@entry validator check(record: { name: string }?, old_record: { name: string }?)
           -> Validation {
           if (is_null(record)) { return accept(); }
           let current: { name: string } = unwrap(record);
           if (strings::byte_length(current.name) == 0) { return reject(\"name\", \"empty\"); }
           return accept();
         }",
    );
    assert_eq!(
        import_names(&validator.wasm),
        ["raise_error", "scalar_call"]
    );

    let procedure = compiled(
        "@entry procedure p(key: string) -> { id: i64 }? {
           let row: { id: i64 }? = db_get(\"users\", strings::lower(key));
           return row;
         }",
    );
    assert_eq!(
        import_names(&procedure.wasm),
        ["raise_error", "db_get", "scalar_call"]
    );
}

#[test]
fn the_import_budget_is_ten_with_every_capability() {
    let module = compiled(
        "@entry procedure caller() -> i64 {
           let user: { id: i64 }? = db_get(\"users\", 1);
           let rows: [{ id: i64 }] = db_query(\"users\", null);
           let stored: { id: i64 } = db_insert(\"users\", { id: 1 });
           let plan = request(batch_read(batch(), \"r\", \"users\", null));
           let response = db_execute(plan);
           let result: [{ id: i64 }]? = response_rows(response, \"r\");
           if (is_null(user) || is_null(result)) { return call(\"remote\", {}); }
           return stored.id + to_i64(len(rows)) + strings::byte_length(\"x\");
         }",
    );
    assert_eq!(
        import_names(&module.wasm),
        [
            "raise_error",
            "db_get",
            "db_insert",
            "db_query",
            "db_execute",
            "call_checked",
            "scalar_call",
            "db_dictionary",
            "db_touch_fields",
            "db_refresh",
        ]
    );
}

#[test]
fn every_enabled_builtin_compiles_deterministically() {
    for signature in crate::sem::SCALAR_SIGNATURES {
        let kind = |ty: &crate::sem::ScalarType| match ty {
            crate::sem::ScalarType::String => "string",
            crate::sem::ScalarType::I64 | crate::sem::ScalarType::Number => "i64",
            crate::sem::ScalarType::F64 => "f64",
            crate::sem::ScalarType::Bool => "bool",
            crate::sem::ScalarType::StringList => "[string]",
        };
        let params: Vec<String> = signature
            .params
            .iter()
            .enumerate()
            .map(|(index, ty)| format!("p{index}: {}", kind(ty)))
            .collect();
        let args: Vec<String> = (0..signature.params.len())
            .map(|index| format!("p{index}"))
            .collect();
        let source = format!(
            "@entry scalar probe({}) -> {} {{ return {}({}); }}",
            params.join(", "),
            kind(&signature.result),
            signature.name.replacen('/', "::", 1),
            args.join(", ")
        );
        let module = compiled(&source);
        assert_eq!(
            import_names(&module.wasm),
            ["raise_error", "scalar_call"],
            "{source}"
        );
        assert_eq!(module.wasm, compiled(&source).wasm, "{source}");
    }
}

#[test]
fn string_operations_need_no_host_import() {
    let source = "@entry scalar probe(s: string, b: bytes, i: i32) -> string {
                    let t = s + \"é\";
                    let c = b + b;
                    if (len(t) > 0 && len(c) == 0) { return t[i]; }
                    return slice(i > 0 ? t : s, i, len(s)) + s[i > 0 ? 1 : 0];
                  }";
    let module = compiled(source);
    assert_eq!(import_names(&module.wasm), ["raise_error"]);
    assert_eq!(module.wasm, compiled(source).wasm);
}

#[test]
fn list_operations_need_no_host_import() {
    let source = "@entry scalar probe(
                      xs: [i64], fs: [f64], ss: [string], r: { b: i64, a: i64 }, i: i32
                  ) -> [string] {
                    let a = push(xs, 1) + slice(xs, i, i > 0 ? 1 : 2) + set_at(xs, i > 0 ? 0 : 1, 3);
                    let n = len(sort(a)) + len(sort(fs)) + len(reverse(a));
                    if (n > 0) { return sort(ss) + [reverse(ss[i > 0 ? 0 : 1])]; }
                    return keys(r);
                  }";
    let module = compiled(source);
    assert_eq!(import_names(&module.wasm), ["raise_error"]);
    assert_eq!(module.wasm, compiled(source).wasm);
}

#[test]
fn numeric_builtins_compile_over_floats() {
    let source = "@entry scalar probe(x: f64, y: f64) -> f64 {
                    let low = math::min(x, y, 0.5);
                    let high = math::max(low, x);
                    if (math::between(high, low, y)) { return math::clamp(x, low, high); }
                    return math::sqrt(math::max(high, 0.0));
                  }";
    let module = compiled(source);
    assert_eq!(import_names(&module.wasm), ["raise_error", "scalar_call"]);
    assert_eq!(module.wasm, compiled(source).wasm);
}
