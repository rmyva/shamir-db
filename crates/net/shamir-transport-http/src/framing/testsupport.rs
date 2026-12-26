//! TEST-ONLY access to the request head reader, for the checks that compare
//! it over differently cut streams (`shamir-fuzz-checks`).

use std::time::Duration;

use tokio::io::AsyncRead;

use super::head::read_head;

/// Far beyond any check: a stream of the checks never stalls.
const DEADLINE: Duration = Duration::from_secs(60);

/// The head rendered as text and the bytes read past it, or the refusal.
pub async fn read_request_head<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_bytes: usize,
    max_headers: usize,
) -> Result<(String, Vec<u8>), String> {
    read_head(stream, max_bytes, max_headers, DEADLINE)
        .await
        .map(|read| (format!("{:?}", read.head), read.leftover))
        .map_err(|error| format!("{error:?}"))
}
