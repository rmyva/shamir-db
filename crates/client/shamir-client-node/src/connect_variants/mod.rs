mod connect_hosted;
mod connect_local;
mod connect_plain;
mod connect_ws_browser;
mod options;
mod proof;

pub use options::{
    ConnectKeyLocalOptions, ConnectKeyOptions, ConnectKeyPlainOptions, ConnectKeyWsBrowserOptions,
    ConnectLocalOptions, ConnectPlainOptions, ConnectWsBrowserOptions, ReconnectLocalOptions,
    ReconnectOptions, ReconnectPlainOptions, ReconnectWsBrowserOptions,
};

pub(crate) use connect_hosted::{connect_quic, connect_ws};
pub(crate) use connect_local::connect_local;
pub(crate) use connect_plain::connect_plain;
pub(crate) use connect_ws_browser::{browser_trust, connect_ws_browser};
pub(crate) use proof::{
    connect_key, connect_key_local, connect_key_plain, connect_key_quic, connect_key_ws,
    connect_key_ws_browser, reconnect, reconnect_local, reconnect_plain, reconnect_quic,
    reconnect_ws, reconnect_ws_browser, Source,
};
