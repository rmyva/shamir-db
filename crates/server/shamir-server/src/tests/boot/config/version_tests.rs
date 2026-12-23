use crate::version::{
    check_handshake_proto, check_query_lang, VersionError, CURRENT_HANDSHAKE_PROTO_VERSION,
    CURRENT_QUERY_LANG_VERSION, SUPPORTED_HANDSHAKE_PROTO_VERSIONS, SUPPORTED_QUERY_LANG_VERSIONS,
};

#[test]
fn handshake_v1_rejected_and_v2_accepted() {
    assert!(matches!(
        check_handshake_proto(1),
        Err(VersionError::UnsupportedHandshake { requested: 1, .. })
    ));
    assert!(check_handshake_proto(2).is_ok());
}

#[test]
fn handshake_v0_and_future_rejected() {
    for requested in [0, 1, 3, 99] {
        assert!(matches!(
            check_handshake_proto(requested),
            Err(VersionError::UnsupportedHandshake { requested: actual, .. }) if actual == requested
        ));
    }
}

#[test]
fn query_lang_legacy_rejected() {
    for requested in [1, 2, 3] {
        assert!(matches!(
            check_query_lang(requested),
            Err(VersionError::UnsupportedQueryLang { requested: actual, .. }) if actual == requested
        ));
    }
}

#[test]
fn query_lang_unknown_rejected() {
    assert!(matches!(
        check_query_lang(0),
        Err(VersionError::UnsupportedQueryLang { requested: 0, .. })
    ));
    assert!(matches!(
        check_query_lang(99),
        Err(VersionError::UnsupportedQueryLang { requested: 99, .. })
    ));
}

#[test]
fn query_lang_v4_rejected() {
    // The field-id wire pins the static OQL grammar at version 5; v4 (and
    // every earlier grammar) is refused, never downgraded (design §B.1).
    assert!(matches!(
        check_query_lang(4),
        Err(VersionError::UnsupportedQueryLang { requested: 4, .. })
    ));
}

#[test]
fn current_versions_are_in_supported_lists() {
    assert_eq!(SUPPORTED_HANDSHAKE_PROTO_VERSIONS, &[2]);
    assert_eq!(CURRENT_HANDSHAKE_PROTO_VERSION, 2);
    assert!(SUPPORTED_HANDSHAKE_PROTO_VERSIONS.contains(&CURRENT_HANDSHAKE_PROTO_VERSION));
    assert!(SUPPORTED_QUERY_LANG_VERSIONS.contains(&CURRENT_QUERY_LANG_VERSION));
}
