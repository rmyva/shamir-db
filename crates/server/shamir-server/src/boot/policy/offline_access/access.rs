//! Which commands work in a data directory, and what they need before that.
//!
//! The data directory belongs to the server's account, which controls every
//! name in it. A command started with more rights must not be redirected by
//! them: on Unix it takes that account's identity, on Windows, where it
//! cannot, it refuses reparse points. A path is looked up once, and the
//! command gets what was checked ([`OfflineAccess::path`]).

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use super::data_owner as platform;
#[cfg(windows)]
use super::reparse as platform;
use crate::server::Subcmd;

/// How a command uses a data directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DataUse<'a> {
    /// Works inside server data that must be there.
    Existing(&'a Path),
    /// Writes inside a data directory, which may not exist yet.
    Inside(&'a Path),
    /// Builds a data directory beside this one and swaps it in.
    Replace(&'a Path),
    /// Publishes a new data directory under this name.
    Create(&'a Path),
}

#[cfg(unix)]
impl<'a> DataUse<'a> {
    pub(crate) fn path(self) -> &'a Path {
        match self {
            Self::Existing(path)
            | Self::Inside(path)
            | Self::Replace(path)
            | Self::Create(path) => path,
        }
    }
}

/// No catch-all: a new command has to say what it does here.
pub(crate) fn data_use<'a>(command: Option<&'a Subcmd>, data_dir: &'a Path) -> Option<DataUse<'a>> {
    match command? {
        // Reads a snapshot the owner of the target may not be able to read;
        // it stays root only where nobody else controls the target's parent.
        Subcmd::Restore { .. } => Some(DataUse::Replace(data_dir)),
        Subcmd::LogicalImport(args) => Some(DataUse::Create(&args.target)),
        Subcmd::ReplaceServerKey { .. } | Subcmd::JackPublicKey => {
            Some(DataUse::Existing(data_dir))
        }
        // `backup` writes outside the data directory, but what it reads is
        // the server account's to rearrange.
        Subcmd::Backup { .. }
        | Subcmd::ReleaseQuarantine { .. }
        | Subcmd::Doctor { .. }
        | Subcmd::LogicalExport(_)
        | Subcmd::ReplicationSeedExport { .. }
        | Subcmd::ReplicationSeedInstall { .. }
        | Subcmd::ReplicationSeedHolds { .. }
        | Subcmd::FormatMigrate(_)
        | Subcmd::AccessTree { connect: None, .. } => Some(DataUse::Inside(data_dir)),
        // `recover-superuser` enters by itself, after its privilege check.
        Subcmd::RecoverSuperuser { .. }
        | Subcmd::AccessTree { .. }
        | Subcmd::ReplicationSeedVerify { .. }
        | Subcmd::BackupVerify { .. }
        | Subcmd::Shell
        | Subcmd::Check
        | Subcmd::Service { .. }
        | Subcmd::Run { .. } => None,
    }
}

/// Where a command creates what it writes outside the data directory. No
/// catch-all either; `restore` and `logical-import` write beside their target.
pub(crate) fn output_of(command: &Subcmd) -> Option<&Path> {
    match command {
        Subcmd::Backup { to } => Some(to),
        Subcmd::LogicalExport(args) => Some(&args.output),
        Subcmd::ReplicationSeedExport { out, .. } => Some(out),
        Subcmd::Restore { .. }
        | Subcmd::LogicalImport(_)
        | Subcmd::ReleaseQuarantine { .. }
        | Subcmd::RecoverSuperuser { .. }
        | Subcmd::ReplaceServerKey { .. }
        | Subcmd::JackPublicKey
        | Subcmd::Doctor { .. }
        | Subcmd::AccessTree { .. }
        | Subcmd::ReplicationSeedInstall { .. }
        | Subcmd::ReplicationSeedHolds { .. }
        | Subcmd::ReplicationSeedVerify { .. }
        | Subcmd::FormatMigrate(_)
        | Subcmd::BackupVerify { .. }
        | Subcmd::Shell
        | Subcmd::Check
        | Subcmd::Service { .. }
        | Subcmd::Run { .. } => None,
    }
}

/// Why a command was not let into the data directory.
#[derive(Debug, thiserror::Error)]
pub enum AccessError {
    /// The directory holds no user directory and server metadata.
    #[error("no server data in {0}")]
    NoServerData(PathBuf),
    /// A link or reparse point where the command would work through it.
    #[error("{0} is a link; offline commands do not work through it")]
    Link(PathBuf),
    /// An entry could not be inspected.
    #[error("cannot open {0}: {1}")]
    Access(PathBuf, #[source] io::Error),
    /// Unix: no account can safely be chosen to work as.
    #[error("unsafe data ownership: {0}; fix owner and mode, then run again")]
    Ownership(&'static str),
    /// Unix: the identity of the data's owner could not be taken.
    #[error("could not take the identity of the data owner: {0}")]
    Identity(#[source] io::Error),
    /// Windows: another account can write where an elevated command would
    /// create or swap in.
    #[error(
        "{0} can be written by another account than Administrators and SYSTEM; \
         an elevated command creates nothing below such a directory"
    )]
    Writable(PathBuf),
    /// Unix: a directory built as root could not be given to its owner.
    #[error("could not give {0} to the owner of the data: {1}")]
    HandOver(PathBuf, #[source] io::Error),
}

/// What an offline command holds while it works.
#[derive(Debug, Default)]
pub struct OfflineAccess {
    /// The identity taken in place of root's.
    pub(super) account: Option<(u32, u32)>,
    /// A directory root is about to build, and whom it has to belong to.
    pub(super) hand_over: Option<(PathBuf, u32, u32)>,
    /// Root builds a data directory that has no previous owner.
    pub(super) stays_roots: bool,
    /// The path that was checked; `None` where nothing was.
    pub(super) path: Option<PathBuf>,
    /// The checked destination of a command that writes outside it.
    pub(super) output: Option<PathBuf>,
    /// Windows: the new directory gets its parent's permissions.
    pub(super) inherits_parent: bool,
    /// Windows: handles that keep checked directories in place.
    pub(super) _held: Vec<File>,
}

impl OfflineAccess {
    /// The path to use instead of the one that was asked for: absolute, and
    /// the one that was checked.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The path to write to instead of the one that was asked for.
    pub fn output(&self) -> Option<&Path> {
        self.output.as_deref()
    }

    /// What a refused file operation under a taken identity needs.
    pub fn rights_hint(&self) -> Option<String> {
        self.account.map(|(uid, gid)| {
            format!(
                "this command works as uid {uid}, gid {gid}, the owner of the data, so every file \
                 on its command line needs that account's access; for a destination, for example \
                 `install -d -o {uid} -g {gid} -m 0700 DIR`"
            )
        })
    }

    /// What the operator has to know before the command runs.
    pub fn notice(&self) -> Option<String> {
        if let Some((uid, gid)) = self.account {
            return Some(format!(
                "working as uid {uid}, gid {gid}, the owner of the data: every file named on the \
                 command line is opened with that account's rights"
            ));
        }
        if let Some((dir, uid, gid)) = &self.hand_over {
            return Some(format!(
                "{} will be given to uid {uid}, gid {gid}, the owner of the data it replaces",
                dir.display()
            ));
        }
        if self.inherits_parent {
            return Some(
                "the new data directory gets the permissions of its parent: give the server's \
                 account access to it again"
                    .to_string(),
            );
        }
        self.stays_roots.then(|| {
            "the new data directory will belong to root: give it to the server's account"
                .to_string()
        })
    }

    /// Call after the command succeeded.
    pub fn finish(&self) -> Result<(), AccessError> {
        #[cfg(unix)]
        if let Some((dir, uid, gid)) = &self.hand_over {
            platform::hand_over(dir, *uid, *gid)
                .map_err(|e| AccessError::HandOver(dir.clone(), e))?;
        }
        Ok(())
    }
}

/// Whether `path` is a directory with something in it.
pub(super) fn has_entries(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_some())
}

/// Give up what the command does not need, before it opens anything.
pub(crate) fn enter(data_use: DataUse<'_>) -> Result<OfflineAccess, AccessError> {
    platform::enter(data_use)
}

/// [`enter`] for a parsed command line.
///
/// On Unix a root caller of a command that works in a data directory is left
/// running as that data's owner, all threads and for good.
pub fn enter_for_command(
    command: Option<&Subcmd>,
    data_dir: &Path,
) -> Result<OfflineAccess, AccessError> {
    let Some(data_use) = data_use(command, data_dir) else {
        return Ok(OfflineAccess::default());
    };
    let mut access = enter(data_use)?;
    if let Some(output) = command.and_then(output_of) {
        platform::guard_output(&mut access, output)?;
    }
    Ok(access)
}
