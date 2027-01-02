//! Restore report lines: excluded repositories and the no-exclusions case.

use std::path::Path;

use shamir_server::restore::RestoreReport;

use super::restore_report_lines;

fn sample_report(excluded_repositories: Vec<String>) -> RestoreReport {
    RestoreReport {
        files_restored: 3,
        bytes_restored: 10,
        users_invalidated: 1,
        users_quarantined: 2,
        pre_restore_backup: None,
        excluded_repositories,
    }
}

#[test]
fn restore_report_lines_names_excluded_repositories() {
    let report = sample_report(vec![
        "app/late (created after capture)".to_string(),
        "app/later (dropped)".to_string(),
    ]);
    let lines = restore_report_lines(&report, Path::new("/var/lib/shamir-db"));
    assert!(lines.iter().any(|line| {
        line == "restore ok: 3 files, 10 bytes restored → /var/lib/shamir-db, 1 user(s) had sessions invalidated, 2 quarantined"
    }));
    let excluded = lines
        .iter()
        .find(|line| line.contains("excluded repositories"))
        .expect("an excluded repositories line");
    assert!(
        excluded.contains("app/late (created after capture)"),
        "{excluded}"
    );
    assert!(excluded.contains("app/later (dropped)"), "{excluded}");

    let lines = restore_report_lines(&sample_report(Vec::new()), Path::new("/var/lib/shamir-db"));
    assert!(
        lines
            .iter()
            .all(|line| !line.contains("excluded repositories")),
        "{lines:?}"
    );
}
