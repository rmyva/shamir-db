//! `Debug` redaction of the browser-profile session options: the password
//! must not appear in the output.

use std::net::SocketAddr;

use zeroize::Zeroizing;

use crate::client::session::{BrowserWsOptions, ConnectOptions};
use crate::client::transport::WssTrust;

#[test]
fn browser_ws_options_debug_hides_the_password() {
    let opts = BrowserWsOptions::new(
        ConnectOptions {
            addr: SocketAddr::from(([127, 0, 0, 1], 3742)),
            server_name: "localhost".into(),
            username: "admin".into(),
            password: Zeroizing::new(b"correct horse battery staple".to_vec()),
            accept_new_host: true,
            trusted_pin: None,
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        },
        "https://shamir.test",
        WssTrust::webpki_roots(),
    );
    let text = format!("{opts:?}");
    assert!(text.contains("BrowserWsOptions"), "{text}");
    assert!(text.contains("https://shamir.test"), "{text}");
    assert!(!text.contains("correct horse"), "{text}");
    assert!(!text.to_lowercase().contains("password"), "{text}");
}
