//! Manifest for the application-schema APPLY server tests (R1c step 2b-3a).
//! Re-export only — no logic lives here.

mod apply_admission_tests;
mod apply_durability_tests;
mod apply_execution_tests;
#[path = "fence/apply_fence_error_mapping_tests.rs"]
mod apply_fence_error_mapping_tests;
#[path = "fence/apply_fence_tests.rs"]
mod apply_fence_tests;
mod apply_legacy_rules_tests;
#[path = "fence/carried_resume_tests.rs"]
mod carried_resume_tests;
#[path = "fence/clean_end_tests.rs"]
mod clean_end_tests;
#[path = "fence/early_refusal_tests.rs"]
mod early_refusal_tests;
mod helpers;
