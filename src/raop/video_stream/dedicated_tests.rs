//! Delivery, ownership and cancellation on real loopback sockets.
use super::*;
use crate::raop::video::VideoPacket;
use std::time::Duration;
use tokio::{io::AsyncWriteExt, net::TcpListener, sync::mpsc, time::timeout};

const LIMIT: Duration = Duration::from_secs(3);
struct Track {
    events: mpsc::UnboundedSender<u64>,
    gate: Option<std::sync::mpsc::Receiver<()>>,
    started: bool,
    complete: bool,
}

struct Session(std::sync::Mutex<Track>);
impl VideoSession for Session {
    fn dedicated_video_io(&self) -> bool {
        true
    }
    fn before_video_read(&mut self, socket: &TcpStream, header_len: usize) {
        assert_eq!(std::thread::current().name(), Some("mirror-video-io"));
        assert!(socket.local_addr().unwrap().ip().is_loopback());
        assert_eq!(header_len, 128);
        assert!(!std::mem::replace(
            &mut self.0.get_mut().unwrap().started,
            true
        ));
    }
    fn video_read_complete(&mut self, header: std::time::Instant, body: std::time::Instant) {
        let track = self.0.get_mut().unwrap();
        assert!(track.started && !track.complete);
        assert!(header <= body && body <= std::time::Instant::now());
        track.complete = true;
    }
    fn on_video(&mut self, packet: VideoPacket) {
        let track = self.0.get_mut().unwrap();
        assert!(std::mem::take(&mut track.complete));
        assert!(std::mem::take(&mut track.started));
        track.events.send(packet.timestamp).unwrap();
        if let Some(gate) = track.gate.take() {
            gate.recv_timeout(LIMIT).unwrap();
        }
    }
    fn on_video_end(&mut self) {
        self.0.get_mut().unwrap().events.send(0).unwrap();
    }
}

async fn start(
    gate: Option<std::sync::mpsc::Receiver<()>>,
) -> (
    TcpStream,
    mpsc::UnboundedReceiver<u64>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let writer = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let (reader, _) = listener.accept().await.unwrap();
    let (events, observed) = mpsc::unbounded_channel();
    let worker = tokio::spawn(super::super::process(
        reader,
        VideoCipher::new(&[0; 16], &[0; 16]),
        Box::new(Session(std::sync::Mutex::new(Track {
            events,
            gate,
            started: false,
            complete: false,
        }))),
    ));
    (writer, observed, worker)
}
fn packet(t: u64) -> [u8; 129] {
    let mut b = [0; 129];
    b[0] = 1;
    b[4] = 5;
    b[8..16].copy_from_slice(&t.to_le_bytes());
    b
}

#[tokio::test]
async fn ordered_fragmented_packets_and_single_eof() {
    let (mut stream, mut events, worker) = start(None).await;
    for i in 1..=5 {
        let data = packet(i);
        stream.write_all(&data[..19]).await.unwrap();
        stream.write_all(&data[19..]).await.unwrap();
    }
    stream.shutdown().await.unwrap();
    timeout(LIMIT, worker).await.unwrap().unwrap();
    for i in [1, 2, 3, 4, 5, 0] {
        assert_eq!(events.recv().await, Some(i));
    }
    assert_eq!(timeout(LIMIT, events.recv()).await.unwrap(), None);
}

#[tokio::test]
async fn abort_interrupts_a_partial_packet_before_read_timeout() {
    let (mut stream, mut events, worker) = start(None).await;
    stream.write_all(&packet(7)).await.unwrap();
    stream.write_all(&packet(8)[..128]).await.unwrap();
    assert_eq!(timeout(LIMIT, events.recv()).await.unwrap(), Some(7));
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    assert_eq!(timeout(LIMIT, events.recv()).await.unwrap(), None);
}

#[tokio::test]
async fn cancelling_a_busy_callback_does_not_dispatch_the_buffered_successor() {
    let (release, gate) = std::sync::mpsc::channel();
    let (mut stream, mut events, worker) = start(Some(gate)).await;
    stream
        .write_all(&[packet(41), packet(42)].concat())
        .await
        .unwrap();
    assert_eq!(timeout(LIMIT, events.recv()).await.unwrap(), Some(41));
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    assert_eq!(timeout(LIMIT, events.recv()).await.unwrap(), None);
}
