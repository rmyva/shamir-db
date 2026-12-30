//! Lane A1 (task #2031): the removal-register and slot-manifest gates, plus
//! the mutation controls that prove each rule of the register can fail.
//!
//! One test is the CI oracle (the checked-in data files against the tree);
//! every other test is a control that injects one mutation and requires the
//! corresponding rule to refuse it — "define zero so it can fail".

use std::collections::{BTreeMap, BTreeSet};

use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::removal_register::manifest::{self, SlotState};
use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::removal_register::register::{self, Class};
use crate::wire::tests::wire_dictionary::ledger::wire_dictionary_ledger::removal_register::surface_scan;
use crate::wire::tests::wire_dictionary::scan::wire_dictionary_scan_tests::corpus;

const REGISTER: &str = include_str!("named_surface.txt");
const SLOTS: &str = include_str!("slot_manifest.txt");

/// Assemble a synthetic register: the four counters and the identity rows.
fn register_text(counters: [usize; 4], rows: &[&str]) -> String {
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
    text
}

/// A synthetic register of one retired row plus the given sections.
fn register_with(sections: &str) -> String {
    let row = "acceptor\tdb-body\tDbRequest\tc2s\t-\tdecode\t-\tserver\ta.rs\tsniff_root\tretired";
    register_text([0, 0, 0, 0], &[row]) + sections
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
        "named-surface register: counters {:?}, retired {}, mechanical hits {}",
        summary.counts, summary.retired, summary.surface_hits
    );
    for (class, count) in &summary.counts {
        assert_eq!(*count, 0, "counter {} must be zero", class.tag());
    }
    assert_eq!(summary.unclaimed_hits, 0);
    // Non-vacuity: the scan still sees the exempted formats, so the zero is a
    // measurement and not a blind detector.
    assert!(
        summary.surface_hits > 0,
        "the mechanical scan found no named writer at all — the detector is blind"
    );
    // Retired rows are never dropped: they are the tombstones.
    let parsed = register::parse_register(REGISTER).expect("the register parses");
    assert_eq!(
        parsed.rows().len(),
        92,
        "the register must list every legacy identity plus the numeric event registration",
    );
    assert_eq!(summary.retired, 92);
    for class in Class::ALL {
        assert_eq!(
            parsed.counts().get(&class),
            parsed.recorded_counters().get(&class),
            "counter {} must equal its recorded value",
            class.tag()
        );
    }
}

#[test]
fn every_tombstone_refuses_its_token() {
    let root = surface_scan::workspace_root().expect("workspace root");
    let parsed = register::parse_register(REGISTER).expect("parse");
    let tree = surface_scan::read_sources(&root, &parsed.probe_paths()).expect("probe files");
    parsed
        .validate_probes(&tree)
        .expect("every tombstone is clean");
    for row in parsed.rows() {
        let mut mutated = tree.clone();
        mutated
            .get_mut(&row.path)
            .expect("probe source")
            .push_str(&row.token);
        let error = parsed
            .validate_probes(&mutated)
            .expect_err("a resurrected token must fail");
        assert!(
            error.contains("reappeared") && error.contains(&row.boundary),
            "{}: {error}",
            row.boundary
        );
    }
}

#[test]
fn slot_manifest_freezes_every_root_slot_and_tombstone() {
    let slots = manifest::check(SLOTS, corpus()).expect("the slot-manifest gate");
    assert_eq!(slots, 138, "the frozen slab must keep every slot");
    let parsed = manifest::parse_slot_manifest(SLOTS).expect("parse");
    manifest::validate_roots(&parsed).expect("closed root set");
    manifest::validate_closure(&parsed).expect("contiguous slab");
    assert_eq!(
        parsed
            .iter()
            .filter(|slot| slot.root == "ReplyRecord")
            .map(|slot| slot.id)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 25, 26, 27],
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
        20,
        "the tombstones are the retired token ids DbRequest 13-16 and DbResponse 7-10, \
         reply-record ids 3, 14 and 19 plus the record-only hole 0..=8"
    );
    // The retired token ids keep their old role names as Reserved slots.
    for (id, name) in [
        (13, "CreateApiToken"),
        (14, "ListApiTokens"),
        (15, "RevokeApiToken"),
        (16, "RevokeUserTokens"),
    ] {
        assert!(
            parsed.iter().any(|slot| slot.root == "DbRequest"
                && slot.id == id
                && slot.name == name
                && slot.state == SlotState::Reserved),
            "DbRequest {id} must stay the reserved tombstone {name}"
        );
    }
    for (id, name) in [
        (7, "ApiTokenCreated"),
        (8, "ApiTokensListed"),
        (9, "ApiTokenRevoked"),
        (10, "ApiUserTokensRevoked"),
    ] {
        assert!(
            parsed.iter().any(|slot| slot.root == "DbResponse"
                && slot.id == id
                && slot.name == name
                && slot.state == SlotState::Reserved),
            "DbResponse {id} must stay the reserved tombstone {name}"
        );
    }
    // The surviving explicit ids around the holes stay Live and unchanged.
    for (root, ids) in [("DbRequest", 17..=22u32), ("DbResponse", 11..=27)] {
        for id in ids {
            let slot = parsed
                .iter()
                .find(|slot| slot.root == root && slot.id == id)
                .unwrap_or_else(|| panic!("{root} {id} missing from the manifest"));
            assert_eq!(slot.state, SlotState::Live, "{root} {id} must stay live");
        }
    }
    // The key-admin and session-end slots are Live with their exact role names.
    for (root, id, name) in [
        ("DbRequest", 28, "ListAuthKeys"),
        ("DbRequest", 29, "BeginAuthKeyEnrollment"),
        ("DbRequest", 30, "AddAuthKey"),
        ("DbRequest", 31, "RevokeAuthKey"),
        ("DbRequest", 32, "Logout"),
        ("DbRequest", 33, "KickSessions"),
        ("DbRequest", 34, "OpenRestSession"),
        ("DbRequest", 35, "IssueRestNonces"),
        ("DbResponse", 28, "AuthKeysListed"),
        ("DbResponse", 29, "AuthKeyEnrollmentChallenge"),
        ("DbResponse", 30, "AuthKeyAdded"),
        ("DbResponse", 31, "AuthKeyRevoked"),
        ("DbResponse", 32, "SessionsEnded"),
        ("DbResponse", 33, "RestSessionOpened"),
        ("DbResponse", 34, "RestNoncesIssued"),
        ("DbResponse", 35, "ReadLog"),
        ("DbResponse", 36, "ReadAudit"),
        ("DbResponse", 37, "ServerMetrics"),
    ] {
        assert!(
            parsed.iter().any(|slot| slot.root == root
                && slot.id == id
                && slot.name == name
                && slot.state == SlotState::Live),
            "{root} {id} must be the live slot {name}"
        );
    }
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
fn a_named_writer_outside_the_manifest_fails_the_exemption_gate() {
    const CALL: &str = "let _ = rmp_serde::to_vec_named(request);";
    let file = |lines: &str| {
        surface_scan::occurrences(&[(
            "wasm/shamir-lang/src/emit/mod.rs".to_string(),
            format!("fn encode() {{\n{lines}\n}}\n"),
        )])
    };
    let claimed = register_with(&format!(
        "[contracts]\nticket\towner\tQ7\ta.rs::works\tb.rs::refuses\n\
         [exemptions]\ncrates/wasm/shamir-lang/src/emit/mod.rs\tencode\tto_vec_named\t1\tticket\t{CALL}\n"
    ));
    let parsed = register::parse_register(&claimed).expect("synthetic register parses");
    assert_eq!(parsed.validate_exemptions(&file(CALL)), Ok(0));

    let unclaimed = register::parse_register(&register_with("")).expect("parse");
    let error = unclaimed
        .validate_exemptions(&file(CALL))
        .expect_err("a named writer nobody claims must fail");
    assert!(
        error.contains("wasm/shamir-lang") && error.contains("may not grow"),
        "{error}"
    );
    let error = parsed
        .validate_exemptions(&file(&format!("{CALL}\n{CALL}")))
        .expect_err("a second copy of a claimed call must fail");
    assert!(error.contains("1 claimed"), "{error}");
    let error = parsed
        .validate_exemptions(&file("let _ = 0;"))
        .expect_err("a claim without its call is stale");
    assert!(error.contains("stale exemption"), "{error}");
    let moved = surface_scan::occurrences(&[(
        "wasm/shamir-lang/src/emit/mod.rs".to_string(),
        format!("fn another() {{\n{CALL}\n}}\n"),
    )]);
    parsed
        .validate_exemptions(&moved)
        .expect_err("the same call in another fn is another occurrence");

    for token in ["BodyCodec::Named", "named_with"] {
        let text = register_with(&format!(
            "[contracts]\nticket\towner\tQ7\ta.rs::works\tb.rs::refuses\n\
             [exemptions]\ncrates/a.rs\t-\t{token}\t1\tticket\t{token}\n"
        ));
        let error = register::parse_register(&text).expect_err("a selector cannot be claimed");
        assert!(error.contains("cannot be exempted"), "{error}");
    }
}

#[test]
fn a_token_back_anywhere_fails_when_the_probe_file_is_gone() {
    let parsed = register::parse_register(&register_with("")).expect("parse");
    let removed = BTreeSet::from(["a.rs".to_string()]);
    let product = |text: &str| vec![("net/x/src/lib.rs".to_string(), text.to_string())];
    parsed
        .validate_removed_probes(&removed, &product("fn f() {}"))
        .expect("the token is nowhere");
    let error = parsed
        .validate_removed_probes(&removed, &product("fn f() { sniff_root(body) }"))
        .expect_err("the token came back in another file");
    assert!(
        error.contains("reappeared") && error.contains("net/x/src/lib.rs"),
        "{error}"
    );
}

#[test]
fn missing_evidence_or_a_vanished_test_fails() {
    let bare = register::parse_register(&register_with("")).expect("parse");
    let error = bare
        .validate_oracles(&BTreeMap::new())
        .expect_err("an identity without evidence must fail");
    assert!(error.contains("has no evidence"), "{error}");

    let proven = register::parse_register(&register_with(
        "[evidence]\nacceptor\tdb-body\tt.rs::refuses_named\n",
    ))
    .expect("parse");
    proven
        .validate_oracles(&sources(&[("t.rs", "fn refuses_named() {}")]))
        .expect("the test is declared");
    let error = proven
        .validate_oracles(&sources(&[("t.rs", "fn renamed() {}")]))
        .expect_err("a vanished test must fail");
    assert!(error.contains("t.rs::refuses_named"), "{error}");
}

#[test]
fn a_live_identity_fails_the_release_state() {
    let row = "acceptor\tdb-body\tDbRequest\tc2s\t-\tdecode\t-\tserver\ta.rs\tsniff_root\tlive";
    let parsed = register::parse_register(&register_text([1, 0, 0, 0], &[row])).expect("parse");
    let error = parsed
        .validate_release_zero()
        .expect_err("a live identity is not a release");
    assert!(error.contains("db-body"), "{error}");
}

#[test]
fn restored_default_or_sniff_fallback_fails_the_probe_gate() {
    let rows = [
        "acceptor\tdb-body\tDbRequest\tc2s\t-\tdecode_db_request_named\t-\tserver\ta.rs\tsniff_root\tlive",
        "selector\tbody-codec-enum\t-\t-\tBodyCodec\t-\t-\tevery-dial\tb.rs\tpub enum BodyCodec\tretired",
    ];
    let text = register_text([1, 0, 0, 1], &rows);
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

/// The explicit-id DB roots may carry holes, so the tombstones and the new
/// ids are pinned ONLY by the production comparison — prove it can fail.
#[test]
fn resurrecting_a_tombstone_or_moving_a_new_slot_fails_the_manifest() {
    // Flipping the retired DbResponse 7 tombstone to Live breaks the
    // production id set (nothing maps id 7 to a live role).
    let resurrected = SLOTS
        .lines()
        .map(|line| {
            if line.starts_with("DbResponse\t7\tApiTokenCreated\t") {
                "DbResponse\t7\tApiTokenCreated\tlive"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let error = manifest::check(&resurrected, corpus())
        .expect_err("a reserved tombstone flipped to live must fail");
    assert!(error.contains("ApiTokenCreated"), "{error}");

    // Moving DbRequest 28 to another id invents a production id that does
    // not exist and orphans the real one.
    let moved = SLOTS
        .lines()
        .map(|line| {
            if line.starts_with("DbRequest\t28\tListAuthKeys\t") {
                "DbRequest\t27\tListAuthKeys\tlive"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let error = manifest::check(&moved, corpus()).expect_err("moving a new DB slot must fail");
    assert!(error.contains("ListAuthKeys"), "{error}");
}

#[test]
fn swapped_fixture_path_at_constant_count_fails() {
    let rows = [
        "fixture\te2e-legacy-capture\tDbRequest.Ping\tc2s\told-named-client\t-\tcaptured_named_ping_body\te2e-matrix\tcrates/devtools/a.rs\tcaptured_named_ping_body\tlive",
        "fixture\tserver-benches\tBatchRequest\tc2s\tbench-senders\t-\tdb_handler_rps\tserver-benches\tcrates/server/benches/b.rs\tdb_handler_rps\tlive",
    ];
    let text = register_text([0, 0, 2, 0], &rows);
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
    let text = register_text([1, 0, 0, 0], &rows);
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
    let text = register_text([0, 0, 0, 0], &rows);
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
        let text = register_text([0, 1, 0, 0], &[row]);
        assert!(
            register::parse_register(&text).is_err(),
            "row `{row}` must be refused"
        );
    }
    let unknown_class = "replayer\tdb-body\tDbResponse\ts2c\tencode_reply\t-\t-\tclient\tcrates/a.rs\tto_vec_named\tlive";
    let text = register_text([0, 0, 0, 0], &[unknown_class]);
    let error = register::parse_register(&text).expect_err("unknown class must fail");
    assert!(error.contains("unknown register class"), "{error}");
    // The class vocabulary is the four counters and nothing else.
    assert_eq!(Class::ALL.len(), 4);
}

/// Explicit wire ids are CAPTURED from `wire_codec` attrs, never invented:
/// `DbRequest` pins ids 0..=12 plus 17..=22 and 28..=35 with 13..=16 reserved, while
/// `DbResponse` variants carry NO ids (response ids come from the
/// `db_response_ids` constants, not variant attributes).
#[test]
fn scan_captures_explicit_ids_and_reserved_exactly() {
    let req = corpus().scan.get("DbRequest").expect("DbRequest scanned");
    assert_eq!(req.reserved_ids, vec![13, 14, 15, 16]);
    let expected: &[(&str, Option<u64>)] = &[
        ("Ping", Some(0)),
        ("WaitForVisibility", Some(1)),
        ("Execute", Some(2)),
        ("CreateScramUser", Some(3)),
        ("TxBegin", Some(4)),
        ("TxExecute", Some(5)),
        ("TxCommit", Some(6)),
        ("TxRollback", Some(7)),
        ("Repl", Some(8)),
        ("ChangePasswordChallenge", Some(9)),
        ("ChangePasswordVerify", Some(10)),
        ("SetSuperuser", Some(11)),
        ("SetReplicator", Some(12)),
        ("CreateCursor", Some(17)),
        ("FetchNext", Some(18)),
        ("CancelCursor", Some(19)),
        ("GetDdlOpStatus", Some(20)),
        ("Status", Some(21)),
        ("GetRecord", Some(22)),
        ("ListAuthKeys", Some(28)),
        ("BeginAuthKeyEnrollment", Some(29)),
        ("AddAuthKey", Some(30)),
        ("RevokeAuthKey", Some(31)),
        ("Logout", Some(32)),
        ("KickSessions", Some(33)),
        ("OpenRestSession", Some(34)),
        ("IssueRestNonces", Some(35)),
    ];
    let got: Vec<(&str, Option<u64>)> = req
        .variants
        .iter()
        .map(|v| (v.name.as_str(), v.id))
        .collect();
    assert_eq!(got.as_slice(), expected);
    let rsp = corpus().scan.get("DbResponse").expect("DbResponse scanned");
    assert_eq!(rsp.variants.len(), 34);
    assert!(
        rsp.variants.iter().all(|v| v.id.is_none()),
        "DbResponse variants must not carry ids"
    );
}
