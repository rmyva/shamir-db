//! Verified profiles and secure SDK connections for the administrative shell.

mod client;
mod profile;
mod scram;

pub(in crate::shell) use client::SessionClient;
pub(in crate::shell) use profile::{list, load, load_from, Profile};
pub(in crate::shell) use scram::{
    prepare, prepare_key, prepare_unpinned, request_error, REQUEST_TIMEOUT,
};
pub(in crate::shell) use scram::{
    read_credential_file, read_credential_prompt, read_enrollment_credential_file,
};
