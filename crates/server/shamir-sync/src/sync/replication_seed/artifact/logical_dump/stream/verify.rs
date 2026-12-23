use crate::backup::open_source_file;
use crate::replication_seed::artifact::logical_dump::header::LogicalDumpHeader;
use crate::replication_seed::artifact::logical_dump::stream::reader::DumpReader;
use crate::replication_seed::artifact::logical_dump::stream::state::RecordOrderViolation;
use crate::replication_seed::SeedError;
use std::fmt::{self, Display};

/// Verification failure with optional record-order context captured from the
/// same streaming validation pass.
#[derive(Debug)]
pub struct DumpVerificationError {
    pub source: SeedError,
    pub record_order_violation: Option<Box<RecordOrderViolation>>,
}

impl Display for DumpVerificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.source, f)
    }
}

impl std::error::Error for DumpVerificationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

fn verification_error(
    source: SeedError,
    record_order_violation: Option<Box<RecordOrderViolation>>,
) -> DumpVerificationError {
    DumpVerificationError {
        source,
        record_order_violation,
    }
}

/// Verified logical-dump summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DumpReport {
    pub bytes: u64,
    pub frames: u64,
    pub items: u64,
    pub sections: u64,
    pub header: LogicalDumpHeader,
    pub prefix_sha256: [u8; 32],
}

pub fn verify_dump<R: std::io::Read>(input: R) -> Result<DumpReport, SeedError> {
    let mut reader = DumpReader::new(input)?;
    while reader.next_item()?.is_some() {}
    reader.report()
}

/// Verify a stream while preserving record-order failure context from the
/// same pass; the existing verifier API remains unchanged.
pub fn verify_dump_with_diagnostics<R: std::io::Read>(
    input: R,
) -> Result<DumpReport, DumpVerificationError> {
    let mut reader = DumpReader::new(input).map_err(|source| verification_error(source, None))?;
    loop {
        match reader.next_item() {
            Ok(Some(_)) => {}
            Ok(None) => {
                return reader
                    .report()
                    .map_err(|source| verification_error(source, None))
            }
            Err(source) => {
                return Err(verification_error(
                    source,
                    reader.take_record_order_violation(),
                ));
            }
        }
    }
}

pub fn verify_dump_file(path: impl AsRef<std::path::Path>) -> Result<DumpReport, SeedError> {
    let path = path.as_ref();
    let file = open_source_file(path)?;
    let size = file.metadata()?.len();
    preflight_artifact_size(size)?;
    verify_dump(file)
}

/// File variant of [`verify_dump_with_diagnostics`].
pub fn verify_dump_file_with_diagnostics(
    path: impl AsRef<std::path::Path>,
) -> Result<DumpReport, DumpVerificationError> {
    let path = path.as_ref();
    let file = open_source_file(path)
        .map_err(SeedError::from)
        .map_err(|source| verification_error(source, None))?;
    let size = file
        .metadata()
        .map_err(SeedError::from)
        .map_err(|source| verification_error(source, None))?
        .len();
    preflight_artifact_size(size).map_err(|source| verification_error(source, None))?;
    verify_dump_with_diagnostics(file)
}

/// Reject oversized files before opening their contents or allocating buffers.
pub fn preflight_artifact_size(size: u64) -> Result<(), SeedError> {
    if size > crate::replication_seed::codec::ARTIFACT_LIMIT {
        return Err(crate::replication_seed::error::invalid(
            "logical-dump file exceeds 1 TiB",
        ));
    }
    Ok(())
}
