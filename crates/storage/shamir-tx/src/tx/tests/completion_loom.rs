use loom::sync::Arc;
use loom::thread;

use crate::completion_tracker::{CompletionTracker, State};

/// Every interleaving with up to two preemptions; without a bound the run
/// outlasts the time limit of a test.
fn model(run: impl Fn() + Sync + Send + 'static) {
    let mut builder = loom::model::Builder::new();
    builder.preemption_bound = Some(2);
    builder.check(run);
}

/// Two versions settled at once, in either order, leave no gap behind: the
/// watermark reaches the higher one. Loom interleaves the tracker's atomics
/// and stand-ins for the bucket locks of the version map.
#[test]
fn loom_model_watermark_passes_both_versions() {
    model(|| {
        let tracker = Arc::new(CompletionTracker::new());
        let other = Arc::clone(&tracker);
        let second = thread::spawn(move || other.mark(2, State::Aborted));
        tracker.mark(1, State::Materialized);
        second.join().unwrap();

        assert_eq!(tracker.watermark(), 2);
    });
}

/// The watermark never passes a version that is still open.
#[test]
fn loom_model_watermark_stops_below_open_version() {
    model(|| {
        let tracker = Arc::new(CompletionTracker::new());
        let other = Arc::clone(&tracker);
        let third = thread::spawn(move || other.mark(3, State::Materialized));
        tracker.mark(1, State::Materialized);
        third.join().unwrap();

        assert_eq!(tracker.watermark(), 1);
    });
}
