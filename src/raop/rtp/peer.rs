//! Auxiliary sockets belong to the accepted control connection. Sender ports
//! can change between streams, but the sender IP and IPv6 zone cannot.
use std::net::SocketAddr;
use tokio::{
    net::{TcpListener, TcpStream},
    task::{AbortHandle, JoinHandle},
};

pub(crate) fn same_host(control: SocketAddr, source: SocketAddr) -> bool {
    match (control, source) {
        (SocketAddr::V6(a), SocketAddr::V6(b)) if a.ip().is_unicast_link_local() => {
            a.ip() == b.ip() && a.scope_id() == b.scope_id()
        }
        _ => control.ip().to_canonical() == source.ip().to_canonical(),
    }
}

pub(crate) fn scope_id(address: SocketAddr) -> u32 {
    match address {
        SocketAddr::V4(_) => 0,
        SocketAddr::V6(addr) => addr.scope_id(),
    }
}

pub(crate) struct PeerListener {
    listener: TcpListener,
    peer: SocketAddr,
}

impl PeerListener {
    pub(crate) fn new(listener: TcpListener, peer: SocketAddr) -> Self {
        Self { listener, peer }
    }

    /// Consume the listener so the port closes as soon as the peer arrives.
    pub(crate) async fn accept(self) -> std::io::Result<(TcpStream, SocketAddr)> {
        loop {
            if let Some(peer) = self.accept_one().await? {
                return Ok(peer);
            }
        }
    }

    /// Report mismatches without exposing the other address or its socket.
    pub(in crate::raop) async fn accept_one(
        &self,
    ) -> std::io::Result<Option<(TcpStream, SocketAddr)>> {
        loop {
            let (stream, addr) = match self.listener.accept().await {
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionAborted => continue,
                result => result?,
            };
            return Ok(same_host(self.peer, addr).then_some((stream, addr)));
        }
    }
}

/// One task per socket role. Repeated SETUP replaces only that role.
#[derive(Default)]
pub(crate) struct SocketTask(Option<JoinHandle<()>>);

impl SocketTask {
    pub(crate) fn spawn(&mut self, task: impl Future<Output = ()> + Send + 'static) -> AbortHandle {
        self.stop();
        let task = tokio::spawn(task);
        let handle = task.abort_handle();
        self.0 = Some(task);
        handle
    }

    pub(crate) fn stop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}

impl Drop for SocketTask {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(feature = "ap2")]
#[derive(Default)]
pub(crate) struct MediaTasks {
    pub(crate) audio: SocketTask,
    #[cfg(feature = "video")]
    pub(crate) video: SocketTask,
    #[cfg(feature = "video")]
    pub(crate) timing: SocketTask,
    pub(crate) event: SocketTask,
    pub(crate) data: SocketTask,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_selection_allows_new_ports_but_not_other_hosts_or_zones() {
        let control = "192.0.2.9:4200".parse().unwrap();
        assert!(same_host(control, "192.0.2.9:5000".parse().unwrap()));
        assert!(same_host(
            control,
            "[::ffff:192.0.2.9]:5000".parse().unwrap()
        ));
        assert!(!same_host(control, "192.0.2.10:4200".parse().unwrap()));
        let scoped = "[fe80::12%2]:4200".parse().unwrap();
        assert!(same_host(scoped, "[fe80::12%2]:5000".parse().unwrap()));
        assert!(!same_host(scoped, "[fe80::12%3]:5000".parse().unwrap()));
    }

    #[tokio::test]
    async fn replacement_and_drop_release_pending_socket_tasks() {
        use tokio::time::{Duration, timeout};

        let limit = Duration::from_secs(2);
        let mut owner = SocketTask::default();
        let (first, released) = tokio::sync::oneshot::channel::<()>();
        owner.spawn(async move {
            let _guard = first;
            std::future::pending().await
        });
        let (second, closed) = tokio::sync::oneshot::channel::<()>();
        owner.spawn(async move {
            let _guard = second;
            std::future::pending().await
        });
        assert!(timeout(limit, released).await.unwrap().is_err());
        drop(owner);
        assert!(timeout(limit, closed).await.unwrap().is_err());
    }
}
