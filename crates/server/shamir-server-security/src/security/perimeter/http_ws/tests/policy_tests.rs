use super::super::policy::canonical_authority;

#[test]
fn canonical_authority_normalizes_valid_host_forms_and_rejects_injection() {
    assert_eq!(
        canonical_authority("LOCAL.example:80", false).as_deref(),
        Some("local.example")
    );
    assert_eq!(
        canonical_authority("[2001:0DB8::1]:443", true).as_deref(),
        Some("[2001:db8::1]")
    );
    for value in [
        "user@host",
        "host/path",
        "host:65536",
        "::1",
        "bad host",
        "host%00",
    ] {
        assert!(canonical_authority(value, false).is_none(), "{value}");
    }
}
