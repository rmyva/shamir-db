//! `sub_id` on the shared bridge log lines (report #2702): the `sub_bridge`
//! span is created once at task start, so after a `warn → debug` raise a
//! span-only record loses its correlation; the lines carry `sub_id` as an
//! EVENT field instead, captured here through a formatted writer.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::reload;

use crate::subscriptions::bridge::{log_bridge_exit, log_journal_delivery};

struct LogCapture(Arc<Mutex<Vec<u8>>>);

impl Write for LogCapture {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Static regression for report #2702 across EVERY event site in
/// `bridge.rs`: after a `warn → debug` raise the `sub_bridge` span stays
/// disabled, so a span-only record loses its correlation — each event macro
/// must carry `sub_id` as its own first EVENT field.
#[test]
fn every_bridge_event_macro_opens_with_sub_id() {
    let source = include_str!("../../core/bridge.rs");
    let mut sites = 0;
    for level in ["trace", "debug", "info", "warn", "error", "event"] {
        for chunk in source.split(format!("tracing::{level}!(").as_str()).skip(1) {
            sites += 1;
            // The generic `event!` takes the level as its first argument.
            let rest = if level == "event" {
                chunk
                    .split_once(',')
                    .expect("event! carries a level argument")
                    .1
            } else {
                chunk
            };
            let first = rest.split(',').next().unwrap().trim();
            assert_eq!(
                first, "sub_id",
                "tracing::{level}! does not start with the sub_id field (first field: `{first}`)"
            );
        }
    }
    assert!(
        sites >= 25,
        "guard must cover every event site, got {sites}"
    );
}

/// The span is created under a WARN-only filter (INFO disabled), the level
/// is raised to DEBUG through the SAME subscriber, and both shared lines are
/// emitted through the cloned (still disabled) span: the explicit `sub_id`
/// field must appear in each formatted record anyway.
#[test]
fn delivery_and_exit_lines_carry_sub_id_after_level_raise() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let (filter, handle) = reload::Layer::new(LevelFilter::WARN);
    let writer = Arc::clone(&captured);
    let subscriber = tracing_subscriber::registry().with(filter).with(
        tracing_subscriber::fmt::layer()
            .without_time()
            .with_ansi(false)
            .with_writer(move || LogCapture(Arc::clone(&writer))),
    );

    tracing::subscriber::with_default(subscriber, || {
        // Created while INFO is disabled — the exact state a `warn`-era
        // subscription task carries.
        let span = tracing::info_span!("sub_bridge", sub_id = 7_u64);
        // The raise must not retroactively activate the cloned span.
        handle.reload(LevelFilter::DEBUG).expect("level reload");
        span.in_scope(|| {
            log_journal_delivery(7, "main", 42, 3);
            log_bridge_exit(7, 11, 500);
        });
    });

    let text = String::from_utf8(captured.lock().unwrap().clone()).unwrap();
    let delivery = text
        .lines()
        .find(|line| line.contains("delivering journal event"))
        .expect("delivery line was emitted at DEBUG after the raise");
    assert!(delivery.contains("sub_id=7"), "{delivery}");
    assert!(delivery.contains("repo=main"), "{delivery}");
    assert!(delivery.contains("commit_version=42"), "{delivery}");
    let exit = text
        .lines()
        .find(|line| line.contains("bridge exited"))
        .expect("exit line was emitted at INFO");
    assert!(exit.contains("sub_id=7"), "{exit}");
    assert!(exit.contains("delivered_frames=11"), "{exit}");
}
