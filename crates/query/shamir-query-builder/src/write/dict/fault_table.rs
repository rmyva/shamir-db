//! Guest fault table (FKD1 §4): the numeric [`WireFaultCode`] maps onto a
//! closed guest error-kind enum. Kind 1 carries the numeric code; kinds
//! 2/3 are the compile-time reference guards and are unchanged. Total
//! over all codes.

use shamir_query_types::wire::WireFaultCode;

/// Closed guest error kinds. Every server fault is a kind-1 `db_error`
/// carrying its numeric code; no free text, no legacy labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestFaultKind {
    /// Server-reported fault; carries the numeric `WireFaultCode`.
    DbError(WireFaultCode),
    /// Batch reference did not resolve to the expected scalar (kind 2).
    BatchReferenceUnresolved,
    /// Malformed response shape (kind 3).
    MalformedShape,
}

impl GuestFaultKind {
    /// The numeric guest error kind (1 = db_error, 2 = batch reference,
    /// 3 = malformed shape), for the guest's `raise_error` bridge.
    pub const fn kind_id(self) -> u8 {
        match self {
            GuestFaultKind::DbError(_) => 1,
            GuestFaultKind::BatchReferenceUnresolved => 2,
            GuestFaultKind::MalformedShape => 3,
        }
    }

    /// The numeric fault code of a kind-1 fault, if any.
    pub const fn fault_code(self) -> Option<u64> {
        match self {
            GuestFaultKind::DbError(code) => Some(code as u64),
            _ => None,
        }
    }
}

/// Total mapping from every [`WireFaultCode`] to its guest error kind.
pub const fn guest_fault_kind(code: WireFaultCode) -> GuestFaultKind {
    GuestFaultKind::DbError(code)
}

/// Map a raw numeric fault code; `None` for a code outside the closed set.
pub const fn guest_fault_from_raw(raw: u64) -> Option<GuestFaultKind> {
    let code = match raw {
        0 => WireFaultCode::InvalidRequest,
        1 => WireFaultCode::UnknownFieldId,
        2 => WireFaultCode::DictionaryMismatch,
        3 => WireFaultCode::AccessDenied,
        4 => WireFaultCode::InternerQuotaExceeded,
        5 => WireFaultCode::BadSlot,
        6 => WireFaultCode::Validation,
        7 => WireFaultCode::UniqueViolation,
        8 => WireFaultCode::FkViolation,
        9 => WireFaultCode::UnsupportedOperation,
        10 => WireFaultCode::Internal,
        11 => WireFaultCode::ConflictingBinding,
        12 => WireFaultCode::MissingBinding,
        13 => WireFaultCode::AmbiguousOutput,
        _ => return None,
    };
    Some(guest_fault_kind(code))
}
