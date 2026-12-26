use std::time::Duration;

use napi::bindgen_prelude::*;

use shamir_client as core;

use crate::client::{from_core, ReconnectState, ShamirClient};
use crate::connect_variants::{
    browser_trust, ReconnectLocalOptions, ReconnectOptions, ReconnectPlainOptions,
    ReconnectWsBrowserOptions,
};
use crate::{
    bounded, checked_port, handshake_budget, infra_error, millis, run_request, unresolved_addr,
};

/// What is reconnected: a live client, or a state exported from one.
pub(crate) enum Source<'a> {
    Client(&'a ShamirClient),
    State(&'a ReconnectState),
}

impl Source<'_> {
    fn configured_timeout(&self) -> Option<Duration> {
        match self {
            Source::Client(client) => client.configured_timeout(),
            Source::State(state) => state.request_timeout,
        }
    }
}

enum Dial {
    Tls(core::ReconnectOptions),
    Ws(core::ReconnectOptions),
    Quic(core::ReconnectOptions),
    Plain(core::ReconnectOptions),
    WsBrowser(core::ReconnectOptions, core::WssTrust),
    Local(core::ReconnectLocalOptions),
}

impl Dial {
    fn set_addr(&mut self, addr: std::net::SocketAddr) {
        match self {
            Dial::Tls(o) | Dial::Ws(o) | Dial::Quic(o) | Dial::Plain(o) | Dial::WsBrowser(o, _) => {
                o.addr = addr
            }
            Dial::Local(_) => {}
        }
    }
}

struct Plan {
    /// Resolved inside `budget`, which DNS and the reconnect share.
    host: Option<(String, u16)>,
    budget: Option<Duration>,
    request_timeout: Option<Duration>,
    dial: Dial,
}

/// `attempt!(plan, target)`: the reconnect of `target`, a core client or state.
macro_rules! attempt {
    ($plan:expr, $target:expr) => {{
        let Plan {
            host,
            budget,
            mut dial,
            ..
        } = $plan;
        let reconnected = async move {
            if let Some((host, port)) = host {
                dial.set_addr(core::resolve_host(&host, port).await?);
            }
            match dial {
                Dial::Tls(opts) => $target.reconnect(opts).await,
                Dial::Ws(opts) => $target.reconnect_ws(opts).await,
                Dial::Quic(opts) => $target.reconnect_quic(opts).await,
                Dial::Plain(opts) => $target.reconnect_plain(opts).await,
                Dial::WsBrowser(opts, trust) => $target.reconnect_ws_browser(opts, trust).await,
                Dial::Local(opts) => $target.reconnect_local(opts).await,
            }
        };
        bounded(budget, "reconnect", reconnected).await
    }};
}

/// Run one reconnect. Closing a live client while its reconnect is in flight
/// cancels it like any other request.
fn spawn<'env>(
    env: &'env Env,
    source: Source<'_>,
    plan: Plan,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let request_timeout = plan.request_timeout;
    match source {
        Source::Client(client) => {
            let (state, mut shutdown, _, _) = client.request_parts();
            env.spawn_future(async move {
                let lost = core::LostOutcome::Unknown;
                let next = run_request(&state, &mut shutdown, None, None, lost, move |client| {
                    Box::pin(async move { attempt!(plan, client) })
                })
                .await?
                .map_err(infra_error)?;
                Ok(from_core(next, request_timeout))
            })
        }
        Source::State(exported) => {
            let exported = exported.inner.clone();
            env.spawn_future(async move {
                let next = attempt!(plan, exported).map_err(infra_error)?;
                Ok(from_core(next, request_timeout))
            })
        }
    }
}

/// The plan of a reconnect to a host; the core waits without a deadline of its
/// own, `budget` bounds DNS and the reconnect together.
fn to_host(
    source: &Source<'_>,
    opts: ReconnectOptions,
    dial: impl FnOnce(core::ReconnectOptions) -> Dial,
) -> Result<Plan> {
    let port = checked_port(opts.port)?;
    let request_timeout = millis(opts.request_timeout_ms).or(source.configured_timeout());
    Ok(Plan {
        host: Some((opts.host, port)),
        budget: handshake_budget(millis(opts.handshake_timeout_ms)),
        request_timeout,
        dial: dial({
            let mut new_options = core::ReconnectOptions::new(unresolved_addr(), opts.server_name);
            new_options.connect_timeout = millis(opts.connect_timeout_ms);
            new_options.handshake_timeout = Some(Duration::ZERO);
            new_options.request_timeout = request_timeout;
            new_options
        }),
    })
}

/// `reconnect` of a client or state.
pub(crate) fn reconnect<'env>(
    env: &'env Env,
    source: Source<'_>,
    opts: ReconnectOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let plan = to_host(&source, opts, Dial::Tls)?;
    spawn(env, source, plan)
}

/// `reconnectWs` of a client or state.
pub(crate) fn reconnect_ws<'env>(
    env: &'env Env,
    source: Source<'_>,
    opts: ReconnectOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let plan = to_host(&source, opts, Dial::Ws)?;
    spawn(env, source, plan)
}

/// `reconnectQuic` of a client or state.
pub(crate) fn reconnect_quic<'env>(
    env: &'env Env,
    source: Source<'_>,
    opts: ReconnectOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let plan = to_host(&source, opts, Dial::Quic)?;
    spawn(env, source, plan)
}

/// `reconnectPlain` of a client or state.
pub(crate) fn reconnect_plain<'env>(
    env: &'env Env,
    source: Source<'_>,
    opts: ReconnectPlainOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let opts = ReconnectOptions {
        host: opts.host,
        port: opts.port,
        // Plain TCP has no TLS, so the core ignores the server name.
        server_name: String::new(),
        connect_timeout_ms: opts.connect_timeout_ms,
        handshake_timeout_ms: opts.handshake_timeout_ms,
        request_timeout_ms: opts.request_timeout_ms,
    };
    let plan = to_host(&source, opts, Dial::Plain)?;
    spawn(env, source, plan)
}

/// `reconnectWsBrowser` of a client or state.
pub(crate) fn reconnect_ws_browser<'env>(
    env: &'env Env,
    source: Source<'_>,
    opts: ReconnectWsBrowserOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let trust = browser_trust(opts.ca_pem.as_deref())?;
    let opts = ReconnectOptions {
        host: opts.host,
        port: opts.port,
        server_name: opts.server_name,
        connect_timeout_ms: opts.connect_timeout_ms,
        handshake_timeout_ms: opts.handshake_timeout_ms,
        request_timeout_ms: opts.request_timeout_ms,
    };
    let plan = to_host(&source, opts, |o| Dial::WsBrowser(o, trust))?;
    spawn(env, source, plan)
}

/// `reconnectLocal` of a client or state; there is no DNS.
pub(crate) fn reconnect_local<'env>(
    env: &'env Env,
    source: Source<'_>,
    opts: ReconnectLocalOptions,
) -> Result<PromiseRaw<'env, ShamirClient>> {
    let request_timeout = millis(opts.request_timeout_ms).or(source.configured_timeout());
    let plan = Plan {
        host: None,
        budget: None,
        request_timeout,
        dial: Dial::Local({
            let mut new_options = core::ReconnectLocalOptions::new(opts.addr);
            new_options.connect_timeout = millis(opts.connect_timeout_ms);
            new_options.handshake_timeout = millis(opts.handshake_timeout_ms);
            new_options.request_timeout = request_timeout;
            new_options
        }),
    };
    spawn(env, source, plan)
}
