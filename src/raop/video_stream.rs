//! Video stream receiver for AirPlay 2 screen mirroring (stream type 110).
//!
//! Accepts a TCP connection, reads 128-byte headers + variable-length payloads,
//! classifies packets, decrypts Payload types, and delivers to VideoSession.

#[path = "video_stream/dedicated.rs"]
mod dedicated;

use std::time::Duration;

use bytes::BytesMut;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tracing::{debug, info, trace, warn};

use crate::crypto::video_cipher::VideoCipher;
use crate::raop::video::{PacketKind, VideoPacket, VideoSession};

const VIDEO_HEADER_LEN: usize = 128;
const MAX_VIDEO_PAYLOAD_LEN: usize = 32 * 1024 * 1024;
/// Drop a video connection whose peer stalls mid-read, freeing the task and port.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
struct VideoHeader {
    payload_len: usize,
    packet_type: u16,
    timestamp: u64,
}

fn parse_header(header: &[u8; VIDEO_HEADER_LEN]) -> VideoHeader {
    VideoHeader {
        payload_len: u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize,
        packet_type: u16::from_le_bytes([header[4], header[5]]),
        timestamp: u64::from_le_bytes([
            header[8], header[9], header[10], header[11], header[12], header[13], header[14],
            header[15],
        ]),
    }
}

fn classify_packet(packet_type: u16, payload: &[u8]) -> PacketKind {
    match packet_type {
        1 if payload.len() >= 8 && &payload[4..8] == b"hvc1" => PacketKind::HvcC,
        1 => PacketKind::AvcC,
        0 | 4096 => PacketKind::Payload,
        5 => PacketKind::Plist,
        other => PacketKind::Other(other),
    }
}

async fn read_with_timeout(stream: &mut TcpStream, buffer: &mut [u8], part: &str) -> bool {
    match tokio::time::timeout(READ_TIMEOUT, stream.read_exact(buffer)).await {
        Ok(Ok(_)) => true,
        Ok(Err(_)) => {
            debug!(part, "Video stream ended during read");
            false
        }
        Err(_) => {
            debug!(part, "Video stream read timed out");
            false
        }
    }
}

/// Run the video stream receiver. Accepts one TCP connection and processes packets.
pub(crate) async fn run(
    listener: super::rtp::peer::PeerListener,
    cipher: VideoCipher,
    mut session: Box<dyn VideoSession>,
) {
    let (stream, addr) = match wait_for_video(listener, session.as_mut()).await {
        Ok(s) => s,
        Err(e) => {
            warn!("Video stream accept failed: {e}");
            return;
        }
    };
    info!(%addr, "Video stream client connected");
    process(stream, cipher, session).await;
}

// A tablet may change interfaces between control SETUP and the video TCP
// connection. Never authorize a second IP just because it is on the same LAN.
async fn wait_for_video(
    listener: super::rtp::peer::PeerListener,
    session: &mut dyn VideoSession,
) -> std::io::Result<(TcpStream, std::net::SocketAddr)> {
    let mut warned = false;
    let mut mismatch = false;
    let delay = tokio::time::sleep(Duration::from_secs(4));
    tokio::pin!(delay);
    loop {
        tokio::select! {
            result = listener.accept_one() => match result? {
                Some(peer) => {
                    if warned {
                        session.on_video_ready();
                    }
                    return Ok(peer);
                }
                None => {
                    if warned && !mismatch {
                        session.on_video_waiting(true);
                    }
                    mismatch = true;
                }
            },
            () = &mut delay, if !warned => {
                session.on_video_waiting(mismatch);
                warned = true;
            }
        }
    }
}

pub(super) async fn process(
    stream: TcpStream,
    cipher: VideoCipher,
    session: Box<dyn VideoSession>,
) {
    if session.dedicated_video_io() {
        dedicated::receive(stream, cipher, session).await;
    } else {
        read_packets(stream, cipher, session, None).await;
    }
}

async fn read_packets(
    mut stream: TcpStream,
    mut cipher: VideoCipher,
    mut session: Box<dyn VideoSession>,
    owner: Option<&tokio::sync::watch::Sender<()>>,
) {
    let mut header = [0u8; VIDEO_HEADER_LEN];

    loop {
        if let Some(reader) = owner {
            if reader.is_closed() {
                return;
            }
            session.before_video_read(&stream, VIDEO_HEADER_LEN);
        }
        if !read_with_timeout(&mut stream, &mut header, "header").await {
            break;
        }
        let header_ready = owner.map(|_| std::time::Instant::now());
        let metadata = parse_header(&header);
        if metadata.payload_len == 0 {
            continue;
        }
        if metadata.payload_len > MAX_VIDEO_PAYLOAD_LEN {
            warn!(
                payload_len = metadata.payload_len,
                "Video payload exceeds maximum allowed size"
            );
            break;
        }

        let mut payload = BytesMut::zeroed(metadata.payload_len);
        if !read_with_timeout(&mut stream, &mut payload, "payload").await {
            break;
        }
        let times = header_ready.map(|at| (at, std::time::Instant::now()));
        let kind = classify_packet(metadata.packet_type, &payload);
        if matches!(kind, PacketKind::Payload) {
            cipher.decrypt(&mut payload);
        }

        trace!(
            ?kind,
            timestamp = metadata.timestamp,
            payload_len = metadata.payload_len,
            "Video packet"
        );
        // An always-readable socket can otherwise drain several more packets
        // in a single poll after its owner has cancelled the connection.
        if owner.is_some_and(tokio::sync::watch::Sender::is_closed) {
            return;
        }
        if let Some((header, body)) = times {
            session.video_read_complete(header, body);
        }
        session.on_video(VideoPacket {
            kind,
            timestamp: metadata.timestamp,
            payload: payload.freeze(),
        });
    }
    session.on_video_end();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_little_endian_header_fields() {
        let mut header = [0u8; VIDEO_HEADER_LEN];
        header[..4].copy_from_slice(&0x1234_u32.to_le_bytes());
        header[4..6].copy_from_slice(&0x5678_u16.to_le_bytes());
        header[8..16].copy_from_slice(&0x0102_0304_0506_0708_u64.to_le_bytes());

        let parsed = parse_header(&header);
        assert_eq!(parsed.payload_len, 0x1234);
        assert_eq!(parsed.packet_type, 0x5678);
        assert_eq!(parsed.timestamp, 0x0102_0304_0506_0708);
    }

    #[test]
    fn classifies_supported_packet_types() {
        assert_eq!(classify_packet(1, b"....hvc1"), PacketKind::HvcC);
        assert_eq!(classify_packet(1, b"short"), PacketKind::AvcC);
        assert_eq!(classify_packet(0, b""), PacketKind::Payload);
        assert_eq!(classify_packet(4096, b""), PacketKind::Payload);
        assert_eq!(classify_packet(5, b""), PacketKind::Plist);
        assert_eq!(classify_packet(42, b""), PacketKind::Other(42));
    }
}

#[cfg(test)]
#[path = "video_stream/wait_tests.rs"]
mod wait_tests;
