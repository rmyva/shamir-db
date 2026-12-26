//! #2620 — every host import that reads guest bytes goes through the bounded
//! decoder (or the bounded check, where the bytes are passed on). A source scan,
//! so taking one import back to the unbounded decoder fails here.

/// (file, bounded decodes, bounded checks) of each binding that reads guest
/// bytes.
const BINDINGS: [(&str, &str, usize, usize); 5] = [
    (
        "batch",
        include_str!("../../../wasm/bindings/batch.rs"),
        1,
        0,
    ),
    ("call", include_str!("../../../wasm/bindings/call.rs"), 1, 0),
    ("db", include_str!("../../../wasm/bindings/db.rs"), 3, 2),
    (
        "globals",
        include_str!("../../../wasm/bindings/globals.rs"),
        1,
        0,
    ),
    ("http", include_str!("../../../wasm/bindings/http.rs"), 1, 0),
];

/// Decodes its guest bytes under its own length bound.
const OWN_BOUND: &str = "raise";

#[test]
fn every_import_decodes_guest_bytes_within_bounds() {
    for (name, source, decodes, checks) in BINDINGS {
        for unbounded in ["::from_bytes(", "::from_slice(", "rmp_serde::"] {
            assert!(!source.contains(unbounded), "{name}: {unbounded}");
        }
        assert_eq!(
            source.matches("decode_guest_value(").count(),
            decodes,
            "{name}: bounded decodes"
        );
        assert_eq!(
            source.matches("check_guest_payload(").count(),
            checks,
            "{name}: bounded checks"
        );
    }
}

#[test]
fn no_binding_is_left_out_of_the_scan() {
    let manifest = include_str!("../../../wasm/bindings/mod.rs");
    let modules: Vec<&str> = manifest
        .lines()
        .filter_map(|line| line.split_once("mod ")?.1.strip_suffix(';'))
        .collect();
    assert!(!modules.is_empty());
    for module in modules {
        assert!(
            module == OWN_BOUND || BINDINGS.iter().any(|(name, ..)| *name == module),
            "binding {module} is not scanned"
        );
    }
}
