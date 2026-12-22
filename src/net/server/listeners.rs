//! Bind the remaining addresses before starting any accept loop.
use crate::error::NetworkError;
use std::net::IpAddr;

/// The first listener already owns the chosen port. A managed failure drops it
/// and every additional listener, so callers cannot publish a partial group.
pub(super) async fn same_port<T, F>(
    first: T,
    remaining: &[IpAddr],
    port: u16,
    require_all: bool,
    mut bind: impl FnMut(IpAddr, u16) -> F,
) -> Result<Vec<T>, NetworkError>
where
    F: Future<Output = Result<T, NetworkError>>,
{
    let mut listeners = vec![first];
    for &addr in remaining {
        match bind(addr, port).await {
            Ok(listener) => listeners.push(listener),
            Err(err) if require_all => return Err(err),
            Err(err) => tracing::warn!(%addr, "Failed to bind additional listener: {err}"),
        }
    }
    Ok(listeners)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::ready, net::SocketAddr, sync::Arc};

    #[tokio::test]
    async fn every_extra_address_uses_the_first_listeners_actual_port() {
        let first = SocketAddr::from(([10, 11, 12, 13], 48912));
        let others = [
            IpAddr::from([192, 168, 3, 2]),
            IpAddr::from([172, 24, 1, 9]),
        ];
        let listeners = same_port(first, &others, first.port(), true, |addr, port| {
            ready(Ok(SocketAddr::new(addr, port)))
        })
        .await
        .unwrap();
        assert_eq!(
            listeners,
            [
                first,
                SocketAddr::new(others[0], first.port()),
                SocketAddr::new(others[1], first.port())
            ]
        );
    }

    #[tokio::test]
    async fn a_managed_bind_failure_releases_every_previous_listener() {
        let handle = Arc::new(());
        let others = [
            IpAddr::from([192, 168, 3, 2]),
            IpAddr::from([172, 24, 1, 9]),
        ];
        let bind = |addr, port| {
            ready(if addr == others[1] {
                Err(NetworkError::Bind(port))
            } else {
                Ok(handle.clone())
            })
        };
        let result = same_port(handle.clone(), &others, 48912, true, bind).await;
        assert!(matches!(result, Err(NetworkError::Bind(48912))));
        assert_eq!(Arc::strong_count(&handle), 1);

        // Ordinary server startup retains its best-effort behavior.
        let listeners = same_port(handle.clone(), &others, 48912, false, bind)
            .await
            .unwrap();
        assert_eq!(listeners.len(), 2);
    }
}
