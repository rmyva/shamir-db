mod limits;
mod process_budget;

pub use limits::{
    InternerError, InternerQuota, InternerQuotaKind, MAX_REGISTRATION_NAMES_PER_REQUEST,
    MAX_REGISTRATION_NAME_BYTES, MAX_REPO_REGISTRATION_BYTES, MAX_REPO_REGISTRATION_NAMES,
};
pub(crate) use limits::{QuotaCounters, QuotaRejection};
pub use process_budget::{
    configure_process_interner_budget, process_interner_budget, process_resident_bytes,
    resident_name_cost, ProcessBudgetUsage, ProcessInternerBudget, ProcessInternerQuota,
    DEFAULT_PROCESS_MAX_NAMES, DEFAULT_PROCESS_MAX_NAME_BYTES, INTERNER_NAME_COPIES,
    INTERNER_PER_NAME_OVERHEAD_BYTES,
};
