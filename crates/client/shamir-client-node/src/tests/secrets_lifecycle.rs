#[path = "../request_state.rs"]
mod request_state;
#[path = "../secrets.rs"]
mod secrets;

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use tokio::sync::{watch, RwLock};
use zeroize::Zeroize;

struct Probe(Arc<AtomicUsize>);

impl Zeroize for Probe {
    fn zeroize(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct StringProbe {
    value: String,
    wipes: Arc<AtomicUsize>,
}

impl Zeroize for StringProbe {
    fn zeroize(&mut self) {
        self.value.zeroize();
        self.wipes.fetch_add(1, Ordering::SeqCst);
    }
}

struct Noop;

impl Wake for Noop {
    fn wake(self: Arc<Self>) {}
}

#[test]
fn snapshot_clear_and_drop_zeroize_the_owned_value_once() {
    let wipes = Arc::new(AtomicUsize::new(0));
    let mut snapshot = secrets::Snapshot::new(Probe(Arc::clone(&wipes)));
    assert!(snapshot.get().is_some());
    snapshot.clear();
    assert!(snapshot.get().is_none());
    assert_eq!(wipes.load(Ordering::SeqCst), 1);
    drop(snapshot);
    assert_eq!(wipes.load(Ordering::SeqCst), 1);

    drop(secrets::Snapshot::new(Probe(Arc::clone(&wipes))));
    assert_eq!(wipes.load(Ordering::SeqCst), 2);
}

#[test]
fn invalid_connect_validation_drops_protected_password() {
    let wiped = Arc::new(AtomicUsize::new(0));
    let result = secrets::protect_before(Probe(Arc::clone(&wiped)), || Err::<(), _>("invalid"));
    assert!(result.is_err());
    assert_eq!(wiped.load(Ordering::SeqCst), 1);
}

#[test]
fn protected_string_secret_is_wiped_exactly_once_on_drop() {
    let wipes = Arc::new(AtomicUsize::new(0));
    let token = secrets::protect(StringProbe {
        value: "secret".to_owned(),
        wipes: Arc::clone(&wipes),
    });
    assert_eq!(token.value, "secret");
    assert_eq!(wipes.load(Ordering::SeqCst), 0);
    drop(token);
    assert_eq!(wipes.load(Ordering::SeqCst), 1);
}

#[test]
fn cancelling_request_before_admission_drops_protected_password() {
    let wiped = Arc::new(AtomicUsize::new(0));
    let password = secrets::protect(Probe(Arc::clone(&wiped)));
    let state = Arc::new(RwLock::new(Some(())));
    let guard = state.try_write().expect("exclusive admission lock");
    let (_sender, mut shutdown) = watch::channel(false);
    let mut pending = Box::pin(request_state::request(
        &state,
        &mut shutdown,
        move |_client| {
            Box::pin(async move {
                drop(password);
                Ok::<(), ()>(())
            })
        },
    ));
    let waker = Waker::from(Arc::new(Noop));
    let mut context = Context::from_waker(&waker);
    assert!(matches!(pending.as_mut().poll(&mut context), Poll::Pending));
    assert_eq!(wiped.load(Ordering::SeqCst), 0);
    drop(pending);
    assert_eq!(wiped.load(Ordering::SeqCst), 1);
    drop(guard);
}
