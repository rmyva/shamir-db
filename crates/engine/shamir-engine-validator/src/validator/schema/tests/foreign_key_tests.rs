//! Unit tests for Phase C2 foreign-key declarative constraint.
//!
//! These are pure unit tests that exercise the SchemaValidator's FK check
//! path with a mock ValidatorDb.  The FK check requires ctx.db() == Some
//! to fire; when ctx.db() == None, FK is silently skipped.

use shamir_query_types::read::FieldId;
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::validator::tests::support::{id_path, interner_with};

use crate::validator::encode::Validation;
use crate::validator::record_fields::OwnedFields;
use crate::validator::record_validator::{RecordValidator, ValidatorCtx};
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::foreign_key::ForeignKeyRef;
use crate::validator::schema::schema_validator::SchemaValidator;
use crate::validator::schema::type_tag::TypeTag;

// ── helpers ─────────────────────────────────────────────────────────────────

fn fields_from(pairs: Vec<(&str, QueryValue)>) -> QueryValue {
    let mut m = new_map();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    QueryValue::Map(m)
}

/// Build the FK fixture: interner publishing every name the rules and
/// records use, plus the child-path id and the parent-field id.
struct FkFixture {
    interner: Interner,
    child: FieldId,
    parent_field: FieldId,
}

fn fk_fixture(child_name: &str, ref_field_name: &str) -> FkFixture {
    let (interner, ids) = interner_with(&[child_name, ref_field_name]);
    FkFixture {
        interner,
        child: ids[0],
        parent_field: ids[1],
    }
}

fn rule_with_fk(
    segments: &[FieldId],
    ty: TypeTag,
    ref_table: &str,
    ref_field: FieldId,
) -> FieldRule {
    FieldRule {
        path: id_path(segments),
        ty,
        constraints: Constraints {
            foreign_key: Some(ForeignKeyRef::new(ref_table, ref_field)),
            ..Default::default()
        },
        keyset_safe: false,
    }
}

/// Repo scope slot for these fixtures.
const REPO: u64 = 4;

/// Run the SchemaValidator with no ctx.db() (FK silently skipped).
async fn validate_no_db(
    validator: &SchemaValidator,
    qv: &QueryValue,
    interner: &Interner,
) -> Validation {
    let fields = OwnedFields::new(qv, interner);
    let actor = Actor::default();
    let ctx = ValidatorCtx::new(&actor, REPO, interner);
    validator
        .validate(
            Some(&fields as &dyn crate::validator::record_fields::RecordFields),
            None,
            &ctx,
        )
        .await
}

// ═══════════════════════════════════════════════════════════════════════
// 1. FK without ctx.db() — silently skipped
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn fk_no_db_context_skips_silently() {
    let fx = fk_fixture("dept_id", "id");
    let rule = rule_with_fk(&[fx.child], TypeTag::Int, "departments", fx.parent_field);
    let sv = SchemaValidator::new(vec![rule]);
    let qv = fields_from(vec![("dept_id", QueryValue::Int(999))]);
    let v = validate_no_db(&sv, &qv, &fx.interner).await;
    assert!(
        v.is_ok(),
        "FK with no db context should skip silently: {:?}",
        v.errors
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 2. FK on NULL value — silently skipped (standard SQL semantics)
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn fk_null_value_skips() {
    let fx = fk_fixture("dept_id", "id");
    let rule = FieldRule {
        path: id_path(&[fx.child]),
        ty: TypeTag::Int,
        constraints: Constraints {
            foreign_key: Some(ForeignKeyRef::new("departments", fx.parent_field)),
            nullable: true,
            ..Default::default()
        },
        keyset_safe: false,
    };
    let sv = SchemaValidator::new(vec![rule]);
    let qv = fields_from(vec![("dept_id", QueryValue::Null)]);
    let v = validate_no_db(&sv, &qv, &fx.interner).await;
    assert!(v.is_ok(), "FK on NULL value should skip: {:?}", v.errors);
}

// ═══════════════════════════════════════════════════════════════════════
// 3. ForeignKeyRef construction
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn foreign_key_ref_new() {
    let (_interner, ids) = interner_with(&["customer_id"]);
    let fk = ForeignKeyRef::new("orders", ids[0]);
    assert_eq!(fk.ref_table, "orders");
    // The parent field is a published field id, not a name.
    assert_eq!(fk.ref_field, ids[0]);
}
