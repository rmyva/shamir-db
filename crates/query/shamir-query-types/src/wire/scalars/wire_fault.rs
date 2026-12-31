//! Numeric-only fault contract for row 15.
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt;

use crate::read::{FieldId, IdPath, OpSlot, OutputSlot};

/// Stable fault-code namespace (FK1 §15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum WireFaultCode {
    InvalidRequest = 0,
    UnknownFieldId = 1,
    DictionaryMismatch = 2,
    AccessDenied = 3,
    InternerQuotaExceeded = 4,
    BadSlot = 5,
    Validation = 6,
    UniqueViolation = 7,
    FkViolation = 8,
    UnsupportedOperation = 9,
    Internal = 10,
    ConflictingBinding = 11,
    MissingBinding = 12,
    AmbiguousOutput = 13,
    WalDurability = 14,
    TxConflict = 15,
    VersionConflict = 16,
    WalRequiresReopen = 17,
    WalOutcomeUnknown = 18,
    WalRetentionExceeded = 19,
    CommitAdmissionRefused = 20,
    Cancelled = 21,
    CallInTxNotSupported = 23,
    UnboundParam = 24,
    TxExpired = 25,
    SkipAborted = 26,
    AsOfFutureVersion = 27,
    AsOfReopenRequired = 28,
    VisibilityFutureVersion = 29,
    VisibilityWaitInvalid = 30,
    WriteCommittedVisibilityPending = 31,
    ResyncRequired = 32,
    AsOfVisibilityTimeout = 33,
    CursorExpired = 34,
    CursorLimitExceeded = 35,
    CursorPageTooLarge = 36,
    CursorTemporalNotSupported = 37,
    UnknownDb = 38,
    UnknownRepo = 39,
    UnknownTable = 40,
    CursorNotFound = 41,
    NotFound = 42,
    AlreadyExists = 43,
    StillReferenced = 44,
    OnlineExportNotFound = 45,
    OnlineExportUnavailable = 46,
    OnlineExportAlreadyRunning = 47,
    OnlineExportScopeUnavailable = 48,
    BackupAlreadyRunning = 49,
    BackupUnavailable = 50,
    ReplicationDestinationBound = 54,
    ReplicationDestinationQuarantined = 55,
    PendingCreationBarrier = 56,
    IndexDrainInProgress = 57,
    ServerShuttingDown = 58,
    ResultTooLarge = 59,
    SchemaMigrationInProgress = 60,
    SchemaMigrationInDoubt = 61,
    SchemaMigrationChecksumMismatch = 62,
    SchemaMigrationGap = 63,
    SchemaMigrationPredecessorMismatch = 64,
    SchemaMigrationFollowerReadOnly = 65,
    SchemaMigrationDurabilityUnavailable = 66,
    SchemaMigrationPostconditionFailed = 67,
    SchemaMigrationIdentityMismatch = 68,
    SchemaMigrationOperationDeferred = 69,
    ServerBusy = 70,
    UserExists = 71,
    TxNotFound = 72,
    TxTooLarge = 73,
    TxHandleConflict = 74,
    Timeout = 75,
    LockTimeout = 76,
    ReadOnlyReplica = 77,
    OnlineBackupFollowerReadOnly = 78,
    PermissionDenied = 79,
    HmacRequired = 80,
    HmacMismatch = 81,
    InvalidOwner = 82,
    BackupInvalidDestination = 83,
    BackupIoError = 84,
    NestingTooDeep = 85,
    MissingRequired = 86,
    TypeMismatch = 87,
    OutOfRange = 88,
    NotInEnum = 89,
    WrongLength = 90,
    TooShort = 91,
    TooLong = 92,
    NullNotAllowed = 93,
    BadFormat = 94,
    CompareViolation = 95,
    FkRequiresIndex = 96,
    UniqueRequiresIndex = 97,
    RenameIndexFailed = 98,
    CrossFamilyCollision = 99,
    RepositoryReplaced = 100,
    GatewayOpDisallowed = 101,
    InvalidUsername = 102,
    TxAlreadyOpen = 103,
    TxWrongDb = 104,
    TxWrongRepo = 105,
    UnknownRepoScope = 106,
    BufferConfigNoEffect = 107,
    CursorIdConflict = 108,
    UnsupportedQueryVersion = 109,
    TransactionAborted = 110,
    TxRollbackOnly = 111,
    AsOfBelowHistoryFloor = 112,
    TableRenameInProgress = 113,
}

impl WireFaultCode {
    /// Highest registered number.
    pub const MAX_NUMBER: u64 = 113;

    /// Whether member 4 (`op_trace`) may name the refused operation: the
    /// ambiguous output, and the operation whose repository has no scope.
    pub const fn names_an_operation(self) -> bool {
        matches!(self, Self::AmbiguousOutput | Self::UnknownRepoScope)
    }

    /// Every registered code, in number order.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..=Self::MAX_NUMBER).filter_map(Self::from_number)
    }

    /// The code a stable label names.
    pub fn from_label(label: &str) -> Option<Self> {
        Self::all().find(|code| code.label() == label)
    }

    /// The variant for a numeric code; `None` for an unregistered number.
    pub const fn from_number(n: u64) -> Option<Self> {
        match n {
            0 => Some(Self::InvalidRequest),
            1 => Some(Self::UnknownFieldId),
            2 => Some(Self::DictionaryMismatch),
            3 => Some(Self::AccessDenied),
            4 => Some(Self::InternerQuotaExceeded),
            5 => Some(Self::BadSlot),
            6 => Some(Self::Validation),
            7 => Some(Self::UniqueViolation),
            8 => Some(Self::FkViolation),
            9 => Some(Self::UnsupportedOperation),
            10 => Some(Self::Internal),
            11 => Some(Self::ConflictingBinding),
            12 => Some(Self::MissingBinding),
            13 => Some(Self::AmbiguousOutput),
            14 => Some(Self::WalDurability),
            15 => Some(Self::TxConflict),
            16 => Some(Self::VersionConflict),
            17 => Some(Self::WalRequiresReopen),
            18 => Some(Self::WalOutcomeUnknown),
            19 => Some(Self::WalRetentionExceeded),
            20 => Some(Self::CommitAdmissionRefused),
            21 => Some(Self::Cancelled),
            23 => Some(Self::CallInTxNotSupported),
            24 => Some(Self::UnboundParam),
            25 => Some(Self::TxExpired),
            26 => Some(Self::SkipAborted),
            27 => Some(Self::AsOfFutureVersion),
            28 => Some(Self::AsOfReopenRequired),
            29 => Some(Self::VisibilityFutureVersion),
            30 => Some(Self::VisibilityWaitInvalid),
            31 => Some(Self::WriteCommittedVisibilityPending),
            32 => Some(Self::ResyncRequired),
            33 => Some(Self::AsOfVisibilityTimeout),
            34 => Some(Self::CursorExpired),
            35 => Some(Self::CursorLimitExceeded),
            36 => Some(Self::CursorPageTooLarge),
            37 => Some(Self::CursorTemporalNotSupported),
            38 => Some(Self::UnknownDb),
            39 => Some(Self::UnknownRepo),
            40 => Some(Self::UnknownTable),
            41 => Some(Self::CursorNotFound),
            42 => Some(Self::NotFound),
            43 => Some(Self::AlreadyExists),
            44 => Some(Self::StillReferenced),
            45 => Some(Self::OnlineExportNotFound),
            46 => Some(Self::OnlineExportUnavailable),
            47 => Some(Self::OnlineExportAlreadyRunning),
            48 => Some(Self::OnlineExportScopeUnavailable),
            49 => Some(Self::BackupAlreadyRunning),
            50 => Some(Self::BackupUnavailable),
            54 => Some(Self::ReplicationDestinationBound),
            55 => Some(Self::ReplicationDestinationQuarantined),
            56 => Some(Self::PendingCreationBarrier),
            57 => Some(Self::IndexDrainInProgress),
            58 => Some(Self::ServerShuttingDown),
            59 => Some(Self::ResultTooLarge),
            60 => Some(Self::SchemaMigrationInProgress),
            61 => Some(Self::SchemaMigrationInDoubt),
            62 => Some(Self::SchemaMigrationChecksumMismatch),
            63 => Some(Self::SchemaMigrationGap),
            64 => Some(Self::SchemaMigrationPredecessorMismatch),
            65 => Some(Self::SchemaMigrationFollowerReadOnly),
            66 => Some(Self::SchemaMigrationDurabilityUnavailable),
            67 => Some(Self::SchemaMigrationPostconditionFailed),
            68 => Some(Self::SchemaMigrationIdentityMismatch),
            69 => Some(Self::SchemaMigrationOperationDeferred),
            70 => Some(Self::ServerBusy),
            71 => Some(Self::UserExists),
            72 => Some(Self::TxNotFound),
            73 => Some(Self::TxTooLarge),
            74 => Some(Self::TxHandleConflict),
            75 => Some(Self::Timeout),
            76 => Some(Self::LockTimeout),
            77 => Some(Self::ReadOnlyReplica),
            78 => Some(Self::OnlineBackupFollowerReadOnly),
            79 => Some(Self::PermissionDenied),
            80 => Some(Self::HmacRequired),
            81 => Some(Self::HmacMismatch),
            82 => Some(Self::InvalidOwner),
            83 => Some(Self::BackupInvalidDestination),
            84 => Some(Self::BackupIoError),
            85 => Some(Self::NestingTooDeep),
            86 => Some(Self::MissingRequired),
            87 => Some(Self::TypeMismatch),
            88 => Some(Self::OutOfRange),
            89 => Some(Self::NotInEnum),
            90 => Some(Self::WrongLength),
            91 => Some(Self::TooShort),
            92 => Some(Self::TooLong),
            93 => Some(Self::NullNotAllowed),
            94 => Some(Self::BadFormat),
            95 => Some(Self::CompareViolation),
            96 => Some(Self::FkRequiresIndex),
            97 => Some(Self::UniqueRequiresIndex),
            98 => Some(Self::RenameIndexFailed),
            99 => Some(Self::CrossFamilyCollision),
            100 => Some(Self::RepositoryReplaced),
            101 => Some(Self::GatewayOpDisallowed),
            102 => Some(Self::InvalidUsername),
            103 => Some(Self::TxAlreadyOpen),
            104 => Some(Self::TxWrongDb),
            105 => Some(Self::TxWrongRepo),
            106 => Some(Self::UnknownRepoScope),
            107 => Some(Self::BufferConfigNoEffect),
            108 => Some(Self::CursorIdConflict),
            109 => Some(Self::UnsupportedQueryVersion),
            110 => Some(Self::TransactionAborted),
            111 => Some(Self::TxRollbackOnly),
            112 => Some(Self::AsOfBelowHistoryFloor),
            113 => Some(Self::TableRenameInProgress),
            _ => None,
        }
    }

    /// Stable snake-case label of the code (the batch-error string form).
    pub fn label(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::UnknownFieldId => "unknown_field_id",
            Self::DictionaryMismatch => "dictionary_mismatch",
            Self::AccessDenied => "access_denied",
            Self::InternerQuotaExceeded => "interner_quota_exceeded",
            Self::BadSlot => "bad_slot",
            Self::Validation => "validation",
            Self::UniqueViolation => "unique_violation",
            Self::FkViolation => "fk_violation",
            Self::UnsupportedOperation => "unsupported_operation",
            Self::Internal => "internal",
            Self::ConflictingBinding => "conflicting_binding",
            Self::MissingBinding => "missing_binding",
            Self::AmbiguousOutput => "ambiguous_output",
            Self::WalDurability => "wal_durability",
            Self::TxConflict => "tx_conflict",
            Self::VersionConflict => "version_conflict",
            Self::WalRequiresReopen => "wal_requires_reopen",
            Self::WalOutcomeUnknown => "wal_outcome_unknown",
            Self::WalRetentionExceeded => "wal_retention_exceeded",
            Self::CommitAdmissionRefused => "commit_admission_refused",
            Self::Cancelled => "cancelled",
            Self::CallInTxNotSupported => "call_in_tx_not_supported",
            Self::UnboundParam => "unbound_param",
            Self::TxExpired => "tx_expired",
            Self::SkipAborted => "skip_aborted",
            Self::AsOfFutureVersion => "as_of_future_version",
            Self::AsOfReopenRequired => "as_of_reopen_required",
            Self::VisibilityFutureVersion => "visibility_future_version",
            Self::VisibilityWaitInvalid => "visibility_wait_invalid",
            Self::WriteCommittedVisibilityPending => "write_committed_visibility_pending",
            Self::ResyncRequired => "resync_required",
            Self::AsOfVisibilityTimeout => "as_of_visibility_timeout",
            Self::CursorExpired => "cursor_expired",
            Self::CursorLimitExceeded => "cursor_limit_exceeded",
            Self::CursorPageTooLarge => "cursor_page_too_large",
            Self::CursorTemporalNotSupported => "cursor_temporal_not_supported",
            Self::UnknownDb => "unknown_db",
            Self::UnknownRepo => "unknown_repo",
            Self::UnknownTable => "unknown_table",
            Self::CursorNotFound => "cursor_not_found",
            Self::NotFound => "not_found",
            Self::AlreadyExists => "exists",
            Self::StillReferenced => "still_referenced",
            Self::OnlineExportNotFound => "online_export_not_found",
            Self::OnlineExportUnavailable => "online_export_unavailable",
            Self::OnlineExportAlreadyRunning => "online_export_already_running",
            Self::OnlineExportScopeUnavailable => "online_export_scope_unavailable",
            Self::BackupAlreadyRunning => "backup_already_running",
            Self::BackupUnavailable => "backup_unavailable",
            Self::ReplicationDestinationBound => "replication_destination_bound",
            Self::ReplicationDestinationQuarantined => "replication_destination_quarantined",
            Self::PendingCreationBarrier => "pending_creation_barrier",
            Self::IndexDrainInProgress => "index_drain_in_progress",
            Self::ServerShuttingDown => "server_shutting_down",
            Self::ResultTooLarge => "result_too_large",
            Self::SchemaMigrationInProgress => "schema_migration_in_progress",
            Self::SchemaMigrationInDoubt => "schema_migration_in_doubt",
            Self::SchemaMigrationChecksumMismatch => "schema_migration_checksum_mismatch",
            Self::SchemaMigrationGap => "schema_migration_gap",
            Self::SchemaMigrationPredecessorMismatch => "schema_migration_predecessor_mismatch",
            Self::SchemaMigrationFollowerReadOnly => "schema_migration_follower_read_only",
            Self::SchemaMigrationDurabilityUnavailable => "schema_migration_durability_unavailable",
            Self::SchemaMigrationPostconditionFailed => "schema_migration_postcondition_failed",
            Self::SchemaMigrationIdentityMismatch => "schema_migration_identity_mismatch",
            Self::SchemaMigrationOperationDeferred => "schema_migration_operation_deferred",
            Self::ServerBusy => "server_busy",
            Self::UserExists => "user_exists",
            Self::TxNotFound => "tx_not_found",
            Self::TxTooLarge => "tx_too_large",
            Self::TxHandleConflict => "tx_handle_conflict",
            Self::Timeout => "timeout",
            Self::LockTimeout => "lock_timeout",
            Self::ReadOnlyReplica => "read_only_replica",
            Self::OnlineBackupFollowerReadOnly => "online_backup_follower_read_only",
            Self::PermissionDenied => "permission_denied",
            Self::HmacRequired => "hmac_required",
            Self::HmacMismatch => "hmac_mismatch",
            Self::InvalidOwner => "invalid_owner",
            Self::BackupInvalidDestination => "backup_invalid_destination",
            Self::BackupIoError => "backup_io_error",
            Self::NestingTooDeep => "nesting_too_deep",
            Self::MissingRequired => "missing_required",
            Self::TypeMismatch => "type_mismatch",
            Self::OutOfRange => "out_of_range",
            Self::NotInEnum => "not_in_enum",
            Self::WrongLength => "wrong_length",
            Self::TooShort => "too_short",
            Self::TooLong => "too_long",
            Self::NullNotAllowed => "null_not_allowed",
            Self::BadFormat => "bad_format",
            Self::CompareViolation => "compare_violation",
            Self::FkRequiresIndex => "fk_requires_index",
            Self::UniqueRequiresIndex => "unique_requires_index",
            Self::RenameIndexFailed => "rename_index_failed",
            Self::CrossFamilyCollision => "cross_family_collision",
            Self::RepositoryReplaced => "repository_replaced",
            Self::GatewayOpDisallowed => "gateway_op_disallowed",
            Self::InvalidUsername => "invalid_username",
            Self::TxAlreadyOpen => "tx_already_open",
            Self::TxWrongDb => "tx_wrong_db",
            Self::TxWrongRepo => "tx_wrong_repo",
            Self::UnknownRepoScope => "unknown_repo_scope",
            Self::BufferConfigNoEffect => "buffer_config_no_effect",
            Self::CursorIdConflict => "cursor_id_conflict",
            Self::UnsupportedQueryVersion => "unsupported_query_version",
            Self::TransactionAborted => "transaction_aborted",
            Self::TxRollbackOnly => "tx_rollback_only",
            Self::AsOfBelowHistoryFloor => "as_of_below_history_floor",
            Self::TableRenameInProgress => "table_rename_in_progress",
        }
    }
}

impl Serialize for WireFaultCode {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(*self as u64)
    }
}
impl<'de> Deserialize<'de> for WireFaultCode {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = WireFaultCode;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a registered fault code")
            }
            fn visit_u64<E: de::Error>(self, n: u64) -> Result<Self::Value, E> {
                WireFaultCode::from_number(n).ok_or_else(|| E::custom("unknown fault code"))
            }
        }
        // `deserialize_u64` keeps exact MessagePack marker provenance under
        // rmp-serde (`any_num` dispatches signed markers to `visit_i*`), and
        // is the varint path postcard (the persisted DDL-op-status codec)
        // supports; `deserialize_any` is a postcard `WontImplement`.
        d.deserialize_u64(V)
    }
}

/// Text before the bound in every server nesting refusal.
pub const NESTING_LIMIT_MARKER: &str = "nesting limit ";

/// The bound a server nesting refusal names (WireFault member 9); digits only.
pub fn nesting_limit_in(message: &str) -> Option<u64> {
    let start = message.rfind(NESTING_LIMIT_MARKER)? + NESTING_LIMIT_MARKER.len();
    let rest = &message[start..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// Maximum leaf faults in WireFault member 10.
const MAX_LEAF_FAULTS: usize = 32;

struct LeafFault(WireFault);

/// WireFault map keys must use unsigned integer markers (FK1 §15);
/// `deserialize_u64` drives this seed through rmp-serde's `any_num` so a
/// signed marker is observed as such and refused even when its value is
/// nonnegative, while staying postcard-compatible (varint keys).
struct UnsignedKey;

impl<'de> Visitor<'de> for UnsignedKey {
    type Value = u64;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an unsigned integer WireFault member key")
    }
    fn visit_u64<E: de::Error>(self, k: u64) -> Result<Self::Value, E> {
        Ok(k)
    }
    fn visit_i8<E: de::Error>(self, _: i8) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_i16<E: de::Error>(self, _: i16) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_i32<E: de::Error>(self, _: i32) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_i128<E: de::Error>(self, _: i128) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_borrowed_str<E: de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_string<E: de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_borrowed_bytes<E: de::Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(
            "WireFault member key must use an unsigned integer",
        ))
    }
}

impl<'de> DeserializeSeed<'de> for UnsignedKey {
    type Value = u64;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_u64(self)
    }
}

impl<'de> Deserialize<'de> for LeafFault {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct LeafVisitor;
        impl<'de> Visitor<'de> for LeafVisitor {
            type Value = LeafFault;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a numeric leaf WireFault map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
                let (
                    mut code,
                    mut repo,
                    mut path,
                    mut op_trace,
                    mut row_index,
                    mut column,
                    mut iteration_index,
                    mut grammar_member,
                    mut numeric_limit,
                ) = (None, None, None, None, None, None, None, None, None);
                let mut seen = BTreeSet::new();
                while let Some(k) = m.next_key_seed(UnsignedKey)? {
                    if !seen.insert(k) {
                        return Err(de::Error::custom("duplicate WireFault member"));
                    }
                    match k {
                        0 => code = Some(m.next_value()?),
                        1 => return Err(de::Error::custom("WireFault member 1 is forbidden")),
                        2 => repo = Some(m.next_value()?),
                        3 => path = Some(m.next_value()?),
                        4 => op_trace = Some(m.next_value()?),
                        5 => row_index = Some(m.next_value()?),
                        6 => column = Some(m.next_value()?),
                        7 => iteration_index = Some(m.next_value()?),
                        8 => grammar_member = Some(m.next_value()?),
                        9 => numeric_limit = Some(m.next_value()?),
                        10 => {
                            return Err(de::Error::custom(
                                "nested WireFault member 10 is forbidden",
                            ))
                        }
                        11 => return Err(de::Error::custom("leaf WireFault outcome is forbidden")),
                        _ => return Err(de::Error::custom("unknown WireFault member")),
                    }
                }
                let fault = WireFault {
                    code: code.ok_or_else(|| de::Error::missing_field("code"))?,
                    repo,
                    path,
                    op_trace,
                    row_index,
                    column,
                    iteration_index,
                    grammar_member,
                    numeric_limit,
                    outcome: None,
                    faults: None,
                };
                fault.validate().map_err(de::Error::custom)?;
                Ok(LeafFault(fault))
            }
        }
        d.deserialize_map(LeafVisitor)
    }
}

struct RefuseExtraLeaf;

impl<'de> DeserializeSeed<'de> for RefuseExtraLeaf {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, _d: D) -> Result<Self::Value, D::Error> {
        Err(de::Error::custom("too many leaf WireFaults"))
    }
}

struct LeafFaults(Vec<WireFault>);

impl<'de> Deserialize<'de> for LeafFaults {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct LeavesVisitor;
        impl<'de> Visitor<'de> for LeavesVisitor {
            type Value = LeafFaults;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a non-empty sequence of at most 32 leaf WireFault maps")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut leaves = Vec::with_capacity(MAX_LEAF_FAULTS);
                while leaves.len() < MAX_LEAF_FAULTS {
                    match seq.next_element::<LeafFault>()? {
                        Some(leaf) => leaves.push(leaf.0),
                        None => break,
                    }
                }
                if seq.next_element_seed(RefuseExtraLeaf)?.is_some() {
                    return Err(de::Error::custom("too many leaf WireFaults"));
                }
                if leaves.is_empty() {
                    return Err(de::Error::custom("leaf WireFault list must not be empty"));
                }
                Ok(LeafFaults(leaves))
            }
        }
        d.deserialize_seq(LeavesVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireFault {
    pub code: WireFaultCode,
    pub repo: Option<u64>,
    pub path: Option<IdPath>,
    pub op_trace: Option<Vec<OpSlot>>,
    pub row_index: Option<u64>,
    pub column: Option<OutputSlot>,
    pub iteration_index: Option<u64>,
    pub grammar_member: Option<u64>,
    pub numeric_limit: Option<u64>,
    /// The request outcome computed by the Rust client core, where available.
    pub outcome: Option<String>,
    /// Bounded leaf faults; nested member-10 faults are forbidden.
    pub faults: Option<Vec<WireFault>>,
}

impl WireFault {
    pub fn code(code: WireFaultCode) -> Self {
        Self {
            code,
            repo: None,
            path: None,
            op_trace: None,
            row_index: None,
            column: None,
            iteration_index: None,
            grammar_member: None,
            numeric_limit: None,
            outcome: None,
            faults: None,
        }
    }
    /// `leaves`, at most as many as member 10 carries, under `code`.
    pub fn nested(code: WireFaultCode, mut leaves: Vec<WireFault>) -> Self {
        leaves.truncate(MAX_LEAF_FAULTS);
        Self {
            faults: (!leaves.is_empty()).then_some(leaves),
            ..Self::code(code)
        }
    }
    fn validate(&self) -> Result<(), &'static str> {
        if let Some(children) = &self.faults {
            if children.is_empty() || children.len() > MAX_LEAF_FAULTS {
                return Err("invalid leaf fault count");
            }
            if children.iter().any(|child| child.faults.is_some()) {
                return Err("WireFault nesting exceeds one level");
            }
        }
        if self.outcome.as_ref().is_some_and(|outcome| {
            !matches!(outcome.as_str(), "not_applied" | "applied" | "unknown")
        }) {
            return Err("WireFault outcome is invalid");
        }
        if self.path.is_some() && self.repo.is_none() {
            return Err("fault path requires repo scope");
        }
        if self.code == WireFaultCode::AmbiguousOutput
            && (self.op_trace.is_none() || self.column.is_none())
        {
            return Err("ambiguous output requires op trace and column");
        }
        if self.code != WireFaultCode::AmbiguousOutput && self.column.is_some() {
            return Err("column is only valid for ambiguous output");
        }
        if !self.code.names_an_operation() && self.op_trace.is_some() {
            return Err("op trace is only valid where the fault names an operation");
        }
        if self.code == WireFaultCode::AmbiguousOutput && self.path.is_some() {
            return Err("ambiguous output has no field path");
        }
        Ok(())
    }
}

impl Serialize for WireFault {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        let len = 1
            + usize::from(self.repo.is_some())
            + usize::from(self.path.is_some())
            + usize::from(self.op_trace.is_some())
            + usize::from(self.row_index.is_some())
            + usize::from(self.column.is_some())
            + usize::from(self.iteration_index.is_some())
            + usize::from(self.grammar_member.is_some())
            + usize::from(self.numeric_limit.is_some())
            + usize::from(self.outcome.is_some())
            + usize::from(self.faults.is_some());
        let mut m = s.serialize_map(Some(len))?;
        m.serialize_entry(&0u64, &self.code)?;
        if let Some(v) = self.repo {
            m.serialize_entry(&2u64, &v)?;
        }
        if let Some(v) = &self.path {
            m.serialize_entry(&3u64, v)?;
        }
        if let Some(v) = &self.op_trace {
            m.serialize_entry(&4u64, v)?;
        }
        if let Some(v) = self.row_index {
            m.serialize_entry(&5u64, &v)?;
        }
        if let Some(v) = self.column {
            m.serialize_entry(&6u64, &v)?;
        }
        if let Some(v) = self.iteration_index {
            m.serialize_entry(&7u64, &v)?;
        }
        if let Some(v) = self.grammar_member {
            m.serialize_entry(&8u64, &v)?;
        }
        if let Some(v) = self.numeric_limit {
            m.serialize_entry(&9u64, &v)?;
        }
        if let Some(v) = &self.outcome {
            m.serialize_entry(&11u64, v)?;
        }
        if let Some(v) = &self.faults {
            m.serialize_entry(&10u64, v)?;
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for WireFault {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = WireFault;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a numeric WireFault map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
                let (
                    mut code,
                    mut repo,
                    mut path,
                    mut op_trace,
                    mut row_index,
                    mut column,
                    mut iteration_index,
                    mut grammar_member,
                    mut numeric_limit,
                    mut outcome,
                    mut faults,
                ) = (
                    None, None, None, None, None, None, None, None, None, None, None,
                );
                let mut seen = BTreeSet::new();
                while let Some(k) = m.next_key_seed(UnsignedKey)? {
                    if !seen.insert(k) {
                        return Err(de::Error::custom("duplicate WireFault member"));
                    }
                    match k {
                        0 => code = Some(m.next_value()?),
                        1 => return Err(de::Error::custom("WireFault member 1 is forbidden")),
                        2 => repo = Some(m.next_value()?),
                        3 => path = Some(m.next_value()?),
                        4 => op_trace = Some(m.next_value()?),
                        5 => row_index = Some(m.next_value()?),
                        6 => column = Some(m.next_value()?),
                        7 => iteration_index = Some(m.next_value()?),
                        8 => grammar_member = Some(m.next_value()?),
                        9 => numeric_limit = Some(m.next_value()?),
                        10 => faults = Some(m.next_value::<LeafFaults>()?.0),
                        11 => outcome = Some(m.next_value()?),
                        _ => return Err(de::Error::custom("unknown WireFault member")),
                    }
                }
                let fault = WireFault {
                    code: code.ok_or_else(|| de::Error::missing_field("code"))?,
                    repo,
                    path,
                    op_trace,
                    row_index,
                    column,
                    iteration_index,
                    grammar_member,
                    numeric_limit,
                    outcome,
                    faults,
                };
                fault.validate().map_err(de::Error::custom)?;
                Ok(fault)
            }
        }
        d.deserialize_map(V)
    }
}

/// Constructor for a field-scoped fault.
pub fn field_fault(
    code: WireFaultCode,
    repo: u64,
    path: Vec<u64>,
) -> Result<WireFault, &'static str> {
    if path.is_empty() {
        return Err("fault path must not be empty");
    }
    let mut ids = Vec::with_capacity(path.len());
    for id in path {
        ids.push(FieldId::new(id).ok_or("fault path contains invalid field id")?);
    }
    let path = IdPath::new(ids).ok_or("fault path must not be empty")?;
    Ok(WireFault {
        path: Some(path),
        repo: Some(repo),
        ..WireFault::code(code)
    })
}
