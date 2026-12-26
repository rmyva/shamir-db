use shamir_transport_http::testsupport::read_request_head;

use super::cut_reader::{runtime, split_input, CutReader};

const MAX_HEAD: usize = 4096;
const MAX_HEADERS: usize = 16;

/// The head and the bytes after it, or the refusal.
async fn head(mut reader: CutReader<'_>) -> Result<(String, Vec<u8>), String> {
    let (head, mut after) = read_request_head(&mut reader, MAX_HEAD, MAX_HEADERS).await?;
    // How much was read past the head depends on the cut; what follows it must not.
    after.extend_from_slice(reader.rest());
    Ok((head, after))
}

/// The HTTP request head reader over a whole and a cut stream.
pub fn check(data: &[u8]) -> bool {
    let (seed, widest, stream) = split_input(data);
    runtime().block_on(async {
        let whole = head(CutReader::new(stream, 0, 0)).await;
        let cut = head(CutReader::new(stream, seed, widest)).await;
        assert_eq!(whole, cut, "the head depends on how the stream is cut");
        whole.is_ok()
    })
}
