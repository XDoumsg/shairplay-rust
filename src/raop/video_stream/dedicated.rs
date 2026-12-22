//! Own the accepted socket on a private reactor. Moving only the future would
//! leave its readiness notifications tied to the original busy reactor.
use super::{TcpStream, VideoCipher, VideoSession, read_packets};
use std::thread;
use tokio::{runtime::Builder, sync::watch};
use tracing::warn;

pub(super) async fn receive(
    stream: TcpStream,
    cipher: VideoCipher,
    session: Box<dyn VideoSession>,
) {
    let Ok(socket) = stream.into_std() else {
        warn!("Could not detach video socket");
        return;
    };
    // No packet queue and no per-packet task. Dropping the owning media
    // task closes the receiver and wakes even a stalled partial read.
    let (finished, mut stopped) = watch::channel(());
    let worker = thread::Builder::new()
        .name("mirror-video-io".into())
        .spawn(move || {
            let Ok(runtime) = Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
            else {
                warn!("Could not start video I/O reactor");
                return;
            };
            runtime.block_on(async {
                let Ok(stream) = TcpStream::from_std(socket) else {
                    warn!("Could not register video socket");
                    return;
                };
                tokio::select! {
                    biased;
                    () = finished.closed() => (),
                    () = read_packets(stream, cipher, session, Some(&finished)) => (),
                }
            });
            let _ = finished.send(());
        });
    if worker.is_err() {
        warn!("Could not start video I/O thread");
        return;
    }
    if stopped.changed().await.is_err() {
        warn!("Video I/O worker exited early");
    }
}

#[cfg(test)]
#[path = "dedicated_tests.rs"]
mod tests;
