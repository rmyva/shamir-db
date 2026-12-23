use std::fmt;

use super::job_kind::JobKind;

/// The jobs still running when a bounded wait expired, counted by kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsettledJobs {
    pub kinds: Vec<(JobKind, usize)>,
}

impl fmt::Display for UnsettledJobs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, (kind, count)) in self.kinds.iter().enumerate() {
            let separator = if index == 0 { "" } else { ", " };
            write!(f, "{separator}{} ({count})", kind.label())?;
        }
        Ok(())
    }
}
