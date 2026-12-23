#[path = "mod.rs"]
mod get_or_create;

use bench_scale_tool::Harness;

fn main() {
    let mut harness = Harness::new("get_or_create", env!("CARGO_MANIFEST_DIR"));
    get_or_create::register_cells(&mut harness);
    harness.run();
    get_or_create::print_reports();
}
