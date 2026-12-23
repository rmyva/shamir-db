pub mod interned_key;
#[allow(clippy::module_inception)]
pub mod interner;
pub mod quota;
pub mod touch_ind;
pub mod user_key;

pub use interned_key::InternerKey;
pub use interner::{DictionarySnapshot, Interner};
pub use quota::{
    configure_process_interner_budget, process_interner_budget, process_resident_bytes,
    resident_name_cost, InternerError, InternerQuota, InternerQuotaKind, ProcessBudgetUsage,
    ProcessInternerBudget, ProcessInternerQuota, DEFAULT_PROCESS_MAX_NAMES,
    DEFAULT_PROCESS_MAX_NAME_BYTES, INTERNER_NAME_COPIES, INTERNER_PER_NAME_OVERHEAD_BYTES,
    MAX_REGISTRATION_NAMES_PER_REQUEST, MAX_REGISTRATION_NAME_BYTES, MAX_REPO_REGISTRATION_BYTES,
    MAX_REPO_REGISTRATION_NAMES,
};
pub use touch_ind::TouchInd;
pub use user_key::UserKey;

#[cfg(test)]
pub mod tests;
