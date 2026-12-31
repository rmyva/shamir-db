//! Whether a request was carried out.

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
    /// The word of the member `outcome` in the named form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotApplied => "not_applied",
            Self::Applied => "applied",
            Self::Unknown => "unknown",
        }
    }

    /// The outcome of that word.
    pub fn from_word(word: &str) -> Option<Self> {
        let all = [Self::NotApplied, Self::Applied, Self::Unknown];
        all.into_iter().find(|outcome| outcome.as_str() == word)
    }
}
