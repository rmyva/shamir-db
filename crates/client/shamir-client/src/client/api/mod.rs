mod admin;
mod codec;
mod request;
mod typed_replies;

#[cfg(test)]
mod hostile_peer;

pub use admin::{KeyEnrollmentChallenge, RestPreparedRequest, RestSession, Signable};

#[cfg(test)]
pub(crate) use codec::TestRequestFrame;

#[cfg(test)]
pub(crate) use codec::decode_db_response;
#[cfg(test)]
pub(crate) use codec::stamp_query_version;
pub(crate) use codec::{
    decode_db_response_checked, encode_request_into, encode_stamped_request_into,
    validate_records_for_ops,
};

#[cfg(test)]
pub(crate) use request::replication_status_slot::{
    decode_replication_status, replication_status_via,
};
