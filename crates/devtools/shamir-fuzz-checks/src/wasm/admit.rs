use shamir_wasm_admission::{admit_module, AdmissionLimits, AdmissionPolicy};

/// `admit_module` under both policies: no panic, and a module admitted with
/// limits is admitted without them.
pub fn check(data: &[u8]) -> bool {
    let limited = admit_module(
        data,
        &AdmissionPolicy::Admission(AdmissionLimits::default()),
    );
    let loaded = admit_module(data, &AdmissionPolicy::Load);
    assert!(
        limited.is_err() || loaded.is_ok(),
        "admitted with limits, refused without: {loaded:?}"
    );
    limited.is_ok()
}
