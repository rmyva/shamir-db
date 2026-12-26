//! Runs the cut points one after another over the same data.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::lazyfs::{Fault, LazyFs};
use crate::writer::{BUFFERED, DATA, LEDGER, NEW_REPO, WARMUP};
use crate::ROLE;

pub const SEED: &str = "SHAMIR_POWER_LOSS_SEED";
const DEFAULT_SEED: u64 = 2556;
/// Small segments, so a short run rolls over and truncates.
const SEGMENT_BYTES: &str = "16384";
/// Watchdog of one child; a healthy step takes seconds.
const CHILD_DEADLINE: Duration = Duration::from_secs(600);

struct Point {
    name: &'static str,
    /// Operations acknowledged before the cut is armed.
    warmup: u64,
    /// `None`: cut while the writer is idle.
    fault: Option<(&'static str, &'static str, &'static str)>,
    /// Create a repository under the fault; `{repo}` in the path names it.
    new_repo: bool,
}

const fn point(
    name: &'static str,
    warmup: u64,
    fault: Option<(&'static str, &'static str, &'static str)>,
    new_repo: bool,
) -> Point {
    Point {
        name,
        warmup,
        fault,
        new_repo,
    }
}

const MAIN_WAL: &str = r"pldb/main\.shamirwal/";

const SYNCED: &[Point] = &[
    point("idle", 30, None, false),
    point(
        "commit-before-fsync",
        12,
        Some(("before", "fsync", MAIN_WAL)),
        false,
    ),
    point(
        "commit-after-fsync",
        12,
        Some(("after", "fsync", MAIN_WAL)),
        false,
    ),
    point(
        "commit-after-write",
        12,
        Some(("after", "write", MAIN_WAL)),
        false,
    ),
    point(
        "segment-roll",
        12,
        Some(("after", "create", MAIN_WAL)),
        false,
    ),
    point(
        "checkpoint",
        80,
        Some(("before", "unlink", MAIN_WAL)),
        false,
    ),
    point(
        "repo-first-file",
        4,
        Some(("after", "create", "pldb/{repo}")),
        true,
    ),
    point(
        "repo-fsync",
        4,
        Some(("before", "fsync", "pldb/{repo}")),
        true,
    ),
    point(
        "repo-catalogue",
        4,
        Some(("before", "fsync", r"system\.shamirwal/")),
        true,
    ),
    point("idle-again", 12, None, false),
];

const DEFAULT_DURABILITY: &[Point] = &[
    point("idle", 40, None, false),
    point(
        "commit-after-write",
        40,
        Some(("after", "write", MAIN_WAL)),
        false,
    ),
    point("idle-again", 40, None, false),
];

struct Harness {
    lazyfs: PathBuf,
    base: PathBuf,
    seed: u64,
    preload: Option<String>,
}

pub fn main() -> ExitCode {
    let (Some(lazyfs), Some(base)) = (
        std::env::var_os("SHAMIR_POWER_LOSS_LAZYFS"),
        std::env::var_os("SHAMIR_POWER_LOSS_DIR"),
    ) else {
        println!("POWER-LOSS: SKIPPED (set SHAMIR_POWER_LOSS_LAZYFS and SHAMIR_POWER_LOSS_DIR)");
        return ExitCode::SUCCESS;
    };
    match run(PathBuf::from(lazyfs), Path::new(&base)) {
        Ok(()) => {
            println!("POWER-LOSS: PASSED");
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("POWER-LOSS FAILED: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(lazyfs: PathBuf, base: &Path) -> Result<(), String> {
    let seed = match std::env::var(SEED) {
        Ok(text) if !text.is_empty() => text.parse().map_err(|e| format!("{SEED}: {e}"))?,
        _ => DEFAULT_SEED,
    };
    std::fs::create_dir_all(base).map_err(|e| format!("create {base:?}: {e}"))?;
    let harness = Harness {
        lazyfs,
        base: base.canonicalize().map_err(|e| format!("{base:?}: {e}"))?,
        seed,
        preload: std::env::var("SHAMIR_POWER_LOSS_PRELOAD").ok(),
    };
    println!("power-loss: seed={seed}");
    if harness.preload.is_some() {
        // The control: one idle cut, so it can fail only for lost data.
        return harness.scenario("control", &SYNCED[..1], false);
    }
    harness.scenario("synced", SYNCED, false)?;
    harness.scenario("default-durability", DEFAULT_DURABILITY, true)
}

impl Harness {
    fn scenario(&self, name: &str, points: &[Point], buffered: bool) -> Result<(), String> {
        let work = self.base.join(name);
        std::fs::create_dir_all(&work).map_err(|e| format!("create {work:?}: {e}"))?;
        for (round, point) in points.iter().enumerate() {
            println!(
                "power-loss: seed={} scenario={name} point={}",
                self.seed, point.name
            );
            self.round(&work, round, point, buffered).map_err(|e| {
                format!(
                    "seed={} scenario={name} point={}: {e}",
                    self.seed, point.name
                )
            })?;
        }
        Ok(())
    }

    fn child(&self, role: &str, work: &Path, mount: &Path) -> Result<Command, String> {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let mut command = Command::new(exe);
        command
            .env(ROLE, role)
            .env(SEED, self.seed.to_string())
            .env(DATA, mount.join("data"))
            .env(LEDGER, work.join("ledger.txt"))
            .env("SHAMIR_WAL_SEGMENT_MAX_BYTES", SEGMENT_BYTES);
        Ok(command)
    }

    fn round(
        &self,
        work: &Path,
        round: usize,
        point: &Point,
        buffered: bool,
    ) -> Result<(), String> {
        let mut fs = LazyFs::mount(&self.lazyfs, work, &format!("{round}-write"))?;
        let repo = format!("xrepo{round}");
        let mut command = self.child("writer", work, fs.path())?;
        command.env(WARMUP, point.warmup.to_string());
        if buffered {
            command.env(BUFFERED, "1");
        }
        if point.new_repo {
            command.env(NEW_REPO, &repo);
        }
        if let Some(preload) = &self.preload {
            command.env("LD_PRELOAD", preload);
        }
        let mut writer = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| format!("start writer: {e}"))?;
        let cut = drive(&mut fs, &mut writer, point, &repo);
        // The cut comes first: nothing the writer does later may reach disk.
        drop(fs);
        let _ = writer.kill();
        let _ = writer.wait();
        cut?;

        // What the cut left, kept for the upload of a failed run.
        let image = work.join("image");
        if image.exists() {
            std::fs::remove_dir_all(&image).map_err(|e| format!("remove image: {e}"))?;
        }
        copy_tree(&work.join("root"), &image).map_err(|e| format!("copy image: {e}"))?;

        let fs = LazyFs::mount(&self.lazyfs, work, &format!("{round}-verify"))?;
        let mut verify = self
            .child("verify", work, fs.path())?
            .spawn()
            .map_err(|e| format!("start verify: {e}"))?;
        let deadline = Instant::now() + CHILD_DEADLINE;
        loop {
            if let Some(status) = verify.try_wait().map_err(|e| e.to_string())? {
                return match status.success() {
                    true => Ok(()),
                    false => Err(format!("check after reopen failed: {status}")),
                };
            }
            if Instant::now() > deadline {
                let _ = verify.kill();
                let _ = verify.wait();
                return Err("POWER-LOSS VIOLATION: reopen or check hangs".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Lets the writer run up to the cut of `point`.
fn drive(fs: &mut LazyFs, writer: &mut Child, point: &Point, repo: &str) -> Result<(), String> {
    let stdout = writer.stdout.take().ok_or("no writer stdout")?;
    let (send, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    match lines.recv_timeout(CHILD_DEADLINE) {
        Ok(line) if line == "READY" => {}
        other => return Err(format!("writer did not get ready: {other:?}")),
    }
    let Some((timing, op, path)) = point.fault else {
        return Ok(());
    };
    fs.arm(&Fault {
        timing,
        op,
        path: path.replace("{repo}", repo),
    })?;
    writer
        .stdin
        .as_mut()
        .ok_or("no writer stdin")?
        .write_all(b"go\n")
        .map_err(|e| format!("writer stdin: {e}"))?;
    let deadline = Instant::now() + CHILD_DEADLINE;
    while !fs.has_died()? {
        match lines.recv_timeout(Duration::from_millis(50)) {
            Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
            Ok(line) if line != "DONE" => {}
            ended => {
                // A dying file system fails the writer a moment before the
                // daemon can be reaped.
                let grace = Instant::now() + Duration::from_secs(10);
                while !fs.has_died()? {
                    if Instant::now() > grace {
                        return Err(format!("the cut point was never reached: {ended:?}"));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
    match fs.fault_fired() {
        true => Ok(()),
        false => Err("LazyFS died without the armed fault".into()),
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}
