//! TLS material lifecycle for the production server.
//!
//! On boot we look at the configured `cert_path` / `key_path`:
//!
//! - **both files exist** → load them, build a `tokio_rustls::ServerConfig`.
//! - **neither file exists** → generate a fresh self-signed pair via
//!   `shamir_transport_tcp::tls::generate_self_signed_server_cert`, persist
//!   both PEMs, then load. Subject Alternative Names default to
//!   `localhost` + every distinct IP literal among the configured listeners
//!   (a wildcard bind such as `0.0.0.0` adds only itself, not the LAN address).
//! - **exactly one file exists** → refuse to start. Mismatched persistence
//!   on disk is a configuration bug, not a state to silently recover from.
//!
//! On `tls_exporter` listeners native Rust/Node clients pin the server's
//! identity at the application layer (Ed25519 signature inside `auth_ok`), so
//! a self-signed cert is enough for them. On `tls_no_export` the certificate
//! is the only proof of the TLS peer: browsers, the TypeScript client and the
//! browser profile verify it, so it must name the host and be trusted there.

use std::fs;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::CertificateDer;
use tokio_rustls::rustls::ServerConfig;

use zeroize::Zeroizing;

use shamir_private_dir::create_secret_file;
use shamir_transport_tcp::tls::{generate_self_signed_server_cert, make_server_config_from_pem};

/// Errors raised by [`load_or_generate`].
#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    /// Only one of the two PEM files exists. Refuse rather than silently
    /// regenerate (the existing file may be paired with material the operator
    /// is mid-rotation on).
    #[error(
        "tls material is half-present: cert exists = {cert_exists}, \
         key exists = {key_exists}; both must exist or both must be absent"
    )]
    Mismatched { cert_exists: bool, key_exists: bool },
    /// Filesystem error reading or writing the PEM files.
    #[error("tls io: {0}")]
    Io(#[from] io::Error),
    /// Self-signed generation (rcgen) or PEM parse / rustls build failure.
    #[error("tls build: {0}")]
    Build(String),
}

/// Hard cap for one certificate/key file, checked before the read. A real PEM
/// pair is a few KiB; anything larger is refused without reading it into
/// memory. Local constant: the crate defines no shared tunable for this.
const MAX_PEM_FILE_BYTES: u64 = 1024 * 1024;

/// Result of the cert lifecycle: the loaded `ServerConfig` plus a marker
/// telling the caller whether a new pair was generated (so the boot path
/// can log a security-sensitive notice).
pub struct LoadedTls {
    pub server_config: Arc<ServerConfig>,
    pub generated: bool,
    /// DER of the served end-entity certificate.
    pub leaf_certificate: Vec<u8>,
}

/// Reads and validates one PEM file: size cap before the read (so an
/// attacker-chosen oversized file is never buffered), UTF-8 validation and
/// BEGIN/END completeness with decodable base64 bodies after it. A hostile
/// file content is a typed build refusal, not a raw I/O error.
fn read_pem_file(path: &Path) -> Result<String, TlsError> {
    let len = fs::metadata(path)?.len();
    if len > MAX_PEM_FILE_BYTES {
        return Err(TlsError::Build(format!(
            "pem file size limit exceeded: {len} > {MAX_PEM_FILE_BYTES} bytes"
        )));
    }
    let bytes = fs::read(path)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| TlsError::Build("pem file is not valid UTF-8".to_string()))?;
    validate_pem_sections(&text)?;
    Ok(text)
}

/// Refuses an unterminated `BEGIN` section and a section whose base64 body
/// does not decode; bytes outside sections are ignored (PEM armor rules), so
/// trailing data and CRLF endings stay accepted.
fn validate_pem_sections(text: &str) -> Result<(), TlsError> {
    let mut body = String::new();
    let mut open = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(label) = line
            .strip_prefix("-----BEGIN ")
            .and_then(|l| l.strip_suffix("-----"))
        {
            if open {
                return Err(TlsError::Build(format!(
                    "pem section opened inside an open section: {label}"
                )));
            }
            open = true;
            body.clear();
        } else if line.starts_with("-----END ") && line.ends_with("-----") {
            if !open {
                return Err(TlsError::Build(
                    "pem END line without a matching BEGIN".to_string(),
                ));
            }
            STANDARD
                .decode(body.as_bytes())
                .map_err(|_| TlsError::Build("pem section body is not valid base64".to_string()))?;
            open = false;
        } else if open {
            body.push_str(line);
        }
    }
    if open {
        return Err(TlsError::Build(
            "pem section is not terminated by an END line".to_string(),
        ));
    }
    Ok(())
}

/// Load existing or generate a fresh PEM pair, then build the TLS 1.3
/// ServerConfig. See module docs for behaviour.
///
/// `subject_alts` should be the union of every host/IP a client might use
/// to reach the server (e.g. `localhost`, `127.0.0.1`, the LAN address).
/// Ignored when both files already exist on disk.
///
/// This synchronous bootstrap helper performs filesystem and CPU-bound work.
/// Call it before starting async service work, or use `tokio::task::spawn_blocking`
/// when invoking it from an active async runtime.
pub fn load_or_generate(
    cert_path: &Path,
    key_path: &Path,
    subject_alts: Vec<String>,
) -> Result<LoadedTls, TlsError> {
    let cert_exists = cert_path.exists();
    let key_exists = key_path.exists();

    let (cert_pem, key_pem, generated) = match (cert_exists, key_exists) {
        (true, true) => {
            let cert = read_pem_file(cert_path)?;
            let key = Zeroizing::new(read_pem_file(key_path)?);
            (cert, key, false)
        }
        (false, false) => {
            // Generate, persist, then load — keeps the load path uniform.
            if let Some(parent) = cert_path.parent() {
                fs::create_dir_all(parent)?;
            }
            if let Some(parent) = key_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let alts = if subject_alts.is_empty() {
                vec!["localhost".into()]
            } else {
                subject_alts
            };
            let (cert, key) = generate_self_signed_server_cert(alts)
                .map_err(|e| TlsError::Build(e.to_string()))?;
            // On Windows the directory ACL of the key is the operator's
            // responsibility.
            create_secret_file(key_path, key.as_bytes())?;
            // A key without its certificate would refuse the next start.
            if let Err(error) = fs::write(cert_path, &cert) {
                let _ = fs::remove_file(cert_path);
                let _ = fs::remove_file(key_path);
                return Err(error.into());
            }
            (cert, key, true)
        }
        (a, b) => {
            return Err(TlsError::Mismatched {
                cert_exists: a,
                key_exists: b,
            })
        }
    };

    let server_config = make_server_config_from_pem(&cert_pem, &key_pem)
        .map_err(|e| TlsError::Build(e.to_string()))?;
    let leaf_certificate = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .next()
        .and_then(Result::ok)
        .ok_or_else(|| TlsError::Build("no certificate in the pem file".to_string()))?;
    Ok(LoadedTls {
        server_config,
        generated,
        leaf_certificate: leaf_certificate.as_ref().to_vec(),
    })
}

/// Convenience: build the SAN list from a slice of bound listener addresses.
/// Always includes `localhost`.
pub fn subject_alts_from_addrs(addrs: &[SocketAddr]) -> Vec<String> {
    let mut out = vec!["localhost".to_string()];
    for a in addrs {
        let ip_str = match a.ip() {
            IpAddr::V4(v) => v.to_string(),
            IpAddr::V6(v) => v.to_string(),
        };
        if !out.iter().any(|s| s == &ip_str) {
            out.push(ip_str);
        }
    }
    out
}
