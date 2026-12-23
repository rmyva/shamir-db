use std::fs;
use std::path::PathBuf;

fn rust_sources(root: &std::path::Path, out: &mut Vec<PathBuf>) {
    for item in fs::read_dir(root).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            rust_sources(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn adapter_construction_occurs_only_in_codec_production_sources() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sources = Vec::new();
    rust_sources(&manifest, &mut sources);
    for path in sources {
        let display = path.to_string_lossy().replace('\\', "/");
        if display.contains("/tests/") {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        if !display.contains("/wire/codec/") {
            for token in ["IndexedKeys(", "StrictIds::new(", "StrictIds("] {
                assert!(
                    !source.contains(token),
                    "adapter use {token:?} outside codec in {display}"
                );
            }
        }
    }
}
