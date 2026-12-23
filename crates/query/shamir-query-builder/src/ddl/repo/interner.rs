use shamir_query_types::admin::{InternerDumpOp, InternerTouchOp};
use shamir_query_types::batch::BatchOp;

use crate::batch::IntoBatchOp;

/// Dump a repo's interner dictionary (id → name). Returns a builder for
/// the optional `since` delta cursor.
pub fn interner_dump() -> InternerDump {
    InternerDump {
        repo: "main".to_owned(),
        since: None,
        incarnation: None,
    }
}

/// Builder for [`InternerDumpOp`].
pub struct InternerDump {
    repo: String,
    since: Option<u64>,
    incarnation: Option<[u8; 16]>,
}

impl InternerDump {
    /// Override the repo (default `"main"`).
    pub fn repo(mut self, repo: impl Into<String>) -> Self {
        self.repo = repo.into();
        self
    }

    /// Only return entries with id > `epoch` (delta refresh).
    pub fn since(mut self, epoch: u64) -> Self {
        self.since = Some(epoch);
        self
    }

    /// Fence the delta on the exact incarnation the cursor came from.
    pub fn incarnation(mut self, incarnation: [u8; 16]) -> Self {
        self.incarnation = Some(incarnation);
        self
    }

    /// Finalize into a [`BatchOp`].
    pub fn build(self) -> BatchOp {
        BatchOp::InternerDump(InternerDumpOp {
            interner_dump: self.repo,
            since: self.since,
            incarnation: self.incarnation,
        })
    }
}

impl From<InternerDump> for BatchOp {
    fn from(b: InternerDump) -> Self {
        b.build()
    }
}

impl IntoBatchOp for InternerDump {
    fn into_batch_op(self) -> BatchOp {
        self.build()
    }
}

/// Register field NAMES, returning the (name → id) mapping. Idempotent:
/// a name already present returns its existing id.
pub fn interner_touch(names: impl IntoIterator<Item = impl Into<String>>) -> InternerTouch {
    InternerTouch {
        repo: "main".to_owned(),
        names: names.into_iter().map(Into::into).collect(),
        incarnation: [0; 16],
    }
}

/// Builder for [`InternerTouchOp`].
pub struct InternerTouch {
    repo: String,
    names: Vec<String>,
    incarnation: [u8; 16],
}

impl InternerTouch {
    /// Override the repo (default `"main"`).
    pub fn repo(mut self, repo: impl Into<String>) -> Self {
        self.repo = repo.into();
        self
    }

    /// Incarnation fence of the dictionary the names are minted against
    /// (default all-zero, which a live server refuses as stale).
    pub fn incarnation(mut self, incarnation: [u8; 16]) -> Self {
        self.incarnation = incarnation;
        self
    }

    /// Finalize into a [`BatchOp`].
    pub fn build(self) -> BatchOp {
        BatchOp::InternerTouch(InternerTouchOp {
            interner_touch: self.repo,
            names: self.names,
            incarnation: self.incarnation,
        })
    }
}

impl From<InternerTouch> for BatchOp {
    fn from(b: InternerTouch) -> Self {
        b.build()
    }
}

impl IntoBatchOp for InternerTouch {
    fn into_batch_op(self) -> BatchOp {
        self.build()
    }
}
