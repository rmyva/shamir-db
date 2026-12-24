use crate::model::runtime::reader_drain_gate::ReaderDrainGate;
use futures::FutureExt;
use loom::sync::atomic::{AtomicBool, Ordering};
use loom::sync::Arc;
use loom::thread;

/// A reader that got a guard finishes its read before the drain returns.
/// The sample is taken at the return, not after `join`, which would wait for
/// the reader anyway.
#[test]
fn loom_model_drain_returns_only_after_admitted_reader() {
    loom::model(|| {
        let gate = ReaderDrainGate::new();
        let read = Arc::new(AtomicBool::new(false));
        let reader_gate = gate.clone();
        let reader_read = Arc::clone(&read);
        let reader = thread::spawn(move || match reader_gate.enter() {
            Some(guard) => {
                reader_read.store(true, Ordering::Relaxed);
                drop(guard);
                true
            }
            None => false,
        });

        let dropper = gate.begin_drop();
        dropper
            .wait_for_drain()
            .now_or_never()
            .expect("the loom wait spins and never pends");
        let at_return = read.load(Ordering::Relaxed);
        let admitted = reader.join().unwrap();

        assert!(
            !admitted || at_return,
            "the drain passed an admitted reader"
        );
    });
}

/// A dropped DROP guard lets readers in again.
#[test]
fn loom_model_gate_reopens_after_drop_guard() {
    loom::model(|| {
        let gate = ReaderDrainGate::new();
        let reader_gate = gate.clone();
        let reader = thread::spawn(move || drop(reader_gate.enter()));
        drop(gate.begin_drop());
        reader.join().unwrap();
        assert!(gate.enter().is_some());
    });
}
