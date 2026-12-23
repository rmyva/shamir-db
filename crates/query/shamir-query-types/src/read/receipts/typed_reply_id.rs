/// Pinned numeric reply-record identifiers. IDs 0–2 and 4–8 and 13/18/21/25
/// are currently supported; ID 3 is reserved for the legacy seed status
/// shape and is refused on every path.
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
    /// Schema-migration apply result.
    SchemaMigrationApplyResultDeferred = 5,
    /// Schema-migration plan result.
    SchemaMigrationPlanResultDeferred = 6,
    /// Schema-migration status result.
    SchemaMigrationStatusResultDeferred = 7,
    /// Real replication status (the live envelope; ID 3 remains reserved).
    SeedRepositoryStatusLive = 8,
    /// LIST SUBSCRIPTIONS catalogue rows.
    ListSubscriptions = 11,
    /// LIST PUBLICATIONS catalogue rows.
    ListPublications = 12,
    /// LIST INDEXES record.
    ListIndexes = 13,
    /// Reserved for the table/index DDL receipt family.
    TableIndexDdlReceipt = 14,
    /// Repo/DB receipts (DescribeRepo and the durability ALTER).
    RepoReceipt = 15,
    /// Access-control receipt family (tree plus chmod/chown/chgrp acks).
    AccessTree = 16,
    /// Function/validator receipts (DescribeFunction and ListValidators).
    FunctionValidatorReceipt = 17,
    /// Schema receipt.
    SchemaReceipt = 18,
    /// Reserved for the retention receipt family.
    RetentionReceipt = 19,
    /// Buffer configuration GET/SET/ALTER receipt.
    BufferConfig = 20,
    /// Dictionary dump/refresh/touch receipt (control ops 60/61).
    DictionaryReceipt = 21,
    /// DESCRIBE TABLE record.
    DescribeTable = 25,
    /// List directory family (Users/Functions/Validators/FunctionFolders).
    ListDirectory = 26,
    /// Node-local online-backup receipts (Start, Status, Cancel).
    BackupReceipt = 27,
}

impl ReplyTypeId {
    /// Return the pinned unsigned wire id.
    pub(crate) const fn id(self) -> u8 {
        self as u8
    }
}
