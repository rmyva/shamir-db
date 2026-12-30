//! Shared fixtures for the format-stamp wiring tests: a minimal boot
//! config, a recursive directory snapshot, and stamp fixtures.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::server::admin::UserDirectory;
use shamir_sync::format_stamp::{write_stamp, EpochPolicy, FormatStamp};

use crate::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, TlsConfig,
};
use crate::server::ServerLauncher;
use crate::user_directory::{jack_key_id, FjallUserDirectory, JackKeyLookup};

/// Fixed timestamp for reproducible fixtures.
pub const FIXTURE_UNIX_MS: u64 = 1_700_000_000_000;

/// A minimal single-HTTP-listener config whose `data_dir` is `dir`
/// (same shape as the launcher tests in `server_tests.rs`).
pub fn config(dir: &Path) -> Config {
    Config {
        data_dir: dir.to_path_buf(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        kdf_defaults: KdfConfig {
            memory_kb: 19_456,
            time: 2,
            parallelism: 1,
            argon2_version: 0x13,
        },
        argon2_concurrent_max: 4,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Tcp,
            addr: "127.0.0.1:0".into(),
            profile: Some(ProfileKind::TlsExporter),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: Vec::new(),
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: dir.join("cert.pem"),
            key_path: dir.join("key.pem"),
        },
        security: Default::default(),
        audit: Default::default(),
        observability: crate::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    }
}

/// Launcher with the test config and `BootstrapMode::Skip`.
pub fn launcher(dir: &Path) -> ServerLauncher {
    ServerLauncher {
        config: config(dir),
        bootstrap: crate::server::BootstrapMode::Skip,
        node_mode: crate::db_handler::NodeMode::ReadWrite,
    }
}

/// Recursive listing (relative path, size, mtime of files) of `dir`, excluding only
/// `.shamir.lock` — the lock file every Writer caller creates first.
pub struct DirSnapshot {
    entries: Vec<(String, u64, SystemTime)>,
}

impl DirSnapshot {
    pub fn take(dir: &Path) -> Self {
        let mut entries = Vec::new();
        walk(dir, dir, &mut entries);
        entries.sort();
        Self { entries }
    }

    /// Listing, sizes and mtimes identical.
    pub fn assert_unchanged(&self, dir: &Path) {
        let mut now = Vec::new();
        walk(dir, dir, &mut now);
        now.sort();
        assert_eq!(self.entries, now, "directory changed");
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, u64, SystemTime)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".shamir.lock" {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .expect("entry under root")
            .to_string_lossy()
            .to_string();
        // Fresh metadata, and no directory times: NTFS updates both late, and
        // the listing already records every entry created or removed inside.
        let meta = fs::symlink_metadata(&path).expect("metadata");
        let (size, mtime) = if meta.is_dir() {
            (0, SystemTime::UNIX_EPOCH)
        } else {
            (
                meta.len(),
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            )
        };
        out.push((rel, size, mtime));
        if meta.is_dir() {
            walk(root, &path, out);
        }
    }
}

/// Write a valid stamp with `epoch` created by this crate's own version, so
/// a Writer check finds nothing to rewrite (rule D6).
pub fn write_same_version_stamp(dir: &Path, epoch: u64) {
    let stamp = FormatStamp::with_epoch(epoch, env!("CARGO_PKG_VERSION"), FIXTURE_UNIX_MS);
    write_stamp(dir, &stamp).expect("write fixture stamp");
}

/// Write a valid stamp one epoch beyond this binary, using its own version.
pub fn write_newer_stamp(dir: &Path) {
    write_same_version_stamp(dir, compiled_current_epoch().saturating_add(1));
}

/// Path of the compiled constants for fixtures that need "always newer".
pub fn compiled_current_epoch() -> u64 {
    EpochPolicy::compiled().current
}

/// One directory entry that counts as data for `data_present`.
pub fn add_data_entry(dir: &Path) -> PathBuf {
    let p = dir.join("server_meta");
    fs::create_dir_all(&p).expect("create server_meta");
    p
}

/// Fixed Ed25519 public keys for offline restore and reset fixtures.
pub fn jack_fixture_keys(seeds: &[u8]) -> Vec<[u8; 32]> {
    seeds
        .iter()
        .map(|seed| Ed25519Keypair::from_seed(&[*seed; 32]).public_bytes())
        .collect()
}

/// Check each Jack lookup against the matching persisted key and account metadata.
pub fn assert_jack_lookups_match_records(
    directory: &FjallUserDirectory,
    username: &str,
    keys: &[[u8; 32]],
) {
    let user_id = directory.user_id(username).expect("fixture user id");
    let metadata = directory
        .auth_credential_metadata(username)
        .expect("fixture user metadata")
        .expect("fixture account");
    let records = directory
        .list_auth_keys(username)
        .expect("fixture authentication keys");
    for public_key in keys {
        let key_id = jack_key_id(public_key);
        let matching: Vec<_> = records
            .iter()
            .filter(|record| record.public_key.as_slice() == &public_key[..])
            .collect();
        assert_eq!(matching.len(), 1, "one persisted record for {key_id}");
        let record = matching[0];
        let expected = if record.is_active()
            && record.credential_version == metadata.credential_epoch
            && !metadata.credentials_quarantined
            && !metadata.imported_disabled
        {
            JackKeyLookup::One {
                user_id,
                kid: record.kid.clone(),
                public_key: *public_key,
                credential_epoch: metadata.credential_epoch,
            }
        } else {
            JackKeyLookup::Absent
        };
        assert_eq!(directory.lookup_jack_key(&key_id), expected, "{key_id}");
    }
}
