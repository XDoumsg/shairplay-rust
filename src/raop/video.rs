//! Video (screen mirroring) support for AirPlay 2.
//!
//! The library receives encrypted H.264/H.265 video packets, decrypts them,
//! and delivers raw NAL units to the application via [`VideoSession`].
//! The application is responsible for decoding and rendering.

use bytes::Bytes;

/// Classification of a video packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketKind {
    /// AVC (H.264) decoder configuration record.
    AvcC,
    /// HEVC (H.265) decoder configuration record.
    HvcC,
    /// Encoded video payload (decrypted by the library).
    Payload,
    /// Auxiliary binary plist data.
    Plist,
    /// Unknown packet type.
    Other(u16),
}

/// A decrypted video packet delivered to the application.
#[derive(Debug)]
pub struct VideoPacket {
    /// Packet classification.
    pub kind: PacketKind,
    /// Presentation timestamp (NTP-based, in stream time units).
    pub timestamp: u64,
    /// Packet payload (raw NAL units for Payload, config bytes for AvcC/HvcC).
    pub payload: Bytes,
}

/// Factory for creating video sessions. Implement this to receive video data.
pub trait VideoHandler: Send + Sync + 'static {
    /// Called when a new video stream is established.
    fn video_init(&self) -> Box<dyn VideoSession>;
}

/// Per-stream video session receiving decrypted video packets.
///
/// Created by [`VideoHandler::video_init`]. Dropped when the stream ends.
pub trait VideoSession: Send + Sync {
    /// A negotiated video socket is still waiting for its control peer.
    /// True means that a different source address was rejected. This
    /// notification never authorizes a new peer or closes a healthy track.
    fn on_video_waiting(&mut self, _different_source: bool) {}

    /// A matching video socket arrived after a wait notification.
    fn on_video_ready(&mut self) {}

    /// Opt into a private I/O thread for this video connection. The default
    /// preserves the host runtime. A dedicated session must not rely on task
    /// locals or services owned by the host executor inside its callbacks.
    fn dedicated_video_io(&self) -> bool {
        false
    }

    /// Called on the dedicated reader just before each packet header read,
    /// including the final attempt at EOF. Useful for setting per-connection
    /// transport options once or sampling the number of queued bytes.
    /// The socket is owned by the reader. Do not perform I/O, register
    /// readiness, change blocking mode, or retain the socket here.
    fn before_video_read(&mut self, _socket: &tokio::net::TcpStream, _header_len: usize) {}

    /// On a dedicated reader, monotonic times at which the full header and
    /// body became available to the reader. Called once immediately before
    /// on_video for each delivered packet. Neither time is a kernel timestamp.
    fn video_read_complete(&mut self, _header: std::time::Instant, _body: std::time::Instant) {}

    /// Called for each decrypted video packet.
    fn on_video(&mut self, packet: VideoPacket);

    /// Called when the video stream ends (client disconnected or error).
    fn on_video_end(&mut self) {}
}
