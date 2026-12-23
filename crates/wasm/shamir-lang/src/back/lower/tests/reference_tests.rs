use crate::api::{CompileLimits, Stage};
use crate::back::ir::InstKind;
use crate::front::{self, CompileBudget};
use crate::sem;

#[test]
fn reference_fields_lower_to_runtime_query_refs() {
    let source = r#"
@entry procedure p() -> i64 {
    const b0 = batch_read(batch(), "src", "users", { id: 1 });
    const values: { id: i64, label: string } = {
        id: query_ref_field(b0, "src", 0, "id"),
        label: "literal"
    };
    const b1 = batch_insert(b0, "created", "users", values);
    return 0;
}
"#;
    let limits = CompileLimits::default();
    let module = front::parse(source, &limits).expect("fixture source parses");
    let typed = sem::check(&module, &limits, Stage::Procedures).unwrap_or_else(|diagnostics| {
        panic!(
            "fixture checks: {:?}",
            diagnostics
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        )
    });
    let mut budget = CompileBudget::new(&limits).expect("default limits form a budget");
    let ir =
        crate::back::lower::lower(&module, &typed, &limits, &mut budget).expect("fixture lowers");
    crate::back::ir::verify(&ir).expect("lowered fixture verifies");

    // the marker cells are now built at runtime through the guest dictionary
    assert!(ir.functions.iter().any(|function| {
        function
            .insts
            .iter()
            .any(|inst| matches!(inst.kind, InstKind::FieldIdOf { .. }))
    }));
    assert!(ir.functions.iter().any(|function| {
        function
            .insts
            .iter()
            .any(|inst| matches!(inst.kind, InstKind::QuerySlot { .. }))
    }));
    // the retired named marker record strings must be gone
    let has = |needle: &[u8]| {
        ir.static_bytes
            .windows(needle.len())
            .any(|window| window == needle)
    };
    assert!(has(b"src"), "alias literal stays in the static image");
    assert!(has(b"id"), "field name stays in the static image");
    assert!(!has(b"$query"), "no named $query marker strings");
    assert!(!has(b"path"), "no named path descriptor strings");
}
