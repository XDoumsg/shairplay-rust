//! Loopback only. A slow connection can still succeed, a foreign one cannot.
use super::*;
use crate::raop::rtp::peer::PeerListener;
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

struct Probe(mpsc::UnboundedSender<Option<bool>>);
impl VideoSession for Probe {
    fn on_video_waiting(&mut self, mismatch: bool) {
        self.0.send(Some(mismatch)).unwrap();
    }
    fn on_video_ready(&mut self) {
        self.0.send(None).unwrap();
    }
    fn on_video(&mut self, _: VideoPacket) {
        unreachable!()
    }
}

#[tokio::test(start_paused = true)]
async fn late_peer_clears_wait_without_restarting_the_listener() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = PeerListener::new(listener, address);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let waiting = tokio::spawn(async move { wait_for_video(peer, &mut Probe(tx)).await });
    assert_eq!(rx.recv().await, Some(Some(false)));
    let _sender = TcpStream::connect(address).await.unwrap();
    waiting.await.unwrap().unwrap();
    assert_eq!(rx.recv().await, Some(None));
}

#[tokio::test]
async fn different_address_is_reported_and_never_accepted() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let peer = PeerListener::new(listener, "192.0.2.1:5000".parse().unwrap());
    let _sender = TcpStream::connect(address).await.unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let waiting = tokio::spawn(async move { wait_for_video(peer, &mut Probe(tx)).await });
    let result = timeout(Duration::from_secs(6), rx.recv()).await.unwrap();
    assert_eq!(result, Some(Some(true)));
    assert!(!waiting.is_finished());
    waiting.abort();
}
