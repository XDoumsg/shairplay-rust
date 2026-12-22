//! Test-only peer pair for exercising the real video transport without
//! advertising a service. No caller-supplied addresses, keys or live sockets.
use super::{video::VideoSession, video_stream};
use crate::crypto::video_cipher::VideoCipher;
use std::{
    io::{self, Write},
    net::{TcpListener, TcpStream},
};

/// The sending end of an internal integration test.
pub struct Sender {
    socket: TcpStream,
    encoder: VideoCipher,
}
impl Sender {
    /// Deliver a configuration or picture from a private test sequence.
    pub fn send(&mut self, config: bool, timestamp: u64, sample: &[u8]) -> io::Result<()> {
        let size = u32::try_from(sample.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut bytes = vec![0; 128];
        bytes[..4].copy_from_slice(&size.to_le_bytes());
        bytes[4] = u8::from(config);
        bytes[8..16].copy_from_slice(&timestamp.to_le_bytes());
        bytes.extend_from_slice(sample);
        if !config {
            self.encoder.decrypt(&mut bytes[128..]);
        }
        self.socket.write_all(&bytes)
    }
}

/// Owns the connected loopback read end. Listening has already stopped.
pub struct Receiver(TcpStream);
impl Receiver {
    /// Inspect the local test socket's receive queue without reading it.
    #[cfg(unix)]
    #[must_use]
    pub fn observer(&self) -> &TcpStream {
        &self.0
    }

    /// Drive a single connection with the same reader as a negotiated stream.
    pub async fn run(self, session: Box<dyn VideoSession>) -> io::Result<()> {
        self.0.set_nonblocking(true)?;
        let stream = tokio::net::TcpStream::from_std(self.0)?;
        video_stream::process(stream, fixture(), session).await;
        Ok(())
    }
}

fn fixture() -> VideoCipher {
    VideoCipher::new(&[0; 16], &[0; 16])
}

/// Establish a local-only pair and verify both endpoints before returning.
pub fn pair() -> io::Result<(Sender, Receiver)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let client = TcpStream::connect(listener.local_addr()?)?;
    let (incoming, addr) = listener.accept()?;
    if addr != client.local_addr()? {
        return Err(io::ErrorKind::ConnectionAborted.into());
    }
    client.set_nodelay(true)?;
    Ok((
        Sender {
            socket: client,
            encoder: fixture(),
        },
        Receiver(incoming),
    ))
}
