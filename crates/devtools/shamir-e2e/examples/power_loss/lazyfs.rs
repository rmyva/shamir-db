//! One LazyFS mount. Killing the daemon is the power cut: its cache, which
//! holds everything not yet fsync'd, dies with it.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const MOUNT_DEADLINE: Duration = Duration::from_secs(60);

/// A crash fault: the daemon kills itself at the first matching operation.
#[derive(Debug, Clone)]
pub struct Fault {
    pub timing: &'static str,
    pub op: &'static str,
    /// Regex over the path under the root directory.
    pub path: String,
}

pub struct LazyFs {
    daemon: Child,
    mount: PathBuf,
    fifo: PathBuf,
    log: PathBuf,
}

impl LazyFs {
    /// Mounts `work/root` on `work/mnt` with an empty cache.
    pub fn mount(binary: &Path, work: &Path, tag: &str) -> Result<Self, String> {
        let root = work.join("root");
        let mount = work.join("mnt");
        let fifo = work.join("faults.fifo");
        let config = work.join("lazyfs.toml");
        let log = work.join(format!("lazyfs-{tag}.log"));
        for dir in [&root, &mount] {
            std::fs::create_dir_all(dir).map_err(|e| format!("create {dir:?}: {e}"))?;
        }
        std::fs::write(
            &config,
            format!(
                "[faults]\nfifo_path=\"{}\"\n[cache]\napply_eviction=false\n\
                 [cache.simple]\ncustom_size=\"2gb\"\nblocks_per_page=1\n\
                 [filesystem]\nlog_all_operations=false\nlogfile=\"\"\n",
                fifo.display()
            ),
        )
        .map_err(|e| format!("write config: {e}"))?;
        let out = File::create(&log).map_err(|e| format!("create {log:?}: {e}"))?;
        let err = out.try_clone().map_err(|e| format!("clone log: {e}"))?;
        let daemon = Command::new(binary)
            .arg(&mount)
            .arg("--config-path")
            .arg(&config)
            .args(["-o", "modules=subdir", "-o"])
            .arg(format!("subdir={}", root.display()))
            .arg("-f")
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn()
            .map_err(|e| format!("start {binary:?}: {e}"))?;
        let mut fs = Self {
            daemon,
            mount,
            fifo,
            log,
        };
        let needle = format!(" {} ", fs.mount.display());
        let deadline = Instant::now() + MOUNT_DEADLINE;
        while !std::fs::read_to_string("/proc/mounts")
            .map_err(|e| format!("read /proc/mounts: {e}"))?
            .contains(&needle)
        {
            if fs.has_died()? || Instant::now() > deadline {
                return Err(format!("LazyFS did not mount, see {:?}", fs.log));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(fs)
    }

    pub fn path(&self) -> &Path {
        &self.mount
    }

    /// Arms `fault` and returns once the daemon reports it as registered.
    pub fn arm(&mut self, fault: &Fault) -> Result<(), String> {
        let command = format!(
            "lazyfs::crash::timing={}::op={}::from_rgx={}\n",
            fault.timing, fault.op, fault.path
        );
        OpenOptions::new()
            .write(true)
            .open(&self.fifo)
            .and_then(|mut f| f.write_all(command.as_bytes()))
            .map_err(|e| format!("write fault fifo: {e}"))?;
        let registered = format!("from regex path = {}", fault.path);
        let deadline = Instant::now() + MOUNT_DEADLINE;
        while !self.log_contains(&registered) {
            if self.has_died()? || Instant::now() > deadline {
                return Err(format!("fault not registered, see {:?}", self.log));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    /// True once the armed fault has killed the daemon.
    pub fn has_died(&mut self) -> Result<bool, String> {
        self.daemon
            .try_wait()
            .map(|status| status.is_some())
            .map_err(|e| format!("wait for LazyFS: {e}"))
    }

    pub fn fault_fired(&self) -> bool {
        self.log_contains("Triggered fault condition")
    }

    fn log_contains(&self, needle: &str) -> bool {
        std::fs::read(&self.log).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(needle))
    }
}

impl Drop for LazyFs {
    /// The power cut (if it has not happened yet) and the unmount.
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        match Command::new("fusermount3")
            .arg("-uz")
            .arg(&self.mount)
            .status()
        {
            Ok(status) if status.success() => {}
            other => eprintln!("power-loss: unmount {:?}: {other:?}", self.mount),
        }
    }
}
