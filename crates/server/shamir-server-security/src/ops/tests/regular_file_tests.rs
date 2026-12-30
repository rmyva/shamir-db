use crate::ops::regular_file::{entry_id, open_regular};
use std::fs;
use std::io;

#[cfg(unix)]
use crate::ops::regular_file::open_entry;
#[cfg(unix)]
use std::process::Command;
#[cfg(unix)]
use std::sync::mpsc;
#[cfg(unix)]
use std::thread;
#[cfg(unix)]
use std::time::Duration;

#[test]
fn the_identity_belongs_to_the_file_and_not_to_its_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("file");
    let moved = dir.path().join("moved");
    fs::write(&path, b"one").expect("file");
    let (_file, id) = open_regular(&path).expect("open");
    assert_eq!(entry_id(&path).expect("entry"), id);
    fs::rename(&path, &moved).expect("move");
    fs::write(&path, b"two").expect("successor");
    assert_eq!(entry_id(&moved).expect("moved entry"), id);
    assert_ne!(entry_id(&path).expect("successor entry"), id);
}

#[test]
fn a_directory_is_no_regular_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let refused = open_regular(dir.path()).expect_err("open");
    assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
    let refused = entry_id(dir.path()).expect_err("entry");
    assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
}

/// Without `O_NONBLOCK` the open of a pipe waits for a writer that never comes.
/// The channel is the watchdog: the test fails, and the waiting thread ends
/// with the process.
#[cfg(unix)]
#[test]
fn a_pipe_is_refused_without_waiting_for_a_writer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pipe = dir.path().join("pipe");
    let made = Command::new("mkfifo").arg(&pipe).status().expect("mkfifo");
    assert!(made.success());
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        // `open_entry` is the open itself, as after a swap behind the look.
        for open in [open_entry, open_regular] {
            let kind = open(&pipe).map(|_| ()).map_err(|error| error.kind());
            let _ = send.send(kind);
        }
    });
    for _ in 0..2 {
        let refused = receive
            .recv_timeout(Duration::from_secs(20))
            .expect("the open must not wait for a writer");
        assert_eq!(refused, Err(io::ErrorKind::InvalidInput));
    }
}
