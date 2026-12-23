//! Local grammar of `logout` and `kick`: refusals happen before any dial.

use super::SessionCommand;
use crate::shell::output::ShellError;

fn kick(user: &str, session: Option<&str>) -> SessionCommand {
    SessionCommand::Kick {
        user: user.to_owned(),
        session: session.map(str::to_owned),
        yes: false,
    }
}

#[test]
fn kick_arguments_are_validated_locally() {
    assert!(kick("alice", None).validate().is_ok());
    assert!(kick("alice", Some("18446744073709551615"))
        .validate()
        .is_ok());
    for bad in ["", "7x", "-1", "+1", "18446744073709551616"] {
        assert!(
            matches!(kick("alice", Some(bad)).validate(), Err(ShellError::Usage)),
            "session {bad:?}"
        );
    }
    assert!(matches!(kick("", None).validate(), Err(ShellError::Usage)));
}

#[test]
fn commands_carry_their_stable_labels() {
    let logout = SessionCommand::Logout {
        others: true,
        yes: true,
    };
    assert_eq!((logout.id(), logout.op()), ("logout", "Logout"));
    assert!(logout.yes());
    let one = kick("alice", None);
    assert_eq!((one.id(), one.op()), ("kick", "KickSessions"));
    assert!(!one.yes());
}
