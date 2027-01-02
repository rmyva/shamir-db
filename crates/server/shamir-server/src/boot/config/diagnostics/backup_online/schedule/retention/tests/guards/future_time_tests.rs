use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::Layer;

use super::super::fixture::{copy_with_payload, private_root, retain, OWNER};

#[derive(Default)]
struct Captured {
    message: Option<String>,
    names: Option<String>,
}

impl Visit for Captured {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.record(field.name(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.record(field.name(), value.to_owned());
    }
}

impl Captured {
    fn record(&mut self, field: &str, value: String) {
        match field {
            "message" => self.message = Some(value),
            "names" => self.names = Some(value),
            _ => {}
        }
    }
}

struct WarnCapture {
    warnings: Arc<Mutex<Vec<Captured>>>,
}

impl<S: Subscriber> Layer<S> for WarnCapture {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        if *event.metadata().level() == Level::WARN {
            let mut capture = Captured::default();
            event.record(&mut capture);
            self.warnings.lock().expect("warnings lock").push(capture);
        }
    }
}

#[test]
fn future_copies_are_not_counted_or_deleted_while_past_surplus_is() {
    let (_temp, root) = private_root();
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("after epoch")
        .as_nanos();
    let future_ns = now_ns + 365 * 86_400 * 1_000_000_000u128;

    let mut future = Vec::new();
    for i in 0..7u128 {
        let name = format!("20300101_00000{i}");
        future.push(copy_with_payload(
            &root,
            &name,
            future_ns + i,
            Some(OWNER),
            b"",
        ));
    }
    let oldest_past = copy_with_payload(
        &root,
        "20200101_000001",
        now_ns - 3_000_000_000,
        Some(OWNER),
        b"",
    );
    let kept_past = [
        copy_with_payload(
            &root,
            "20200101_000002",
            now_ns - 2_000_000_000,
            Some(OWNER),
            b"",
        ),
        copy_with_payload(
            &root,
            "20200101_000003",
            now_ns - 1_000_000_000,
            Some(OWNER),
            b"",
        ),
    ];
    let fresh = copy_with_payload(&root, "20200101_000004", now_ns, None, b"");

    let warnings = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(WarnCapture {
        warnings: Arc::clone(&warnings),
    });
    let outcome = tracing::subscriber::with_default(subscriber, || retain(&root, &fresh, 3));

    assert_eq!(outcome.deleted, 1);
    assert_eq!(outcome.failed, 0);
    assert!(!oldest_past.exists());
    for copy in &kept_past {
        assert!(copy.exists(), "kept past copy {copy:?}");
    }
    assert!(fresh.exists());
    for copy in &future {
        assert!(copy.exists(), "future copy {copy:?}");
    }

    let warnings = warnings.lock().expect("warnings lock");
    assert_eq!(warnings.len(), 1);
    let warning = &warnings[0];
    assert_eq!(
        warning.message.as_deref(),
        Some("scheduled backup retention left copies with a future manifest time untouched")
    );
    let names = warning.names.as_deref().expect("names field");
    for copy in &future {
        let name = copy
            .file_name()
            .expect("future name")
            .to_string_lossy()
            .into_owned();
        assert_eq!(names.matches(&name).count(), 1, "{name} in {names}");
    }
}
