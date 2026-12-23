use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};

use crate::boot::config::diagnostics::logical::no_replace::rename_no_replace;

fn extended(path: &Path) -> OsString {
    let wide = path.as_os_str().encode_wide().collect::<Vec<_>>();
    let extended_prefix = "\\\\?\\".encode_utf16().collect::<Vec<_>>();
    if wide.starts_with(&extended_prefix) {
        return path.as_os_str().to_os_string();
    }
    let unc_prefix = "\\\\".encode_utf16().collect::<Vec<_>>();
    let mut result = if wide.starts_with(&unc_prefix) {
        "\\\\?\\UNC\\".encode_utf16().collect::<Vec<_>>()
    } else {
        extended_prefix
    };
    if wide.starts_with(&unc_prefix) {
        result.extend_from_slice(&wide[2..]);
    } else {
        result.extend_from_slice(&wide);
    }
    OsString::from_wide(&result)
}

#[test]
fn shared_no_replace_publishes_paths_longer_than_max_path() {
    let parent = tempfile::tempdir().expect("tempdir");
    let mut long_parent = parent.path().to_path_buf();
    for index in 0..8 {
        long_parent.push(format!("component-{index}-{}", "x".repeat(32)));
        fs::create_dir(PathBuf::from(extended(&long_parent))).expect("create long path component");
    }
    let source = long_parent.join("source");
    let destination = long_parent.join("destination");
    fs::create_dir(PathBuf::from(extended(&source))).expect("source directory");
    fs::write(
        PathBuf::from(extended(&source)).join("payload"),
        b"published",
    )
    .expect("source payload");
    assert!(source.is_absolute());
    assert!(destination.is_absolute());
    assert!(source.to_string_lossy().len() > 260);
    assert!(destination.to_string_lossy().len() > 260);

    rename_no_replace(&source, &destination).expect("long-path no-replace publication");

    assert!(!PathBuf::from(extended(&source)).exists());
    assert_eq!(
        fs::read(PathBuf::from(extended(&destination)).join("payload")).expect("published payload"),
        b"published"
    );
    fs::remove_dir_all(PathBuf::from(extended(&long_parent))).expect("remove long path tree");
}

#[test]
fn shared_no_replace_publishes_long_forward_slash_paths() {
    let parent = tempfile::tempdir().expect("tempdir");
    let mut current = parent.path().to_path_buf();
    for index in 0..8 {
        current.push(format!("component-{index}-{}", "x".repeat(32)));
        fs::create_dir(PathBuf::from(extended(&current))).expect("create long path component");
    }
    let native_source = current.join("source");
    let native_destination = current.join("destination");
    fs::create_dir(PathBuf::from(extended(&native_source))).expect("source directory");
    fs::write(
        PathBuf::from(extended(&native_source)).join("payload"),
        b"published",
    )
    .expect("source payload");
    // Absolute, forward-slash spellings, both well beyond MAX_PATH: these are
    // only the arguments into the rename primitive; every file operation uses
    // native paths through the extended helper.
    let normalized = current.to_string_lossy().replace('\\', "/");
    let source = format!("{normalized}/source");
    let destination = format!("{normalized}/destination");
    assert!(Path::new(&source).is_absolute());
    assert!(Path::new(&destination).is_absolute());
    assert!(source.len() > 260);
    assert!(destination.len() > 260);

    rename_no_replace(Path::new(&source), Path::new(&destination))
        .expect("long forward-slash no-replace publication");

    assert!(!PathBuf::from(extended(&native_source)).exists());
    assert_eq!(
        fs::read(PathBuf::from(extended(&native_destination)).join("payload"))
            .expect("published payload"),
        b"published"
    );
    fs::remove_dir_all(PathBuf::from(extended(&current))).expect("remove long path tree");
}

/// Win32 would strip a trailing dot or space from the final destination
/// component, silently turning `destination.` into `destination` and
/// bypassing the no-replace guarantee; the primitive must reject it up front.
#[test]
fn shared_no_replace_rejects_trailing_dot_or_space_in_destination() {
    let parent = tempfile::tempdir().expect("tempdir");
    let source = parent.path().join("source");
    fs::create_dir(&source).expect("source directory");
    fs::write(source.join("payload"), b"kept").expect("source payload");

    for destination_name in ["destination.", "destination "] {
        let destination = parent.path().join(destination_name);
        assert!(
            !destination.exists(),
            "destination {destination_name:?} absent"
        );
        let error = rename_no_replace(&source, &destination)
            .expect_err("trailing dot or space destination is rejected");
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::InvalidInput,
            "expected InvalidInput for destination {destination_name:?}, got {error}"
        );
        assert!(source.is_dir(), "source survives the rejected rename");
        assert_eq!(
            fs::read(source.join("payload")).expect("source payload"),
            b"kept",
            "source contents survive the rejected rename"
        );
        assert!(
            !destination.exists(),
            "no destination was created for {destination_name:?}"
        );
    }
    fs::remove_dir_all(parent.path()).expect("remove test tree");
}
