//! Lane A1 (task #2031): the removal-register and slot-manifest gates, plus
//! the mutation controls that prove each rule of report §4 item 1 can fail.
//!
//! One test is the CI oracle (the checked-in data files against the tree);
//! every other test is a control that injects one mutation and requires the
//! corresponding rule to refuse it — "define zero so it can fail".

use std::collections::BTreeMap;

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::removal_register::manifest::{self, SlotState};
use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::removal_register::register::{self, Class};
use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::removal_register::surface_scan;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;

const REGISTER: &str = include_str!("named_surface.txt");
const SLOTS: &str = include_str!("slot_manifest.txt");

/// Assemble a synthetic register: the four counters, the identity rows and
/// the mechanical baseline, in the file's own section order.
fn register_text(counters: [usize; 4], rows: &[&str], tokens: &[&str]) -> String {
    let mut text = String::from("# synthetic register\n[counters]\n");
    for (class, count) in ["acceptor", "emitter", "fixture", "selector"]
        .iter()
        .zip(counters)
    {
        text.push_str(&format!("{class}\t{count}\n"));
    }
    text.push_str("[identities]\n");
    for row in rows {
        text.push_str(row);
        text.push('\n');
    }
    text.push_str("[tokens]\n");
    for token in tokens {
        text.push_str(token);
        text.push('\n');
    }
    text
}

fn sources(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(path, text)| ((*path).to_string(), (*text).to_string()))
        .collect()
}

#[test]
fn register_data_file_passes_the_whole_ratchet() {
    let root = surface_scan::workspace_root().expect("workspace root");
    let summary = register::check(&root, REGISTER).expect("the named-surface register gate");
    eprintln!(
        "named-surface register: counters {:?}, retired {}, mechanical hits {}{}",
        summary.counts,
        summary.retired,
        summary.surface_hits,
        if summary.hints.is_empty() {
            String::new()
        } else {
            format!(", baseline hints {:?}", summary.hints)
        }
    );
    // Non-vacuity: all four counters still see their surface, so a later
    // "all zero" claim is a real measurement and not an empty register.
    for (class, count) in &summary.counts {
        assert!(
            *count > 0,
            "counter {} is already zero; retire the rows deliberately",
            class.tag()
        );
    }
    assert!(
        summary.surface_hits > 0,
        "the mechanical scan found no named writer at all — the detector is blind"
    );
    // The register must list every identity it knows and record exactly the
    // counts its own live rows derive.
    let parsed = register::parse_register(REGISTER).expect("the register parses");
    assert_eq!(
        parsed.rows().len(),
        92,
        "the register must list every legacy identity plus the numeric event registration",
    );
    for class in Class::ALL {
        assert_eq!(
            parsed.counts().get(&class),
            parsed.recorded_counters().get(&class),
            "counter {} must equal its recorded value",
            class.tag()
        );
    }
    // Hints are shrink reports, not failures: a wave that removes a named
    // writer lowers the baseline in the same change.
}

#[test]
fn slot_manifest_freezes_every_root_slot_and_tombstone() {
    let slots = manifest::check(SLOTS, corpus()).expect("the slot-manifest gate");
    assert_eq!(slots, 103, "the frozen slab must keep every slot");
    let parsed = manifest::parse_slot_manifest(SLOTS).expect("parse");
    manifest::validate_roots(&parsed).expect("closed root set");
    manifest::validate_closure(&parsed).expect("contiguous slab");
    assert_eq!(
        parsed
            .iter()
            .filter(|slot| slot.root == "ReplyRecord")
            .map(|slot| slot.id)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 13, 18, 21, 25],
        "ReplyRecord pins only its assigned sparse ReplyTypeId tags"
    );
    assert_eq!(
        parsed
            .iter()
            .filter(|slot| slot.root == "GrantResult")
            .map(|slot| (slot.id, slot.name.as_str(), slot.state))
            .collect::<Vec<_>>(),
        [
            (0, "ExportStartReceipt", SlotState::Reserved),
            (1, "ExportStatusReceipt", SlotState::Reserved),
            (2, "ExportCancelReceipt", SlotState::Reserved),
            (3, "SeedRepositoryStatusReserved", SlotState::Reserved),
            (4, "ChangesSinceResponseDeferred", SlotState::Reserved),
            (5, "SchemaMigrationApplyResultDeferred", SlotState::Reserved),
            (6, "SchemaMigrationPlanResultDeferred", SlotState::Reserved),
            (
                7,
                "SchemaMigrationStatusResultDeferred",
                SlotState::Reserved
            ),
            (8, "SeedRepositoryStatusLive", SlotState::Reserved),
            (9, "Subscribe", SlotState::Live),
            (10, "Unsubscribe", SlotState::Live),
        ],
        "GrantResult retains its 0..=8 reserved slab and live tags 9..=10"
    );
    assert_eq!(
        parsed
            .iter()
            .filter(|slot| slot.state == SlotState::Reserved)
            .count(),
        10,
        "the tombstones are reply-record id 3 plus the record-only hole 0..=8"
    );
    assert!(parsed.iter().any(|slot| slot.root == "ReplyRecord"
        && slot.id == 3
        && slot.state == SlotState::Reserved));
    assert!(parsed.iter().any(|slot| slot.root == "GrantResult"
        && slot.id == 0
        && slot.state == SlotState::Reserved));
    assert!(parsed.iter().any(|slot| slot.root == "GrantResult"
        && slot.id == 9
        && slot.name == "Subscribe"
        && slot.state == SlotState::Live));
}

#[test]
fn added_named_alias_fails_the_surface_ratchet() {
    let parsed = register::parse_register(REGISTER).expect("parse");
    let source = "fn f(request: &DbRequest) { let _ = rmp_serde::to_vec_named(request); }";
    let observed = surface_scan::surface_tokens(&[(
        "wasm/shamir-lang/src/emit/mod.rs".to_string(),
        source.to_string(),
    )]);
    assert_eq!(surface_scan::total(&observed), 1);
    let error = parsed
        .validate_tokens(&observed)
        .expect_err("a named alias outside the baseline must fail");
    assert!(
        error.contains("wasm/shamir-lang") && error.contains("to_vec_named"),
        "{error}"
    );
    // The same pair at a HIGHER count is growth as well, not just a new pair.
    let mut grown = parsed.tokens().clone();
    let key = (
        "query/shamir-query-types".to_string(),
        "to_vec_named".to_string(),
    );
    let recorded = *grown.get(&key).expect("recorded baseline pair");
    grown.insert(key, recorded + 7);
    let error = parsed
        .validate_tokens(&grown)
        .expect_err("more hits of a recorded pair must fail");
    assert!(error.contains("may not grow"), "{error}");
}

#[test]
fn restored_default_or_sniff_fallback_fails_the_probe_gate() {
    let rows = [
        "acceptor\tdb-body\tDbRequest\tc2s\t-\tdecode_db_request_named\t-\tserver\ta.rs\tsniff_root\tlive",
        "selector\tbody-codec-enum\t-\t-\tBodyCodec\t-\t-\tevery-dial\tb.rs\tpub enum BodyCodec\tretired",
    ];
    let text = register_text(
        [1, 0, 0, 1],
        &rows,
        &["query/shamir-query-types\tto_vec_named\t1"],
    );
    let parsed = register::parse_register(&text).expect("synthetic register parses");
    // A live row whose evidence is gone is stale: the fallback was removed and
    // the row must be retired in the same change.
    let stale = sources(&[("a.rs", "fn decode() {}"), ("b.rs", "fn f() {}")]);
    let error = parsed
        .validate_probes(&stale)
        .expect_err("a live row without its probe token must fail");
    assert!(
        error.contains("lost its evidence") && error.contains("sniff_root"),
        "{error}"
    );
    // A retired row whose evidence is BACK is a resurrection.
    let back = sources(&[
        ("a.rs", "fn f() { sniff_root(body) }"),
        ("b.rs", "/// pub enum BodyCodec"),
    ]);
    let error = parsed
        .validate_probes(&back)
        .expect_err("a retired identity cannot reappear");
    assert!(
        error.contains("reappeared") && error.contains("a removed identity cannot come back"),
        "{error}"
    );
    // The same sources with the tombstone still absent pass.
    let ok = sources(&[
        ("a.rs", "fn f() { sniff_root(body) }"),
        ("b.rs", "fn g() {}"),
    ]);
    parsed
        .validate_probes(&ok)
        .expect("live row present, tombstone absent");
}

#[test]
fn removed_root_or_case_fails_the_slot_manifest() {
    let without_case = SLOTS
        .lines()
        .filter(|line| !line.starts_with("DbRequest\t2\tExecute\t"))
        .collect::<Vec<_>>()
        .join("\n");
    let error =
        manifest::check(&without_case, corpus()).expect_err("a removed DB request case must fail");
    assert!(error.contains("DbRequest"), "{error}");

    let without_root = SLOTS
        .lines()
        .filter(|line| !line.starts_with("ReplyRecord\t"))
        .collect::<Vec<_>>()
        .join("\n");
    let error = manifest::check(&without_root, corpus()).expect_err("a removed root must fail");
    assert!(error.contains("ReplyRecord"), "{error}");

    // A same-count role swap keeps the slab contiguous and the row count
    // unchanged, so only the production comparison can see it.
    let expected = manifest::expected_slots(corpus()).expect("production slots");
    let mut renamed = manifest::parse_slot_manifest(SLOTS).expect("parse");
    for slot in &mut renamed {
        if slot.root == "DbRequest" && slot.name == "Execute" {
            slot.name = "Alias".to_string();
        }
    }
    let error = manifest::validate_expected(&renamed, &expected)
        .expect_err("a role swap at constant count must fail");
    assert!(
        error.contains("Execute") && error.contains("Alias"),
        "{error}"
    );

    // A renumber keeps every name and the row count, so only the contiguous
    // slab rule can see it.
    let mut renumbered = manifest::parse_slot_manifest(SLOTS).expect("parse");
    for slot in &mut renumbered {
        if slot.root == "SubscriptionData" && slot.name == "Keys" {
            slot.id = 7;
        }
    }
    let error = manifest::validate_closure(&renumbered)
        .expect_err("an invented slot id must fail the contiguous slab");
    assert!(error.contains("SubscriptionData"), "{error}");
}

#[test]
fn swapped_fixture_path_at_constant_count_fails() {
    let rows = [
        "fixture\te2e-legacy-capture\tDbRequest.Ping\tc2s\told-named-client\t-\tcaptured_named_ping_body\te2e-matrix\tcrates/devtools/a.rs\tcaptured_named_ping_body\tlive",
        "fixture\tserver-benches\tBatchRequest\tc2s\tbench-senders\t-\tdb_handler_rps\tserver-benches\tcrates/server/benches/b.rs\tdb_handler_rps\tlive",
    ];
    let text = register_text(
        [0, 0, 2, 0],
        &rows,
        &["query/shamir-query-types\tto_vec_named\t1"],
    );
    let parsed = register::parse_register(&text).expect("synthetic register parses");
    let honest = sources(&[
        (
            "crates/devtools/a.rs",
            "pub fn captured_named_ping_body() {}",
        ),
        ("crates/server/benches/b.rs", "let seed = db_handler_rps;"),
    ]);
    parsed
        .validate_probes(&honest)
        .expect("honest fixtures resolve");
    // Same two identities, same counts, the two fixture paths exchanged.
    let swapped = sources(&[
        ("crates/devtools/a.rs", "let seed = db_handler_rps;"),
        (
            "crates/server/benches/b.rs",
            "pub fn captured_named_ping_body() {}",
        ),
    ]);
    let error = parsed
        .validate_probes(&swapped)
        .expect_err("a constant-count fixture-path swap must fail");
    assert!(
        error.contains("captured_named_ping_body") && error.contains("db_handler_rps"),
        "{error}"
    );
}

#[test]
fn a_live_row_must_be_paid_for_by_the_counters() {
    let rows = [
        "acceptor\tdb-body\tDbRequest\tc2s\t-\tdecode_db_request_named\t-\tserver\ta.rs\tsniff_root\tlive",
        "emitter\tdb-body\tDbResponse\ts2c\tencode_reply\t-\t-\tclient\tc.rs\tto_vec_named\tlive",
    ];
    let text = register_text(
        [1, 0, 0, 0],
        &rows,
        &["query/shamir-query-types\tto_vec_named\t1"],
    );
    let parsed = register::parse_register(&text).expect("synthetic register parses");
    let error = parsed
        .validate_counters()
        .expect_err("an unrecorded live emitter must fail");
    assert!(
        error.contains("emitter") && error.contains("cannot buy a new one"),
        "{error}"
    );
}

#[test]
fn retired_counters_at_zero_beside_a_live_scan_are_vacuous() {
    let rows = [
        "acceptor\tdb-body\tDbRequest\tc2s\t-\tdecode_db_request_named\t-\tserver\ta.rs\tsniff_root\tretired",
        "emitter\tdb-body\tDbResponse\ts2c\tencode_reply\t-\t-\tclient\tc.rs\tto_vec_named\tretired",
    ];
    let text = register_text(
        [0, 0, 0, 0],
        &rows,
        &["query/shamir-query-types\tto_vec_named\t1"],
    );
    let parsed = register::parse_register(&text).expect("synthetic register parses");
    parsed
        .validate_counters()
        .expect("all four counters are zero");
    let error = parsed
        .validate_zero(208)
        .expect_err("a zero register beside a live named surface is vacuous");
    assert!(error.contains("vacuous"), "{error}");
    parsed
        .validate_zero(0)
        .expect("a zero register beside a zero surface is the release state");
}

#[test]
fn identity_rows_reject_an_unclassified_or_machine_local_shape() {
    let bad_rows = [
        "emitter\tdb-body\tDbResponse\ts2c\tencode_reply\t-\t-\tclient\t/tmp/a.rs\tto_vec_named\tlive",
        "emitter\tdb-body\tDbResponse\ts2c\tencode_reply\t-\t-\tclient\tcrates\\a.rs\tto_vec_named\tlive",
        "emitter\tdb-body\tDbResponse\ts2c\tencode_reply\t-\t-\tclient\tcrates/a.rs\tto_vec_named\tgone",
    ];
    for row in bad_rows {
        let text = register_text(
            [0, 1, 0, 0],
            &[row],
            &["query/shamir-query-types\tto_vec_named\t1"],
        );
        assert!(
            register::parse_register(&text).is_err(),
            "row `{row}` must be refused"
        );
    }
    let unknown_class = "replayer\tdb-body\tDbResponse\ts2c\tencode_reply\t-\t-\tclient\tcrates/a.rs\tto_vec_named\tlive";
    let text = register_text(
        [0, 0, 0, 0],
        &[unknown_class],
        &["query/shamir-query-types\tto_vec_named\t1"],
    );
    let error = register::parse_register(&text).expect_err("unknown class must fail");
    assert!(error.contains("unknown register class"), "{error}");
    // The class vocabulary is the four counters and nothing else.
    assert_eq!(Class::ALL.len(), 4);
}
