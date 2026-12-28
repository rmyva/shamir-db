//! Manifest guard (lane #2657): no production crate may depend on the
//! test-only compiler. Asserts that the `[dependencies]` table of this crate
//! does not name `shamir-wasm-test-compiler` — it must remain a
//! `[dev-dependencies]`-only edge (a normal dependency would put a `cargo`
//! process launcher in the server build).

#[test]
fn host_has_no_normal_test_compiler_dependency() {
    let manifest = include_str!("../Cargo.toml");

    // Slice out the `[dependencies]` table (up to the next table header).
    let deps = manifest
        .split_once("[dependencies]")
        .expect("shamir-wasm-host Cargo.toml must have a [dependencies] table")
        .1;
    let deps = deps.split("\n[").next().unwrap();

    for line in deps.lines() {
        let line = line.trim();
        assert!(
            !line.starts_with("shamir-wasm-test-compiler"),
            "shamir-wasm-host must not depend on shamir-wasm-test-compiler \
             as a normal dependency (test-only crate; use [dev-dependencies])"
        );
    }

    // And the dev-dependency edge must still exist so the moved tests build.
    assert!(
        manifest
            .split_once("[dev-dependencies]")
            .expect("shamir-wasm-host Cargo.toml must have a [dev-dependencies] table")
            .1
            .contains("shamir-wasm-test-compiler"),
        "shamir-wasm-host lost its dev-dependency on shamir-wasm-test-compiler"
    );
}
