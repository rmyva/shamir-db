//! Unix domain socket implementation of [`crate::IpcListener`] / [`crate::IpcStream`].
//!
//! The socket is bound inside a mode-`0700` staging directory next to the
//! requested path, restricted to `0600` there, and only then hard-linked to
//! the public path — so the public entry never exists with wider rights than
//! `0600`, regardless of the process umask. The link is no-clobber
//! (`hard_link` fails on an existing path); a stale occupant is reclaimed
//! first, a live one refuses the bind. Socket parents are checked for
//! effective-UID ownership and absence of group/world write bits before
//! bind; same-UID races and ancestor-directory replacement remain out of
//! scope (identity-guarded cleanup protects the final socket entry only).

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tokio::net::{UnixListener as TokioUnixListener, UnixSocket, UnixStream};

/// Owner-only (`0600`) Unix domain socket listener.
pub struct IpcListener {
    inner: TokioUnixListener,
    path: String,
    identity: (u64, u64),
}

/// A connected Unix domain socket — implements `AsyncRead + AsyncWrite`,
/// so `shamir_transport_tcp::framing`'s frame helpers work on it directly.
pub type IpcStream = UnixStream;

/// Client-side connection type. On Unix, sockets have no client/server
/// type distinction (unlike Windows Named Pipes, where the client and
/// server ends are genuinely different OS handle types) — same alias as
/// [`IpcStream`].
pub type IpcClientStream = UnixStream;

/// Connect to a Unix domain socket at `path` as a client.
pub async fn connect(path: &str) -> io::Result<IpcClientStream> {
    crate::validate_endpoint(path)?;
    UnixStream::connect(path).await
}

impl IpcListener {
    /// Bind a Unix domain socket at `path` and restrict it to `0600`
    /// (owner read/write only) — this IS the authorization boundary for
    /// the `binding_mode = 0x00` plain-transport handshake that follows
    /// (spec TRANSPORT_UNIX.md).
    ///
    /// The listener is created inside a private (`0700`) staging directory,
    /// restricted to `0600` while still private, and then hard-linked to
    /// `path`: the public entry is never observable with wider rights.
    pub async fn bind(path: &str) -> io::Result<Self> {
        crate::validate_endpoint(path)?;
        Self::bind_with(Path::new(path), |p| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600))
        })
        .await
    }

    /// Testable core of [`IpcListener::bind`]: `set_perms` is the hook that
    /// restricts the socket file (the real one applies `0600`); tests inject
    /// failures here. The hook runs on the staging socket, before it is
    /// linked to the public path.
    pub(crate) async fn bind_with(
        path: &Path,
        set_perms: impl Fn(&Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("/"));
        let parent_metadata = std::fs::metadata(parent)?;
        // SAFETY: geteuid has no preconditions and returns the effective UID of this process.
        let effective_uid = unsafe { libc::geteuid() };
        if parent_metadata.uid() != effective_uid || parent_metadata.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Unix IPC socket parent must be owned by the effective user and not group/world writable",
            ));
        }
        // Private staging: the guard removes the staged socket and the
        // staging directory on every exit path, success included (the
        // staged name is one hard link; the published link keeps the
        // socket alive).
        let staging = StagingDir::create(parent, path, effective_uid)?;
        let socket = UnixSocket::new_stream()?;
        // A cancelled await leaves cleanup with the blocking job. It never
        // publishes the socket, even if it has already started the helper.
        let (staging, socket) = tokio::task::spawn_blocking(move || {
            staging.bind_private(&socket)?;
            Ok::<_, io::Error>((staging, socket))
        })
        .await??;
        let metadata = std::fs::symlink_metadata(&staging.socket_path)?;
        if !metadata.file_type().is_socket() || metadata.mode() & 0o7177 != 0 {
            return Err(io::Error::other(
                "staged IPC endpoint is not an owner-only socket",
            ));
        }
        let identity = (metadata.dev(), metadata.ino());
        set_perms(&staging.socket_path)?;
        let staged = std::fs::symlink_metadata(&staging.socket_path)?;
        if !staged.file_type().is_socket() || (staged.dev(), staged.ino()) != identity {
            return Err(io::Error::other(
                "staged IPC endpoint changed before publication",
            ));
        }
        if staged.mode() & 0o777 != 0o600 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "staged IPC socket is not exactly owner-only 0600",
            ));
        }
        let inner = socket.listen(1024)?;
        // Publish: no-clobber link of the already-private socket. A stale
        // occupant of the public path is reclaimed first; a live one
        // refuses the bind and leaves the original untouched.
        if let Err(error) = std::fs::hard_link(&staging.socket_path, path) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            reclaim_stale_socket(path).await?;
            std::fs::hard_link(&staging.socket_path, path)?;
        }
        let published = std::fs::symlink_metadata(path)?;
        if !published.file_type().is_socket() || (published.dev(), published.ino()) != identity {
            remove_if_identity(path, identity);
            return Err(io::Error::other(
                "bound IPC endpoint was replaced before ownership was recorded",
            ));
        }
        let parent_after = match std::fs::metadata(parent) {
            Ok(metadata) => metadata,
            Err(e) => {
                remove_if_identity(path, identity);
                return Err(e);
            }
        };
        if parent_after.dev() != parent_metadata.dev()
            || parent_after.ino() != parent_metadata.ino()
            || parent_after.uid() != effective_uid
            || parent_after.mode() & 0o022 != 0
        {
            remove_if_identity(path, identity);
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Unix IPC socket parent changed or is no longer trusted",
            ));
        }
        Ok(Self {
            inner,
            path: path.to_string_lossy().into_owned(),
            identity,
        })
    }

    /// Accept the next incoming connection.
    pub async fn accept(&mut self) -> io::Result<IpcStream> {
        let (stream, _addr) = self.inner.accept().await?;
        Ok(stream)
    }

    /// The filesystem path this listener is bound to.
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// Private `0700` staging directory holding the socket until it is
/// restricted to exactly `0600` and hard-linked to the public path. `Drop`
/// always removes the staged socket name and the directory: on failure it
/// cleans the residue, on success it drops only the redundant staged hard
/// link (the published link keeps the socket alive). A replacement of the
/// public path is never touched from here.
struct StagingDir {
    dir: PathBuf,
    socket_path: PathBuf,
}

impl StagingDir {
    fn bind_private(&self, socket: &UnixSocket) -> io::Result<()> {
        let fd = socket.as_raw_fd();
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            // Linux takes the creation mode from the socket inode. Cap it
            // before bind even where a default ACL supersedes the umask.
            // SAFETY: socket owns this live descriptor throughout fchmod.
            if unsafe { libc::fchmod(fd, 0o600) } != 0 {
                return Err(io::Error::last_os_error());
            }
            if self.socket_path.as_os_str().len() < 108 {
                return socket.bind(&self.socket_path);
            }
        }
        // Other Unix needs an isolated umask. A relative bind also avoids
        // spending any of the public sun_path budget on the staging name.
        let dir = std::fs::File::open(&self.dir)?;
        let dir_fd = dir.as_raw_fd();
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            // Keep dir open through bind. Without a matching procfs alias,
            // fall through to the isolated relative bind below.
            let alias = PathBuf::from(format!("/proc/self/fd/{dir_fd}"));
            let opened = dir.metadata()?;
            if std::fs::metadata(&alias)
                .is_ok_and(|m| m.is_dir() && (m.dev(), m.ino()) == (opened.dev(), opened.ino()))
            {
                return socket.bind(alias.join("s"));
            }
        }
        // SAFETY: sockaddr_un contains integers and a byte array. Zeroing
        // also terminates the single-byte relative name.
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        addr.sun_family = libc::AF_UNIX as _;
        addr.sun_path[0] = b's' as _;
        let len = (std::mem::offset_of!(libc::sockaddr_un, sun_path) + 2) as libc::socklen_t;
        #[cfg(any(
            target_vendor = "apple",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        {
            addr.sun_len = len as _;
        }
        let ptr = std::ptr::addr_of!(addr).cast::<libc::sockaddr>();

        // SAFETY: only the child changes cwd and umask. Both descriptors and
        // the initialized address are inherited. No allocation, unwinding,
        // Rust cleanup or non-async-signal-safe calls before _exit. Binding
        // changes the shared socket; only the parent verifies and listens.
        let pid = unsafe {
            let pid = libc::fork();
            if pid == 0 {
                libc::umask(0o177);
                if libc::fchdir(dir_fd) != 0 || libc::bind(fd, ptr, len) != 0 {
                    libc::_exit(1);
                }
                libc::_exit(0);
            }
            pid
        };
        if pid < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut status = 0;
        loop {
            // SAFETY: wait for this specific child, with writable status storage.
            if unsafe { libc::waitpid(pid, &mut status, 0) } == pid {
                if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0 {
                    return Ok(());
                }
                return Err(io::Error::other("private IPC bind helper failed"));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    /// Creates `.<pid-hex>_<suffix-hex>` under `parent` with `DirBuilder`
    /// mode `0700` (no global umask mutation; the umask can only narrow the
    /// mode, and the post-create check rejects a directory that lost owner
    /// bits or gained group/other bits). Occupied names are skipped.
    fn create(parent: &Path, endpoint: &Path, effective_uid: u32) -> io::Result<Self> {
        let pid = std::process::id();
        for suffix in 0..256u32 {
            let name = format!(".{pid:x}_{suffix:x}");
            // Reserve the public leaf even on case-insensitive filesystems.
            if endpoint.file_name().is_some_and(|leaf| {
                leaf.as_encoded_bytes()
                    .eq_ignore_ascii_case(name.as_bytes())
            }) {
                continue;
            }
            let dir = parent.join(name);
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    let metadata = std::fs::symlink_metadata(&dir)?;
                    if metadata.is_dir()
                        && !metadata.file_type().is_symlink()
                        && metadata.uid() == effective_uid
                        && metadata.mode() & 0o077 == 0
                        && metadata.mode() & 0o700 == 0o700
                    {
                        return Ok(Self {
                            socket_path: dir.join("s"),
                            dir,
                        });
                    }
                    let _ = std::fs::remove_dir(&dir);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no free private staging directory for the IPC socket",
        ))
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn remove_if_identity(path: &Path, identity: (u64, u64)) {
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        if metadata.file_type().is_socket() && (metadata.dev(), metadata.ino()) == identity {
            let _ = std::fs::remove_file(path);
        }
    }
}

async fn reclaim_stale_socket(path: &Path) -> io::Result<()> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "IPC endpoint exists and is not a socket",
        ));
    }
    // Non-blocking probe: a full accept backlog reports WouldBlock instead of
    // stalling the runtime; only a refused connect proves the socket is stale.
    match UnixStream::connect(path).await {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "IPC socket is live",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "IPC socket is live",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {}
        Err(error) => return Err(error),
    }
    let current = std::fs::symlink_metadata(path)?;
    if !current.file_type().is_socket()
        || (current.dev(), current.ino()) != (metadata.dev(), metadata.ino())
    {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "IPC socket changed during stale-endpoint check",
        ));
    }
    std::fs::remove_file(path)
}

impl Drop for IpcListener {
    fn drop(&mut self) {
        remove_if_identity(Path::new(&self.path), self.identity);
    }
}
