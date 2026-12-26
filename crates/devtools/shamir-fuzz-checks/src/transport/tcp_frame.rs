use shamir_transport_tcp::framing::read_frame_into;
use shamir_transport_tcp::read_frame;

use super::cut_reader::{runtime, split_input, CutReader};

/// Small enough for a fuzz input to cross it, above the reader's 4 KiB chunk.
const MAX_FRAME: usize = 8 * 1024;

/// Every frame of the stream up to and including the first error.
async fn frames(mut reader: CutReader<'_>, reuse_buffer: bool) -> Vec<Result<Vec<u8>, String>> {
    let mut out = Vec::new();
    let mut buffer = Vec::new();
    loop {
        let next = if reuse_buffer {
            read_frame_into(&mut reader, MAX_FRAME, &mut buffer)
                .await
                .map(|()| buffer.clone())
        } else {
            read_frame(&mut reader, MAX_FRAME).await
        };
        let failed = next.is_err();
        out.push(next.map_err(|error| format!("{error:?}")));
        if failed {
            return out;
        }
    }
}

/// `read_frame` and `read_frame_into` over a whole and a cut stream.
pub fn check(data: &[u8]) -> bool {
    let (seed, widest, stream) = split_input(data);
    runtime().block_on(async {
        let whole = frames(CutReader::new(stream, 0, 0), false).await;
        let cut = frames(CutReader::new(stream, seed, widest), false).await;
        assert_eq!(whole, cut, "frames depend on how the stream is cut");
        let reused = frames(CutReader::new(stream, seed, widest), true).await;
        assert_eq!(whole, reused, "read_frame_into differs from read_frame");
        whole.iter().any(Result::is_ok)
    })
}
