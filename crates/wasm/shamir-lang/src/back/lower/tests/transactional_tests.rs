use crate::api::{CompileLimits, Stage};
use crate::back::batch::BatchStatics;
use crate::back::ir::{cell_tag, InstKind};
use crate::front::{self, CompileBudget};
use crate::sem;

const STATIC_BASE: usize = 1_088;

fn has_kind<F: Fn(&InstKind) -> bool>(ir: &crate::back::ir::IrModule, found: F) -> bool {
    ir.functions
        .iter()
        .any(|function| function.insts.iter().any(|inst| found(&inst.kind)))
}

fn lower(source: &str) -> crate::back::ir::IrModule {
    let limits = CompileLimits::default();
    let parsed = front::parse(source, &limits).expect("source parses");
    let typed = sem::check(&parsed, &limits, Stage::Procedures).expect("source checks");
    let mut budget = CompileBudget::new(&limits).expect("default budget");
    let lowered =
        crate::back::lower::lower(&parsed, &typed, &limits, &mut budget).expect("source lowers");
    crate::back::ir::verify(&lowered).expect("lowered module verifies");
    lowered
}

fn has_text(image: &[u8], text: &[u8]) -> bool {
    image.windows(text.len()).any(|window| window == text)
}

#[test]
fn transactional_request_cell_sets_static_bool_true() {
    let mut budget = CompileBudget::new(&CompileLimits::default()).expect("default budget");
    let mut builder = crate::back::ir::IrBuilder::new(
        crate::back::ir::IrLimits {
            max_ir_nodes: usize::MAX,
            max_ir_nodes_per_function: usize::MAX,
            max_single_literal_bytes: usize::MAX,
            max_total_literal_bytes: usize::MAX,
            max_static_bytes: usize::MAX,
        },
        &mut budget,
    );
    let mut statics = BatchStatics::bake(&mut builder).expect("existing templates bake");
    let original_cell = statics.batch_cell;
    let request = statics
        .transactional_batch_cell(&mut builder)
        .expect("transactional request bakes");
    let image = builder.finish().expect("builder finishes").static_bytes;
    assert_ne!(request, original_cell);
    // Batch cell: tag 11, payload low32 = region of two inline cells
    let cell = &image[request as usize - STATIC_BASE..request as usize - STATIC_BASE + 16];
    assert_eq!(
        u32::from_le_bytes(cell[0..4].try_into().expect("tag")),
        cell_tag::BATCH
    );
    assert_eq!(u32::from_le_bytes(cell[4..8].try_into().expect("aux")), 0);
    let region = u64::from_le_bytes(cell[8..16].try_into().expect("payload")) as u32 as usize;
    let plan = &image[region - STATIC_BASE..region - STATIC_BASE + 16];
    // plan root: DYNAMIC_MAP with five pairs
    assert_eq!(
        u32::from_le_bytes(plan[0..4].try_into().expect("plan tag")),
        cell_tag::DYNAMIC_MAP
    );
    assert_eq!(
        u32::from_le_bytes(plan[4..8].try_into().expect("plan aux")),
        5
    );
    let pairs = u64::from_le_bytes(plan[8..16].try_into().expect("plan payload")) as u32 as usize;
    // pair 1 (wire key 2) = transactional bool
    let pair_base = pairs - STATIC_BASE;
    let key = &image[pair_base + 32..pair_base + 48];
    assert_eq!(
        u32::from_le_bytes(key[0..4].try_into().expect("key tag")),
        cell_tag::I64
    );
    assert_eq!(
        u64::from_le_bytes(key[8..16].try_into().expect("key payload")),
        2
    );
    let transactional = &image[pair_base + 48..pair_base + 64];
    assert_eq!(
        u32::from_le_bytes(transactional[0..4].try_into().expect("bool tag")),
        cell_tag::BOOL
    );
    assert_eq!(
        u64::from_le_bytes(transactional[8..16].try_into().expect("bool payload")),
        1
    );
}

#[test]
fn guarded_references_lower_to_runtime_filter_construction() {
    let transactional = lower(
        r#"
@entry procedure p() -> i64 {
    const b0 = batch_read(batch_tx(), "src", "users", { id: 1 });
    const plain = batch_read(b0, "plain", "users", { id: 2 });
    const readKey: { id: i64 } = { id: query_ref_field(plain, "src", 0, "id") };
    const b1 = batch_read(plain, "dependent", "users", readKey);
    const insertValue: { id: i64 } = { id: query_ref_field(plain, "src", 0, "id") };
    const b2 = batch_insert(b1, "created", "users", insertValue);
    let req = request(b2);
    return 0;
}
"#,
    );
    assert!(transactional.transactional, "batch_tx marks the module");
    assert!(
        transactional.reference_guards,
        "guarded values build guards"
    );
    assert!(has_kind(&transactional, |kind| matches!(
        kind,
        InstKind::FieldIdOf { .. }
    )));
    assert!(has_kind(&transactional, |kind| matches!(
        kind,
        InstKind::QuerySlot { .. }
    )));
    assert!(has_kind(&transactional, |kind| matches!(
        kind,
        InstKind::BatchAppend { .. }
    )));
    assert!(has_kind(&transactional, |kind| matches!(
        kind,
        InstKind::EncodeDocument { .. }
    )));

    let ordinary = lower(
        r#"
@entry procedure p() -> i64 {
    const b0 = batch_read(batch(), "src", "users", { id: 1 });
    const value: { id: i64 } = { id: query_ref_field(b0, "src", 0, "id") };
    const b1 = batch_insert(b0, "created", "users", value);
    let req = request(b1);
    return 0;
}
"#,
    );
    assert!(
        !ordinary.transactional,
        "plain batch stays non-transactional"
    );
    assert!(
        ordinary.reference_guards,
        "the guarded value builds a guard"
    );
    // the retired named descriptors must be gone
    for name in [b"$query".as_slice(), b"abort_on_skip".as_slice()] {
        assert!(!has_text(&ordinary.static_bytes, name));
    }
    assert!(has_text(&ordinary.static_bytes, b"value_nav/type_of"));
    assert!(ordinary.functions.iter().any(|function| {
        function
            .insts
            .iter()
            .any(|inst| matches!(inst.kind, InstKind::BatchAppend { .. }))
    }));
}
