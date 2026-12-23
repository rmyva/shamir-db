//! Explicit interner delta sync (field-id-wire §B.2/§B.3) over the real
//! server: the ambient `interner_delta` merge is retired (the server no
//! longer attaches deltas to ordinary responses), so two clients with
//! independent field-map caches converge through `refresh_repo` — the first
//! refresh falls back to a full dump, later ones are delta refreshes fenced
//! on the cached Inc with `since = ` the completeness watermark. Covers
//! cross-client convergence, the up-to-date delta, and the monotonic
//! watermark advance.

use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::{Client, ConnectOptions};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerLauncher};

/// Fast Argon2id profile so the SCRAM handshake completes quickly.
fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn make_config(temp: &TempDir) -> Config {
    let data_dir: PathBuf = temp.path().to_path_buf();
    Config {
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        kdf_defaults: fast_kdf(),
        argon2_concurrent_max: 4,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Tcp,
            addr: "127.0.0.1:0".into(),
            profile: Some(ProfileKind::TlsExporter),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security: Default::default(),
        audit: Default::default(),
        observability: shamir_server::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup: None,
    }
}

/// Boot a server + connect TWO clients (each with an independent cache).
/// The closure receives both clients and must return them.
async fn with_two_clients<F, Fut>(f: F)
where
    F: FnOnce(Client, Client) -> Fut,
    Fut: std::future::Future<Output = (Client, Client)>,
{
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    let password = b"correct horse battery staple".to_vec();

    let launcher = ServerLauncher {
        node_mode: Default::default(),
        config: make_config(&temp),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(password.clone()),
        },
    };
    let handle = launcher.launch().await.expect("launcher boot");
    let addr = handle.first_tls_exporter_addr().expect("bound");

    let connect = || {
        let password = password.clone();
        async move {
            Client::connect(ConnectOptions {
                addr,
                server_name: "localhost".into(),
                username: "admin".into(),
                password: Zeroizing::new(password),
                accept_new_host: true,
                trusted_pin: None,
                connect_timeout: None,
                handshake_timeout: None,
                request_timeout: None,
            })
            .await
            .expect("connect")
        }
    };

    let client_a = connect().await;
    let client_b = connect().await;

    // Provision a db + repo + table so write/interner ops have a target.
    let mut mk_db = Batch::new();
    mk_db.id(1);
    mk_db.create_db("ic", ddl::create_db("ic"));
    client_a
        .execute("default", mk_db.build())
        .await
        .expect("create db");

    let mut mk_table = Batch::new();
    mk_table.id(2);
    mk_table.create_repo("mr", ddl::create_repo("main"));
    mk_table.create_table("tb", ddl::create_table("items").repo("main"));
    client_a
        .execute("ic", mk_table.build())
        .await
        .expect("create table");

    let (client_a, client_b) = f(client_a, client_b).await;

    client_a.close().await;
    client_b.close().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    handle.shutdown().await;
}

/// Core explicit sync test: A touches a new field → B learns it only via
/// `refresh_repo` (fallback full dump, then an Inc-fenced delta), never via
/// an ambient response delta.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refresh_repo_client_b_learns_a_names_without_ambient_delta() {
    with_two_clients(|client_a: Client, client_b: Client| async move {
        // Cold bootstrap (§B.2): A's op-60 dump delivers the Inc its
        // op-61 touch is fenced on.
        client_a
            .dump_repo("ic", "main")
            .await
            .expect("A bootstrap dump");
        // Client A touches "alpha" on repo "main" — server mints id.
        let mappings_a = client_a
            .touch_fields("ic", "main", &["alpha"])
            .await
            .expect("A touch alpha");
        assert_eq!(mappings_a.len(), 1);
        let alpha_id = mappings_a[0].1;
        assert!(alpha_id > 0);

        // Client B has a fresh cache (epoch=0) and does NOT know "alpha".
        assert!(
            client_b.resolve_field("ic", "main", "alpha").is_none(),
            "B must not know 'alpha' before its refresh"
        );

        // Client B's first refresh has no cached Inc, so op 60 falls back
        // to a full dump — the only path that teaches B the dictionary now
        // that the ambient delta merge is retired.
        client_b
            .refresh_repo("ic", "main")
            .await
            .expect("B first refresh");
        let b_alpha = client_b.resolve_field("ic", "main", "alpha");
        assert_eq!(
            b_alpha,
            Some(alpha_id),
            "B must learn 'alpha'={alpha_id} via refresh_repo, got {b_alpha:?}"
        );

        // Explicit delta path: A mints a second name; B refreshes again —
        // now fenced on the cached Inc with `since` = B's watermark — and
        // converges on the same id.
        let bravo_mappings = client_a
            .touch_fields("ic", "main", &["bravo"])
            .await
            .expect("A touch bravo");
        let bravo_id = bravo_mappings[0].1;
        assert!(bravo_id > alpha_id, "ids are minted monotonically");
        let fm_b = client_b.interner_cache().get_or_create("ic", "main");
        let epoch_before = fm_b.epoch();
        client_b
            .refresh_repo("ic", "main")
            .await
            .expect("B delta refresh");
        assert_eq!(
            client_b.resolve_field("ic", "main", "bravo"),
            Some(bravo_id),
            "B learns 'bravo' via the Inc-fenced delta refresh"
        );
        let epoch_after = fm_b.epoch();
        assert!(
            epoch_after >= epoch_before,
            "delta watermark must not regress: was {epoch_before}, now {epoch_after}"
        );
        assert!(
            epoch_after >= bravo_id,
            "watermark {epoch_after} must cover the learned id {bravo_id}"
        );
        // Cross-client convergence: same names resolve to the same ids on
        // both clients (no stale id survives the refresh).
        for name in ["alpha", "bravo"] {
            assert_eq!(
                client_b.resolve_field("ic", "main", name),
                client_a.resolve_field("ic", "main", name),
                "clients must converge on {name}"
            );
        }

        (client_a, client_b)
    })
    .await;
}

/// Up-to-date delta: after B refreshes and learns A's fields, a second
/// `refresh_repo` is an Inc-fenced delta with `since = W` that brings no
/// new entries — the merged cache and watermark are unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delta_refresh_is_idempotent_when_up_to_date() {
    with_two_clients(|client_a: Client, client_b: Client| async move {
        // Cold bootstrap (§B.2) before the fenced touches.
        client_a
            .dump_repo("ic", "main")
            .await
            .expect("A bootstrap dump");
        // A touches two fields.
        let beta_id = client_a
            .touch_fields("ic", "main", &["beta"])
            .await
            .expect("A touch beta")[0]
            .1;
        let gamma_id = client_a
            .touch_fields("ic", "main", &["gamma"])
            .await
            .expect("A touch gamma")[0]
            .1;

        // B learns via its first refresh (full-dump fallback).
        client_b
            .refresh_repo("ic", "main")
            .await
            .expect("B first refresh");
        assert_eq!(client_b.resolve_field("ic", "main", "beta"), Some(beta_id));
        assert_eq!(
            client_b.resolve_field("ic", "main", "gamma"),
            Some(gamma_id)
        );

        let fm_b = client_b.interner_cache().get_or_create("ic", "main");
        let len_after_first = fm_b.len();
        let epoch_after_first = fm_b.epoch();
        assert!(epoch_after_first > 0, "B watermark advanced past 0");

        // Second refresh: B is now up-to-date → the delta is empty.
        client_b
            .refresh_repo("ic", "main")
            .await
            .expect("B second refresh");
        assert_eq!(
            fm_b.len(),
            len_after_first,
            "an up-to-date delta must not change the cached entries"
        );
        assert_eq!(
            fm_b.epoch(),
            epoch_after_first,
            "an up-to-date delta must not move the watermark"
        );
        assert_eq!(client_b.resolve_field("ic", "main", "beta"), Some(beta_id));
        assert_eq!(
            client_b.resolve_field("ic", "main", "gamma"),
            Some(gamma_id)
        );

        (client_a, client_b)
    })
    .await;
}

/// Watermark advances monotonically (CAS-max): after B's first refresh its
/// watermark is past 0; A's touch of a NEW field followed by B's second,
/// Inc-fenced delta refresh surfaces the new entry and never lowers the
/// watermark.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn delta_refresh_watermark_advances_monotonically() {
    with_two_clients(|client_a: Client, client_b: Client| async move {
        // Cold bootstrap (§B.2) before the fenced touches.
        client_a
            .dump_repo("ic", "main")
            .await
            .expect("A bootstrap dump");
        let deac_1_id = client_a
            .touch_fields("ic", "main", &["deac_1"])
            .await
            .expect("A touch deac_1")[0]
            .1;

        // B learns through the explicit refresh path.
        client_b
            .refresh_repo("ic", "main")
            .await
            .expect("B refresh 1");
        assert_eq!(
            client_b.resolve_field("ic", "main", "deac_1"),
            Some(deac_1_id)
        );
        let fm_b = client_b.interner_cache().get_or_create("ic", "main");
        let epoch_after_first = fm_b.epoch();
        assert!(
            epoch_after_first > 0,
            "B watermark must advance past 0 after learning"
        );

        // A touches a NEW field.
        let deac_2_id = client_a
            .touch_fields("ic", "main", &["deac_2"])
            .await
            .expect("A touch deac_2")[0]
            .1;

        // B refreshes again — must learn deac_2 (delta) and never regress
        // its watermark.
        client_b
            .refresh_repo("ic", "main")
            .await
            .expect("B refresh 2");
        assert_eq!(
            client_b.resolve_field("ic", "main", "deac_2"),
            Some(deac_2_id),
            "B must learn deac_2 via the second (fenced delta) refresh"
        );
        assert_eq!(
            client_b.resolve_field("ic", "main", "deac_1"),
            Some(deac_1_id),
            "earlier id stays bound (no stale id after refresh)"
        );
        let epoch_after_second = fm_b.epoch();
        assert!(
            epoch_after_second >= epoch_after_first,
            "B watermark must not regress: was {epoch_after_first}, now {epoch_after_second}"
        );
        assert!(
            epoch_after_second >= deac_2_id,
            "B watermark {epoch_after_second} must cover the new id {deac_2_id}"
        );
        assert_eq!(
            client_b.resolve_field("ic", "main", "deac_2"),
            client_a.resolve_field("ic", "main", "deac_2"),
            "clients converge on deac_2"
        );

        (client_a, client_b)
    })
    .await;
}
