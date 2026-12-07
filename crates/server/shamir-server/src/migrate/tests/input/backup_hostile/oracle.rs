//! Accepted-seed control, typed-result and read-only-snapshot proofs, case
//! diagnostics, and the red manifest-cap oracle for `assess_backup`.

use std::fs;

use crate::migrate::backup_gate::{assess_backup, BackupEvidence};

use super::super::super::support::DirSnapshot;
use super::seed::{
    assert_reached_decode, assess_with_manifest, gate_fixture, hex_head, permissive_verify,
};

/// Accepted-seed control: `decode(produce(x))` through the REAL exported
/// verifier, the gate accepts, and the evidence is the typed value the real
/// verify report says.
#[test]
fn real_seed_passes_gate_with_typed_evidence_and_read_only_snapshot() {
    let fixture = gate_fixture();
    let live_before = DirSnapshot::take(&fixture.live);
    let backup_before = DirSnapshot::take(&fixture.backup);
    let report = crate::backup::verify_exported_manifest(&fixture.backup)
        .expect("the real verifier accepts the producer seed");

    let result = assess_backup(
        &fixture.live,
        &fixture.backup,
        Some(&fixture.stamp),
        24,
        None,
        crate::backup::verify_exported_manifest,
    );

    let evidence = result.expect("the producer seed must pass the gate");
    assert_eq!(
        evidence,
        BackupEvidence {
            files_checked: report.files_checked
        }
    );
    // assess_backup is a read-only snapshot: the live directory and the
    // backup directory are byte- and mtime-identical afterwards.
    live_before.assert_unchanged(&fixture.live);
    backup_before.assert_unchanged(&fixture.backup);
}

/// Case diagnostics: decode and read refusals name the manifest file. The
/// undecodable input is a single-point mutation of the real producer bytes
/// (first byte replaced with 0xFF), never a hand-written literal, so every
/// seed derives from the writer's actual output.
#[test]
fn refusal_diagnostics_name_the_manifest_file() {
    let fixture = gate_fixture();
    let mut bytes = fixture.manifest_bytes.clone();
    bytes[0] = 0xFF;
    let case = "first byte of the producer manifest replaced with 0xFF";
    fs::write(&fixture.manifest_path, &bytes).expect("write mutated manifest");
    let error = assess_backup(
        &fixture.live,
        &fixture.backup,
        Some(&fixture.stamp),
        24,
        None,
        permissive_verify,
    )
    .expect_err("an undecodable manifest must be refused");
    assert_reached_decode(case, &error);
    assert!(
        error.contains("manifest.json"),
        "case {case}: diagnostic must name the manifest file: {error}; hex head {}",
        hex_head(&bytes)
    );

    fs::remove_file(&fixture.manifest_path).expect("remove manifest");
    let error = assess_backup(
        &fixture.live,
        &fixture.backup,
        Some(&fixture.stamp),
        24,
        None,
        permissive_verify,
    )
    .expect_err("a missing manifest must be refused");
    assert!(error.starts_with("read "), "diagnostic: {error}");
    assert!(error.contains("manifest.json"), "diagnostic: {error}");
}

/// RED ORACLE (suspected production defect, kept red on purpose)
/// `assess_backup` reads the manifest with an unbounded `fs::read`
/// (backup_gate.rs:43-44) before its own decode (backup_gate.rs:45),
/// although the rest of the program caps one raw manifest read at
/// `MAX_MANIFEST: u64 = 16 << 20`
/// (boot/config/diagnostics/backup_online/schedule/retention_pass.rs:46).
/// A manifest padded above that cap must be refused before allocation;
/// today it is read, decoded and ACCEPTED, so this assertion fails.
#[test]
fn red_oracle_manifest_above_the_program_wide_16mib_cap_is_refused() {
    let fixture = gate_fixture();
    let cap: usize = 16 << 20;
    let target = cap + (1 << 20);
    let mut bytes = Vec::with_capacity(target);
    bytes.push(b'{');
    bytes.extend(std::iter::repeat_n(
        b' ',
        target - fixture.manifest_bytes.len() - 1,
    ));
    bytes.extend_from_slice(&fixture.manifest_bytes[1..]);
    let case = "manifest padded above the 16 MiB program-wide cap";
    let result = assess_with_manifest(case, &fixture, &bytes);
    assert!(
        result.is_err(),
        "assess_backup read, decoded and accepted a {} MiB manifest although the program-wide manifest read cap is 16 MiB (MAX_MANIFEST = 16 << 20, retention_pass.rs:46)",
        bytes.len() >> 20
    );
}
