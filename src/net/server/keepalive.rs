//! Switching to Ethernet can lose the old Wi-Fi route without a TCP FIN.
//! Only probe idle, managed control sockets. An idle but reachable tablet
//! answers in the kernel even when the mirrored screen is static.
use socket2::{SockRef, TcpKeepalive};
use std::time::Duration;
use tokio::net::TcpStream;

pub(super) fn enable(stream: &TcpStream) {
    let params = TcpKeepalive::new()
        .with_time(Duration::from_secs(6))
        .with_interval(Duration::from_secs(2))
        .with_retries(4);
    if SockRef::from(stream).set_tcp_keepalive(&params).is_err() {
        tracing::warn!("Could not configure mirror TCP keepalive");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn control_socket_uses_kernel_liveness_instead_of_a_media_idle_limit() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _sender = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, _) = listener.accept().await.unwrap();
        enable(&socket);
        let options = SockRef::from(&socket);
        assert!(options.keepalive().unwrap());
        #[cfg(unix)]
        {
            assert_eq!(
                options.tcp_keepalive_time().unwrap(),
                Duration::from_secs(6)
            );
            assert_eq!(
                options.tcp_keepalive_interval().unwrap(),
                Duration::from_secs(2)
            );
            assert_eq!(options.tcp_keepalive_retries().unwrap(), 4);
        }
    }
}
