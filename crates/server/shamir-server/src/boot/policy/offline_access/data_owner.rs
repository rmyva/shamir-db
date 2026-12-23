//! Unix: root's rights are given up before anything in the data directory is
//! opened. Its owner controls every name in it, so whatever root did there by
//! name, that account could redirect.
//!
//! The path is walked once. Who to work as follows from that walk: every
//! directory above the data must be root's or that account's, and the command
//! gets the link-free path, so nobody else can change where it leads.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{lchown, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::ptr;

use super::access::{has_entries, AccessError, DataUse, OfflineAccess};

/// The most links one walk follows.
const MAX_LINKS: usize = 40;

/// How far the look through root's data goes. What lies deeper or beyond is
/// refused, never skipped.
const TREE_DEPTH: usize = 64;
const TREE_ENTRIES: usize = 1 << 22;

/// A `(uid, gid)` other than root's.
pub(super) type Account = (u32, u32);

/// Who controls one directory.
#[derive(Debug, Clone, Copy)]
pub(super) struct Owned {
    pub(super) uid: u32,
    pub(super) gid: u32,
    pub(super) mode: u32,
}

impl From<&Metadata> for Owned {
    fn from(meta: &Metadata) -> Self {
        Self {
            uid: meta.uid(),
            gid: meta.gid(),
            mode: meta.mode(),
        }
    }
}

impl Owned {
    /// Whether an account other than root can add or rename entries.
    fn open_to_others(self) -> bool {
        self.mode & 0o002 != 0 || (self.mode & 0o020 != 0 && self.gid != 0)
    }

    fn account(self) -> Option<Account> {
        (self.uid != 0).then_some((self.uid, self.gid))
    }

    fn roots_alone(self) -> bool {
        self.uid == 0 && !self.open_to_others()
    }
}

/// One walk of a path.
#[derive(Debug)]
pub(super) struct Walk {
    /// Absolute and without links.
    pub(super) path: PathBuf,
    /// The directories of `path` that exist, from `/` down.
    pub(super) dirs: Vec<Owned>,
    /// Each followed link, with the directories it was found through.
    pub(super) links: Vec<(PathBuf, Vec<Owned>)>,
    /// What `path` itself is.
    pub(super) end: End,
}

/// What a walked path leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    Dir,
    File,
    Missing,
}

impl Walk {
    /// The directories above the data.
    fn above(&self) -> &[Owned] {
        match self.end {
            End::Dir => &self.dirs[..self.dirs.len() - 1],
            End::File | End::Missing => &self.dirs,
        }
    }
}

fn names(path: &Path) -> impl DoubleEndedIterator<Item = OsString> + '_ {
    path.components().filter_map(|part| match part {
        Component::Normal(name) => Some(name.to_os_string()),
        Component::ParentDir => Some(OsString::from("..")),
        _ => None,
    })
}

/// Looks `path` up component by component, keeping what it passed through.
pub(super) fn walk(path: &Path) -> Result<Walk, AccessError> {
    let absolute = std::path::absolute(path).map_err(denied(path))?;
    let mut rest: VecDeque<OsString> = names(&absolute).collect();
    let mut walk = Walk {
        path: PathBuf::from("/"),
        dirs: vec![owned(Path::new("/"))?],
        links: Vec::new(),
        end: End::Dir,
    };
    while let Some(name) = rest.pop_front() {
        let up = name == OsStr::new("..");
        if walk.end != End::Dir {
            // Only names that are still to be created may follow.
            if walk.end == End::File || up {
                return Err(denied(path)(io::Error::from(ErrorKind::NotFound)));
            }
            walk.path.push(name);
            continue;
        }
        if up {
            if walk.dirs.len() > 1 {
                walk.dirs.pop();
                walk.path.pop();
            }
            continue;
        }
        let next = walk.path.join(&name);
        match entry(&next)? {
            Some(meta) if meta.is_symlink() => {
                if walk.links.len() == MAX_LINKS {
                    return Err(AccessError::Link(next));
                }
                let target = fs::read_link(&next).map_err(denied(&next))?;
                walk.links.push((next, walk.dirs.clone()));
                if target.is_absolute() {
                    walk.path = PathBuf::from("/");
                    walk.dirs.truncate(1);
                }
                for name in names(&target).rev() {
                    rest.push_front(name);
                }
            }
            Some(meta) => {
                walk.path = next;
                if meta.is_dir() {
                    walk.dirs.push((&meta).into());
                } else {
                    walk.end = End::File;
                }
            }
            None => {
                walk.path = next;
                walk.end = End::Missing;
            }
        }
    }
    Ok(walk)
}

/// The `(uid, gid)` of `users/`, which the work runs as. `None` only when the
/// data is root's own and nobody else can change it; [`require_roots_tree`]
/// then looks at the rest of it.
pub(super) fn choose_owner(
    data_dir: Owned,
    users: Owned,
    server_meta: Owned,
) -> Result<Option<Account>, AccessError> {
    if users.uid != 0 {
        if data_dir.uid != 0 && data_dir.uid != users.uid {
            return Err(AccessError::Ownership(
                "the data directory and users/ have different owners",
            ));
        }
        return Ok(Some((users.uid, users.gid)));
    }
    if ![data_dir, users, server_meta]
        .into_iter()
        .all(Owned::roots_alone)
    {
        return Err(AccessError::Ownership(
            "the data belongs to root, but not all of it is root's alone",
        ));
    }
    Ok(None)
}

/// Every entry below `root`, at any depth, is root's alone. Depth first with
/// one open listing per level, so memory grows with `max_depth` only; time is
/// bounded by `max_entries`. `owner` tells whom an entry belongs to.
pub(super) fn require_roots_tree(
    root: &Path,
    owner: impl Fn(&Path, &Metadata) -> Owned,
    max_depth: usize,
    max_entries: usize,
) -> Result<(), AccessError> {
    let mut levels = vec![fs::read_dir(root).map_err(denied(root))?];
    let mut seen = 0;
    while let Some(level) = levels.last_mut() {
        let Some(child) = level.next() else {
            levels.pop();
            continue;
        };
        let path = child.map_err(denied(root))?.path();
        seen += 1;
        if seen > max_entries {
            return Err(AccessError::Ownership(
                "root's data has too many entries to check for other accounts",
            ));
        }
        let meta = fs::symlink_metadata(&path).map_err(denied(&path))?;
        let entry = owner(&path, &meta);
        // A link's mode says nothing.
        let roots = if meta.is_symlink() {
            entry.uid == 0
        } else {
            entry.roots_alone()
        };
        if !roots {
            return Err(AccessError::Ownership(
                "the data belongs to root, but not all of it is root's alone",
            ));
        }
        if meta.is_dir() {
            if levels.len() >= max_depth {
                return Err(AccessError::Ownership(
                    "root's data is nested too deeply to check for other accounts",
                ));
            }
            levels.push(fs::read_dir(&path).map_err(denied(&path))?);
        }
    }
    Ok(())
}

/// The account that can rename what lies in the last of `chain`, the
/// directories from `/` down; `None`: only root can. With `new_names` the
/// command creates entries in the last one.
pub(super) fn holder(chain: &[Owned], new_names: bool) -> Result<Option<Account>, AccessError> {
    let mut holder: Option<Account> = None;
    for (depth, dir) in chain.iter().enumerate() {
        // A sticky directory protects the entries already in it only.
        let creating_here = new_names && depth + 1 == chain.len();
        if let Some((uid, gid)) = dir.account() {
            if holder.is_some_and(|(held, _)| held != uid) {
                return Err(AccessError::Ownership(
                    "the path lies in directories of several accounts",
                ));
            }
            holder = Some((uid, gid));
        } else if dir.open_to_others() && (creating_here || dir.mode & 0o1000 == 0) {
            return Err(AccessError::Ownership(
                "others can create or rename entries on the way to the data",
            ));
        }
    }
    Ok(holder)
}

/// Every directory of `chain` must be root's or `work_as`'s.
pub(super) fn only(
    work_as: Option<Account>,
    chain: &[Owned],
    new_names: bool,
) -> Result<(), AccessError> {
    match holder(chain, new_names)? {
        Some((uid, _)) if work_as.map(|account| account.0) != Some(uid) => {
            Err(AccessError::Ownership(
                "a directory above the data belongs to another account than the data",
            ))
        }
        _ => Ok(()),
    }
}

/// Whom a swapped-in data directory is built by, and whom it is handed to,
/// given who holds its parent and whose data it replaces.
pub(super) fn plan_replace(
    parent: Option<Account>,
    data: Option<Account>,
) -> Result<(Option<Account>, Option<Account>), AccessError> {
    match (parent, data) {
        (None, data) => Ok((None, data)),
        (Some(parent), Some(data)) if parent.0 != data.0 => Err(AccessError::Ownership(
            "the data directory and the directory it lies in have different owners",
        )),
        (parent, _) => Ok((parent, None)),
    }
}

fn denied(path: &Path) -> impl FnOnce(io::Error) -> AccessError + '_ {
    move |e| AccessError::Access(path.to_path_buf(), e)
}

fn owned(path: &Path) -> Result<Owned, AccessError> {
    let meta = fs::metadata(path).map_err(denied(path))?;
    Ok((&meta).into())
}

/// The metadata of an entry that need not exist, without following it.
fn entry(path: &Path) -> Result<Option<Metadata>, AccessError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(AccessError::Access(path.to_path_buf(), e)),
    }
}

/// Whose an existing data directory is.
fn data_account(root: &Path, dir: Owned) -> Result<Option<Account>, AccessError> {
    let users = entry(&root.join("users"))?.and_then(|meta| Owned::from(&meta).account());
    Ok(users.or(dir.account()))
}

/// The account to work inside the existing data directory `root` as. Root
/// keeps root only if nothing in it is another account's.
fn inside_account(root: &Path, dir: Owned) -> Result<Option<Account>, AccessError> {
    let users_path = root.join("users");
    let work_as = match entry(&users_path)? {
        Some(users) if users.is_symlink() => return Err(AccessError::Link(users_path)),
        Some(users) => {
            let meta_path = root.join("server_meta");
            let server_meta = match entry(&meta_path)? {
                Some(_) => owned(&meta_path)?,
                None => dir,
            };
            choose_owner(dir, (&users).into(), server_meta)?
        }
        None => match dir.account() {
            Some(account) => Some(account),
            None => choose_owner(dir, dir, dir)?,
        },
    };
    if work_as.is_none() {
        require_roots_tree(root, |_, meta| meta.into(), TREE_DEPTH, TREE_ENTRIES)?;
    }
    Ok(work_as)
}

pub(super) fn enter(data_use: DataUse<'_>) -> Result<OfflineAccess, AccessError> {
    // SAFETY: `geteuid` has no preconditions.
    enter_as(data_use, unsafe { libc::geteuid() }, become_user)
}

/// [`enter`] for the effective user `euid`, taking identities with `become_to`.
pub(super) fn enter_as(
    data_use: DataUse<'_>,
    euid: u32,
    become_to: impl FnOnce(u32, u32) -> io::Result<()>,
) -> Result<OfflineAccess, AccessError> {
    let mut access = OfflineAccess::default();
    // Only root can take another identity; anyone else has nothing to give up.
    if euid != 0 {
        if let DataUse::Existing(data_dir) = data_use {
            let root = fs::canonicalize(data_dir).map_err(missing(data_dir, data_dir))?;
            require_server_data(&root, data_dir)?;
            access.path = Some(root);
        }
        return Ok(access);
    }
    let walk = walk(data_use.path())?;
    let work_as = match data_use {
        DataUse::Existing(data_dir) => {
            require_server_data(&walk.path, data_dir)?;
            inside(&walk, &mut access)?
        }
        DataUse::Inside(_) => inside(&walk, &mut access)?,
        DataUse::Create(_) if has_entries(&walk.path) => inside(&walk, &mut access)?,
        DataUse::Create(_) | DataUse::Replace(_) => beside(&walk, &mut access)?,
    };
    refuse_planted_links(&walk, work_as)?;
    if let Some((uid, gid)) = work_as {
        become_to(uid, gid).map_err(AccessError::Identity)?;
        access.account = work_as;
    }
    access.path = Some(walk.path);
    Ok(access)
}

/// Root follows a link only if nobody but the account it is about to become
/// could have put it there or moved it into place.
fn refuse_planted_links(walk: &Walk, work_as: Option<Account>) -> Result<(), AccessError> {
    for (link, through) in &walk.links {
        only(work_as, through, true).map_err(|_| AccessError::Link(link.clone()))?;
    }
    Ok(())
}

pub(super) fn guard_output(access: &mut OfflineAccess, output: &Path) -> Result<(), AccessError> {
    // SAFETY: `geteuid` has no preconditions.
    guard_output_as(access, output, unsafe { libc::geteuid() })
}

/// A command still root after [`enter`] creates its output where only root
/// can change the way there; one that took an identity has its rights only.
pub(super) fn guard_output_as(
    access: &mut OfflineAccess,
    output: &Path,
    euid: u32,
) -> Result<(), AccessError> {
    if euid != 0 {
        return Ok(());
    }
    let walk = walk(output)?;
    only(None, &walk.dirs, true).map_err(|_| {
        AccessError::Ownership(
            "this command stays root, and others than root can change the way to its destination",
        )
    })?;
    refuse_planted_links(&walk, None)?;
    access.output = Some(walk.path);
    Ok(())
}

fn missing<'a>(path: &'a Path, named: &'a Path) -> impl FnOnce(io::Error) -> AccessError + 'a {
    move |e| match e.kind() {
        ErrorKind::NotFound => AccessError::NoServerData(named.to_path_buf()),
        _ => AccessError::Access(path.to_path_buf(), e),
    }
}

/// The resolved directory `root` has to hold server data; a linked `users/`
/// is refused for anyone.
fn require_server_data(root: &Path, named: &Path) -> Result<(), AccessError> {
    let users_path = root.join("users");
    let users = fs::symlink_metadata(&users_path).map_err(missing(&users_path, named))?;
    if users.is_symlink() {
        return Err(AccessError::Link(users_path));
    }
    let meta_path = root.join("server_meta");
    let server_meta = fs::metadata(&meta_path).map_err(missing(&meta_path, named))?;
    if !users.is_dir() || !server_meta.is_dir() {
        return Err(AccessError::NoServerData(named.to_path_buf()));
    }
    Ok(())
}

/// For a command that works in the walked directory.
fn inside(walk: &Walk, access: &mut OfflineAccess) -> Result<Option<Account>, AccessError> {
    match (walk.end, walk.dirs.last()) {
        (End::Dir, Some(&dir)) => {
            let work_as = inside_account(&walk.path, dir)?;
            only(work_as, walk.above(), false)?;
            Ok(work_as)
        }
        (End::Missing, _) => {
            let work_as = holder(&walk.dirs, true)?;
            access.stays_roots = work_as.is_none();
            Ok(work_as)
        }
        _ => Err(AccessError::Access(
            walk.path.clone(),
            io::Error::other("not a directory"),
        )),
    }
}

/// For a command that works in the parent of the walked path.
fn beside(walk: &Walk, access: &mut OfflineAccess) -> Result<Option<Account>, AccessError> {
    let parent = holder(walk.above(), true)?;
    let data = match (walk.end, walk.dirs.last()) {
        (End::Dir, Some(&dir)) => data_account(&walk.path, dir)?,
        _ => None,
    };
    let (work_as, hand_over) = plan_replace(parent, data)?;
    access.stays_roots = work_as.is_none() && hand_over.is_none();
    access.hand_over = hand_over.map(|(uid, gid)| (walk.path.clone(), uid, gid));
    Ok(work_as)
}

/// Gives the tree root has built to `uid`, contents first: until a directory
/// is handed over only root can change the names in it.
pub(super) fn hand_over(path: &Path, uid: u32, gid: u32) -> io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        for child in fs::read_dir(path)? {
            hand_over(&child?.path(), uid, gid)?;
        }
    }
    lchown(path, Some(uid), Some(gid))
}

/// Takes the account's identity and groups, for good and for every thread:
/// unlike the raw system calls, the C library applies these to the whole
/// process. `dir_gid` is the group of an id without a password entry.
fn become_user(uid: u32, dir_gid: u32) -> io::Result<()> {
    let mut buffer = vec![libc::c_char::default(); 16 * 1024];
    // SAFETY: `passwd` is plain data that the call below overwrites.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = ptr::null_mut();
    // SAFETY: the pointers are valid for the call, `buffer` comes with its
    // length.
    let status = unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status));
    }
    let gid = if found.is_null() {
        // SAFETY: one id is read from `dir_gid`.
        succeeded(unsafe { libc::setgroups(1, &dir_gid) })?;
        dir_gid
    } else {
        // SAFETY: `pw_name` is a NUL-terminated string inside `buffer`.
        succeeded(unsafe { libc::initgroups(entry.pw_name, entry.pw_gid as _) })?;
        entry.pw_gid
    };
    // The groups go first: without root they can no longer be changed.
    // SAFETY: no pointers.
    succeeded(unsafe { libc::setgid(gid) })?;
    // SAFETY: no pointers.
    succeeded(unsafe { libc::setuid(uid) })?;
    // SAFETY: no pointers, no preconditions.
    let ids = unsafe {
        [
            libc::getuid(),
            libc::geteuid(),
            libc::getgid(),
            libc::getegid(),
        ]
    };
    // SAFETY: no pointers; it must fail now.
    if ids != [uid, uid, gid, gid] || unsafe { libc::setuid(0) } == 0 {
        return Err(io::Error::other("root's rights were not given up"));
    }
    Ok(())
}

fn succeeded(status: libc::c_int) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
