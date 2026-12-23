//! The migration set is built from the TYPED DDL builders only (no
//! filesystem discovery, no raw wire values), validates structure at
//! construction and caches the canonical checksums — and a malformed set
//! can never reach the wire, because construction fails before any client
//! or connection exists (so an invalid local gap emits ZERO outbound
//! bytes by construction: there is nothing to send on).

use shamir_query_builder::ddl;
use shamir_query_builder::wire::schema_migration::SchemaMigration;
use shamir_query_types::admin::types::schema_migration::canonical::SchemaMigrationCanonicalError;
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationError, SchemaMigrationOp,
};
use shamir_query_types::admin::types::{MigrationDictionaries, PinnedFieldDictionary};
use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::write::DVal;

use crate::schema_migration::{ApplicationMigrationSet, MigrationError};

use super::harness::{body, migration_set};

/// The set accepts typed-builder bodies in order, exposes them unchanged
/// and caches one canonical checksum per body (32 bytes, per-body
/// deterministic, never zero) — everything downstream sends is derived
/// from these cached values.
#[test]
fn rust_migration_set_uses_typed_ddl_builders_only() {
    let set = migration_set(&["mig_items", "mig_audit"]);
    assert_eq!(set.len(), 2);
    assert!(!set.is_empty());
    let bodies = set.bodies();
    assert_eq!(bodies[0].metadata.id, "mig_items");
    assert_eq!(bodies[0].metadata.ordinal, 1);
    assert_eq!(bodies[1].metadata.id, "mig_audit");
    assert_eq!(bodies[1].metadata.ordinal, 2);
    for body in bodies {
        assert_eq!(body.metadata.canonical_version, 1);
        // The only admitted content is the closed typed-operation subset:
        // exactly one typed operation per body, built by the DDL builders.
        assert_eq!(body.operations.len(), 1);
        assert!(body.function_dependencies.is_empty());
    }
    let checksums = set.checksums();
    assert_eq!(checksums.len(), 2);
    for checksum in checksums {
        assert_ne!(*checksum, [0u8; 32], "cached checksum is the real digest");
    }
    // Deterministic: an independently rebuilt set produces the same
    // canonical checksums.
    assert_eq!(
        migration_set(&["mig_items", "mig_audit"]).checksums(),
        checksums
    );
    assert_ne!(
        checksums[0], checksums[1],
        "distinct bodies, distinct digests"
    );
}

/// Structural validation happens BEFORE anything can be sent: a lone
/// ordinal 2 (non-contiguous from 1), an out-of-order pair and a duplicate
/// id are all rejected with the typed set error. The construction failure
/// precedes any client creation, so an invalid local set emits zero
/// outbound bytes.
#[test]
fn rust_migration_set_rejects_gap_order_and_duplicate_before_any_send() {
    // Ordinal 2 first: a gap where ordinal 1 is missing.
    let ordinal_2_first = vec![body("no_ordinal_one", 2)];
    let error = ApplicationMigrationSet::new(ordinal_2_first).expect_err("gap must be rejected");
    let MigrationError::InvalidSet(inner) = &error else {
        panic!("typed set error, got {error:?}")
    };
    assert!(
        matches!(
            inner,
            SchemaMigrationError::OrdinalGap {
                expected: 1,
                actual: 2
            }
        ),
        "the ordinal-2-first gap is reported as an ordinal gap, got {inner:?}"
    );

    // Out-of-order ordinals (1 then 3).
    let gapped = vec![body("first", 1), body("third", 3)];
    assert!(ApplicationMigrationSet::new(gapped).is_err());

    // Duplicate ids across distinct ordinals.
    let duplicated = vec![body("same", 1), body("same", 2)];
    assert!(ApplicationMigrationSet::new(duplicated).is_err());

    // The valid set still constructs after the refusals.
    assert_eq!(migration_set(&["a", "b"]).len(), 2);
}

/// Deterministic in-test dictionary: each spelling maps to a distinct
/// nonzero id derived from its length (typed `field()` lowering contract).
struct LenScope;

impl shamir_query_builder::dict::FieldResolver for LenScope {
    fn field(
        &self,
        name: &str,
    ) -> Result<shamir_query_types::read::FieldId, shamir_query_builder::dict::DictError> {
        let id = name.len() as u64 + 1;
        shamir_query_types::read::FieldId::new(id)
            .ok_or(shamir_query_builder::dict::DictError::InvalidFieldId(id))
    }
}

/// The admitted functional-index subset (`lower`, `upper`, `trim`,
/// `length`, NO arguments — the only forms the server demonstrably builds
/// and serves lookups with) passes the LOCAL typed set construction:
/// the emitted operation keeps its name and indexed field, and the set
/// holds the body before any client or connection exists.
#[test]
fn rust_migration_set_accepts_built_in_functional_index_without_args() {
    // Lowering scope: "email" resolves to id 6 (deterministic in-test
    // dictionary; the emitted DTO keeps the lowered single-step IdPath).
    let lowered_email = IdPath::new(vec![FieldId::new(
        u64::try_from("email".len()).unwrap() + 1,
    )
    .unwrap()])
    .unwrap();
    for functional_op in ["lower", "upper", "trim", "length"] {
        let op = ddl::create_index("ix_email", "users")
            .functional(&LenScope, vec![String::from("email")], functional_op)
            .expect("typed functional constructor builds");
        let body = SchemaMigration::new("mig_func", 1, "functional index")
            .op(op)
            .expect("create_index is an admitted migration operation")
            .build()
            .unwrap_or_else(|error| panic!("{functional_op} must be admitted, got {error:?}"));
        assert_eq!(body.operations.len(), 1);
        let SchemaMigrationOp::CreateIndex(create_index) = &body.operations[0] else {
            panic!("expected a typed create_index operation")
        };
        assert_eq!(create_index.functional_op.as_deref(), Some(functional_op));
        assert_eq!(create_index.fields, vec![lowered_email.clone()]);
        // The emitted operation carries an id-addressed path, so the set
        // verifies through the builder-side reverse dictionary (id 6 is the
        // LenScope lowering of "email") pinned for the op's repo "main".
        let mut dictionaries = MigrationDictionaries::new();
        dictionaries.pin(
            "main",
            PinnedFieldDictionary::from_pairs([(
                shamir_query_types::read::FieldId::new(6).unwrap(),
                "email",
            )])
            .unwrap(),
        );
        let set = ApplicationMigrationSet::with_dictionaries(vec![body], &dictionaries)
            .unwrap_or_else(|error| panic!("{functional_op} set must construct, got {error:?}"));
        assert_eq!(set.len(), 1);
    }
}

/// A valid builder-produced body whose typed `create_index` DTO is then
/// narrowly mutated to the operation/arguments under test (the typed
/// constructor cannot carry the refused forms, and normalizes an empty
/// argument list to absent, which would hide the `[]` case).
fn mutated_body(functional_op: &str, args: Option<Vec<DVal>>) -> SchemaMigrationBody {
    let op = ddl::create_index("ix_email", "users")
        .functional(&LenScope, vec![String::from("email")], "lower")
        .expect("typed functional constructor builds");
    let mut body = SchemaMigration::new("mig_func", 1, "functional index")
        .op(op)
        .expect("create_index is an admitted migration operation")
        .build()
        .expect("the unmutated body validates");
    let SchemaMigrationOp::CreateIndex(create_index) = &mut body.operations[0] else {
        panic!("expected a typed create_index operation")
    };
    create_index.functional_op = Some(functional_op.to_string());
    create_index.functional_args = args;
    body
}

/// Unbuildable functional forms refuse inside
/// `ApplicationMigrationSet::new` with the model's exact typed reasons:
/// the four allowlist-era names (with and without arguments) fail the
/// allowlist check, and any `functional_args` (even empty) on an admitted
/// name fails the arguments check.
#[test]
fn rust_migration_set_refuses_unbuildable_functional_forms_at_construction() {
    const ALLOWLIST_REASON: &str =
        "index function is outside the built-in functional-index allowlist";
    const ARGS_REASON: &str =
        "functional_args are not admitted because functional indexes do not use them";

    for functional_op in ["substring", "mod", "coalesce", "concat"] {
        for args in [None, Some(vec![DVal::String("arg".to_string())])] {
            let error = ApplicationMigrationSet::new(vec![mutated_body(functional_op, args)])
                .expect_err("an unbuildable functional name must be refused");
            let MigrationError::InvalidSet(SchemaMigrationError::UnsafeOperation(reason)) = &error
            else {
                panic!("typed set refusal, got {error:?}")
            };
            assert_eq!(*reason, ALLOWLIST_REASON, "for {functional_op}");
        }
    }
    for functional_op in ["lower", "upper", "trim", "length"] {
        for args in [
            Some(vec![DVal::String("arg".to_string())]),
            Some(Vec::new()),
        ] {
            let error = ApplicationMigrationSet::new(vec![mutated_body(functional_op, args)])
                .expect_err("functional_args on an admitted op must be refused");
            let MigrationError::InvalidSet(SchemaMigrationError::UnsafeOperation(reason)) = &error
            else {
                panic!("typed set refusal, got {error:?}")
            };
            assert_eq!(*reason, ARGS_REASON, "for {functional_op}");
        }
    }
}

/// A field-free set verifies through the plain `new` (no pins needed) and
/// produces the SAME checksums as an explicit empty-dictionary build — the
/// dictionary is consulted lazily, only when a path must resolve.
#[test]
fn rust_migration_set_field_free_bodies_need_no_dictionary() {
    let bodies = vec![body("mig_items", 1)];
    let plain = ApplicationMigrationSet::new(bodies.clone())
        .expect("a field-free body needs no pinned dictionary");
    let pinned = ApplicationMigrationSet::with_dictionaries(bodies, &MigrationDictionaries::new())
        .expect("an empty dictionary is equivalent for a field-free body");
    assert_eq!(plain.checksums(), pinned.checksums());
    assert_ne!(plain.checksums()[0], [0u8; 32]);
}

/// An operation that carries an id-addressed path against an unpinned repo
/// refuses closed in `new`; the SAME body verifies once the caller pins the
/// builder-side reverse dictionary for that repo.
#[test]
fn rust_migration_set_path_bearing_body_refuses_without_pins_and_verifies_with_dictionaries() {
    let op = ddl::create_index("ix_email", "users")
        .functional(&LenScope, vec![String::from("email")], "lower")
        .expect("typed functional constructor builds");
    let body = SchemaMigration::new("mig_func", 1, "functional index")
        .op(op)
        .expect("create_index is an admitted migration operation")
        .build()
        .expect("the body validates");

    let error = ApplicationMigrationSet::new(vec![body.clone()])
        .expect_err("a path against an unpinned repo refuses closed");
    let MigrationError::Canonical(canonical) = &error else {
        panic!("canonical refusal, got {error:?}")
    };
    let SchemaMigrationCanonicalError::InvalidModel(message) = canonical else {
        panic!("invalid-model refusal, got {canonical:?}")
    };
    assert!(
        message.contains("pinned repository dictionary"),
        "the refusal names the missing pin: {message}"
    );

    // LenScope lowers "email" to id 6 ("email".len() + 1); the op's repo
    // is the builder default "main".
    let mut dictionaries = MigrationDictionaries::new();
    dictionaries.pin(
        "main",
        PinnedFieldDictionary::from_pairs([(
            shamir_query_types::read::FieldId::new(6).unwrap(),
            "email",
        )])
        .unwrap(),
    );
    let set = ApplicationMigrationSet::with_dictionaries(vec![body], &dictionaries)
        .expect("the pinned reverse dictionary resolves every path");
    assert_ne!(set.checksums()[0], [0u8; 32]);
}
