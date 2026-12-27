use shamir_types::types::record_id::RecordId;

use crate::validator::ValidationError;

/// Aggregated result of running one validator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationOutcome {
    /// Field-bound errors returned by the validator.
    pub errors: Vec<ValidationError>,
    /// If `true`, the engine should skip remaining validators.
    pub stop: bool,
}

/// Failure modes for the S3 validator pass on the write path.
///
/// - `Failed` — one or more validators returned field-bound errors.
/// - `Missing` — a binding references a validator id that is not
///   registered (fail-closed: operator/deploy fault).
/// - `Invocation` — the validator trapped, returned an undecodable
///   result, or produced any other runtime error (fail-closed).
#[derive(Debug)]
pub enum ValidatorFailure {
    /// The validator(s) produced field-bound errors — the write is
    /// rejected with a structured error list.
    Failed(Vec<ValidationError>),
    /// A binding references a validator id that is not in the registry.
    Missing { id: RecordId },
    /// The validator invocation failed (WASM trap, undecodable return,
    /// function error).
    Invocation { id: RecordId, reason: String },
    /// No capacity to run the validator now: the record was not judged.
    Busy { id: RecordId },
}

impl std::fmt::Display for ValidatorFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(errors) => {
                write!(f, "validator rejected: ")?;
                // Numeric rendering only — fault codes and id paths, never a
                // de-interned field spelling (§15: the SDK renders prose
                // locally).
                for (i, e) in errors.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "code {}", e.0.code as u64)?;
                    if let Some(path) = &e.0.path {
                        write!(f, " path [")?;
                        for (j, seg) in path.segments().iter().enumerate() {
                            if j > 0 {
                                write!(f, ",")?;
                            }
                            write!(f, "{}", seg.get())?;
                        }
                        write!(f, "]")?;
                    }
                    if let Some(repo) = e.0.repo {
                        write!(f, " repo {}", repo)?;
                    }
                }
                Ok(())
            }
            Self::Missing { id } => write!(f, "validator {id} not found in registry (fail-closed)"),
            Self::Busy { id } => write!(f, "validator {id} could not run: server busy"),
            Self::Invocation { id, reason } => {
                write!(f, "validator {id} invocation failed: {reason}")
            }
        }
    }
}
