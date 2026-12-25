use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, ReadBuf};
use tokio::runtime::{Builder, Runtime};

/// A stream that delivers its bytes in pieces chosen by a seed, with a
/// `Pending` between some of them. Seed 0 delivers everything at once.
pub struct CutReader<'a> {
    rest: &'a [u8],
    state: u64,
    widest: usize,
}

impl<'a> CutReader<'a> {
    pub fn new(bytes: &'a [u8], seed: u64, widest: u8) -> Self {
        Self {
            rest: bytes,
            state: seed,
            widest: usize::from(widest) + 1,
        }
    }

    /// The bytes not read yet.
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }

    fn next_random(&mut self) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        self.state
    }
}

impl AsyncRead for CutReader<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let mut len = self.rest.len();
        if self.state != 0 {
            let random = self.next_random();
            if random.is_multiple_of(5) {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            len = len.min(1 + (random >> 8) as usize % self.widest);
        }
        let len = len.min(buf.remaining());
        let rest = self.rest;
        let (now, later) = rest.split_at(len);
        buf.put_slice(now);
        self.rest = later;
        Poll::Ready(Ok(()))
    }
}

/// The cut of an input: its first nine bytes; the rest is the stream.
pub fn split_input(data: &[u8]) -> (u64, u8, &[u8]) {
    let mut head = [0u8; 9];
    let used = data.len().min(head.len());
    head[..used].copy_from_slice(&data[..used]);
    let mut seed = [0u8; 8];
    seed.copy_from_slice(&head[..8]);
    // An odd seed never is the "not cut" one.
    (u64::from_le_bytes(seed) | 1, head[8], &data[used..])
}

/// A single-thread runtime with timers, for one check.
pub fn runtime() -> Runtime {
    Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("a current-thread runtime builds")
}
