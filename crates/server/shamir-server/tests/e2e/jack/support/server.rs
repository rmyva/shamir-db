//! A server with the listener on, set up as an operator does it. The guide
//! (`docs/guide-docs/guide/mcp-jack.md`) reads the key to pin in the log; here it
//! comes from the command, and the log has to say the same.

use std::net::SocketAddr;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use shamir_connect::common::crypto::sha256;
use shamir_server_security::jack_key_id;
use shamir_test_diag::FlakeGuard;

use super::operator::Operator;
use super::program::{Program, Site, ADMIN};
use super::Caller;

/// Before the runner ends a test that hangs.
const WATCHDOG: Duration = Duration::from_secs(150);

/// How the command `jack-public-key` prints the key in the form callers pin.
const PIN_LINE: &str = "public key (base64url): ";

/// A login key of its own for each name.
pub(in crate::jack) fn seed_of(name: &str) -> [u8; 32] {
    sha256(name.as_bytes())
}

pub(in crate::jack) struct JackServer {
    pub(in crate::jack) operator: Operator,
    /// The administrator with a login key, over mcp-jack.
    pub(in crate::jack) root: Caller,
    pub(in crate::jack) guard: FlakeGuard,
    program: Program,
    files: Files,
}

/// What a stopped server leaves.
pub(in crate::jack) struct Stopped {
    guard: FlakeGuard,
    files: Files,
}

struct Files {
    site: Site,
    /// What the callers pin.
    answer_key: [u8; 32],
}

impl JackServer {
    /// A server with the database `app`, its repository `main` and `tables`.
    pub(in crate::jack) async fn start(test: &str, tables: &[&str]) -> Self {
        Self::start_with(test, tables, &[]).await
    }

    /// The same with `settings` of the listener beside the necessary ones.
    pub(in crate::jack) async fn start_with(
        test: &str,
        tables: &[&str],
        settings: &[&str],
    ) -> Self {
        let server = Self::switch_on(test, settings).await;
        server.operator.create_app(tables).await;
        server.guard.mark("the database is there");
        server
    }

    /// A server that ran without the listener, and then has it switched on.
    pub(in crate::jack) async fn switch_on(test: &str, settings: &[&str]) -> Self {
        let guard = FlakeGuard::with_watchdog(test, WATCHDOG);
        let mut site = Site::new();
        let program = site.start().await;
        assert!(program.jack.is_none(), "nobody switched the listener on");
        guard.mark("ran without the listener");
        // The command works on a stopped server only. On Windows an open file can
        // refuse it before the lock of the server does.
        let refused = site.command("jack-public-key").await.unwrap_err();
        assert!(
            cfg!(windows) || refused.contains("server appears to be running"),
            "{refused}"
        );
        program.stop().await;

        site.enable_jack(settings);
        site.command("check").await.expect("the settings are right");
        let answer_key = answer_key(&site).await;
        guard.mark("the listener is configured");
        let files = Files { site, answer_key };
        let stopped = Stopped { guard, files };
        let (guard, files, program, operator) = stopped.run().await;
        operator.enroll(ADMIN, seed_of(ADMIN)).await;
        Self::assemble(guard, files, program, operator)
    }

    fn assemble(guard: FlakeGuard, files: Files, program: Program, operator: Operator) -> Self {
        let root = Caller::new(address(&program), seed_of(ADMIN), files.answer_key);
        Self {
            operator,
            root,
            guard,
            program,
            files,
        }
    }

    /// Whoever holds the login key `seed`.
    pub(in crate::jack) fn caller(&self, seed: [u8; 32]) -> Caller {
        self.caller_who_pins(seed, self.files.answer_key)
    }

    pub(in crate::jack) fn caller_who_pins(&self, seed: [u8; 32], server_key: [u8; 32]) -> Caller {
        Caller::new(address(&self.program), seed, server_key)
    }

    /// An account with one login key, and its `kid`.
    pub(in crate::jack) async fn agent(&self, name: &str) -> (Caller, String) {
        self.operator.create_user(name).await;
        let kid = self.operator.enroll(name, seed_of(name)).await;
        (self.caller(seed_of(name)), kid)
    }

    /// End the server, whatever it does.
    pub(in crate::jack) async fn stop(self) -> Stopped {
        self.operator.log_out().await;
        self.program.stop().await;
        self.guard.mark("stopped");
        Stopped {
            guard: self.guard,
            files: self.files,
        }
    }
}

impl Stopped {
    /// The server again, over the same files.
    pub(in crate::jack) async fn start(self) -> JackServer {
        assert_eq!(
            answer_key(&self.files.site).await,
            self.files.answer_key,
            "the callers have to pin another key"
        );
        let (guard, files, program, operator) = self.run().await;
        JackServer::assemble(guard, files, program, operator)
    }

    async fn run(self) -> (FlakeGuard, Files, Program, Operator) {
        let Self { guard, mut files } = self;
        let program = files.site.start().await;
        guard.mark("runs with the listener");
        guard.note("listener", format!("{:?}", program.jack));
        let told = program.jack.as_ref().expect("the listener is bound");
        assert_eq!(told.answer_key, URL_SAFE_NO_PAD.encode(files.answer_key));
        assert_eq!(told.answer_key_id, jack_key_id(&files.answer_key));
        let operator = Operator::log_in(program.tcp).await;
        guard.mark("the administrator is logged in");
        (guard, files, program, operator)
    }
}

fn address(program: &Program) -> SocketAddr {
    program.jack.as_ref().expect("the listener is bound").addr
}

/// The key that signs the answers, as the operator reads it to give it away.
async fn answer_key(site: &Site) -> [u8; 32] {
    let printed = site.command("jack-public-key").await;
    let printed = printed.expect("the key of the answers");
    let key = printed
        .lines()
        .find_map(|line| line.strip_prefix(PIN_LINE))
        .unwrap_or_else(|| panic!("no key in: {printed}"));
    let key = URL_SAFE_NO_PAD.decode(key).expect("base64url");
    key.try_into().expect("32 bytes")
}
