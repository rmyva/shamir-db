//! Which commands of the command line work in a data directory, and how.

use std::path::Path;

use clap::Parser;

use crate::server::Cli;

use super::super::access::{data_use, output_of, DataUse};

#[test]
fn every_command_that_writes_a_data_directory_goes_through_the_entry() {
    let data = Path::new("data");
    let target = Path::new("fresh");
    let inside = Some(DataUse::Inside(data));
    let cases: [(&[&str], Option<DataUse<'_>>); 18] = [
        (&["restore", "--from", "snap"], Some(DataUse::Replace(data))),
        (
            &["logical-import", "--input", "dump", "--target", "fresh"],
            Some(DataUse::Create(target)),
        ),
        (&["release-quarantine", "--user", "admin"], inside),
        (&["replace-server-key"], Some(DataUse::Existing(data))),
        (&["doctor"], inside),
        (&["doctor", "--apply"], inside),
        (&["logical-export", "--db", "d", "--output", "out"], inside),
        (
            &[
                "replication-seed-export",
                "--db",
                "d",
                "--repo",
                "r",
                "--out",
                "o",
            ],
            inside,
        ),
        (
            &[
                "replication-seed-install",
                "--db",
                "d",
                "--repo",
                "r",
                "--artifact",
                "a",
                "--manifest-digest",
                "0",
                "--subscription",
                "s",
                "--upstream",
                "u",
                "--publication",
                "p",
                "--profile",
                "f",
            ],
            inside,
        ),
        (&["format-migrate", "--plan"], inside),
        (&["format-migrate", "--yes"], inside),
        (&["access-tree"], inside),
        (&["access-tree", "--connect", "127.0.0.1:1"], None),
        (&["backup", "--to", "out"], inside),
        // Enters by itself, after its privilege check.
        (&["recover-superuser", "--user", "admin"], None),
        (&["replication-seed-verify", "dir"], None),
        (&["service", "status"], None),
        (&["run"], None),
    ];
    for (arguments, expected) in cases {
        let mut line = vec!["shamir-server", "--config", "c.ktav"];
        line.extend_from_slice(arguments);
        let cli = Cli::try_parse_from(line).unwrap_or_else(|e| panic!("{arguments:?}: {e}"));
        assert_eq!(
            data_use(cli.command.as_ref(), data),
            expected,
            "{arguments:?}"
        );
    }
}

#[test]
fn the_destination_of_a_command_that_writes_elsewhere_is_checked_too() {
    let cases: [&[&str]; 3] = [
        &["backup", "--to", "out"],
        &["logical-export", "--db", "d", "--output", "out"],
        &[
            "replication-seed-export",
            "--db",
            "d",
            "--repo",
            "r",
            "--out",
            "out",
        ],
    ];
    for arguments in cases {
        let mut line = vec!["shamir-server", "--config", "c.ktav"];
        line.extend_from_slice(arguments);
        let cli = Cli::try_parse_from(line).unwrap_or_else(|e| panic!("{arguments:?}: {e}"));
        let output = cli.command.as_ref().and_then(output_of);
        assert_eq!(output, Some(Path::new("out")), "{arguments:?}");
    }
}
