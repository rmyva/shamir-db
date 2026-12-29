use std::io::Read;
use std::path::Path;

use super::record::{JournalRecord, MAX_JOURNAL_BYTES};

/// Parse complete LF-terminated records; only a damaged trailing record is ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalParseError {
    pub line: usize,
    pub message: String,
}

/// Parse journal bytes without filesystem access.
pub fn parse_records(bytes: &[u8]) -> Result<Vec<JournalRecord>, JournalParseError> {
    parse_records_with_prefix(bytes).map(|(records, _)| records)
}

pub(super) fn parse_records_with_prefix(
    bytes: &[u8],
) -> Result<(Vec<JournalRecord>, usize), JournalParseError> {
    if bytes.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let mut lines: Vec<&[u8]> = bytes.split(|byte| *byte == b'\n').collect();
    if bytes.ends_with(b"\n") {
        lines.pop();
    }
    let last_index = lines.len().saturating_sub(1);
    let mut records = Vec::new();
    let mut accepted_bytes = 0;
    let mut offset = 0;
    for (index, line) in lines.into_iter().enumerate() {
        let terminated = index < last_index || bytes.ends_with(b"\n");
        let parsed = std::str::from_utf8(line)
            .map_err(|error| error.to_string())
            .and_then(|text| {
                serde_json::from_str::<JournalRecord>(text).map_err(|e| e.to_string())
            });
        match parsed {
            Ok(record) if index != last_index || terminated => {
                records.push(record);
                accepted_bytes = offset + line.len() + if terminated { 1 } else { 0 };
            }
            Ok(_) => {}
            Err(_) if index == last_index => {}
            Err(message) => {
                return Err(JournalParseError {
                    line: index + 1,
                    message,
                });
            }
        }
        offset += line.len() + 1;
    }
    Ok((records, accepted_bytes))
}

pub(super) fn read_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = crate::sync::durability::backup::open_plain_snapshot_file(path)?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_JOURNAL_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JOURNAL_BYTES {
        return Err(std::io::Error::other(
            "journal exceeds the maximum supported size",
        ));
    }
    Ok(bytes)
}

/// Read and parse `<dir>/format_migration.journal`; absence means no progress.
pub fn read(dir: &Path) -> Result<Vec<JournalRecord>, JournalParseError> {
    let path = dir.join(super::record::JOURNAL_FILE_NAME);
    match read_bytes(&path) {
        Ok(bytes) => parse_records(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(JournalParseError {
            line: 0,
            message: error.to_string(),
        }),
    }
}

/// Return the target epoch only when every complete record is a valid prefix
/// of one internally consistent migration chain.
pub fn target_epoch(dir: &Path) -> Result<Option<u64>, JournalParseError> {
    let path = dir.join(super::record::JOURNAL_FILE_NAME);
    let bytes = match read_bytes(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(JournalParseError {
                line: 0,
                message: error.to_string(),
            });
        }
    };
    let records = parse_records(&bytes)?;
    if !bytes.is_empty() && records.is_empty() {
        return Err(JournalParseError {
            line: 1,
            message: "nonempty journal contains no complete records".to_owned(),
        });
    }
    target_epoch_from_records(&records)
}

fn target_epoch_from_records(records: &[JournalRecord]) -> Result<Option<u64>, JournalParseError> {
    let Some(JournalRecord::ChainStarted {
        from_epoch,
        to_epoch,
        binary_version,
        modules,
        ..
    }) = records.first()
    else {
        return if records.is_empty() {
            Ok(None)
        } else {
            Err(JournalParseError {
                line: 1,
                message: "journal does not begin with chain_started".to_owned(),
            })
        };
    };
    if super::resume::resume_plan(records, modules, *from_epoch, *to_epoch, binary_version)
        == super::resume::ResumePlan::Mismatch
    {
        return Err(JournalParseError {
            line: records.len(),
            message: "journal records contradict chain_started".to_owned(),
        });
    }
    Ok(Some(*to_epoch))
}
