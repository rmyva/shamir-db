use std::rc::Rc;

use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::FieldId;

/// Test dictionary: every field spelling used in these tests, with fixed ids.
/// Planning tests never execute, so ids need only be nonzero and consistent.
pub(super) fn scope() -> Rc<dyn FieldResolver> {
    let mut dict = LocalFieldDictionary::new();
    for (i, name) in [
        "name",
        "email",
        "status",
        "user_id",
        "product_id",
        "id",
        "quantity",
        "x",
        "y",
        "order_count",
        "admin_id",
        "product",
    ]
    .iter()
    .enumerate()
    {
        dict.touch(name, FieldId::new(i as u64 + 1).unwrap())
            .unwrap();
    }
    Rc::new(dict)
}
