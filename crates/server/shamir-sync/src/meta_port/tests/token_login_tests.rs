use crate::meta_port::{BootstrapTokenSnapshot, TokenLogin};

fn outstanding(expired: bool) -> BootstrapTokenSnapshot {
    BootstrapTokenSnapshot {
        active: true,
        username: Some("admin".to_string()),
        expired,
    }
}

#[test]
fn only_the_named_account_without_a_password_logs_in_by_the_token() {
    let live = outstanding(false);
    assert_eq!(live.token_login("admin", || false), TokenLogin::Yes);
    assert_eq!(
        live.token_login("other", || panic!("not the token's account")),
        TokenLogin::No
    );
    assert_eq!(
        outstanding(true).token_login("admin", || false),
        TokenLogin::Expired
    );
}

/// A token row left behind (the rotation at login failed) must neither lock
/// the owner out after its TTL nor mark a later session as a token session.
#[test]
fn a_chosen_password_makes_a_left_over_token_row_meaningless() {
    for expired in [false, true] {
        assert_eq!(
            outstanding(expired).token_login("admin", || true),
            TokenLogin::No
        );
    }
}
