#[path = "lifecycle/boot_probe_tests.rs"]
mod boot_probe_tests;
mod durability_export_tests;
mod engine_export_tests;
#[path = "lifecycle/entry_fuzz/mod.rs"]
mod entry_fuzz;
mod functions_replication_export_tests;
#[path = "lifecycle/gate_tests.rs"]
mod gate_tests;
#[path = "lifecycle/handle_tests.rs"]
mod handle_tests;
#[path = "lifecycle/listener_health_tests.rs"]
mod listener_health_tests;
mod storage_export_tests;
mod visibility_export_tests;
