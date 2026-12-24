//! Key login with a caller-held async signer on every transport.

use std::sync::Arc;
use std::time::Duration;

use shamir_client::{
    Client, ClientError, CredentialKey, CredentialSigner, KeyConnectOptions, KeyLocalOptions,
    SignFuture,
};

use crate::common::{boot, options, Matrix, BROWSER_ORIGIN, USERNAME};

/// Stands for an external key service: it holds the key, the client does not.
struct KeyService(CredentialKey);

impl CredentialSigner for KeyService {
    fn public_key(&self) -> [u8; 32] {
        *self.0.public_key().as_bytes()
    }

    fn sign<'a>(&'a self, message: &'a [u8]) -> SignFuture<'a> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            self.0.sign(message).await.map_err(Into::into)
        })
    }
}

fn signer_credential() -> CredentialKey {
    CredentialKey::from_signer(Arc::new(KeyService(CredentialKey::from_seed([0x29; 32]))))
}

async fn enroll(matrix: &Matrix) -> (String, [u8; 32]) {
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("password login");
    let credential = signer_credential();
    let challenge = admin
        .begin_auth_key_enrollment(None, &credential, "signer")
        .await
        .expect("begin enrollment");
    let transcript = admin
        .auth_key_enrollment_transcript(None, &credential.public_key(), &challenge)
        .expect("transcript");
    let signature = credential.sign(&transcript).await.expect("sign").to_vec();
    let kid = admin
        .add_auth_key(None, &challenge.challenge_id, &credential, signature)
        .await
        .expect("enroll a key")
        .kid;
    let pin = admin.server_pub_key_pin();
    admin.close().await;
    (kid, pin)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_signer_logs_in_on_every_transport() -> Result<(), ClientError> {
    let matrix = boot().await;
    let (kid, pin) = enroll(&matrix).await;
    let tls = {
        let mut new_options = KeyConnectOptions::new(
            matrix.tcp,
            "localhost".into(),
            USERNAME.into(),
            kid.clone(),
            signer_credential(),
            pin,
            String::new(),
        );
        new_options.connect_timeout = Some(Duration::from_secs(10));
        new_options.handshake_timeout = Some(Duration::from_secs(60));
        new_options.request_timeout = Some(Duration::from_secs(30));
        new_options
    };
    let at = |addr| {
        let mut new_options = tls.clone();
        new_options.addr = addr;
        new_options
    };

    let mut clients = vec![
        Client::connect_key(at(matrix.tcp)).await?,
        Client::connect_key_ws(at(matrix.ws)).await?,
        Client::connect_key_plain(at(matrix.plain)).await?,
    ];
    let mut browser = at(matrix.ws_browser);
    browser.origin = Some(BROWSER_ORIGIN.into());
    clients.push(Client::connect_key_ws_browser(browser, matrix.browser_trust()).await?);
    clients.push(
        Client::connect_key_local({
            let mut new_options = KeyLocalOptions::new(
                matrix.ipc.clone(),
                USERNAME.into(),
                kid,
                signer_credential(),
                pin,
                String::new(),
            );
            new_options.connect_timeout = Some(Duration::from_secs(10));
            new_options.handshake_timeout = Some(Duration::from_secs(60));
            new_options.request_timeout = Some(Duration::from_secs(30));
            new_options
        })
        .await?,
    );
    for client in clients {
        client.ping().await?;
        client.close().await;
    }
    matrix.shutdown().await;
    Ok(())
}
