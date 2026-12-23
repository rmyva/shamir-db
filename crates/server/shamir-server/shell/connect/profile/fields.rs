//! Profile key-id validation and obsolete-field refusal (by name only).

use crate::shell::output::{ObsoleteProfileField, ShellError};

const MAX_KID_BYTES: usize = 64;

/// Return the first obsolete top-level profile field, if any. The value is
/// never inspected or echoed.
pub(super) fn obsolete_field(text: &str) -> Option<ObsoleteProfileField> {
    for line in text.lines() {
        let line = line.trim_start();
        let Some((key, _)) = line.split_once(':') else {
            continue;
        };
        let field = match key.trim() {
            "ca_path" => ObsoleteProfileField::CaPath,
            "token" => ObsoleteProfileField::Token,
            "token_path" => ObsoleteProfileField::TokenPath,
            "token_file" => ObsoleteProfileField::TokenFile,
            "token_env" => ObsoleteProfileField::TokenEnv,
            "ticket" => ObsoleteProfileField::Ticket,
            "resume_ticket" => ObsoleteProfileField::ResumeTicket,
            "password" => ObsoleteProfileField::Password,
            "secret" => ObsoleteProfileField::Secret,
            "private_key" => ObsoleteProfileField::PrivateKey,
            "key_hex" => ObsoleteProfileField::KeyHex,
            "seed" => ObsoleteProfileField::Seed,
            _ => continue,
        };
        return Some(field);
    }
    None
}

/// `kid` mirrors the server's auth-key id rules: 1..=64 ASCII alnum/`-`/`_`.
pub(super) fn validate_kid(kid: &str) -> Result<(), ShellError> {
    if kid.is_empty() || kid.len() > MAX_KID_BYTES {
        return Err(ShellError::InvalidProfile);
    }
    if !kid
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ShellError::InvalidProfile);
    }
    Ok(())
}
