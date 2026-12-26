use std::time::Duration;

use napi::bindgen_prelude::*;

use shamir_client as core;

use crate::client::{from_core, ShamirClient};
use crate::connect_variants::proof::credential::credential;
use crate::connect_variants::{
    browser_trust, ConnectKeyOptions, ConnectKeyPlainOptions, ConnectKeyWsBrowserOptions,
};
use crate::secrets;
use crate::{
    bounded, checked_port, copy_pin, copy_seed, handshake_budget, infra_error, millis,
    unresolved_addr,
};

enum KeyTransport {
    Tls,
    Ws,
    Quic,
    Plain,
    WsBrowser {
        origin: String,
        trust: core::WssTrust,
    },
}

/// `ShamirClient.connectKey`.
pub(crate) fn connect_key(
    env: &Env,
    opts: ConnectKeyOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    login(env, opts, KeyTransport::Tls)
}

/// `ShamirClient.connectKeyWs`.
pub(crate) fn connect_key_ws(
    env: &Env,
    opts: ConnectKeyOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    login(env, opts, KeyTransport::Ws)
}

/// `ShamirClient.connectKeyQuic`.
pub(crate) fn connect_key_quic(
    env: &Env,
    opts: ConnectKeyOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    login(env, opts, KeyTransport::Quic)
}

/// `ShamirClient.connectKeyPlain`.
pub(crate) fn connect_key_plain(
    env: &Env,
    opts: ConnectKeyPlainOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    let opts = ConnectKeyOptions {
        host: opts.host,
        port: opts.port,
        // Plain TCP has no TLS, so the core ignores the server name.
        server_name: String::new(),
        username: opts.username,
        kid: opts.kid,
        private_key: opts.private_key,
        public_key: opts.public_key,
        sign: opts.sign,
        trusted_pin: opts.trusted_pin,
        authority: opts.authority,
        connect_timeout_ms: opts.connect_timeout_ms,
        handshake_timeout_ms: opts.handshake_timeout_ms,
        request_timeout_ms: opts.request_timeout_ms,
    };
    login(env, opts, KeyTransport::Plain)
}

/// `ShamirClient.connectKeyWsBrowser`.
pub(crate) fn connect_key_ws_browser(
    env: &Env,
    opts: ConnectKeyWsBrowserOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    let transport = KeyTransport::WsBrowser {
        origin: opts.origin,
        trust: browser_trust(opts.ca_pem.as_deref())?,
    };
    let opts = ConnectKeyOptions {
        host: opts.host,
        port: opts.port,
        server_name: opts.server_name,
        username: opts.username,
        kid: opts.kid,
        private_key: opts.private_key,
        public_key: opts.public_key,
        sign: opts.sign,
        trusted_pin: opts.trusted_pin,
        authority: opts.authority,
        connect_timeout_ms: opts.connect_timeout_ms,
        handshake_timeout_ms: opts.handshake_timeout_ms,
        request_timeout_ms: opts.request_timeout_ms,
    };
    login(env, opts, transport)
}

/// Shared key-login body; DNS and the core login run under ONE handshake
/// budget.
fn login(
    env: &Env,
    opts: ConnectKeyOptions,
    transport: KeyTransport,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    let seed = opts
        .private_key
        .as_deref()
        .map(copy_seed)
        .transpose()?
        .map(secrets::protect);
    let port = checked_port(opts.port)?;
    let trusted_pin = copy_pin(&opts.trusted_pin)?;
    let credential = credential(seed, opts.public_key, opts.sign)?;
    let budget = handshake_budget(millis(opts.handshake_timeout_ms));
    let req_timeout = millis(opts.request_timeout_ms);
    let host = opts.host;
    // Default: the host and port the caller dials.
    let authority = opts
        .authority
        .unwrap_or_else(|| core::canonical_authority(&host, port));
    let mut core_opts = {
        let mut new_options = core::KeyConnectOptions::new(
            unresolved_addr(),
            opts.server_name,
            opts.username,
            opts.kid,
            credential,
            trusted_pin,
            authority,
        );
        new_options.origin = match &transport {
            KeyTransport::WsBrowser { origin, .. } => Some(origin.clone()),
            _ => None,
        };
        new_options.connect_timeout = millis(opts.connect_timeout_ms);
        new_options.handshake_timeout = Some(Duration::ZERO);
        new_options.request_timeout = req_timeout;
        new_options
    };
    env.spawn_future(async move {
        let connected = async move {
            core_opts.addr = core::resolve_host(&host, port).await?;
            match transport {
                KeyTransport::Tls => core::Client::connect_key(core_opts).await,
                KeyTransport::Ws => core::Client::connect_key_ws(core_opts).await,
                KeyTransport::Quic => core::Client::connect_key_quic(core_opts).await,
                KeyTransport::Plain => core::Client::connect_key_plain(core_opts).await,
                KeyTransport::WsBrowser { trust, .. } => {
                    core::Client::connect_key_ws_browser(core_opts, trust).await
                }
            }
        };
        let client = bounded(budget, "key login", connected)
            .await
            .map_err(infra_error)?;
        Ok(from_core(client, req_timeout))
    })
}
