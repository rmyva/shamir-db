//! Seed manifests and hostile field variants. EVERY seed is produced by the
//! crate's own writer (`build_v2` + `encode`); no byte literal is typed by
//! hand anywhere in this module.

use serde_json::Value;

use std::collections::BTreeMap;

use crate::sync::durability::backup::online::manifest::{
    build_v2, encode, ConsistencySection, RepoConsistency, WalDirEntry, WalSection, WalSegmentEntry,
};
use crate::sync::durability::backup::ManifestFileEntry;

/// One named hostile input: a label that names the mutation and the input.
pub type NamedCase = (String, String);

fn sha_of(payload: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(payload))
}

fn consistency(store_dir: &str) -> ConsistencySection {
    ConsistencySection {
        per_repo: [(
            "r".to_owned(),
            RepoConsistency {
                wal_position: 7,
                first_segment: None,
                journal_from: None,
                store_dir: store_dir.to_owned(),
                schema_version: 1,
            },
        )]
        .into(),
        system_store_version: 2,
    }
}

fn wal(dir: &str, payload: &[u8]) -> WalSection {
    WalSection {
        dirs: vec![WalDirEntry {
            repo: "r".to_owned(),
            dir: dir.to_owned(),
            segments: vec![WalSegmentEntry {
                seq: 0,
                file: format!("{dir}/00000000.wal"),
                sidecar: None,
                sha256: sha_of(payload),
                size: payload.len() as u64,
            }],
        }],
    }
}

/// Seed S1: minimal online v2 copy, one WAL segment, no epoch or sidecar.
pub fn seed_minimal() -> String {
    let manifest = build_v2(
        1_700_000_000_000_000_000,
        vec![ManifestFileEntry {
            path: "d.shamirwal/00000000.wal".to_owned(),
            sha256: sha_of(b"payload"),
            size_bytes: 7,
        }],
        None,
        None,
        consistency("d"),
        wal("d.shamirwal", b"payload"),
    );
    encode(&manifest).expect("encode seed_minimal")
}

/// Seed S2: richer online v2 copy: epoch, binary version, two repos, a
/// sidecar, two files — exercises every optional section in mutations.
pub fn seed_rich() -> String {
    let mut per_repo: BTreeMap<String, RepoConsistency> = BTreeMap::new();
    for repo in ["r", "s"] {
        per_repo.insert(
            repo.to_owned(),
            RepoConsistency {
                wal_position: 9,
                first_segment: None,
                journal_from: None,
                store_dir: format!("{repo}_store"),
                schema_version: 1,
            },
        );
    }
    let manifest = build_v2(
        1_700_000_001_000_000_000,
        vec![
            ManifestFileEntry {
                path: "r_store.shamirwal/00000000.wal".to_owned(),
                sha256: sha_of(b"alpha"),
                size_bytes: 5,
            },
            ManifestFileEntry {
                path: "r_store.shamirwal/00000000.meta".to_owned(),
                sha256: sha_of(b"meta"),
                size_bytes: 4,
            },
        ],
        Some(11),
        Some("0.1.0".to_owned()),
        ConsistencySection {
            per_repo,
            system_store_version: 3,
        },
        WalSection {
            dirs: vec![WalDirEntry {
                repo: "r".to_owned(),
                dir: "r_store.shamirwal".to_owned(),
                segments: vec![
                    WalSegmentEntry {
                        seq: 0,
                        file: "r_store.shamirwal/00000000.wal".to_owned(),
                        sidecar: Some("r_store.shamirwal/00000000.meta".to_owned()),
                        sha256: sha_of(b"alpha"),
                        size: 5,
                    },
                    WalSegmentEntry {
                        seq: 1,
                        file: "r_store.shamirwal/00000001.wal".to_owned(),
                        sidecar: None,
                        sha256: sha_of(b"beta"),
                        size: 4,
                    },
                ],
            }],
        },
    );
    encode(&manifest).expect("encode seed_rich")
}

/// Seed S3: online v2 copy with EMPTY sections (empty per_repo map, empty
/// wal dirs, empty files): the smallest structurally valid input.
pub fn seed_empty() -> String {
    let manifest = build_v2(
        0,
        Vec::new(),
        Some(0),
        None,
        ConsistencySection {
            per_repo: BTreeMap::new(),
            system_store_version: 0,
        },
        WalSection { dirs: Vec::new() },
    );
    encode(&manifest).expect("encode seed_empty")
}

/// All three seeds, named.
pub fn all_seeds() -> Vec<NamedCase> {
    vec![
        ("seed_minimal".to_owned(), seed_minimal()),
        ("seed_rich".to_owned(), seed_rich()),
        ("seed_empty".to_owned(), seed_empty()),
    ]
}

fn long_string(len: usize) -> String {
    "x".repeat(len)
}

fn set_entry_path(files: &mut Value, index: usize, path: &str) {
    if let Value::Array(entries) = files {
        if let Some(entry) = entries.get_mut(index) {
            entry["path"] = Value::String(path.to_owned());
        }
    }
}

fn push_file(files: &mut Value, path: &str) {
    if let Value::Array(entries) = files {
        let template = entries
            .first()
            .cloned()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        let mut entry = template;
        entry["path"] = Value::String(path.to_owned());
        entries.push(entry);
    }
}

fn set_first_repo(consistency: &mut Value, key: &str, value: Value) {
    let per_repo = &mut consistency["per_repo"];
    if let Value::Object(map) = per_repo {
        if let Some(first) = map.values_mut().next() {
            first[key] = value;
        }
    }
}

/// Every manifest field replaced by hostile values: huge counts, negative-
/// looking numbers, empty and very long strings, path-like names with `..`,
/// absolute and drive-letter paths, duplicates, a mismatching checksum,
/// unknown extra fields, wrong versions.
pub fn hostile_field_variants(seed: &str) -> Vec<NamedCase> {
    let base: Value = serde_json::from_str(seed).expect("seed parses");
    let mut out: Vec<NamedCase> = Vec::new();
    let push = |out: &mut Vec<NamedCase>, label: String, mutate: &dyn Fn(&mut Value)| {
        let mut variant = base.clone();
        mutate(&mut variant);
        out.push((
            label,
            serde_json::to_string(&variant).expect("variant text"),
        ));
    };

    push(&mut out, "field:format_version=0".into(), &|v| {
        v["format_version"] = Value::from(0);
    });
    push(&mut out, "field:format_version=3".into(), &|v| {
        v["format_version"] = Value::from(3);
    });
    push(&mut out, "field:format_version=u32::MAX".into(), &|v| {
        v["format_version"] = Value::from(u32::MAX);
    });
    push(&mut out, "field:format_version=u64::MAX".into(), &|v| {
        v["format_version"] = Value::from(u64::MAX);
    });
    push(&mut out, "field:format_version=-1".into(), &|v| {
        v["format_version"] = Value::from(-1);
    });
    // u128-scale created_at and a version above u64 do not fit a JSON
    // number; patch the serialized u64::MAX text instead of typing a
    // literal (both numbers are computed from the named std constants).
    {
        let mut variant = base.clone();
        variant["format_version"] = Value::from(u64::MAX);
        let text = serde_json::to_string(&variant).expect("variant text");
        out.push((
            "field:format_version=u128::MAX".to_owned(),
            text.replacen(&u64::MAX.to_string(), &u128::MAX.to_string(), 1),
        ));
    }

    push(&mut out, "field:created_at=0".into(), &|v| {
        v["created_at_unix_ns"] = Value::from(0);
    });
    push(&mut out, "field:created_at=u64::MAX".into(), &|v| {
        v["created_at_unix_ns"] = Value::from(u64::MAX);
    });
    push(&mut out, "field:created_at=-1".into(), &|v| {
        v["created_at_unix_ns"] = Value::from(-1);
    });

    push(&mut out, "field:format_epoch=u64::MAX".into(), &|v| {
        v["format_epoch"] = Value::from(u64::MAX);
    });
    push(&mut out, "field:format_epoch=0".into(), &|v| {
        v["format_epoch"] = Value::from(0);
    });

    push(&mut out, "field:binary_version=empty".into(), &|v| {
        v["binary_version"] = Value::String(String::new());
    });
    push(&mut out, "field:binary_version=64KiB".into(), &|v| {
        v["binary_version"] = Value::String(long_string(1 << 16));
    });

    push(&mut out, "field:kind=offline".into(), &|v| {
        v["kind"] = Value::String("offline".to_owned());
    });
    push(&mut out, "field:kind=empty".into(), &|v| {
        v["kind"] = Value::String(String::new());
    });
    push(&mut out, "field:kind=wrong-type".into(), &|v| {
        v["kind"] = Value::from(123);
    });
    push(&mut out, "field:kind=ONLINE".into(), &|v| {
        v["kind"] = Value::String("ONLINE".to_owned());
    });

    push(&mut out, "field:consistency=null".into(), &|v| {
        v["consistency"] = Value::Null;
    });
    push(&mut out, "field:consistency=removed".into(), &|v| {
        if let Value::Object(map) = v {
            map.remove("consistency");
        }
    });
    push(&mut out, "field:consistency.per_repo=empty".into(), &|v| {
        v["consistency"]["per_repo"] = Value::Object(serde_json::Map::new());
    });
    push(
        &mut out,
        "field:consistency.store_dir=dotdot".into(),
        &|v| {
            set_first_repo(
                &mut v["consistency"],
                "store_dir",
                Value::String("..".to_owned()),
            );
        },
    );
    push(&mut out, "field:consistency.store_dir=drive".into(), &|v| {
        set_first_repo(
            &mut v["consistency"],
            "store_dir",
            Value::String("C:/Windows".to_owned()),
        );
    });
    push(&mut out, "field:consistency.store_dir=unc".into(), &|v| {
        set_first_repo(
            &mut v["consistency"],
            "store_dir",
            Value::String("\\\\srv/share".to_owned()),
        );
    });
    push(
        &mut out,
        "field:consistency.store_dir=trailing-space".into(),
        &|v| {
            set_first_repo(
                &mut v["consistency"],
                "store_dir",
                Value::String("store ".to_owned()),
            );
        },
    );
    push(&mut out, "field:consistency.store_dir=64KiB".into(), &|v| {
        set_first_repo(
            &mut v["consistency"],
            "store_dir",
            Value::String(long_string(1 << 16)),
        );
    });
    push(&mut out, "field:wal_position=u64::MAX".into(), &|v| {
        set_first_repo(&mut v["consistency"], "wal_position", Value::from(u64::MAX));
    });
    push(&mut out, "field:schema_version=u32::MAX".into(), &|v| {
        set_first_repo(
            &mut v["consistency"],
            "schema_version",
            Value::from(u32::MAX),
        );
    });
    push(
        &mut out,
        "field:system_store_version=u64::MAX".into(),
        &|v| {
            v["consistency"]["system_store_version"] = Value::from(u64::MAX);
        },
    );

    push(&mut out, "field:wal=null".into(), &|v| {
        v["wal"] = Value::Null;
    });
    push(&mut out, "field:wal=removed".into(), &|v| {
        if let Value::Object(map) = v {
            map.remove("wal");
        }
    });
    push(&mut out, "field:wal.dirs=empty".into(), &|v| {
        v["wal"]["dirs"] = Value::Array(Vec::new());
    });
    push(&mut out, "field:wal.dir.repo=empty".into(), &|v| {
        v["wal"]["dirs"][0]["repo"] = Value::String(String::new());
    });
    push(&mut out, "field:wal.dir.repo=64KiB".into(), &|v| {
        v["wal"]["dirs"][0]["repo"] = Value::String(long_string(1 << 16));
    });
    push(&mut out, "field:wal.dir.dir=dotdot".into(), &|v| {
        v["wal"]["dirs"][0]["dir"] = Value::String("../escape".to_owned());
    });
    push(&mut out, "field:wal.dir.dir=drive".into(), &|v| {
        v["wal"]["dirs"][0]["dir"] = Value::String("C:/x".to_owned());
    });
    push(&mut out, "field:wal.dir.segments=empty".into(), &|v| {
        v["wal"]["dirs"][0]["segments"] = Value::Array(Vec::new());
    });
    push(&mut out, "field:wal.segment.seq=u64::MAX".into(), &|v| {
        v["wal"]["dirs"][0]["segments"][0]["seq"] = Value::from(u64::MAX);
    });
    push(&mut out, "field:wal.segment.size=u64::MAX".into(), &|v| {
        v["wal"]["dirs"][0]["segments"][0]["size"] = Value::from(u64::MAX);
    });
    push(&mut out, "field:wal.segment.size=0".into(), &|v| {
        v["wal"]["dirs"][0]["segments"][0]["size"] = Value::from(0);
    });
    push(&mut out, "field:wal.segment.sha=empty".into(), &|v| {
        v["wal"]["dirs"][0]["segments"][0]["sha256"] = Value::String(String::new());
    });
    push(&mut out, "field:wal.segment.sha=64KiB".into(), &|v| {
        v["wal"]["dirs"][0]["segments"][0]["sha256"] = Value::String(long_string(1 << 16));
    });
    push(&mut out, "field:wal.segment.file=dotdot".into(), &|v| {
        v["wal"]["dirs"][0]["segments"][0]["file"] = Value::String("../x".to_owned());
    });
    push(&mut out, "field:wal.segment.file=drive".into(), &|v| {
        v["wal"]["dirs"][0]["segments"][0]["file"] = Value::String("C:\\x".to_owned());
    });
    push(&mut out, "field:wal.segment.file=empty".into(), &|v| {
        v["wal"]["dirs"][0]["segments"][0]["file"] = Value::String(String::new());
    });
    push(&mut out, "field:wal.segment.sidecar=other".into(), &|v| {
        v["wal"]["dirs"][0]["segments"][0]["sidecar"] =
            Value::String("somewhere/else.meta".to_owned());
    });

    push(&mut out, "field:files=empty".into(), &|v| {
        v["files"] = Value::Array(Vec::new());
    });
    push(&mut out, "field:files=removed".into(), &|v| {
        if let Value::Object(map) = v {
            map.remove("files");
        }
    });
    push(&mut out, "field:file.path=empty".into(), &|v| {
        set_entry_path(&mut v["files"], 0, "");
    });
    push(&mut out, "field:file.path=dotdot".into(), &|v| {
        set_entry_path(&mut v["files"], 0, "..");
    });
    push(&mut out, "field:file.path=traversal".into(), &|v| {
        set_entry_path(&mut v["files"], 0, "../../escape/x");
    });
    push(&mut out, "field:file.path=absolute".into(), &|v| {
        set_entry_path(&mut v["files"], 0, "/etc/passwd");
    });
    push(&mut out, "field:file.path=drive".into(), &|v| {
        set_entry_path(&mut v["files"], 0, "C:/Windows/system32");
    });
    push(&mut out, "field:file.path=unc".into(), &|v| {
        set_entry_path(&mut v["files"], 0, "\\\\srv/share/x");
    });
    push(&mut out, "field:file.path=dot-component".into(), &|v| {
        set_entry_path(&mut v["files"], 0, "a/./b");
    });
    push(&mut out, "field:file.path=trailing-dot".into(), &|v| {
        set_entry_path(&mut v["files"], 0, "a.");
    });
    push(&mut out, "field:file.path=trailing-space".into(), &|v| {
        set_entry_path(&mut v["files"], 0, "a ");
    });
    push(&mut out, "field:file.path=64KiB".into(), &|v| {
        set_entry_path(&mut v["files"], 0, &long_string(1 << 16));
    });
    push(&mut out, "field:file.path=extra-entry".into(), &|v| {
        push_file(&mut v["files"], "extra/unlisted.wal");
    });
    push(&mut out, "field:file.sha=empty".into(), &|v| {
        v["files"][0]["sha256"] = Value::String(String::new());
    });
    push(&mut out, "field:file.sha=zeros".into(), &|v| {
        v["files"][0]["sha256"] = Value::String("0".repeat(64));
    });
    push(&mut out, "field:file.sha=non-hex".into(), &|v| {
        v["files"][0]["sha256"] = Value::String("ZZ".repeat(32));
    });
    push(&mut out, "field:file.sha=64KiB".into(), &|v| {
        v["files"][0]["sha256"] = Value::String(long_string(1 << 16));
    });
    push(&mut out, "field:file.size=u64::MAX".into(), &|v| {
        v["files"][0]["size_bytes"] = Value::from(u64::MAX);
    });
    push(&mut out, "field:file.size=0".into(), &|v| {
        v["files"][0]["size_bytes"] = Value::from(0);
    });
    push(&mut out, "field:files=duplicate".into(), &|v| {
        if let Value::Array(entries) = &mut v["files"] {
            if let Some(first) = entries.first().cloned() {
                entries.push(first);
            }
        }
    });

    push(&mut out, "field:extra=unknown-key".into(), &|v| {
        if let Value::Object(map) = v {
            map.insert(
                "zzz_unknown".to_owned(),
                serde_json::json!({"nested": [1, 2, 3]}),
            );
        }
    });
    push(&mut out, "field:extra=version-shadow".into(), &|v| {
        if let Value::Object(map) = v {
            map.insert("format_version ".to_owned(), Value::from(99));
        }
    });
    push(&mut out, "field:created_at=removed".into(), &|v| {
        if let Value::Object(map) = v {
            map.remove("created_at_unix_ns");
        }
    });

    out
}
