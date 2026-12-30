//! Focused strict-parser regressions.

#[test]
fn public_parse_refuses_duplicate_members_and_oversize() {
    let duplicate = crate::parse(br#"{"op":"ping","x":1,"x":2}"#);
    assert!(duplicate.is_err());
    let oversized = vec![b' '; 16 * 1024 * 1024 + 1];
    assert!(crate::parse(&oversized).is_err());
}
