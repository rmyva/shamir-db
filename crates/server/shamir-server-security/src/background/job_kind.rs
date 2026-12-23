/// The kinds of job [`BackgroundJobs`](super::BackgroundJobs) counts. The
/// label is all a report ever says about a job: no user name, no secret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    /// An Argon2id derivation on the blocking pool.
    ScramDerivation,
    /// An online-backup runner thread.
    OnlineBackup,
    /// A user-directory write on the blocking pool.
    DirectoryWrite,
    /// The release of a transaction's record locks.
    LockRelease,
    /// The removal of a closed result cursor.
    CursorCleanup,
}

impl JobKind {
    /// Every kind, in declaration order.
    pub const ALL: [JobKind; 5] = [
        JobKind::ScramDerivation,
        JobKind::OnlineBackup,
        JobKind::DirectoryWrite,
        JobKind::LockRelease,
        JobKind::CursorCleanup,
    ];

    /// The operator-facing label.
    pub fn label(self) -> &'static str {
        match self {
            Self::ScramDerivation => "password derivation",
            Self::OnlineBackup => "online backup",
            Self::DirectoryWrite => "user directory write",
            Self::LockRelease => "record lock release",
            Self::CursorCleanup => "cursor cleanup",
        }
    }
}
