//! Why a named request was refused or a reply could not be named, and where.

use std::fmt;

/// The class of a refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NamedErrorKind {
    /// The body is not JSON.
    Json,
    /// The body is larger, deeper or fuller than it may be.
    Limit,
    /// A member, a type or a reference is not what stands in this place.
    Shape,
    /// A field name or a repository has no dictionary entry.
    Name,
    /// The tables of this crate contradict themselves.
    Internal,
}

/// A refusal with the path of its place, such as `$.batch.queries.a.where.field`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedError {
    pub kind: NamedErrorKind,
    pub path: String,
    pub message: String,
}

impl NamedError {
    pub(crate) fn new(
        kind: NamedErrorKind,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            path: path.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for NamedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for NamedError {}
