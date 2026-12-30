//! `log`: lines of the server log.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use serde_json::{json, Value};
use shamir_query_types::admin::observe::{
    LogFileChange, LogLevel, LogRecord, LogSource, ReadLogReply, ReadLogReq,
};
use shamir_query_types::wire::WireFaultCode;
use tokio::time::{sleep_until, timeout_at, Instant};

use super::work::{collect, plan, ObserveWork, Page};
use crate::shell::commands::manage::{Plan, Refusal};
use crate::shell::connect::{request_error, SessionClient, REQUEST_TIMEOUT};
use crate::shell::output::{self, ShellError};

/// Longest `--follow`: the per-command deadline must outlast it.
const MAX_FOLLOW_SECONDS: u32 = 50;
/// How long `--follow` waits without `--seconds`.
const FOLLOW_SECONDS: u32 = 10;
/// Between two requests of `--follow` that have caught up with the log, and
/// after a reply that the server had no room for.
const FOLLOW_PAUSE: Duration = Duration::from_secs(1);
/// Most lines that one `--follow` collects.
const MAX_FOLLOW_LINES: usize = 10_000;
/// The last reply of `--follow` comes within this time from the start or is not
/// waited for: at the deadline of the command nothing would be shown at all.
const LAST_REPLY: Duration = Duration::from_secs(MAX_FOLLOW_SECONDS as u64 + 5);
const _: () = assert!(LAST_REPLY.as_secs() < REQUEST_TIMEOUT.as_secs());

/// Without `--file` the lines come from the memory of the server: the newest
/// first, or with `--after` and `--follow` in the order they were written.
#[derive(clap::Args)]
pub(in crate::shell) struct LogCli {
    /// Read the log file of the server, from its end to its beginning.
    #[arg(long)]
    pub(super) file: bool,
    /// This level and the more severe ones.
    #[arg(long, value_enum, value_name = "LEVEL")]
    pub(super) level: Option<Level>,
    /// How the target of a line begins.
    #[arg(long, value_name = "PREFIX")]
    pub(super) target: Option<String>,
    /// Text that the message contains.
    #[arg(long, value_name = "TEXT")]
    pub(super) contains: Option<String>,
    /// Earliest time, in nanoseconds since the Unix epoch.
    #[arg(long, value_name = "NS")]
    pub(super) from_ns: Option<u64>,
    /// Latest time, in nanoseconds since the Unix epoch.
    #[arg(long, value_name = "NS")]
    pub(super) through_ns: Option<u64>,
    #[arg(long, value_name = "N")]
    pub(super) limit: Option<u32>,
    /// Go on where the `continuation` of an earlier `log` says.
    #[arg(long, value_name = "CONTINUATION")]
    pub(super) after: Option<String>,
    /// Collect the lines that are written during the next seconds, too.
    #[arg(long, conflicts_with = "file")]
    pub(super) follow: bool,
    #[arg(long, value_name = "S", requires = "follow")]
    pub(super) seconds: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(in crate::shell) enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl From<Level> for LogLevel {
    fn from(level: Level) -> Self {
        match level {
            Level::Trace => Self::Trace,
            Level::Debug => Self::Debug,
            Level::Info => Self::Info,
            Level::Warn => Self::Warn,
            Level::Error => Self::Error,
        }
    }
}

impl LogCli {
    pub(in crate::shell) const ID: &'static str = "log";

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let limit = self.limit;
        let request = ReadLogReq {
            source: self.file.then_some(LogSource::File),
            min_level: self.level.map(LogLevel::from),
            target_prefix: self.target,
            substring: self.contains,
            from_time_ns: self.from_ns,
            through_time_ns: self.through_ns,
            limit,
            continuation: self.after,
        };
        let work = if self.follow {
            let seconds = self.seconds.unwrap_or(FOLLOW_SECONDS);
            if !(1..=MAX_FOLLOW_SECONDS).contains(&seconds) {
                return Err(ShellError::Usage.into());
            }
            ObserveWork::Follow { request, seconds }
        } else {
            ObserveWork::Log(request)
        };
        plan(Self::ID, "ReadLog", limit, work)
    }
}

/// What the replies of one command say beside their lines.
#[derive(Default)]
pub(super) struct Notes {
    lost: u64,
    restarted: bool,
    truncated: bool,
    damaged: u64,
    too_long: u64,
    file_change: Option<LogFileChange>,
    /// Replies to `--follow` that the server had no room for.
    busy: u64,
    /// Why `--follow` has ended: `seconds`, `lines`, or the code of the error.
    ended: Option<&'static str>,
}

impl Notes {
    fn add(&mut self, reply: &ReadLogReply) {
        self.lost += reply.lost;
        self.restarted |= reply.restarted;
        self.truncated |= reply.truncated;
        self.damaged += reply.damaged_lines;
        self.too_long += reply.too_long_lines;
        self.file_change = reply.file_change;
    }
}

/// The ring answers with one page: its continuation leads to later lines, not
/// to more of the asked ones. The file is read on until the lines are there.
pub(super) async fn read(
    client: &SessionClient,
    db: &str,
    request: ReadLogReq,
) -> Result<Value, ShellError> {
    let notes = RefCell::new(Notes::default());
    let page = if request.source == Some(LogSource::File) {
        let wanted = request
            .limit
            .unwrap_or(ReadLogReq::DEFAULT_LIMIT)
            .min(ReadLogReq::MAX_LIMIT);
        collect(wanted, request.continuation.clone(), |missing, after| {
            let request = ReadLogReq {
                limit: Some(missing),
                continuation: after,
                ..request.clone()
            };
            let notes = &notes;
            async move {
                let reply = ask(client, db, request).await?;
                notes.borrow_mut().add(&reply);
                Ok(page_of(reply))
            }
        })
        .await?
    } else {
        let reply = ask(client, db, request).await?;
        notes.borrow_mut().add(&reply);
        page_of(reply)
    };
    project(&page.records, page.continuation, &notes.into_inner())
}

/// Collects until the time is over, the lines are too many, a request fails or
/// Ctrl+C is pressed.
pub(super) async fn follow(
    client: &SessionClient,
    db: &str,
    request: ReadLogReq,
    seconds: u32,
) -> Result<Value, ShellError> {
    let interrupted = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let ask = |request| ask(client, db, request);
    follow_until(interrupted, ask, request, seconds).await
}

/// Repeats the request after the lines it has seen and counts those that the
/// server no longer had. A line that was still being written holds back the
/// place to go on, so later lines come again: their number tells. After the
/// first reply no error hides what was collected, and a busy server is asked
/// again.
pub(super) async fn follow_until<F, Fut>(
    interrupted: impl Future<Output = ()>,
    mut ask: F,
    mut request: ReadLogReq,
    seconds: u32,
) -> Result<Value, ShellError>
where
    F: FnMut(ReadLogReq) -> Fut,
    Fut: Future<Output = Result<ReadLogReply, ShellError>>,
{
    let start = Instant::now();
    let deadline = start + Duration::from_secs(u64::from(seconds));
    let mut interrupted = pin!(interrupted);
    let mut notes = Notes::default();
    let mut lines = Vec::new();
    let mut seen = BTreeSet::new();
    let mut answered = false;
    let ended = loop {
        let newest_first = request.continuation.is_none();
        let reply = tokio::select! {
            biased;
            () = &mut interrupted => Err(ShellError::Interrupted),
            reply = timeout_at(start + LAST_REPLY, ask(request.clone())) => {
                reply.unwrap_or(Err(ShellError::Timeout))
            }
        };
        let pause = match reply {
            Ok(reply) => {
                answered = true;
                notes.add(&reply);
                if reply.restarted {
                    seen.clear();
                }
                let mut page = page_of(reply);
                if newest_first {
                    page.records.reverse();
                }
                page.records
                    .retain(|line| line.seq.is_none_or(|seq| seen.insert(seq)));
                let caught_up = page.records.is_empty() || newest_first;
                lines.append(&mut page.records);
                request.continuation = page.continuation;
                caught_up
            }
            Err(ShellError::Fault(WireFaultCode::ServerBusy)) if answered => {
                notes.busy += 1;
                true
            }
            Err(error) if answered => break error.code(),
            Err(error) => return Err(error),
        };
        if lines.len() >= MAX_FOLLOW_LINES {
            break "lines";
        }
        if Instant::now() >= deadline {
            break "seconds";
        }
        if pause {
            let next = deadline.min(Instant::now() + FOLLOW_PAUSE);
            tokio::select! {
                biased;
                () = &mut interrupted => break ShellError::Interrupted.code(),
                () = sleep_until(next) => {}
            }
        }
    };
    notes.ended = Some(ended);
    project(&lines, request.continuation, &notes)
}

async fn ask(
    client: &SessionClient,
    db: &str,
    request: ReadLogReq,
) -> Result<ReadLogReply, ShellError> {
    client
        .sdk()
        .read_log(db, request)
        .await
        .map_err(request_error)
}

fn page_of(reply: ReadLogReply) -> Page<LogRecord> {
    Page {
        records: reply.records,
        continuation: reply.continuation,
    }
}

pub(super) fn project(
    lines: &[LogRecord],
    continuation: Option<String>,
    notes: &Notes,
) -> Result<Value, ShellError> {
    let mut out = json!({
        "records": output::serialized(lines)?,
        "records_returned": lines.len().to_string(),
        "lines_lost": notes.lost.to_string(),
        "restarted": notes.restarted,
        "truncated": notes.truncated,
        "damaged_lines": notes.damaged.to_string(),
        "too_long_lines": notes.too_long.to_string(),
        "continuation": continuation.as_deref().map(output::sanitize),
    });
    if let Some(change) = notes.file_change {
        out["file_change"] = output::serialized(&change)?;
    }
    if let Some(ended) = notes.ended {
        out["ended"] = json!(ended);
        out["busy_replies"] = json!(notes.busy.to_string());
    }
    Ok(out)
}
