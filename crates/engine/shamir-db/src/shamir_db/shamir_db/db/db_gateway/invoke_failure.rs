use crate::DbError;

/// Outcome of a root function invocation, preserving the stable code of the
/// failure that actually ESCAPED it — nothing is stored outside this error.
///
/// `invoke_function_root` builds it by matching the returned
/// [`crate::engine::function::FunctionError`] through its `code()` accessor,
/// so a plain/compute/user failure is [`InvokeFailure::Other`] even if an
/// earlier gateway call in the same invocation was refused. Concurrent or
/// interleaved operations cannot interfere because no shared slot exists.
///
/// Notes on the boundaries (defined here, once):
/// - An inner transactional `db_execute` whose gateway call returns an `Ok`
///   aborted [`crate::engine::query::batch::BatchResponse`] does NOT set a
///   code: the abort is data the guest inspects. If the guest then raises its
///   own error, the outer `Call` carries that raise's code — which is none,
///   because a guest `throw` is not a gateway refusal.
/// - A gateway refusal the guest cannot handle is the ESCAPING failure, so its
///   code is the one reported. The shipped shamir language has no
///   exceptions/try-catch (`throw` is terminal), so there is no "handled
///   refusal followed by an unrelated failure" inside one invocation.
pub(crate) enum InvokeFailure {
    /// The escaping failure was a gateway refusal carrying `code`.
    Refused { code: String, error: DbError },
    /// Any other escaping failure; it carries no code.
    Other(DbError),
}

impl InvokeFailure {
    /// Stable code of the ESCAPING failure, if it was a gateway refusal.
    pub(crate) fn code(&self) -> Option<&str> {
        match self {
            InvokeFailure::Refused { code, .. } => Some(code),
            InvokeFailure::Other(_) => None,
        }
    }

    /// Consume the wrapper, yielding the underlying database error unchanged.
    pub(crate) fn into_db_error(self) -> DbError {
        match self {
            InvokeFailure::Refused { error, .. } | InvokeFailure::Other(error) => error,
        }
    }
}

impl std::fmt::Display for InvokeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InvokeFailure::Refused { error, .. } | InvokeFailure::Other(error) => {
                write!(f, "{error}")
            }
        }
    }
}

impl From<DbError> for InvokeFailure {
    fn from(error: DbError) -> Self {
        InvokeFailure::Other(error)
    }
}
