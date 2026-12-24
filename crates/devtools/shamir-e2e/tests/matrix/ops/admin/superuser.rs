//! `Client::set_superuser` against a live server.

use shamir_client::{Client, ClientError};
use zeroize::Zeroizing;

use crate::common::{boot, options, Matrix, USERNAME};

const OPERATOR: &str = "operator";
const OPERATOR_PASSWORD: &str = "a long operator pass phrase";

async fn operator(matrix: &Matrix) -> Client {
    Client::connect({
        let mut new_options = options(matrix.tcp);
        new_options.username = OPERATOR.into();
        new_options.password = Zeroizing::new(OPERATOR_PASSWORD.as_bytes().to_vec());
        new_options
    })
    .await
    .expect("operator login")
}

fn assert_refused<T: std::fmt::Debug>(result: Result<T, ClientError>) {
    assert!(
        matches!(&result, Err(ClientError::Db { code, .. }) if code == "permission_denied"),
        "{result:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn superuser_is_granted_and_revoked() {
    let matrix = boot().await;
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    admin
        .create_scram_user(
            OPERATOR,
            Zeroizing::new(OPERATOR_PASSWORD.to_string()),
            Vec::new(),
        )
        .await
        .expect("create the account");

    let plain = operator(&matrix).await;
    assert_refused(plain.operator_status().await);
    assert_refused(plain.set_superuser(OPERATOR, true).await);
    plain.close().await;

    admin
        .set_superuser(OPERATOR, true)
        .await
        .expect("grant superuser");
    let elevated = operator(&matrix).await;
    elevated
        .operator_status()
        .await
        .expect("a superuser reads the status");
    elevated.close().await;

    admin
        .set_superuser(OPERATOR, false)
        .await
        .expect("revoke superuser");
    let demoted = operator(&matrix).await;
    assert_refused(demoted.operator_status().await);
    demoted.close().await;

    let last = admin.set_superuser(USERNAME, false).await;
    assert!(
        matches!(last, Err(ClientError::Db { .. })),
        "the last superuser stays: {last:?}"
    );

    admin.close().await;
    matrix.shutdown().await;
}
