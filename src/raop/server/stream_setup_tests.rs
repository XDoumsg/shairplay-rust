//! Loopback-only negotiation. No discovery, pairing traffic or media payloads.
use super::*;
use crate::proto::http::{HttpRequest, HttpResponse};
use crate::raop::{connection::new_raop_connection, handlers_ap1::RaopConnection, handlers_ap2};
use plist::{Dictionary, Value};
use std::net::{Ipv4Addr, UdpSocket};

#[derive(Clone, Default)]
struct Sink {
    video: Arc<tokio::sync::Notify>,
    sync: Arc<tokio::sync::Notify>,
}

impl AudioHandler for Sink {
    fn audio_init(&self, _: AudioFormat) -> Box<dyn AudioSession> {
        Box::new(self.clone())
    }
}
impl AudioSession for Sink {
    fn audio_process(&mut self, _: &[f32]) {}
    fn audio_sync(&mut self, _: &[u8; 20]) {
        self.sync.notify_one();
    }
}
impl crate::VideoHandler for Sink {
    fn video_init(&self) -> Box<dyn crate::VideoSession> {
        Box::new(self.clone())
    }
}
impl crate::VideoSession for Sink {
    fn on_video(&mut self, packet: crate::VideoPacket) {
        assert_eq!(packet.kind, crate::PacketKind::Plist);
        self.video.notify_one();
    }
}

fn connection(sink: &Sink) -> RaopConnection {
    let server = RaopServer::builder()
        .mode(AirPlayMode::AirPlay2)
        .video_handler(Arc::new(sink.clone()))
        .build(Arc::new(sink.clone()))
        .unwrap();
    let mut conn = new_raop_connection(
        server.shared.clone(),
        (Ipv4Addr::LOCALHOST, 7000).into(),
        (Ipv4Addr::LOCALHOST, 51000).into(),
    );
    // A synthetic initialized track, without exchanging or reading any keys.
    conn.ekey = Some([0x55; 16]);
    conn
}

fn request(kinds: &[u32]) -> HttpRequest {
    let mut fields = Dictionary::new();
    let items = kinds
        .iter()
        .map(|&kind| {
            let mut item = Dictionary::new();
            item.insert("type".into(), kind.into());
            Value::Dictionary(item)
        })
        .collect();
    fields.insert("streams".into(), Value::Array(items));
    let mut body = vec![];
    plist::to_writer_binary(&mut body, &fields).unwrap();
    let mut wire = format!(
        "SETUP / RTSP/1.0\r\nCSeq: 2\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    wire.extend_from_slice(&body);
    let mut request = HttpRequest::new();
    request.add_data(&wire).unwrap();
    request
}

fn setup(conn: &mut RaopConnection, kinds: &[u32]) -> Vec<Value> {
    let request = request(kinds);
    let mut response = HttpResponse::new("RTSP/1.0", 200, "OK");
    let bytes = handlers_ap2::handle_setup(conn, &request, &mut response).unwrap();
    let reply: Dictionary = plist::from_bytes(&bytes).unwrap();
    reply["streams"].as_array().unwrap().clone()
}

fn port(item: &Value, name: &str) -> u16 {
    let n = item.as_dictionary().unwrap()[name]
        .as_unsigned_integer()
        .unwrap();
    assert!(n > 0);
    n.try_into().unwrap()
}

#[tokio::test]
async fn combined_tracks_preserve_request_order_and_open_both_transports() {
    use tokio::io::AsyncWriteExt;
    for kinds in [[96, 110], [110, 96]] {
        let sink = Sink::default();
        let mut conn = connection(&sink);
        let streams = setup(&mut conn, &kinds);
        assert_eq!(streams.len(), kinds.len());
        for (stream, kind) in streams.iter().zip(kinds) {
            assert_eq!(
                stream.as_dictionary().unwrap()["type"].as_unsigned_integer(),
                Some(kind.into())
            );
            if kind == 110 {
                let mut client =
                    tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port(stream, "dataPort")))
                        .await
                        .unwrap();
                // A short status report exercises the socket without any image.
                let mut packet = [0u8; 129];
                packet[0] = 1;
                packet[4] = 5;
                client.write_all(&packet).await.unwrap();
            } else {
                let rtp = conn.raop_rtp.as_ref().unwrap();
                assert_eq!(port(stream, "dataPort"), rtp.data_lport);
                let control = port(stream, "controlPort");
                assert_eq!(control, rtp.control_lport);
                let mut header = [0u8; 20];
                header[0] = 0x80;
                header[1] = 0x54;
                UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
                    .unwrap()
                    .send_to(&header, (Ipv4Addr::LOCALHOST, control))
                    .unwrap();
            }
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            sink.sync.notified().await;
            sink.video.notified().await;
        })
        .await
        .expect("both advertised transports must deliver callbacks");
    }
}

#[tokio::test]
async fn split_setup_keeps_the_bound_rtp_control_port() {
    let mut conn = connection(&Sink::default());
    let audio = setup(&mut conn, &[96]);
    let control = port(&audio[0], "controlPort");
    assert_eq!(control, conn.raop_rtp.as_ref().unwrap().control_lport);
    let video = setup(&mut conn, &[110]);
    assert_eq!(video.len(), 1);
    assert!(UdpSocket::bind((Ipv4Addr::LOCALHOST, control)).is_err());
}

#[tokio::test]
async fn malformed_or_unsupported_batch_does_not_replace_the_running_audio() {
    let mut conn = connection(&Sink::default());
    let original = setup(&mut conn, &[96]);
    let control = port(&original[0], "controlPort");
    for kinds in [
        &[96, 96][..],
        &[110, 110],
        &[96, 103],
        &[96, 777],
        &[110, 103],
        &[],
        &[96, 110, 130, 110],
    ] {
        let request = request(kinds);
        let mut response = HttpResponse::new("RTSP/1.0", 200, "OK");
        assert!(handlers_ap2::handle_setup(&mut conn, &request, &mut response).is_none());
        assert_eq!(response.status_code(), 400);
        assert_eq!(control, conn.raop_rtp.as_ref().unwrap().control_lport);
    }
}
