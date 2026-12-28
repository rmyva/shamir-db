#[test]
fn batch_insert_entry_points_stay_test_gated() {
    let crud = include_str!("../../table_manager/operations/table_manager_crud.rs");
    let admission = include_str!("../../table_manager/admission/crud.rs");
    let signatures = [
        (crud, "pub async fn insert_many("),
        (crud, "pub(crate) async fn insert_many_unacknowledged("),
        (admission, "pub async fn insert_many_with_receipt("),
        (
            admission,
            "pub(crate) async fn insert_many_returning_version(",
        ),
    ];

    for (source, signature) in signatures {
        let mut previous = "";
        let mut hits = 0;
        for line in source.lines() {
            if line.trim_start().starts_with(signature) {
                hits += 1;
                assert_eq!(
                    previous.trim(),
                    "#[cfg(any(test, feature = \"test-util\"))]",
                    "`{signature}` must be immediately preceded by its test-util cfg gate"
                );
            }
            previous = line;
        }
        assert_eq!(hits, 1, "expected exactly one `{signature}` definition");
    }
}
