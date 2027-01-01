//! What a request left on the server, as its reply tells it.

use shamir_query_types::batch::refusal::Outcome;

use crate::NamedError;

/// A reply as it is given to the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct Rendered {
    /// What the request did. It is told whether there is a text or not: a reply
    /// that is over the limit or has an unknown field id says it all the same.
    pub outcome: Outcome,
    /// The named JSON, or why there is none. By then the request has run.
    pub text: Result<Vec<u8>, NamedError>,
}
