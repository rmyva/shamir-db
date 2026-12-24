use shamir_client::{Client, ConnectOptions};
use zeroize::Zeroizing;

async fn demo() -> Result<(), shamir_client::ClientError> {
    let client = Client::connect({
        let mut new_options = ConnectOptions::new(
            "127.0.0.1:3742".parse().unwrap(),
            "localhost".into(),
            "admin".into(),
            Zeroizing::new(b"correct horse battery staple".to_vec()),
        );
        new_options.accept_new_host = true;
        new_options
    })
    .await?;
    client.ping().await?;
    client.close().await;
    Ok(())
}

fn main() {
    let _ = demo;
}
