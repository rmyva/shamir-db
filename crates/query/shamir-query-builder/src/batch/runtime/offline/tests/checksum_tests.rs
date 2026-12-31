//! The checksum of a migration whose field ids are those of no server.

use shamir_query_types::admin::types::schema_migration::{
    MigrationDictionaries, PinnedFieldDictionary,
};
use shamir_query_types::read::FieldId;

use crate::batch::offline::OfflineNames;
use crate::ddl;
use crate::dict::{Detached, FieldResolver, LocalFieldDictionary};
use crate::{SchemaMigration, SchemaMigrationSet};

/// Steps with fields of two repositories.
fn steps(main: &dyn FieldResolver, second: &dyn FieldResolver) -> SchemaMigrationSet {
    let city = ["address", "city"].map(str::to_owned).to_vec();
    let by_city = ddl::create_index("by_city", "users").fields([city]);
    let by_age = ddl::create_index("by_age", "users").repo("second");
    let age = ddl::add_schema_rule("users").rule(ddl::field(["age"]).int());
    let migration = SchemaMigration::new("m1", 1, "first")
        .op(by_city.build(main).unwrap())
        .and_then(|migration| migration.op(by_age.field("age").build(second).unwrap()))
        .and_then(|migration| migration.op(age.build(main).unwrap()))
        .and_then(SchemaMigration::build);
    SchemaMigrationSet::new(vec![migration.unwrap()]).unwrap()
}

/// The ids of a server, in both directions.
fn dictionary(ids: &[(&str, u64)]) -> (LocalFieldDictionary, PinnedFieldDictionary) {
    let ids = ids.iter();
    let ids = ids.map(|(name, id)| (*name, FieldId::new(*id).unwrap()));
    let mut known = LocalFieldDictionary::new();
    known.refresh(ids.clone()).unwrap();
    let pinned = PinnedFieldDictionary::from_pairs(ids.map(|(name, id)| (id, name)));
    (known, pinned.unwrap())
}

#[test]
fn a_migration_has_one_checksum_with_a_server_and_without() {
    let (main, main_names) = dictionary(&[("address", 5), ("city", 300), ("age", 3)]);
    let (second, second_names) = dictionary(&[("age", 1)]);
    let mut dictionaries = MigrationDictionaries::new();
    dictionaries.pin("main", main_names);
    dictionaries.pin("second", second_names);
    let expected = steps(&main, &second).checksums(&dictionaries).unwrap();

    let names = OfflineNames::new();
    let (main, second) = (names.repo("main"), names.repo("second"));
    let steps = steps(&Detached(main), &Detached(second));
    let dictionaries = names.migration_dictionaries().unwrap();
    assert_eq!(steps.checksums(&dictionaries).unwrap(), expected);
}
