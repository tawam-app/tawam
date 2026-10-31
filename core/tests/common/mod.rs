//! Shared by the integration tests.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::UdpSocket;

pub const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

/// A UDP relay between the phone and the desktop that can drop everything.
pub struct Proxy {
    pub addr: SocketAddr,
    black_hole: Arc<AtomicBool>,
    slow: Arc<AtomicBool>,
    target: Arc<Mutex<SocketAddr>>,
}

impl Proxy {
    pub async fn start(target: SocketAddr) -> Self {
        let front = Arc::new(UdpSocket::bind((LOCALHOST, 0)).await.unwrap());
        let back = Arc::new(UdpSocket::bind((LOCALHOST, 0)).await.unwrap());
        let addr = front.local_addr().unwrap();
        let black_hole = Arc::new(AtomicBool::new(false));
        let slow = Arc::new(AtomicBool::new(false));
        let target = Arc::new(Mutex::new(target));
        let client = Arc::new(Mutex::new(None::<SocketAddr>));

        let (f, b, hole, to, from, crawl) = (
            front.clone(),
            back.clone(),
            black_hole.clone(),
            target.clone(),
            client.clone(),
            slow.clone(),
        );
        tokio::spawn(async move {
            let mut buf = vec![0u8; 65536];
            let mut packets = 0u32;
            while let Ok((n, src)) = f.recv_from(&mut buf).await {
                packets = packets.wrapping_add(1);
                if crawl.load(Ordering::SeqCst) && packets.is_multiple_of(4) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                *from.lock().unwrap() = Some(src);
                if !hole.load(Ordering::SeqCst) {
                    let dst = *to.lock().unwrap();
                    let _ = b.send_to(&buf[..n], dst).await;
                }
            }
        });
        let (hole, crawl) = (black_hole.clone(), slow.clone());
        tokio::spawn(async move {
            let mut buf = vec![0u8; 65536];
            let mut packets = 0u32;
            while let Ok((n, _)) = back.recv_from(&mut buf).await {
                packets = packets.wrapping_add(1);
                if crawl.load(Ordering::SeqCst) && packets.is_multiple_of(4) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                let dst = *client.lock().unwrap();
                if let (false, Some(dst)) = (hole.load(Ordering::SeqCst), dst) {
                    let _ = front.send_to(&buf[..n], dst).await;
                }
            }
        });
        Self {
            addr,
            black_hole,
            slow,
            target,
        }
    }

    pub fn set_black_hole(&self, on: bool) {
        self.black_hole.store(on, Ordering::SeqCst);
    }

    /// Slows traffic both ways to a few MB/s, so a transfer takes long enough
    /// to cut in the middle.
    #[allow(dead_code)] // not every test file uses it
    pub fn set_slow(&self, on: bool) {
        self.slow.store(on, Ordering::SeqCst);
    }

    #[allow(dead_code)] // not every test file uses it
    pub fn retarget(&self, to: SocketAddr) {
        *self.target.lock().unwrap() = to;
    }
}
