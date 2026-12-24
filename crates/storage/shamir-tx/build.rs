// `cfg(loom)` for this crate only: a global flag would drag dependencies into
// their own loom code.
fn main() {
    if std::env::var("CARGO_FEATURE_LOOM").is_ok() {
        println!("cargo::rustc-cfg=loom");
    }
}
