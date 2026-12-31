//! The server program as an operator runs it: a configuration file, commands on a
//! stopped server, and a process of its own.

use std::fs::{self, File};
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tempfile::TempDir;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout, Instant};

const SERVER: &str = env!("CARGO_BIN_EXE_shamir-server");

pub(in crate::jack) const ADMIN: &str = "admin";
pub(super) const PASSWORD: &str = "correct horse battery staple";

/// Audience of the listener; the callers sign for it.
pub(super) const AUDIENCE: &str = "db.example.test";

/// Only a failure waits this long.
pub(super) const PATIENCE: Duration = Duration::from_secs(120);

/// Pause between two looks at what is waited for.
const PACE: Duration = Duration::from_millis(50);

/// An unoptimized build needs more stack than the shipped one.
const STACK_BYTES: &str = "16777216";

/// Bytes that a failure shows of the log of each run.
const LOG_TAIL: usize = 8 * 1024;

/// How long a killed program may take to give its files back.
const KILL_WAIT: Duration = Duration::from_secs(10);

/// Look until `look` finds it.
pub(in crate::jack) async fn until<T, F>(what: &str, mut look: impl FnMut() -> F) -> T
where
    F: Future<Output = Option<T>>,
{
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(found) = look().await {
            return found;
        }
        assert!(
            Instant::now() < deadline,
            "waited {PATIENCE:?} in vain for {what}"
        );
        sleep(PACE).await;
    }
}

/// What stays between the starts of a server: its files. A failing test shows the
/// end of the log of every run.
pub(super) struct Site {
    dir: TempDir,
    config: PathBuf,
    starts: usize,
}

impl Site {
    /// A configuration without the listener, as before it was heard of.
    pub(super) fn new() -> Self {
        let dir = TempDir::new().expect("a directory for the server");
        fs::create_dir(dir.path().join("data")).expect("the data directory");
        let site = Self {
            config: dir.path().join("server.ktav"),
            dir,
            starts: 0,
        };
        site.write_config("");
        site
    }

    /// Switch the listener on, with `settings` beside the necessary ones.
    pub(super) fn enable_jack(&self, settings: &[&str]) {
        let settings: String = settings
            .iter()
            .map(|line| format!("        {line}\n"))
            .collect();
        self.write_config(&format!(
            "    jack_listener: {{
        enabled: true
        addr: 127.0.0.1:0
        audience: {AUDIENCE}
{settings}    }}
"
        ));
    }

    fn write_config(&self, jack_listener: &str) {
        // Forward slashes: ktav would read a backslash as an escape.
        let data = self.dir.path().join("data");
        let data = data.to_str().expect("a UTF-8 path").replace('\\', "/");
        let text = format!(
            "\
data_dir: {data}

logging: {{
    level: info
}}

kdf_defaults: {{
    memory_kb: 19456
    time: 2
    parallelism: 1
    argon2_version: 19
}}

argon2_concurrent_max: 4

observability: {{
    addr: 127.0.0.1:0
}}

listeners: [
    {{
        kind: tcp
        addr: 127.0.0.1:0
        profile: tls_exporter
    }}
]

tls: {{
    cert_path: {data}/cert.pem
    key_path: {data}/key.pem
}}

security: {{
    auth_init_rate_per_second: 1000
    query_limits: {{
        max_execution_time_secs: 120
    }}
{jack_listener}}}
"
        );
        fs::write(&self.config, text).expect("write the configuration");
    }

    /// Start the server and wait until it says that it is ready.
    pub(super) async fn start(&mut self) -> Program {
        self.starts += 1;
        Program::start(&self.config, &self.log(self.starts)).await
    }

    fn log(&self, start: usize) -> PathBuf {
        self.dir.path().join(format!("server-{start}.log"))
    }

    /// Run a command of the program; what it printed, or why it was refused.
    pub(super) async fn command(&self, name: &str) -> Result<String, String> {
        let run = Command::new(SERVER)
            .arg("--config")
            .arg(&self.config)
            .arg(name)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let Ok(output) = timeout(PATIENCE, run).await else {
            panic!("waited {PATIENCE:?} in vain for the end of the command `{name}`");
        };
        let output = output.expect("run the command");
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        if output.status.success() {
            Ok(text(&output.stdout))
        } else {
            Err(text(&output.stderr))
        }
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        for start in 1..=self.starts {
            let Ok(text) = fs::read(self.log(start)) else {
                continue;
            };
            let end = String::from_utf8_lossy(&text[text.len().saturating_sub(LOG_TAIL)..]);
            eprintln!("the end of the log of start {start}:\n{end}");
        }
    }
}

/// The process of a server. A failed test leaves none behind, and so no directory
/// whose files it still holds.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        // Refused when it has ended already.
        let _ = self.0.start_kill();
        let deadline = std::time::Instant::now() + KILL_WAIT;
        while matches!(self.0.try_wait(), Ok(None)) {
            if std::time::Instant::now() > deadline {
                eprintln!("waited {KILL_WAIT:?} in vain for the end of the killed server");
                return;
            }
            std::thread::sleep(PACE);
        }
    }
}

/// One run of the server.
pub(super) struct Program {
    process: Process,
    pub(super) tcp: SocketAddr,
    /// `None` while the listener is off.
    pub(super) jack: Option<JackListener>,
}

/// What the log says about the listener.
#[derive(Debug)]
pub(super) struct JackListener {
    pub(super) addr: SocketAddr,
    /// The key of the answers as the callers pin it, and its id.
    pub(super) answer_key: String,
    pub(super) answer_key_id: String,
}

impl JackListener {
    fn in_log(text: &str) -> Option<Self> {
        let mark = "mcp-jack listener bound";
        let field = |name: &str| {
            let value = field_of_line(text, mark, name);
            value.unwrap_or_else(|| panic!("the log has no {name} beside `{mark}`"))
        };
        text.contains(mark).then(|| Self {
            addr: field("local_addr").parse().expect("an address"),
            answer_key: field("answer_key").to_owned(),
            answer_key_id: field("answer_key_id").to_owned(),
        })
    }
}

/// The value of `name=` in the line of the log that has `mark`.
fn field_of_line<'t>(text: &'t str, mark: &str, name: &str) -> Option<&'t str> {
    let line = text.lines().find(|line| line.contains(mark))?;
    line.split_whitespace()
        .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
}

impl Program {
    async fn start(config: &Path, log: &Path) -> Self {
        let out = File::create(log).expect("the log of the server");
        let err = out.try_clone().expect("the log of the server");
        let child = Command::new(SERVER)
            .arg("--config")
            .arg(config)
            .args(["--bootstrap-user", ADMIN])
            .args(["--bootstrap-password", PASSWORD])
            .env("RUST_MIN_STACK", STACK_BYTES)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .kill_on_drop(true)
            .spawn()
            .expect("start the server program");
        let mut process = Process(child);
        let deadline = Instant::now() + PATIENCE;
        let text = loop {
            // Before the log is read, so that nothing is written behind it.
            let ended = process.0.try_wait().expect("look after the server");
            let text = read(log);
            if text.contains("shamir-server ready") {
                break text;
            }
            if let Some(status) = ended {
                panic!("the server ended with {status} before it was ready");
            }
            assert!(
                Instant::now() < deadline,
                "waited {PATIENCE:?} in vain for the server to be ready"
            );
            sleep(PACE).await;
        };
        let tcp = field_of_line(&text, "kind=Tcp", "local_addr").and_then(|addr| addr.parse().ok());
        Self {
            process,
            tcp: tcp.expect("the log has the address of the TCP listener"),
            jack: JackListener::in_log(&text),
        }
    }

    /// Stop the server as a service manager does, and wait for its end. On Windows
    /// the program hears only the Ctrl+C of its own console, so there it is ended
    /// like one that crashed.
    pub(super) async fn stop(mut self) {
        if cfg!(unix) {
            let id = self.process.0.id().expect("the server still runs");
            let sent = Command::new("kill")
                .args(["-TERM", &id.to_string()])
                .status()
                .await;
            assert!(sent.expect("run kill").success(), "SIGTERM was not sent");
        } else {
            self.process.0.start_kill().expect("end the server");
        }
        let Ok(status) = timeout(PATIENCE, self.process.0.wait()).await else {
            panic!("waited {PATIENCE:?} in vain for the end of the server");
        };
        let status = status.expect("the end of the server");
        if cfg!(unix) {
            assert!(status.success(), "the server ended with {status}");
        }
    }
}

fn read(log: &Path) -> String {
    let bytes = fs::read(log).expect("the log of the server");
    String::from_utf8_lossy(&bytes).into_owned()
}
