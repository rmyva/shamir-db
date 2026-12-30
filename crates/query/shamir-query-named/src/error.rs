//! Immutable diagnostic types for the strict named request boundary.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NamedErrorKind {
    Json,
    Shape,
    Dictionary,
    Numeric,
    Adapter,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedError {
    pub kind: NamedErrorKind,
    pub path: String,
    pub message: String,
}

impl NamedError {
    pub(crate) fn at(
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

    pub(crate) fn child(&self, child: impl AsRef<str>) -> Self {
        let child = child.as_ref();
        let path = if child.starts_with('[') {
            format!("{}{child}", self.path)
        } else if self.path == "$" {
            child.to_owned()
        } else {
            format!("{}.{}", self.path, child)
        };
        Self::at(self.kind, path, self.message.clone())
    }
}

impl fmt::Display for NamedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

impl std::error::Error for NamedError {}
