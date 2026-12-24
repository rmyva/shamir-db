use napi::bindgen_prelude::*;

use shamir_client as core;

use super::options::ConnectPlainOptions;
use crate::client::{from_core, ShamirClient};
use crate::secrets;
use crate::{
    bounded, checked_port, handshake_budget, infra_error, millis, optional_pin, remaining,
    unresolved_addr,
};

/// `ShamirClient.connectPlain`; first resolved address only. DNS and the
/// core handshake share one handshake budget.
pub(crate) fn connect_plain(
    env: &Env,
    opts: ConnectPlainOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    let (password, (port, trusted_pin)) =
        secrets::protect_before(opts.password.into_bytes(), || {
            Ok::<_, Error>((checked_port(opts.port)?, optional_pin(opts.trusted_pin)?))
        })?;
    let req_timeout = millis(opts.request_timeout_ms);
    let budget = handshake_budget(millis(opts.handshake_timeout_ms));
    let host = opts.host;
    let mut core_opts = {
        let mut new_options =
            core::ConnectOptions::new(unresolved_addr(), String::new(), opts.username, password);
        new_options.accept_new_host = opts.accept_new_host.unwrap_or(false);
        new_options.trusted_pin = trusted_pin;
        new_options.connect_timeout = millis(opts.connect_timeout_ms);
        new_options.handshake_timeout = budget;
        new_options.request_timeout = req_timeout;
        new_options
    };
    env.spawn_future(async move {
        let started = tokio::time::Instant::now();
        core_opts.addr = bounded(budget, "dns", core::resolve_host(&host, port))
            .await
            .map_err(infra_error)?;
        core_opts.handshake_timeout = remaining(budget, started);
        let client = core::Client::connect_plain(core_opts)
            .await
            .map_err(infra_error)?;
        Ok(from_core(client, req_timeout))
    })
}
