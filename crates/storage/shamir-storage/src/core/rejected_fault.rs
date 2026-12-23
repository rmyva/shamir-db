//! [`RejectedFault`]: one validator refusal in its numeric wire form.

use std::fmt::{self, Display, Formatter};

/// Numbers only, so this layer needs no wire types: the wire fault code, the
/// repo scope slot and the field-id path (empty for a record-level fault).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedFault {
    pub code: u64,
    pub repo: Option<u64>,
    pub path: Vec<u64>,
}

impl Display for RejectedFault {
    /// `repo/[id,…]: code`; absent members are omitted.
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if let Some(repo) = self.repo {
            write!(f, "{repo}/")?;
        }
        if !self.path.is_empty() {
            f.write_str("[")?;
            for (index, segment) in self.path.iter().enumerate() {
                if index > 0 {
                    f.write_str(",")?;
                }
                write!(f, "{segment}")?;
            }
            f.write_str("]: ")?;
        }
        write!(f, "{}", self.code)
    }
}

/// The refusals of one write, `; `-separated.
pub(crate) struct Summary<'a>(pub(crate) &'a [RejectedFault]);

impl Display for Summary<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        for (index, fault) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            fault.fmt(f)?;
        }
        Ok(())
    }
}
