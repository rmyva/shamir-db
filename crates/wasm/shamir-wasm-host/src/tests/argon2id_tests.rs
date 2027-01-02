use crate::builtin::{call_argon2id_with, map_argon2_join_error, wait_for_pending_waiters};
use crate::{FnBatch, FnCtx, FunctionError, FunctionRegistry, Params};
use argon2::{Algorithm, Argon2, Params as Argon2Params, Version};
use shamir_funclib::crypto::{
    acquire_argon2id_permit, try_acquire_argon2id_permit, ARGON2ID_CONCURRENCY_CAP,
};
use shamir_types::types::value::QueryValue;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

#[tokio::test]
async fn argon2_join_errors_distinguish_panics_and_cancellation() {
    let string_panic =
        tokio::task::spawn_blocking(|| std::panic::panic_any(String::from("specific panic")))
            .await
            .unwrap_err();
    let non_string_panic = tokio::task::spawn_blocking(|| std::panic::panic_any(42_u32))
        .await
        .unwrap_err();
    let task = tokio::spawn(std::future::pending::<()>());
    task.abort();
    let cancelled = task.await.unwrap_err();
    assert!(
        matches!(map_argon2_join_error(string_panic), FunctionError::Compute(message) if message.contains("argon2id") && message.contains("specific panic"))
    );
    assert!(
        matches!(map_argon2_join_error(non_string_panic), FunctionError::Compute(message) if message.contains("argon2id") && message.contains("non-string panic payload"))
    );
    assert!(matches!(
        map_argon2_join_error(cancelled),
        FunctionError::Cancelled
    ));
}

fn params(password: &[u8], salt: &[u8]) -> Params {
    let mut p = Params::new();
    p.set("password", QueryValue::Bin(password.to_vec()));
    p.set("salt", QueryValue::Bin(salt.to_vec()));
    p
}

/// Independent Argon2id reference using the function's documented defaults
/// (memory 19456 KiB, time 2, parallelism 1, length 32).
fn reference(password: &[u8], salt: &[u8]) -> Vec<u8> {
    let cfg = Argon2Params::new(19_456, 2, 1, Some(32)).unwrap();
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, cfg);
    let mut out = vec![0u8; 32];
    argon.hash_password_into(password, salt, &mut out).unwrap();
    out
}

#[tokio::test]
async fn argon2id_matches_reference_and_is_deterministic() {
    let reg = FunctionRegistry::with_builtins();
    let (ctx, batch) = (FnCtx::new(), FnBatch::new());
    let p = params(b"correct horse battery staple", b"0123456789abcdef");

    let out = reg.invoke("argon2id", &ctx, &batch, &p).await.unwrap();
    let bytes = match out {
        QueryValue::Bin(b) => b,
        other => panic!("expected Bin, got {other:?}"),
    };
    assert_eq!(bytes.len(), 32);
    assert_eq!(
        bytes,
        reference(b"correct horse battery staple", b"0123456789abcdef")
    );

    // Same inputs → same digest.
    let again = reg.invoke("argon2id", &ctx, &batch, &p).await.unwrap();
    assert_eq!(QueryValue::Bin(bytes), again);
}

#[tokio::test]
async fn argon2id_honours_custom_params() {
    let reg = FunctionRegistry::with_builtins();
    let mut p = params(b"pw", b"0123456789abcdef");
    p.set("length", QueryValue::Int(64));
    let out = reg
        .invoke("argon2id", &FnCtx::new(), &FnBatch::new(), &p)
        .await
        .unwrap();
    match out {
        QueryValue::Bin(b) => assert_eq!(b.len(), 64),
        other => panic!("expected Bin, got {other:?}"),
    }
}

#[tokio::test]
async fn argon2id_rejects_short_salt() {
    let reg = FunctionRegistry::with_builtins();
    let p = params(b"pw", b"short"); // < 8 bytes → Argon2 rejects
    let err = reg
        .invoke("argon2id", &FnCtx::new(), &FnBatch::new(), &p)
        .await
        .unwrap_err();
    assert!(matches!(err, FunctionError::Compute(_)), "got {err:?}");
}

#[tokio::test]
async fn argon2id_missing_param_is_error() {
    let reg = FunctionRegistry::with_builtins();
    let mut p = Params::new();
    p.set("password", QueryValue::Bin(b"pw".to_vec())); // no salt
    let err = reg
        .invoke("argon2id", &FnCtx::new(), &FnBatch::new(), &p)
        .await
        .unwrap_err();
    assert!(
        matches!(err, FunctionError::MissingParam(ref k) if k == "salt"),
        "got {err:?}"
    );
}

/// The KDF must run OFF the async worker thread. On a single-worker runtime
/// a separately-spawned task can only make progress while the worker is
/// free — which happens iff `argon2id` yields it by offloading to
/// `spawn_blocking`. If the hash ran inline on the worker, the spawned task
/// could not have run before `invoke` returned, and the flag would be unset.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn argon2id_does_not_block_the_async_worker() {
    let reg = FunctionRegistry::with_builtins();
    let ran = Arc::new(AtomicBool::new(false));
    let ran2 = ran.clone();

    let ticker = tokio::spawn(async move {
        ran2.store(true, Ordering::SeqCst);
    });

    let p = params(b"pw", b"0123456789abcdef");
    reg.invoke("argon2id", &FnCtx::new(), &FnBatch::new(), &p)
        .await
        .unwrap();

    assert!(
        ran.load(Ordering::SeqCst),
        "argon2id must offload to spawn_blocking and free the async worker"
    );
    ticker.await.unwrap();
}

fn small_params() -> Params {
    let mut p = Params::new();
    p.set("password", QueryValue::Bin(b"pw".to_vec()));
    p.set("salt", QueryValue::Bin(b"0123456789abcdef".to_vec()));
    p.set("memory_kb", QueryValue::Int(8));
    p.set("time", QueryValue::Int(1));
    p.set("parallelism", QueryValue::Int(1));
    p.set("length", QueryValue::Int(8));
    p
}

fn small_args() -> Vec<QueryValue> {
    vec![
        QueryValue::Bin(b"pw".to_vec()),
        QueryValue::Bin(b"0123456789abcdef".to_vec()),
        QueryValue::Int(8),
        QueryValue::Int(1),
        QueryValue::Int(1),
        QueryValue::Int(8),
    ]
}

#[test]
fn queued_argon2id_calls_leave_blocking_pool_free_and_refuse_busy() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let held: Vec<_> = (0..ARGON2ID_CONCURRENCY_CAP)
            .map(|_| try_acquire_argon2id_permit().expect("free argon2id place"))
            .collect();
        assert_eq!(held.len(), ARGON2ID_CONCURRENCY_CAP as usize);

        let reg = Arc::new(FunctionRegistry::with_builtins());
        let small = small_params();

        let mut pending = Vec::new();
        for _ in 0..32 {
            let reg = Arc::clone(&reg);
            let small = small.clone();
            pending.push(tokio::spawn(async move {
                reg.invoke("argon2id", &FnCtx::new(), &FnBatch::new(), &small)
                    .await
            }));
        }
        wait_for_pending_waiters(32).await;

        let unrelated = tokio::task::spawn_blocking(|| 42_u32).await.unwrap();
        assert_eq!(unrelated, 42);

        for task in &pending {
            task.abort();
        }
        for task in pending {
            let err = task.await.unwrap_err();
            assert!(err.is_cancelled(), "got {err:?}");
        }

        let expired_ctx = FnCtx::new().with_http_deadline(Some(tokio::time::Instant::now()));
        let mut expired = Vec::new();
        for _ in 0..32 {
            let reg = Arc::clone(&reg);
            let ctx = expired_ctx.clone();
            let small = small.clone();
            expired.push(tokio::spawn(async move {
                reg.invoke("argon2id", &ctx, &FnBatch::new(), &small).await
            }));
        }
        for task in expired {
            let err = task
                .await
                .unwrap()
                .expect_err("gate is full and the call deadline has passed");
            assert!(matches!(err, FunctionError::Busy(_)), "got {err:?}");
            assert_eq!(err.code(), Some("server_busy"));
        }

        drop(held);
    });
}

#[test]
fn running_argon2id_places_do_not_starve_unrelated_spawn_blocking() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(17)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let held: Vec<_> = (0..ARGON2ID_CONCURRENCY_CAP - 1)
            .map(|_| try_acquire_argon2id_permit().expect("free argon2id place"))
            .collect();
        assert_eq!(held.len(), (ARGON2ID_CONCURRENCY_CAP - 1) as usize);

        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

        let sixteenth = tokio::spawn(async move {
            call_argon2id_with(small_args(), Duration::ZERO, move |_args, permit| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                drop(permit);
                Ok(QueryValue::Bin(vec![0; 8]))
            })
            .await
        });
        entered_rx.recv().unwrap();

        let mut waiters = Vec::new();
        for _ in 0..32 {
            waiters.push(tokio::spawn(call_argon2id_with(
                small_args(),
                Duration::from_secs(30),
                |_args, permit| {
                    drop(permit);
                    Ok(QueryValue::Bin(vec![1; 8]))
                },
            )));
        }
        wait_for_pending_waiters(32).await;

        let unrelated = tokio::task::spawn_blocking(|| 99_u32).await.unwrap();
        assert_eq!(unrelated, 99);

        release_tx.send(()).unwrap();
        sixteenth.await.unwrap().unwrap();

        drop(held);

        for waiter in waiters {
            let out = waiter.await.unwrap().unwrap();
            assert!(matches!(out, QueryValue::Bin(_)), "got {out:?}");
        }

        let mut all: Vec<_> = Vec::new();
        for _ in 0..ARGON2ID_CONCURRENCY_CAP {
            all.push(acquire_argon2id_permit().await);
        }
        assert!(try_acquire_argon2id_permit().is_none());
        drop(all);
    });
}

#[tokio::test(start_paused = true)]
async fn abandoned_waiter_never_starts_and_timeout_returns_busy() {
    let held: Vec<_> = (0..ARGON2ID_CONCURRENCY_CAP)
        .map(|_| try_acquire_argon2id_permit().expect("free argon2id place"))
        .collect();
    let mut held = held;

    let started = Arc::new(AtomicUsize::new(0));
    let started_first = Arc::clone(&started);
    let handle = tokio::spawn(call_argon2id_with(
        small_args(),
        Duration::from_secs(5),
        move |_, permit| {
            started_first.fetch_add(1, Ordering::SeqCst);
            drop(permit);
            Ok(QueryValue::Bin(vec![]))
        },
    ));
    wait_for_pending_waiters(1).await;
    handle.abort();
    let _ = handle.await;

    let freed = held.pop().expect("a held permit");
    drop(freed);
    tokio::task::yield_now().await;
    assert_eq!(started.load(Ordering::SeqCst), 0);

    held.push(acquire_argon2id_permit().await);
    assert_eq!(held.len(), ARGON2ID_CONCURRENCY_CAP as usize);

    let started_second = Arc::clone(&started);
    let handle = tokio::spawn(call_argon2id_with(
        small_args(),
        Duration::from_secs(5),
        move |_, permit| {
            started_second.fetch_add(1, Ordering::SeqCst);
            drop(permit);
            Ok(QueryValue::Bin(vec![]))
        },
    ));
    wait_for_pending_waiters(1).await;
    tokio::time::advance(Duration::from_secs(5)).await;
    let err = handle.await.unwrap().expect_err("wait timed out");
    assert!(matches!(err, FunctionError::Busy(_)), "got {err:?}");
    assert_eq!(err.code(), Some("server_busy"));
    assert_eq!(started.load(Ordering::SeqCst), 0);

    drop(held);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_caller_holds_permit_until_computation_ends() {
    let mut held: Vec<_> = (0..ARGON2ID_CONCURRENCY_CAP - 1)
        .map(|_| try_acquire_argon2id_permit().expect("free argon2id place"))
        .collect();

    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

    let handle = tokio::spawn(call_argon2id_with(
        small_args(),
        Duration::ZERO,
        move |_, permit| {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
            drop(permit);
            Ok(QueryValue::Bin(vec![0; 8]))
        },
    ));
    entered_rx.recv().unwrap();

    handle.abort();
    let _ = handle.await;
    tokio::task::yield_now().await;
    assert!(
        try_acquire_argon2id_permit().is_none(),
        "the permit must stay held while the blocking computation runs"
    );

    release_tx.send(()).unwrap();
    drop(held);
    held = Vec::new();
    for _ in 0..ARGON2ID_CONCURRENCY_CAP {
        held.push(acquire_argon2id_permit().await);
    }
    assert!(try_acquire_argon2id_permit().is_none());
    drop(held);
}

#[test]
fn abandoned_queued_blocking_job_never_starts_and_returns_permit() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (blocker_entered_tx, blocker_entered_rx) = std::sync::mpsc::channel::<()>();
        let (blocker_release_tx, blocker_release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || {
            let _ = blocker_entered_tx.send(());
            let _ = blocker_release_rx.recv();
        });
        blocker_entered_rx.recv().unwrap();

        let started = Arc::new(AtomicUsize::new(0));
        let started_in_work = Arc::clone(&started);
        let mut fut = Box::pin(call_argon2id_with(
            Vec::new(),
            Duration::ZERO,
            move |_args, job_permit| {
                started_in_work.fetch_add(1, Ordering::SeqCst);
                drop(job_permit);
                Ok(QueryValue::Bin(vec![0; 8]))
            },
        ));

        let first_poll = std::future::poll_fn(|cx| Poll::Ready(fut.as_mut().poll(cx))).await;
        assert!(
            first_poll.is_pending(),
            "blocking job must be queued behind blocker"
        );

        drop(fut);

        blocker_release_tx.send(()).unwrap();
        blocker.await.unwrap();

        tokio::task::spawn_blocking(|| ()).await.unwrap();
        assert_eq!(
            started.load(Ordering::SeqCst),
            0,
            "abandoned queued computation must never start"
        );

        let all: Vec<_> = (0..ARGON2ID_CONCURRENCY_CAP)
            .map(|_| try_acquire_argon2id_permit().expect("permit must be returned"))
            .collect();
        assert!(try_acquire_argon2id_permit().is_none());
        drop(all);
    });
}
