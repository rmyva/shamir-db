//! Execution tests of compiled `@entry procedure` modules against an
//! in-memory database gateway: the direct `db_get` / `db_insert` /
//! `db_query` intrinsics encode their arguments with the guest codec, call
//! the real host imports and decode the answer into the contextual result
//! type (kind-3 failures on a shape mismatch).
use crate::gateway::db_gateway::{DbGateway, DbGatewayError};
use crate::{
    AdmissionPolicy, FnBatch, FnCtx, FunctionError, Params, ShamirFunction, ShamirStage, TierMode,
    WasmEngine, WasmFunction, WasmLimits,
};
use shamir_lang::{compile, CompileOptions};
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;
use std::sync::{Arc, Mutex};

/// Rows live in memory; `get` matches a scalar key against `id` or a record
/// key against every listed field, `query` filters the same way, `insert`
/// stores the document with a generated `id` (rows.len() + 1).
// Test fixture: one short critical section per call, no contention.
struct MemoryDb {
    rows: Mutex<Vec<QueryValue>>,
}

fn field<'a>(row: &'a QueryValue, name: &str) -> Option<&'a QueryValue> {
    match row {
        QueryValue::Map(map) => map.get(name),
        _ => None,
    }
}

fn matches(row: &QueryValue, filter: &QueryValue) -> bool {
    match filter {
        QueryValue::Map(wanted) => wanted
            .iter()
            .all(|(name, value)| field(row, name) == Some(value)),
        scalar => field(row, "id") == Some(scalar),
    }
}

#[async_trait::async_trait]
impl DbGateway for MemoryDb {
    async fn get(
        &self,
        _repo: &str,
        _table: &str,
        key: QueryValue,
    ) -> Result<Option<QueryValue>, DbGatewayError> {
        let rows = self.rows.lock().expect("rows lock");
        Ok(rows.iter().find(|row| matches(row, &key)).cloned())
    }

    async fn insert(
        &self,
        _repo: &str,
        _table: &str,
        doc: QueryValue,
    ) -> Result<QueryValue, DbGatewayError> {
        let QueryValue::Map(mut map) = doc else {
            return Err(DbGatewayError::Execution("document must be a map".into()));
        };
        let mut rows = self.rows.lock().expect("rows lock");
        let id = i64::try_from(rows.len()).unwrap_or(0) + 1;
        map.insert("id".to_string(), QueryValue::Int(id));
        let stored = QueryValue::Map(map);
        rows.push(stored.clone());
        Ok(stored)
    }

    async fn query(
        &self,
        _repo: &str,
        _table: &str,
        filter: Option<QueryValue>,
    ) -> Result<Vec<QueryValue>, DbGatewayError> {
        let rows = self.rows.lock().expect("rows lock");
        Ok(rows
            .iter()
            .filter(|row| filter.as_ref().is_none_or(|wanted| matches(row, wanted)))
            .cloned()
            .collect())
    }

    async fn execute(&self, _request: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }
}

fn map_of(entries: &[(&str, QueryValue)]) -> QueryValue {
    let mut map = new_map();
    for (key, value) in entries {
        map.insert((*key).to_string(), value.clone());
    }
    QueryValue::Map(map)
}

fn int(value: i64) -> QueryValue {
    QueryValue::Int(value)
}

fn text(value: &str) -> QueryValue {
    QueryValue::Str(value.to_string())
}

/// Users: id 1 Ada (admin), id 2 Bob (user), id 3 Eve (admin).
fn users() -> Arc<MemoryDb> {
    Arc::new(MemoryDb {
        rows: Mutex::new(vec![
            map_of(&[
                ("id", int(1)),
                ("name", text("Ada")),
                ("role", text("admin")),
            ]),
            map_of(&[
                ("id", int(2)),
                ("name", text("Bob")),
                ("role", text("user")),
            ]),
            map_of(&[
                ("id", int(3)),
                ("name", text("Eve")),
                ("role", text("admin")),
            ]),
        ]),
    })
}

async fn compiled(source: &str) -> WasmFunction {
    compiled_with(source, false).await
}

async fn compiled_with(source: &str, allow_recursion: bool) -> WasmFunction {
    let options = CompileOptions {
        stage: ShamirStage::Procedures,
        allow_recursion,
        ..CompileOptions::default()
    };
    let module = compile(source, &options).expect("procedure source compiles");
    let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
    let (function, _report) = WasmFunction::from_binary_admitted_blocking(
        engine,
        &module.wasm,
        WasmLimits::default(),
        TierMode::Auto,
        AdmissionPolicy::Load,
    )
    .await
    .expect("procedure module admitted and loaded");
    function
}

fn params_from(entries: &[(&str, QueryValue)]) -> Params {
    let map: TMap<String, QueryValue> = entries
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    Params::from_map(map)
}

async fn call_with(
    function: &WasmFunction,
    db: Arc<MemoryDb>,
    params: &Params,
) -> Result<QueryValue, FunctionError> {
    let ctx = FnCtx::new().with_db(db, "main".to_string());
    function.call(&ctx, &FnBatch::new(), params).await
}

/// kind 3 marker helper; marker format derived from `raise.rs`:
/// `FunctionError::Compute(format!("guest codec: {message}"))`.
fn assert_codec(error: &FunctionError, marker: &str) {
    assert!(
        matches!(error, FunctionError::Compute(message)
            if message.contains(&format!("guest codec: {marker}"))),
        "expected codec marker {marker}, got {error}"
    );
}

const FIND: &str = "@entry procedure find(key: i64) -> i64 {\n\
     let user: { id: i64, name: string }? = db_get(\"users\", key);\n\
     if (is_null(user)) { return -1; }\n\
     return unwrap(user).id;\n\
     }\n";

#[tokio::test]
async fn db_get_returns_the_row_or_null() {
    let function = compiled(FIND).await;
    // derivation: key 2 matches the row with id 2, whose id field is 2; the
    // scalar key travels as a msgpack integer and `get` matches it with `id`.
    assert_eq!(
        call_with(&function, users(), &params_from(&[("key", int(2))]))
            .await
            .expect("present row"),
        int(2)
    );
    // derivation: key 9 matches nothing, the host answers zero (absent), the
    // helper returns the null cell and `is_null` selects the -1 branch.
    assert_eq!(
        call_with(&function, users(), &params_from(&[("key", int(9))]))
            .await
            .expect("absent row"),
        int(-1)
    );
}

#[tokio::test]
async fn db_get_with_a_record_key_matches_every_listed_field() {
    let function = compiled(
        "@entry procedure by_role(role: string) -> i64 {\n\
         let user: { id: i64 }? = db_get(\"users\", { role: role });\n\
         if (is_null(user)) { return -1; }\n\
         return unwrap(user).id;\n\
         }\n",
    )
    .await;
    // derivation: the predicate record is encoded as a msgpack map, `get`
    // returns the FIRST row with role admin (id 1); undeclared row fields
    // (name, role) are ignored by the projection.
    assert_eq!(
        call_with(&function, users(), &params_from(&[("role", text("admin"))]))
            .await
            .expect("first admin"),
        int(1)
    );
}

#[tokio::test]
async fn db_insert_returns_the_stored_record() {
    let function = compiled(
        "@entry procedure add(name: string) -> { id: i64, name: string } {\n\
         let stored: { id: i64, name: string } = db_insert(\"users\", { name: name });\n\
         return stored;\n\
         }\n",
    )
    .await;
    let db = users();
    // derivation: three rows exist, so the generated id is 4; the stored
    // record echoes the document plus `id`.
    assert_eq!(
        call_with(
            &function,
            Arc::clone(&db),
            &params_from(&[("name", text("Zed"))])
        )
        .await
        .expect("insert succeeds"),
        map_of(&[("id", int(4)), ("name", text("Zed"))])
    );
    assert_eq!(db.rows.lock().expect("rows lock").len(), 4);
}

#[tokio::test]
async fn db_query_filters_and_counts() {
    let by_role = compiled(
        "@entry procedure count(role: string) -> i64 {\n\
         let rows: [{ id: i64 }] = db_query(\"users\", { role: role });\n\
         return to_i64(len(rows));\n\
         }\n",
    )
    .await;
    // derivation: two rows have role admin (ids 1 and 3), one has role user.
    assert_eq!(
        call_with(&by_role, users(), &params_from(&[("role", text("admin"))]))
            .await
            .expect("admins"),
        int(2)
    );
    assert_eq!(
        call_with(&by_role, users(), &params_from(&[("role", text("user"))]))
            .await
            .expect("users"),
        int(1)
    );
    let all = compiled(
        "@entry procedure all() -> i64 {\n\
         let rows: [{ id: i64 }] = db_query(\"users\", null);\n\
         return to_i64(len(rows));\n\
         }\n",
    )
    .await;
    // derivation: a null filter sends zero bytes, which means every row.
    assert_eq!(
        call_with(&all, users(), &params_from(&[]))
            .await
            .expect("all rows"),
        int(3)
    );
}

#[tokio::test]
async fn several_calls_in_one_execution_reuse_the_runtime_context() {
    let function = compiled(
        "@entry procedure two(a: i64, b: i64) -> i64 {\n\
         let x: { id: i64 }? = db_get(\"users\", a);\n\
         let y: { id: i64 }? = db_get(\"users\", b);\n\
         let rows: [{ id: i64 }] = db_query(\"users\", null);\n\
         if (is_null(x) || is_null(y)) { return -1; }\n\
         return unwrap(x).id + unwrap(y).id + to_i64(len(rows));\n\
         }\n",
    )
    .await;
    // derivation: ids 1 and 3 plus three rows: 1 + 3 + 3 = 7.
    assert_eq!(
        call_with(
            &function,
            users(),
            &params_from(&[("a", int(1)), ("b", int(3))])
        )
        .await
        .expect("three calls"),
        int(7)
    );
}

#[tokio::test]
async fn helpers_may_call_the_database_under_a_procedure_entry() {
    let function = compiled(
        "fn name_len(key: i64) -> i32 {\n\
         let user: { name: string }? = db_get(\"users\", key);\n\
         if (is_null(user)) { return 0; }\n\
         return len(unwrap(user).name);\n\
         }\n\
         @entry procedure total(a: i64, b: i64) -> i64 {\n\
         return to_i64(name_len(a) + name_len(b));\n\
         }\n",
    )
    .await;
    // derivation: Ada and Bob are three characters each.
    assert_eq!(
        call_with(
            &function,
            users(),
            &params_from(&[("a", int(1)), ("b", int(2))])
        )
        .await
        .expect("helper db calls"),
        int(6)
    );
}

#[tokio::test]
async fn a_missing_required_field_in_the_answer_is_a_codec_error() {
    let function = compiled(
        "@entry procedure missing(key: i64) -> i64 {\n\
         let user: { id: i64, age: i64 }? = db_get(\"users\", key);\n\
         if (is_null(user)) { return -1; }\n\
         return unwrap(user).age;\n\
         }\n",
    )
    .await;
    // derivation: the rows carry no `age`; the decode-class projection
    // raises kind 3 with the `field` marker (not the kind-2 argument class).
    let error = call_with(&function, users(), &params_from(&[("key", int(1))]))
        .await
        .expect_err("missing field must fail");
    assert_codec(&error, "field");
}

#[tokio::test]
async fn a_wrongly_typed_field_in_the_answer_is_a_codec_error() {
    let function = compiled(
        "@entry procedure typed(key: i64) -> i64 {\n\
         let user: { name: i64 }? = db_get(\"users\", key);\n\
         if (is_null(user)) { return -1; }\n\
         return unwrap(user).name;\n\
         }\n",
    )
    .await;
    // derivation: `name` is a string in the row but declared i64.
    let error = call_with(&function, users(), &params_from(&[("key", int(1))]))
        .await
        .expect_err("wrong type must fail");
    assert_codec(&error, "arg");
}

// Memory life of entry arguments and earlier replies: every host reply is
// decoded into the cell window the argument envelope was first decoded into.

fn list(items: &[QueryValue]) -> QueryValue {
    QueryValue::List(items.to_vec())
}

#[tokio::test]
async fn cell_parameters_keep_their_values_across_database_replies() {
    let calls = [
        "let r: { id: i64 }? = db_get(\"users\", 1);",
        "let r: [{ id: i64 }] = db_query(\"users\", null);",
        "let r: { id: i64 } = db_insert(\"users\", { name: \"Zed\" });",
    ];
    let arguments = [
        ("s", text("keep-s")),
        ("b", QueryValue::Bin(vec![0xca, 0xfe])),
        ("i", int(42)),
        ("f", QueryValue::F64(2.5)),
        ("flag", QueryValue::Bool(true)),
        ("t", text("keep-t")),
    ];
    // both envelope forms point the parameters into the decoder window
    let positional = list(&arguments.clone().map(|(_, value)| value));
    for call in calls {
        let function = compiled(&format!(
            "@entry procedure keep(s: string, b: bytes, i: i64?, f: f64?, flag: bool?, t: string?) \
             -> {{ b: bytes, f: f64?, flag: bool?, i: i64?, s: string, t: string? }} {{\n\
             let early: string = s;\n\
             {call}\n\
             return {{ b: b, f: f, flag: flag, i: i, s: early, t: t }};\n\
             }}\n"
        ))
        .await;
        for envelope in [
            params_from(&arguments),
            params_from(&[("args", positional.clone())]),
        ] {
            assert_eq!(
                call_with(&function, users(), &envelope)
                    .await
                    .expect("parameters and a reply"),
                map_of(&arguments),
                "{call}"
            );
        }
    }
}

#[tokio::test]
async fn parameters_keep_their_values_through_helpers_recursion_and_loops() {
    let function = compiled_with(
        "fn after_call(s: string) -> string {\n\
         let r: { id: i64 }? = db_get(\"users\", 1);\n\
         return s;\n\
         }\n\
         fn dig(s: string, depth: i64) -> string {\n\
         if (depth <= 0) { return s; }\n\
         let r: { id: i64 }? = db_get(\"users\", depth);\n\
         return dig(s, depth - 1);\n\
         }\n\
         @entry procedure walk(a: string, b: string, c: string) \
         -> { a: string, b: string, c: string, looped: string } {\n\
         let first: string = after_call(a);\n\
         let deep: string = dig(b, 3);\n\
         let looped: string = \"none\";\n\
         let rows: [{ id: i64 }] = db_query(\"users\", null);\n\
         for (row in rows) {\n\
         let r: { id: i64 }? = db_get(\"users\", row.id);\n\
         looped = c;\n\
         }\n\
         return { a: first, b: deep, c: c, looped: looped };\n\
         }\n",
        true,
    )
    .await;
    let params = params_from(&[
        ("a", text("keep-a")),
        ("b", text("keep-b")),
        ("c", text("keep-c")),
    ]);
    assert_eq!(
        call_with(&function, users(), &params)
            .await
            .expect("nested calls"),
        map_of(&[
            ("a", text("keep-a")),
            ("b", text("keep-b")),
            ("c", text("keep-c")),
            ("looped", text("keep-c")),
        ])
    );
}

/// The database host call under 128 recursive frames, on both tiers with half
/// the production Wasm stack.
#[tokio::test]
async fn a_database_call_under_a_full_recursion_fits_half_the_stack() {
    let options = CompileOptions {
        stage: ShamirStage::Procedures,
        allow_recursion: true,
        ..CompileOptions::default()
    };
    let module = compile(
        "fn lookup(key: i64) -> i64 {\n\
         let user: { id: i64 }? = db_get(\"users\", key);\n\
         return unwrap(user).id;\n\
         }\n\
         fn dig(n: i64, key: i64) -> i64 {\n\
         if (n <= 0) { return lookup(key); }\n\
         return dig(n - 1, key) + 0;\n\
         }\n\
         @entry procedure walk(n: i64) -> i64 { return dig(n, 2); }\n",
        &options,
    )
    .expect("procedure source compiles");
    let stack = WasmEngine::MAX_WASM_STACK_BYTES / 2;
    let engine = Arc::new(WasmEngine::build_with_wasm_stack(stack).expect("engine"));
    for mode in [TierMode::Never, TierMode::Now] {
        let function = WasmFunction::from_binary_with_mode(
            Arc::clone(&engine),
            &module.wasm,
            WasmLimits::default(),
            mode,
        )
        .expect("procedure module loads");
        let value = call_with(&function, users(), &params_from(&[("n", int(127))]))
            .await
            .unwrap_or_else(|error| panic!("{mode:?}: {error}"));
        assert_eq!(value, int(2), "{mode:?}");
    }
}

#[tokio::test]
async fn a_parameter_sent_after_a_reply_reaches_the_database_unchanged() {
    let function = compiled(
        "@entry procedure add(name: string, note: string?, role: string) -> i64 {\n\
         let before: [{ id: i64 }] = db_query(\"users\", null);\n\
         let stored: { id: i64 } = db_insert(\"users\", { name: name, note: note });\n\
         let admins: [{ id: i64 }] = db_query(\"users\", { role: role });\n\
         return stored.id * 10 + to_i64(len(admins));\n\
         }\n",
    )
    .await;
    let db = users();
    let params = params_from(&[
        ("name", text("Zed")),
        ("note", text("kept")),
        ("role", text("admin")),
    ]);
    // derivation: the fourth row gets id 4 and two rows are admins.
    assert_eq!(
        call_with(&function, Arc::clone(&db), &params)
            .await
            .expect("insert after a reply"),
        int(42)
    );
    assert_eq!(
        db.rows.lock().expect("rows lock")[3],
        map_of(&[
            ("id", int(4)),
            ("name", text("Zed")),
            ("note", text("kept"))
        ])
    );
}

#[tokio::test]
async fn earlier_replies_and_aggregate_parameters_survive_later_replies() {
    let function = compiled(
        "@entry procedure keep(who: { name: string }, maybe: { name: string }?, \
         tags: [string], nested: [[string?]]) \
         -> { last: string, maybe: { name: string }?, name: string, nested: [[string?]], \
         role: string, second: string, tags: [string], who: { name: string } } {\n\
         let one: { name: string, role: string }? = db_get(\"users\", 1);\n\
         let name: string = unwrap(one).name;\n\
         let rows: [{ name: string }] = db_query(\"users\", null);\n\
         let second: string = rows[1].name;\n\
         let last: string = \"none\";\n\
         for (row in rows) {\n\
         let other: { name: string }? = db_get(\"users\", 2);\n\
         last = row.name;\n\
         }\n\
         return { last: last, maybe: maybe, name: name, nested: nested, \
         role: unwrap(one).role, second: second, tags: tags, who: who };\n\
         }\n",
    )
    .await;
    let who = map_of(&[("name", text("keep-who"))]);
    let maybe = map_of(&[("name", text("keep-maybe"))]);
    let tags = list(&[text("x"), text("y")]);
    let nested = list(&[list(&[text("deep"), QueryValue::Null]), list(&[text("er")])]);
    let params = params_from(&[
        ("who", who.clone()),
        ("maybe", maybe.clone()),
        ("tags", tags.clone()),
        ("nested", nested.clone()),
    ]);
    assert_eq!(
        call_with(&function, users(), &params)
            .await
            .expect("aggregates and replies"),
        map_of(&[
            ("last", text("Eve")),
            ("maybe", maybe),
            ("name", text("Ada")),
            ("nested", nested),
            ("role", text("admin")),
            ("second", text("Bob")),
            ("tags", tags),
            ("who", who),
        ])
    );
}
