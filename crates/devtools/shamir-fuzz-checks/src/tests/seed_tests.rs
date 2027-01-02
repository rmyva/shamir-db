//! Every seed of `tools/fuzz/seeds` goes through its target's check, so a
//! pull request runs the properties without a fuzzer.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::thread::Builder;

use crate::data::{numbers, record};
use crate::decode::{grant, push, request, response, subscription_data};
use crate::named::{reply as named_reply, request as named_request};
use crate::transport::{http_head, jack_request, tcp_frame};
use crate::wasm::{admit, compile};

/// Seed directory names: the fuzz target names.
const TARGETS: [&str; 14] = [
    "admit_module",
    "compile",
    "grant",
    "http_head",
    "jack_request",
    "named_reply",
    "named_request",
    "numbers",
    "push",
    "record_view",
    "request",
    "response",
    "subscription_data",
    "tcp_frame",
];

fn seeds_root() -> PathBuf {
    let manifest = env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo and nextest");
    PathBuf::from(manifest).join("../../../tools/fuzz/seeds")
}

/// Runs `check` over the seeds of `target`; some seed must be accepted.
fn replay(target: &str, check: fn(&[u8]) -> bool) {
    assert!(TARGETS.contains(&target));
    let mut paths: Vec<PathBuf> = fs::read_dir(seeds_root().join(target))
        .expect("the target has a seed directory")
        .map(|entry| entry.expect("a readable seed directory").path())
        .collect();
    paths.sort();
    let mut accepted = 0usize;
    for path in &paths {
        // Captured by the runner and shown when the check panics.
        println!("seed {}", path.display());
        let bytes = fs::read(path).expect("a readable seed");
        accepted += usize::from(check(&bytes));
    }
    assert!(accepted > 0, "no seed of {target} reaches past the parser");
}

#[test]
fn every_seed_directory_has_a_target() {
    let mut found: Vec<String> = fs::read_dir(seeds_root())
        .expect("the seed root")
        .map(|entry| entry.expect("a readable seed root"))
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    assert_eq!(found, TARGETS);
}

#[test]
fn request_seeds() {
    replay("request", request::check);
}

#[test]
fn response_seeds() {
    replay("response", response::check);
}

#[test]
fn push_seeds() {
    replay("push", push::check);
}

#[test]
fn grant_seeds() {
    replay("grant", grant::check);
}

#[test]
fn subscription_data_seeds() {
    replay("subscription_data", subscription_data::check);
}

#[test]
fn tcp_frame_seeds() {
    replay("tcp_frame", tcp_frame::check);
}

#[test]
fn http_head_seeds() {
    replay("http_head", http_head::check);
}

#[test]
fn jack_request_seeds() {
    replay("jack_request", jack_request::check);
}

#[test]
fn named_reply_seeds() {
    replay("named_reply", named_reply::check);
}

#[test]
fn named_request_seeds() {
    replay("named_request", named_request::check);
}

#[test]
fn record_view_seeds() {
    replay("record_view", record::check);
}

#[test]
fn admit_module_seeds() {
    replay("admit_module", admit::check);
}

#[test]
fn compile_seeds() {
    // The server compiles on a thread with this stack; a test thread has 2 MiB.
    Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| replay("compile", compile::check))
        .expect("the compiler thread starts")
        .join()
        .expect("every compile seed holds");
}

#[test]
fn numbers_seeds() {
    replay("numbers", numbers::check);
}
