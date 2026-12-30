//! Lock-free Jack-key index and key-id unit tests.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

use crate::user_directory::jack_key_id::jack_key_id;

#[test]
fn key_id_matches_upstream_mcp_jack_vector() {
    let encoded_public_key = "3joxjujavkVLc5Z17IVP_ZDmZDyqHPDLJ7Ye13e09Ug";
    let public_key: [u8; 32] = URL_SAFE_NO_PAD
        .decode(encoded_public_key)
        .expect("upstream fixture public key decodes")
        .try_into()
        .expect("upstream fixture public key is 32 bytes");
    assert_eq!(
        jack_key_id(&public_key),
        "YEb2j3Ks5XXZPu7oUyVoxSIBhIuRINlokvOy8KgcpNY"
    );
    assert!(!jack_key_id(&public_key).contains('='));
}
