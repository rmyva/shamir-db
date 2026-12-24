use napi::bindgen_prelude::*;

use shamir_client as core;

use crate::client::{from_core, ShamirClient};
use crate::connect_variants::proof::credential::credential;
use crate::connect_variants::ConnectKeyLocalOptions;
use crate::secrets;
use crate::{copy_pin, copy_seed, infra_error, millis};

/// `ShamirClient.connectKeyLocal`; the core bounds dial and login, there is no
/// DNS.
pub(crate) fn connect_key_local(
    env: &Env,
    opts: ConnectKeyLocalOptions,
) -> Result<PromiseRaw<'_, ShamirClient>> {
    let seed = opts
        .private_key
        .as_deref()
        .map(copy_seed)
        .transpose()?
        .map(secrets::protect);
    let trusted_pin = copy_pin(&opts.trusted_pin)?;
    let credential = credential(seed, opts.public_key, opts.sign)?;
    let req_timeout = millis(opts.request_timeout_ms);
    let authority = opts.authority.unwrap_or_else(|| opts.addr.clone());
    let core_opts = {
        let mut new_options = core::KeyLocalOptions::new(
            opts.addr,
            opts.username,
            opts.kid,
            credential,
            trusted_pin,
            authority,
        );
        new_options.connect_timeout = millis(opts.connect_timeout_ms);
        new_options.handshake_timeout = millis(opts.handshake_timeout_ms);
        new_options.request_timeout = req_timeout;
        new_options
    };
    env.spawn_future(async move {
        let client = core::Client::connect_key_local(core_opts)
            .await
            .map_err(infra_error)?;
        Ok(from_core(client, req_timeout))
    })
}
