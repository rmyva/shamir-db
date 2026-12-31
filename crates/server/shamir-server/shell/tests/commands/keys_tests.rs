//! Regression tests for the key administration layer: argv secret refusal,
//! enrollment fingerprint confirmation, revoke confirmation and kid
//! validation, the key private-key source policy, and the credential file /
//! prompt parsers.

use std::ffi::OsString;
use std::io::Cursor;
use std::path::Path;

use zeroize::Zeroizing;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::shell::commands::KeyCommand;
use crate::shell::connect::{
    read_credential_file, read_credential_prompt, read_enrollment_credential_file,
};
use crate::shell::output::ShellError;
use crate::shell::terminal::secret::{HiddenLineSession, Terminal};

/// Terminal stub: any hidden read is the typed `SecretTerminal` refusal.
struct RefusingTerminal;

impl Terminal for RefusingTerminal {
    fn begin_hidden_read(&self) -> Result<Box<dyn HiddenLineSession + '_>, ShellError> {
        Err(ShellError::SecretTerminal)
    }
}

/// Terminal fake that hands back one fixed hidden line.
struct FixedTerminal {
    line: Vec<u8>,
}

impl Terminal for FixedTerminal {
    fn begin_hidden_read(&self) -> Result<Box<dyn HiddenLineSession + '_>, ShellError> {
        Ok(Box::new(FixedSession {
            line: self.line.clone(),
        }))
    }
}

struct FixedSession {
    line: Vec<u8>,
}

impl HiddenLineSession for FixedSession {
    fn read_line(&mut self) -> Result<Zeroizing<Vec<u8>>, ShellError> {
        Ok(Zeroizing::new(std::mem::take(&mut self.line)))
    }

    fn restore(self: Box<Self>) -> Result<(), ShellError> {
        Ok(())
    }
}

/// One scripted interactive session against an explicit profile root with
/// the given extra shell options; returns the exit code and captured stderr.
fn scripted(options: &[&str], lines: &str, terminal: &dyn Terminal, root: &Path) -> (u8, String) {
    let mut argv: Vec<OsString> = ["-q", "--profile", "fixture"]
        .iter()
        .map(OsString::from)
        .collect();
    argv.extend(options.iter().map(OsString::from));
    let mut input = Cursor::new(lines.as_bytes().to_vec());
    let mut stderr: Vec<u8> = Vec::new();
    let code = crate::shell::parser::run::run_scripted(
        argv,
        &mut input,
        &mut stderr,
        terminal,
        Some(root),
    );
    let stderr = String::from_utf8(stderr).expect("scripted stderr is UTF-8");
    (code, stderr)
}

/// Every secret-bearing flag name is refused pre-parse; `--key-file PATH`
/// names a path and is not refused (interactive EOF exits 0).
#[test]
fn key_material_on_argv_is_refused_before_parsing() {
    let root = tempfile::tempdir().expect("temp profile root");
    for arg in [
        "--key",
        "--key=abcd",
        "--private-key",
        "--key-hex=00",
        "--seed",
        "--password=x",
    ] {
        let mut stderr: Vec<u8> = Vec::new();
        let code = crate::shell::parser::run::run_scripted(
            [OsString::from(arg)],
            &mut Cursor::new(Vec::new()),
            &mut stderr,
            &RefusingTerminal,
            Some(root.path()),
        );
        assert_eq!(code, ShellError::ArgvSecret.exit(), "{arg} must be refused");
    }
    let terminal = RefusingTerminal;
    let (code, _) = scripted(&["--key-file", "key.hex"], "", &terminal, root.path());
    assert_eq!(code, 0, "--key-file PATH must not be refused pre-parse");
}

/// Interactive `key enroll` reads the hidden key prompt, prints the public
/// fingerprint, and only then asks for confirmation: a declined enrollment
/// exits 6 with the fingerprint on stderr and no seed bytes anywhere.
#[test]
fn enrollment_confirms_the_fingerprint_before_any_dial() {
    let root = tempfile::tempdir().expect("temp profile root");
    let seed_hex = "11".repeat(32);
    let expected = shamir_client::CredentialKey::from_seed([0x11; 32]).fingerprint_hex();
    let terminal = FixedTerminal {
        line: seed_hex.as_bytes().to_vec(),
    };
    let (code, stderr) = scripted(&[], "key enroll --label ops\nno\n", &terminal, root.path());
    assert_eq!(code, 6);
    assert!(
        stderr.contains(&format!("fingerprint: {expected}")),
        "the fingerprint must be shown before confirmation: {stderr}"
    );
    assert!(
        stderr.contains("private key: "),
        "the hidden prompt label must be written: {stderr}"
    );
    assert!(
        stderr.contains("confirmation_required"),
        "the decline must be the typed refusal: {stderr}"
    );
    assert!(
        !stderr.contains(&seed_hex),
        "the private key must never appear on stderr: {stderr}"
    );
}

/// `--yes` skips the confirmation; no profile named `fixture` exists, so the
/// dial attempt fails after the fingerprint with exit 0 (per-command
/// failure in the interactive loop is not sticky).
#[test]
fn enrollment_yes_skips_confirmation() {
    let root = tempfile::tempdir().expect("temp profile root");
    let seed_hex = "11".repeat(32);
    let expected = shamir_client::CredentialKey::from_seed([0x11; 32]).fingerprint_hex();
    let terminal = FixedTerminal {
        line: seed_hex.as_bytes().to_vec(),
    };
    let (code, stderr) = scripted(
        &[],
        "key enroll --label ops --yes\n",
        &terminal,
        root.path(),
    );
    assert_eq!(code, 0);
    assert!(stderr.contains(&format!("fingerprint: {expected}")));
    assert!(
        !stderr.contains("type yes to confirm"),
        "--yes must skip the prompt: {stderr}"
    );
    assert!(
        !stderr.contains(&seed_hex),
        "the private key must never appear on stderr: {stderr}"
    );
}

/// `key revoke` confirms before any dial (a decline is the typed refusal,
/// not a usage error), while a malformed kid is refused locally without any
/// prompt at all.
#[test]
fn revoke_confirms_before_any_dial_and_rejects_bad_kid() {
    let root = tempfile::tempdir().expect("temp profile root");
    let terminal = RefusingTerminal;
    let (code, stderr) = scripted(&[], "key revoke kid-1\nno\n", &terminal, root.path());
    assert_eq!(code, 6);
    assert!(
        stderr.contains("confirmation_required"),
        "the decline must be the typed refusal: {stderr}"
    );
    assert!(
        !stderr.contains("usage"),
        "a valid kid must not be a usage refusal: {stderr}"
    );
    let (code, stderr) = scripted(&[], "key revoke bad/kid\n", &terminal, root.path());
    assert_eq!(code, 0);
    assert!(
        stderr.contains("usage"),
        "an invalid kid must be a usage refusal: {stderr}"
    );
}

/// Any explicit secret source other than `--key-file PATH` or the prompt is
/// refused for key enrollment (`--secret-stdin` is `key_source_required`).
#[test]
fn key_source_other_than_file_or_prompt_is_refused() {
    let root = tempfile::tempdir().expect("temp profile root");
    let terminal = RefusingTerminal;
    let (code, stderr) = scripted(&["--secret-stdin"], "key enroll\n", &terminal, root.path());
    assert_eq!(code, 0);
    assert!(
        stderr.contains("key_source_required"),
        "the typed key-source refusal must be reported: {stderr}"
    );
}

/// `--secret-prompt` says where the login secret comes from. The key that is
/// enrolled is another secret: it is in the file, and nothing asks for it.
#[test]
fn an_explicit_prompt_is_about_the_login_and_not_about_the_new_key() {
    let root = tempfile::tempdir().expect("temp profile root");
    let seed = [0x11; 32];
    let expected = shamir_client::CredentialKey::from_seed(seed).fingerprint_hex();
    let path = write_private(root.path(), "agent.seed", seed);
    let line = format!("key enroll --user agent --key-file {path} --yes\n");
    let (_, stderr) = scripted(&["--secret-prompt"], &line, &RefusingTerminal, root.path());
    assert!(
        stderr.contains(&format!("fingerprint: {expected}")),
        "the key must be read from the file: {stderr}"
    );
    // The login comes next, and it has no profile here.
    for refusal in [
        ShellError::SecretSourceConflict,
        ShellError::SecretTerminal,
        ShellError::KeySourceRequired,
    ] {
        assert!(!stderr.contains(refusal.code()), "{stderr}");
    }
}

/// Command ids, wire ops, confirmation flags and local validation of the
/// `KeyCommand` shell-side type.
#[test]
fn key_command_ids_and_validation() {
    let list = KeyCommand::List { user: None };
    assert_eq!(list.id(), "key list");
    assert_eq!(list.op(), "ListAuthKeys");
    assert!(!list.wants_confirm());
    assert!(!list.yes());

    let enroll = KeyCommand::Enroll {
        user: None,
        label: "ops".into(),
        key_file: None,
        yes: true,
    };
    assert_eq!(enroll.id(), "key enroll");
    assert_eq!(enroll.op(), "AddAuthKey");
    assert!(enroll.wants_confirm());
    assert!(enroll.yes());

    let revoke = KeyCommand::Revoke {
        kid: "kid-1".into(),
        user: None,
        yes: false,
    };
    assert_eq!(revoke.id(), "key revoke");
    assert_eq!(revoke.op(), "RevokeAuthKey");
    assert!(revoke.wants_confirm());
    assert!(!revoke.yes());

    assert!(KeyCommand::List { user: None }.validate().is_ok());
    assert!(KeyCommand::List {
        user: Some("alice".into()),
    }
    .validate()
    .is_ok());
    assert!(KeyCommand::Revoke {
        kid: "kid-1".into(),
        user: None,
        yes: true,
    }
    .validate()
    .is_ok());
    assert!(KeyCommand::Enroll {
        user: Some("alice".into()),
        label: "ops".into(),
        key_file: Some("keys/id.hex".into()),
        yes: true,
    }
    .validate()
    .is_ok());

    assert!(matches!(
        KeyCommand::List {
            user: Some(String::new()),
        }
        .validate(),
        Err(ShellError::Usage)
    ));
    assert!(matches!(
        KeyCommand::Revoke {
            kid: String::new(),
            user: None,
            yes: false,
        }
        .validate(),
        Err(ShellError::Usage)
    ));
    assert!(matches!(
        KeyCommand::Revoke {
            kid: "bad/kid".into(),
            user: None,
            yes: false,
        }
        .validate(),
        Err(ShellError::Usage)
    ));
    assert!(matches!(
        KeyCommand::Revoke {
            kid: "k".repeat(65),
            user: None,
            yes: false,
        }
        .validate(),
        Err(ShellError::Usage)
    ));
    assert!(matches!(
        KeyCommand::Enroll {
            user: None,
            label: "l".repeat(129),
            key_file: None,
            yes: false,
        }
        .validate(),
        Err(ShellError::Usage)
    ));
    assert!(matches!(
        KeyCommand::Enroll {
            user: None,
            label: String::new(),
            key_file: Some(String::new()),
            yes: false,
        }
        .validate(),
        Err(ShellError::Usage)
    ));
    assert!(matches!(
        KeyCommand::Enroll {
            user: None,
            label: String::new(),
            key_file: Some("a\nb".into()),
            yes: false,
        }
        .validate(),
        Err(ShellError::Usage)
    ));
    assert!(matches!(
        KeyCommand::Enroll {
            user: Some("alice\nbob".into()),
            label: String::new(),
            key_file: None,
            yes: false,
        }
        .validate(),
        Err(ShellError::Usage)
    ));
}

/// Writes a file only this account can read, inside `dir`.
fn write_private(dir: &Path, name: &str, contents: impl AsRef<[u8]>) -> String {
    let private = dir.join("private");
    shamir_private_dir::create_private_dir(&private).expect("private dir");
    let path = private.join(name);
    std::fs::write(&path, contents).expect("write key file");
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    path.to_str().expect("utf-8 path").to_owned()
}

fn run_shell_line(line: &str) {
    #[cfg(unix)]
    let status = std::process::Command::new("sh").args(["-c", line]).status();
    #[cfg(windows)]
    let status = std::process::Command::new("cmd")
        .raw_arg("/C")
        .raw_arg(line)
        .status();
    assert!(status.expect("run").success(), "{line}");
}

#[test]
fn a_key_file_others_can_read_is_refused_with_the_repair_command() {
    let dir = tempfile::tempdir().expect("temp key dir");
    let path = write_private(dir.path(), "key.hex", "2a".repeat(32));
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("widen");
    #[cfg(windows)]
    run_shell_line(&format!("icacls \"{path}\" /grant *S-1-1-0:R"));

    let mut stderr: Vec<u8> = Vec::new();
    assert!(matches!(
        read_credential_file(&path, &mut stderr),
        Err(ShellError::KeyFileExposed)
    ));
    let shown = String::from_utf8(stderr).expect("utf-8");
    let (_, repair) = shown.split_once('\n').expect("a heading and a command");
    repair.lines().for_each(run_shell_line);
    read_credential_file(&path, &mut Vec::new()).expect("repaired file is read");
}

/// The credential file parser accepts hex with surrounding whitespace,
/// redacts in Debug, and refuses invalid, empty, oversized or missing files;
/// the prompt parser yields the same credential.
#[test]
fn credential_file_and_prompt_parsing() {
    let dir = tempfile::tempdir().expect("temp key dir");
    let seed_hex = "2a".repeat(32);
    let expected = shamir_client::CredentialKey::from_seed([0x2a; 32]).fingerprint_hex();
    let read = |path: &str| read_credential_file(path, &mut Vec::new());

    let path = write_private(dir.path(), "key.hex", format!("  {seed_hex}\n"));
    let loaded = read(&path).expect("valid hex file");
    assert_eq!(loaded.fingerprint_hex(), expected);
    let debug = format!("{loaded:?}");
    assert!(
        debug.contains("<REDACTED>"),
        "Debug must redact the credential: {debug}"
    );
    assert!(!debug.contains(&seed_hex));

    let raw_seed = [0x11; 32];
    let path = write_private(dir.path(), "raw.seed", raw_seed);
    let loaded = read_enrollment_credential_file(&path, &mut Vec::new()).expect("raw seed");
    assert_eq!(
        loaded.fingerprint_hex(),
        shamir_client::CredentialKey::from_seed(raw_seed).fingerprint_hex()
    );
    assert!(matches!(
        read_credential_file(&path, &mut Vec::new()),
        Err(ShellError::InvalidCredential)
    ));

    let path = write_private(dir.path(), "raw-too-long.seed", vec![0x11; 33]);
    assert!(matches!(
        read_enrollment_credential_file(&path, &mut Vec::new()),
        Err(ShellError::InvalidCredential)
    ));

    let path = write_private(dir.path(), "invalid.hex", "not-hex");
    assert!(matches!(read(&path), Err(ShellError::InvalidCredential)));

    let path = write_private(dir.path(), "empty.hex", "");
    assert!(matches!(read(&path), Err(ShellError::InvalidCredential)));

    let path = write_private(dir.path(), "oversized.hex", vec![b'0'; 5000]);
    assert!(matches!(read(&path), Err(ShellError::InvalidCredential)));

    let path = dir.path().join("missing.hex");
    assert!(matches!(
        read(path.to_str().expect("utf-8 path")),
        Err(ShellError::InvalidSecret)
    ));

    let mut stderr: Vec<u8> = Vec::new();
    let prompted = read_credential_prompt(
        &FixedTerminal {
            line: seed_hex.as_bytes().to_vec(),
        },
        &mut stderr,
    )
    .expect("prompted credential");
    assert_eq!(prompted.fingerprint_hex(), expected);
    let stderr = String::from_utf8(stderr).expect("prompt stderr is UTF-8");
    assert!(
        stderr.contains("private key: "),
        "the hidden prompt label must be written: {stderr}"
    );
}

/// A profile carrying obsolete fields is refused by field name only: the
/// fixed `obsolete_profile_field` code and the field name appear, the field
/// value never does.
#[cfg(unix)]
#[test]
fn obsolete_profile_fields_are_refused_by_name_without_echoing_secrets() {
    let root = tempfile::tempdir().expect("temp profile root");
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
        .expect("set profile root mode");
    // The macOS temp folder is behind the /var symlink, which a profile root refuses.
    let root_path = root.path().canonicalize().expect("real profile root");
    let profile = root_path.join("fixture.ktav");
    std::fs::write(
        &profile,
        "address: 127.0.0.1:7331\ntransport: tls\nusername: admin\nca_path: /very/secret/place.pem\n",
    )
    .expect("write profile");
    std::fs::set_permissions(&profile, std::fs::Permissions::from_mode(0o600))
        .expect("set profile mode");
    let terminal = RefusingTerminal;
    let (code, stderr) = scripted(&[], "profile show fixture\n", &terminal, &root_path);
    assert_eq!(code, 0);
    assert!(
        stderr.contains("obsolete_profile_field"),
        "the typed obsolete-field refusal must be reported: {stderr}"
    );
    assert!(
        stderr.contains("ca_path"),
        "the obsolete field name must be reported: {stderr}"
    );
    assert!(
        !stderr.contains("/very/secret/place.pem"),
        "the field value must never be echoed: {stderr}"
    );
}
