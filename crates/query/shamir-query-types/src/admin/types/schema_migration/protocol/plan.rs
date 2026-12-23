use serde::{Deserialize, Serialize};

use super::{SchemaMigrationPredecessor, SchemaMigrationTarget};
use crate::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationMetadata, SchemaMigrationSubmission,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SchemaMigrationWarning {
    ServerGlobalRegistrationBlastRadius,
    MaintenanceFenceRequired,
    RecoveryRequiresPostcondition,
    DependencyListMustBeReviewed,
    DataDmlNotAdmitted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchemaMigrationPlanRequest {
    pub protocol_version: u16,
    pub target: SchemaMigrationTarget,
    pub expected_predecessor: SchemaMigrationPredecessor,
    pub migrations: Vec<SchemaMigrationSubmission>,
}

impl SchemaMigrationPlanRequest {
    pub fn from_bodies(
        target: SchemaMigrationTarget,
        expected_predecessor: SchemaMigrationPredecessor,
        bodies: &[SchemaMigrationBody],
        checksums: &[[u8; 32]],
    ) -> Result<Self, crate::admin::types::SchemaMigrationError> {
        if bodies.len() != checksums.len() {
            return Err(crate::admin::types::SchemaMigrationError::UnsafeOperation(
                "each planned migration requires a matching checksum",
            ));
        }
        crate::admin::types::schema_migration::validate_migration_set(bodies)?;
        let migrations = bodies
            .iter()
            .zip(checksums)
            .map(|(body, checksum)| SchemaMigrationSubmission::new(body, *checksum))
            .collect();
        Ok(Self {
            protocol_version: 1,
            target,
            expected_predecessor,
            migrations,
        })
    }
}

/// Numeric `operation_kind` codes for [`SchemaMigrationPlannedOperation`]
/// (FK1 §A.11). The exact unsigned codes mirror the 19 stable canonical
/// operation tags documented in
/// `admin::types::schema_migration::canonical::body` (create_table `1`
/// … unbind_validator `19`). Serialization emits exactly the unsigned
/// code; deserialization accepts ONLY that exact unsigned code — signed
/// ints, floats and strings are refused, and an unknown code is refused
/// with a fixed message (never echoing the untrusted input).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u64", try_from = "u64")]
pub enum SchemaMigrationOperationKind {
    CreateTable = 1,
    DropTable = 2,
    RenameTable = 3,
    CreateIndex = 4,
    DropIndex = 5,
    RenameIndex = 6,
    SetTableSchema = 7,
    AddSchemaRule = 8,
    RemoveSchemaRule = 9,
    CreateFunction = 10,
    DropFunction = 11,
    RenameFunction = 12,
    CheckFunction = 13,
    AlterFunction = 14,
    CreateValidator = 15,
    DropValidator = 16,
    RenameValidator = 17,
    BindValidator = 18,
    UnbindValidator = 19,
}

impl TryFrom<u64> for SchemaMigrationOperationKind {
    type Error = &'static str;

    fn try_from(code: u64) -> Result<Self, Self::Error> {
        match code {
            1 => Ok(Self::CreateTable),
            2 => Ok(Self::DropTable),
            3 => Ok(Self::RenameTable),
            4 => Ok(Self::CreateIndex),
            5 => Ok(Self::DropIndex),
            6 => Ok(Self::RenameIndex),
            7 => Ok(Self::SetTableSchema),
            8 => Ok(Self::AddSchemaRule),
            9 => Ok(Self::RemoveSchemaRule),
            10 => Ok(Self::CreateFunction),
            11 => Ok(Self::DropFunction),
            12 => Ok(Self::RenameFunction),
            13 => Ok(Self::CheckFunction),
            14 => Ok(Self::AlterFunction),
            15 => Ok(Self::CreateValidator),
            16 => Ok(Self::DropValidator),
            17 => Ok(Self::RenameValidator),
            18 => Ok(Self::BindValidator),
            19 => Ok(Self::UnbindValidator),
            _ => Err("unknown schema migration operation kind code"),
        }
    }
}

impl From<SchemaMigrationOperationKind> for u64 {
    fn from(kind: SchemaMigrationOperationKind) -> u64 {
        kind as u64
    }
}

/// Numeric recovery-advice codes for
/// [`SchemaMigrationPlanResult::recovery_summary`] (FK1 §A.11): the
/// summary is a list of exactly these advice codes, serialized and
/// deserialized strictly as unsigned numbers (unknown code refused with
/// a fixed message).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u64", try_from = "u64")]
pub enum SchemaMigrationRecoveryAdvice {
    ResumeUnderNewFence = 0,
    Reconcile = 1,
    Restore = 2,
    UnresolvedDependencies = 3,
    ReviewDeclaredDependencies = 4,
}

impl TryFrom<u64> for SchemaMigrationRecoveryAdvice {
    type Error = &'static str;

    fn try_from(code: u64) -> Result<Self, Self::Error> {
        match code {
            0 => Ok(Self::ResumeUnderNewFence),
            1 => Ok(Self::Reconcile),
            2 => Ok(Self::Restore),
            3 => Ok(Self::UnresolvedDependencies),
            4 => Ok(Self::ReviewDeclaredDependencies),
            _ => Err("unknown schema migration recovery advice code"),
        }
    }
}

impl From<SchemaMigrationRecoveryAdvice> for u64 {
    fn from(advice: SchemaMigrationRecoveryAdvice) -> u64 {
        advice as u64
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchemaMigrationPlannedOperation {
    pub operation_index: u32,
    pub operation_kind: SchemaMigrationOperationKind,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_bound: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependent_functions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected_database_registrations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchemaMigrationPlanResult {
    pub protocol_version: u16,
    pub migration: SchemaMigrationMetadata,
    #[serde(with = "crate::wire::scalars::checksum32")]
    pub checksum: [u8; 32],
    #[serde(with = "reply_predecessor")]
    pub predecessor: SchemaMigrationPredecessor,
    pub operations: Vec<SchemaMigrationPlannedOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_work_bound: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<SchemaMigrationWarning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_summary: Option<Vec<SchemaMigrationRecoveryAdvice>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_server_wide_fence: Option<bool>,
}

/// Reply-slot predecessor codec: serializes the declaration-indexed
/// predecessor map and accepts the bin and array checksum forms.
mod reply_predecessor {
    use serde::de::{Deserialize, Deserializer};
    use serde::Serialize;

    use super::SchemaMigrationPredecessor;

    pub(super) fn serialize<S: serde::Serializer>(
        predecessor: &SchemaMigrationPredecessor,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        predecessor.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<SchemaMigrationPredecessor, D::Error> {
        SchemaMigrationPredecessor::deserialize(deserializer)
    }
}
