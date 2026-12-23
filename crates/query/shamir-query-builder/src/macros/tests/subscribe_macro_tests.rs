//! Tests for the `subscribe!` macro.

use shamir_query_types::subscribe::{EventMask, SubscribeOp};
use shamir_query_types::TableRef;

use crate::batch::subscribe::{SourceBuilder, Subscribe};
use crate::dict::{DictError, FieldResolver};
use crate::filter as filter_mod;
use crate::val::lit;

// ── dictionary scope ────────────────────────────────────────────────

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> shamir_query_types::read::FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    shamir_query_types::read::FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        Ok(fid(name))
    }
}

fn sc() -> &'static dyn FieldResolver {
    &TestDict
}

/// Scoped `eq` leaf builder (unwrapped — the scope always resolves).
#[allow(non_snake_case)]
fn eq(
    field: &str,
    value: impl Into<shamir_query_types::filter::FilterValue>,
) -> shamir_query_types::filter::Filter {
    filter_mod::eq(sc(), field, value).expect("field resolved")
}

#[test]
fn rv_query_builder_c6841ed3_consumer_paths_need_only_builder_crate() {
    let mut bindings = shamir_query_builder::bind! { "key" => shamir_query_builder::val::lit(1) };
    assert_eq!(
        bindings.shift_remove("key"),
        Some(shamir_query_builder::val::lit(1))
    );
    let _operation = shamir_query_builder::subscribe! {
        source: ("main", "messages"),
        where: eq("thread_id", 42),
    };
}

// ── helpers ────────────────────────────────────────────────────────

fn assert_eq_wire(a: &SubscribeOp, b: &SubscribeOp) {
    // FK1: fields travel as numeric ids — compare through the canonical
    // numeric wire codec (named msgpack refuses `FieldId` serialization).
    let bytes_a = shamir_query_types::wire::codec::wire_encode(a).expect("encode a");
    let bytes_b = shamir_query_types::wire::codec::wire_encode(b).expect("encode b");
    let ja: SubscribeOp = shamir_query_types::wire::codec::wire_decode(&bytes_a).expect("decode a");
    let jb: SubscribeOp = shamir_query_types::wire::codec::wire_decode(&bytes_b).expect("decode b");
    assert_eq!(
        ja, jb,
        "wire shape mismatch:\n  left:  {ja:?}\n  right: {jb:?}"
    );
}

#[test]
fn rv_query_builder_c6841ed3_macro_paths_use_builder_owned_reexports() {
    mod shamir_collections {}
    mod shamir_query_types {}

    let mut bindings = crate::bind! { "key" => lit(1) };
    assert_eq!(bindings.shift_remove("key"), Some(crate::val::lit(1)));
    let _operation = crate::subscribe! {
        source: ("main", "messages"),
        where: eq("thread_id", 42),
    };
}

#[test]
fn basic_source_and_filter() {
    let from_macro = subscribe! {
        source: ("main", "messages"),
        where: eq("thread_id", 42),
    };

    let expected = Subscribe::source(
        SourceBuilder::table(TableRef::with_repo("main", "messages"))
            .filter(eq("thread_id", 42))
            .build(),
    )
    .build();

    assert_eq_wire(&from_macro, &expected);
}

#[test]
fn with_event_put() {
    let from_macro = subscribe! {
        source: ("main", "messages"),
        where: eq("status", "active"),
        on: put,
    };

    let expected = Subscribe::source(
        SourceBuilder::table(TableRef::with_repo("main", "messages"))
            .filter(eq("status", "active"))
            .events(EventMask::Put)
            .build(),
    )
    .build();

    assert_eq_wire(&from_macro, &expected);
}

#[test]
fn with_event_delete() {
    let from_macro = subscribe! {
        source: ("main", "messages"),
        where: eq("status", "active"),
        on: delete,
    };

    let expected = Subscribe::source(
        SourceBuilder::table(TableRef::with_repo("main", "messages"))
            .filter(eq("status", "active"))
            .events(EventMask::Delete)
            .build(),
    )
    .build();

    assert_eq_wire(&from_macro, &expected);
}

#[test]
fn with_initial() {
    let from_macro = subscribe! {
        source: ("main", "users"),
        where: eq("online", true),
        initial: true,
    };

    let expected = Subscribe::source(
        SourceBuilder::table(TableRef::with_repo("main", "users"))
            .filter(eq("online", true))
            .build(),
    )
    .with_initial()
    .build();

    assert_eq_wire(&from_macro, &expected);
}

#[test]
fn deliver_keys() {
    let from_macro = subscribe! {
        source: ("main", "users"),
        where: eq("online", true),
        deliver: keys,
    };

    let expected = Subscribe::source(
        SourceBuilder::table(TableRef::with_repo("main", "users"))
            .filter(eq("online", true))
            .build(),
    )
    .deliver_keys()
    .build();

    assert_eq_wire(&from_macro, &expected);
}

#[test]
fn qualified_path_invocation() {
    // Invoke via `$crate::subscribe!` path to exercise the recursion-under-
    // qualification fix (internal `@event` arms must resolve through `$crate`).
    let from_macro = crate::subscribe! {
        source: ("main", "users"),
        where: eq("x", 1),
        on: any,
    };

    let expected = Subscribe::source(
        SourceBuilder::table(TableRef::with_repo("main", "users"))
            .filter(eq("x", 1))
            .events(EventMask::All)
            .build(),
    )
    .build();

    assert_eq_wire(&from_macro, &expected);
}

#[test]
fn full_form() {
    let from_macro = subscribe! {
        source: ("main", "messages"),
        where: eq("thread_id", 42),
        on: put,
        initial: true,
        from_version: 100,
        deliver: keys,
    };

    let expected = Subscribe::source(
        SourceBuilder::table(TableRef::with_repo("main", "messages"))
            .filter(eq("thread_id", 42))
            .events(EventMask::Put)
            .build(),
    )
    .deliver_keys()
    .with_initial()
    .from_version(100)
    .build();

    assert_eq_wire(&from_macro, &expected);
}
