//! SELECT projection / `apply_select_value` benchmark.
//!
//! Quantifies the cost of building `QueryValue` per record and serialising
//! to bytes. Replaces the old legacy benchmarks (apply_select /
//! apply_select_to_bytes) which were removed as part of J1 elimination.
//!
//! Scenarios (single-record unit, ≤10ms/call — the harness owns repetition
//! count externally):
//!   - select_all_1k            — `SELECT *` over 1k records (full Map clone)
//!   - select_few_fields_1k     — explicit projection of 2 of 6 fields
//!   - select_all_then_serialize_1k — project to QueryValue, then to_vec
//!
//! Migrated to the fixed-iteration harness (`bench_scale_tool`): setup
//! (interner, records) is built ONCE outside the timed closures — the
//! same shape as the old `b.iter_batched(|| (), |_| ...,
//! BatchSize::SmallInput)`, which never actually rebuilt anything per
//! iteration. The record count is capped at 1k so each single call stays
//! a cheap unit (≤10ms) — the harness decides repetition count.

use std::hint::black_box;
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_engine::query::read::exec::apply_select_value;
use shamir_engine::query::read::{Select, SelectItem};
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OutputSlot};
use shamir_types::core::interner::{Interner, InternerKey, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

fn touch(interner: &Interner, s: &str) -> InternerKey {
    match interner.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    }
}

fn fid(interner: &Interner, name: &str) -> FieldId {
    FieldId::new(interner.touch_ind(name).unwrap().into_key().id())
        .expect("interner ids are nonzero")
}

fn field(interner: &Interner, name: &str) -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![fid(interner, name)]).expect("paths are nonempty"))
}

/// Realistic 6-field record (matches the order_by_pipeline fixture so
/// numbers are directly comparable across benches).
fn make_record(interner: &Interner, idx: u32) -> InnerValue {
    let mut m = new_map_wc(8);
    m.insert(touch(interner, "id"), InnerValue::Int(idx as i64));
    m.insert(
        touch(interner, "name"),
        InnerValue::Str(format!("user-{idx}")),
    );
    m.insert(
        touch(interner, "email"),
        InnerValue::Str(format!("user{idx}@example.com")),
    );
    m.insert(
        touch(interner, "score"),
        InnerValue::F64((idx as f64) * 1.7),
    );
    m.insert(
        touch(interner, "active"),
        InnerValue::Bool(idx.is_multiple_of(2)),
    );
    m.insert(
        touch(interner, "created_at"),
        InnerValue::Int(1_700_000_000 + idx as i64),
    );
    InnerValue::Map(m)
}

fn main() {
    let mut h = Harness::new("select_projection", env!("CARGO_MANIFEST_DIR"));

    let interner = Interner::new();
    for k in ["id", "name", "email", "score", "active", "created_at"] {
        let _ = interner.touch_ind(k);
    }
    let interner = Arc::new(interner);

    // Capped at 1k (was 100k): the per-call cost at 100k was ~50ms, far
    // above the ≤10ms/call budget the harness now expects (it owns
    // repetition count externally; each call should stay a cheap unit).
    let n_records: u64 = 1_000;
    let raw_records: Vec<(RecordId, InnerValue)> = (0..n_records)
        .map(|i| (RecordId::new(), make_record(&interner, i as u32)))
        .collect();

    let select_all = Select {
        items: vec![SelectItem::All],
        distinct: false,
    };

    let select_few = Select {
        items: vec![
            SelectItem::Field {
                path: field(&interner, "email"),
                alias: OutputSlot(0),
            },
            SelectItem::Field {
                path: field(&interner, "score"),
                alias: OutputSlot(1),
            },
        ],
        distinct: false,
    };

    // ── Scenario 1: SELECT * (full Map projection) ────────────────
    {
        let raw_records = raw_records.clone();
        let select_all = select_all.clone();
        let interner = Arc::clone(&interner);
        h.bench("select_all/select_all_1k", move || {
            let projected = apply_select_value(
                &raw_records,
                &select_all,
                &interner,
                ScalarResolver::builtins_only(),
            )
            .unwrap();
            black_box(projected);
        });
    }

    // ── Scenario 2: explicit field list (skips most of the record) ─
    {
        let raw_records = raw_records.clone();
        let select_few = select_few.clone();
        let interner = Arc::clone(&interner);
        h.bench("select_few_fields/select_2_of_6_fields_1k", move || {
            let projected = apply_select_value(
                &raw_records,
                &select_few,
                &interner,
                ScalarResolver::builtins_only(),
            )
            .unwrap();
            black_box(projected);
        });
    }

    // ── Scenario 3: project + serialize (matches the wire path) ────
    {
        let raw_records = raw_records.clone();
        let select_all = select_all.clone();
        let interner = Arc::clone(&interner);
        h.bench(
            "select_then_serialize/select_all_then_serialize_1k",
            move || {
                let projected = apply_select_value(
                    &raw_records,
                    &select_all,
                    &interner,
                    ScalarResolver::builtins_only(),
                )
                .unwrap();
                let bytes = rmp_serde::to_vec_named(&projected).unwrap();
                black_box(bytes);
            },
        );
    }

    h.run();
}
