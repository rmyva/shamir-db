//! What a request left on the server, as its reply tells it.

use crate::NamedError;

/// Whether this request was carried out. An earlier one whose reply was lost is
/// not part of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// Nothing of it is left on the server: its code or the status of its
    /// transaction proves it.
    NotApplied,
    /// All of it was carried out.
    Applied,
    /// Some or all of it may be in effect, or nothing: the state has to be read
    /// before anything is repeated.
    Unknown,
}

impl Outcome {
    /// The word of the member `outcome`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotApplied => "not_applied",
            Self::Applied => "applied",
            Self::Unknown => "unknown",
        }
    }

    pub(crate) fn from_word(word: &str) -> Option<Self> {
        let all = [Self::NotApplied, Self::Applied, Self::Unknown];
        all.into_iter().find(|outcome| outcome.as_str() == word)
    }
}

/// A reply as it is given to the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct Rendered {
    /// What the request did. It is told whether there is a text or not: a reply
    /// that is over the limit or has an unknown field id says it all the same.
    pub outcome: Outcome,
    /// The named JSON, or why there is none. By then the request has run.
    pub text: Result<Vec<u8>, NamedError>,
}
