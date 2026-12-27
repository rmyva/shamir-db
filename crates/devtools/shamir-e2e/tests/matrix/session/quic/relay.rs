//! A UDP relay between one QUIC client and the server that can lose what the
//! server sends.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const DATAGRAM: usize = 64 * 1024;

/// A datagram this long carries data, not only acknowledgements.
const FULL: usize = 1000;

/// What was lost since the relay was muted.
#[derive(Debug, Default, Clone, Copy)]
pub struct Lost {
    pub datagrams: usize,
    pub full: usize,
}

pub struct Relay {
    pub addr: SocketAddr,
    muted: Arc<AtomicBool>,
    lost: watch::Receiver<Lost>,
    task: JoinHandle<()>,
}

impl Relay {
    pub async fn start(server: SocketAddr) -> Self {
        let front = UdpSocket::bind("127.0.0.1:0").await.expect("relay bind");
        let back = UdpSocket::bind("127.0.0.1:0").await.expect("relay bind");
        back.connect(server).await.expect("relay connect");
        let addr = front.local_addr().expect("relay address");
        let muted = Arc::new(AtomicBool::new(false));
        let (count, lost) = watch::channel(Lost::default());
        let lose = muted.clone();
        let task = tokio::spawn(async move {
            let mut up = vec![0; DATAGRAM];
            let mut down = vec![0; DATAGRAM];
            let mut client = None;
            loop {
                // A send error is a lost datagram.
                tokio::select! {
                    received = front.recv_from(&mut up) => {
                        let Ok((length, peer)) = received else { continue };
                        client = Some(peer);
                        let _ = back.send(&up[..length]).await;
                    }
                    received = back.recv(&mut down) => {
                        let Ok(length) = received else { continue };
                        if lose.load(Ordering::SeqCst) {
                            count.send_modify(|lost| {
                                lost.datagrams += 1;
                                lost.full += usize::from(length >= FULL);
                            });
                        } else if let Some(client) = client {
                            let _ = front.send_to(&down[..length], client).await;
                        }
                    }
                }
            }
        });
        Self {
            addr,
            muted,
            lost,
            task,
        }
    }

    pub fn mute(&self, muted: bool) {
        self.muted.store(muted, Ordering::SeqCst);
    }

    /// Wait until what was lost satisfies `enough`.
    pub async fn lost(&mut self, enough: impl FnMut(&Lost) -> bool) {
        tokio::time::timeout(Duration::from_secs(30), self.lost.wait_for(enough))
            .await
            .expect("the server sends")
            .expect("relay alive");
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}
