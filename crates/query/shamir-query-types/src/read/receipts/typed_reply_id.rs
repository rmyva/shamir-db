/// Pinned numeric reply-record identifiers. IDs 0–2 and 4 are currently supported;
/// ID 3 is reserved and IDs 5–7 are deferred to later reply families.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ReplyTypeId {
    /// Export-start receipt.
    ExportStartReceipt = 0,
    /// Export-status receipt.
    ExportStatusReceipt = 1,
    /// Export-cancel receipt.
    ExportCancelReceipt = 2,
    /// Reserved for the not-live seed repository status shape.
    SeedRepositoryStatusReserved = 3,
    /// Changes-since response.
    ChangesSinceResponseDeferred = 4,
    /// Deferred schema-migration apply result.
    SchemaMigrationApplyResultDeferred = 5,
    /// Deferred schema-migration plan result.
    SchemaMigrationPlanResultDeferred = 6,
    /// Deferred schema-migration status result.
    SchemaMigrationStatusResultDeferred = 7,
}

impl ReplyTypeId {
    /// Return the pinned unsigned wire id.
    pub(crate) const fn id(self) -> u8 {
        self as u8
    }
}
