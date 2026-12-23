//! Table-driven coverage of `authorize_key_admin` over every channel ×
//! fresh × superuser × self-target × action combination, plus the named
//! edge cases from the lane spec.

use crate::auth_keys::policy::{
    authorize_key_admin, KeyAdminAction, KeyAdminCaller, KeyAdminChannel, KeyAdminDenial,
};

fn caller(superuser: bool, fresh: bool, channel: KeyAdminChannel) -> KeyAdminCaller {
    KeyAdminCaller {
        user_id: [1u8; 16],
        superuser,
        fresh_primary_auth: fresh,
        channel,
    }
}

fn expected_denial(
    channel: &KeyAdminChannel,
    fresh: bool,
    superuser: bool,
    self_target: bool,
) -> std::result::Result<(), KeyAdminDenial> {
    if !channel.allows_credential_admin() {
        Err(KeyAdminDenial::ChannelNotAllowed)
    } else if !fresh {
        Err(KeyAdminDenial::FreshAuthRequired)
    } else if self_target || superuser {
        Ok(())
    } else {
        Err(KeyAdminDenial::NotAdministrator)
    }
}

#[test]
fn authorize_key_admin_table_over_all_combinations() {
    let channels = [
        KeyAdminChannel::Native,
        KeyAdminChannel::LocalIpc,
        KeyAdminChannel::Browser,
        KeyAdminChannel::Rest,
    ];
    let actions = [
        KeyAdminAction::List,
        KeyAdminAction::Add,
        KeyAdminAction::Revoke,
    ];
    let mut rows = 0usize;
    for &channel in &channels {
        // The channel gate itself: only native + local IPC may touch keys.
        assert_eq!(
            channel.allows_credential_admin(),
            matches!(channel, KeyAdminChannel::Native | KeyAdminChannel::LocalIpc),
            "channel gate mismatch for {channel:?}"
        );
        for fresh in [true, false] {
            for superuser in [true, false] {
                for self_target in [true, false] {
                    for &action in &actions {
                        let target: [u8; 16] = if self_target { [1u8; 16] } else { [2u8; 16] };
                        let expected = expected_denial(&channel, fresh, superuser, self_target);
                        let actual =
                            authorize_key_admin(&caller(superuser, fresh, channel), target, action);
                        assert_eq!(
                            actual, expected,
                            "row {rows}: {channel:?} fresh={fresh} superuser={superuser} \
                             self={self_target} action={action:?}"
                        );
                        rows += 1;
                    }
                }
            }
        }
    }
    assert_eq!(rows, 96, "must cover the full 4x2x2x2x3 table");
}

#[test]
fn named_edge_cases() {
    // Self, fresh, native: allowed.
    assert_eq!(
        authorize_key_admin(
            &caller(false, true, KeyAdminChannel::Native),
            [1u8; 16],
            KeyAdminAction::Add,
        ),
        Ok(())
    );
    // Administrator (superuser), fresh, local IPC, other target: allowed.
    assert_eq!(
        authorize_key_admin(
            &caller(true, true, KeyAdminChannel::LocalIpc),
            [2u8; 16],
            KeyAdminAction::Revoke,
        ),
        Ok(())
    );
    // Plain user, fresh, native, other target: not an administrator.
    assert_eq!(
        authorize_key_admin(
            &caller(false, true, KeyAdminChannel::Native),
            [2u8; 16],
            KeyAdminAction::List,
        ),
        Err(KeyAdminDenial::NotAdministrator)
    );
    // Superuser + fresh over the browser channel: channel refuses first.
    assert_eq!(
        authorize_key_admin(
            &caller(true, true, KeyAdminChannel::Browser),
            [1u8; 16],
            KeyAdminAction::List,
        ),
        Err(KeyAdminDenial::ChannelNotAllowed)
    );
    // Superuser + fresh over REST: channel refuses first.
    assert_eq!(
        authorize_key_admin(
            &caller(true, true, KeyAdminChannel::Rest),
            [1u8; 16],
            KeyAdminAction::Add,
        ),
        Err(KeyAdminDenial::ChannelNotAllowed)
    );
    // Stale (non-fresh) auth even for self over native: fresh-auth required.
    assert_eq!(
        authorize_key_admin(
            &caller(false, false, KeyAdminChannel::Native),
            [1u8; 16],
            KeyAdminAction::Add,
        ),
        Err(KeyAdminDenial::FreshAuthRequired)
    );
}
