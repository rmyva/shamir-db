use napi::bindgen_prelude::*;

use shamir_client as core;

use crate::client::{from_core, ConnectOptions, PreparedConnect, ShamirClient};
use crate::{bounded, handshake_budget, infra_error, remaining};

enum Hosted {
    Ws,
    Quic,
}

/// `ShamirClient.connectWs`.
pub(crate) fn connect_ws(env: &Env, opts: ConnectOptions) -> Result<PromiseRaw<'_, ShamirClient>> {
    connect(env, opts, Hosted::Ws)
}

/// `ShamirClient.connectQuic`.
pub(crate) fn connect_quic(
    env: &Env,
    opts: ConnectOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    connect(env, opts, Hosted::Quic)
}

/// The host is resolved to its first address, under the handshake budget, and
/// the core then gets only the remaining part of that budget for the connect.
fn connect(
    env: &Env,
    opts: ConnectOptions,
    transport: Hosted,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    let PreparedConnect {
        host,
        port,
        mut core_opts,
    } = opts.prepare()?;
    let req_timeout = core_opts.request_timeout;
    let budget = handshake_budget(core_opts.handshake_timeout);
    env.spawn_future(async move {
        let started = tokio::time::Instant::now();
        core_opts.addr = bounded(budget, "dns", core::resolve_host(&host, port))
            .await
            .map_err(infra_error)?;
        core_opts.handshake_timeout = remaining(budget, started);
        let connected = match transport {
            Hosted::Ws => core::Client::connect_ws(core_opts).await,
            Hosted::Quic => core::Client::connect_quic(core_opts).await,
        };
        let client = connected.map_err(infra_error)?;
        Ok(from_core(client, req_timeout))
    })
}
