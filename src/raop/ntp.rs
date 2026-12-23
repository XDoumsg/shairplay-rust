//! NTP timing responder for AirPlay legacy connections.
//!
//! Sends timing requests to the iPhone and responds to incoming
//! timing requests. Required for legacy (non-PTP) AirPlay connections.

/// Seconds between the NTP epoch (1900-01-01) and the UNIX epoch (1970-01-01).
const NTP_UNIX_EPOCH_OFFSET_SECS: u64 = 0x83AA_7E80; // 2_208_988_800

/// Handle timing requests and send periodic keepalives. Required for legacy AirPlay
/// connections where the iPhone expects NTP sync before streaming audio.
pub(crate) fn spawn_ntp_responder(
    task: &mut super::rtp::peer::SocketTask,
    tsock: tokio::net::UdpSocket,
    remote_timing: std::net::SocketAddr,
    handler: std::sync::Arc<dyn super::AudioHandler>,
) {
    task.spawn(async move {
        let mut buf = [0u8; 128];

        let ntp_now = || {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            let secs = (now.as_secs() + NTP_UNIX_EPOCH_OFFSET_SECS) as u32;
            let frac = ((now.subsec_nanos() as u64) << 32) / 1_000_000_000;
            (secs, frac as u32)
        };

        let put_ntp = |buf: &mut [u8], off: usize, secs: u32, frac: u32| {
            buf[off..off + 4].copy_from_slice(&secs.to_be_bytes());
            buf[off + 4..off + 8].copy_from_slice(&frac.to_be_bytes());
        };

        // Send initial timing requests to iPhone
        if remote_timing.port() > 0 {
            tracing::debug!(%remote_timing, "NTP: sending initial timing requests");
            for _ in 0..3 {
                let mut req = [0u8; 32];
                req[0] = 0x80;
                req[1] = 0xd2;
                req[2] = 0x00;
                req[3] = 0x07;
                let (s, f) = ntp_now();
                put_ntp(&mut req, 24, s, f);
                let _ = tsock.send_to(&req, remote_timing).await;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }

        // Initial handshake packets are intentionally not measured: replies
        // may have been queued during the 100 ms startup sleeps above.
        let mut outstanding: Option<([u8; 8], std::time::Instant)> = None;
        loop {
            let timeout = tokio::time::sleep(std::time::Duration::from_secs(3));
            tokio::select! {
                result = tsock.recv_from(&mut buf) => {
                    match result {
                        Ok((len, addr)) if super::rtp::peer::same_host(remote_timing, addr)
                            && len >= 32 && buf[1] & 0x7f == 0x52 => {
                            // Timing request — send response
                            let mut resp = [0u8; 32];
                            resp[..32].copy_from_slice(&buf[..32]);
                            resp[1] = 0xd3;
                            resp[8..16].copy_from_slice(&buf[24..32]);
                            let (s, f) = ntp_now();
                            put_ntp(&mut resp, 16, s, f);
                            put_ntp(&mut resp, 24, s, f);
                            let _ = tsock.send_to(&resp, addr).await;
                        }
                        Ok((32, addr)) if addr == remote_timing && buf[0]==0x80 && buf[1] & 0x7f == 0x53 => {
                            if let Some((origin, sent))=outstanding && buf[8..16]==origin {
                                outstanding=None;
                                if let Some((elapsed, receive))=exchange(sent.elapsed(), &buf[16..32]) {
                                    handler.on_timing_exchange(sent, elapsed, receive);
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                _ = timeout => {
                    if remote_timing.port() > 0 {
                        let mut req = [0u8; 32];
                        req[0] = 0x80;
                        req[1] = 0xd2;
                        req[2] = 0x00;
                        req[3] = 0x07;
                        let (s, f) = ntp_now();
                        put_ntp(&mut req, 24, s, f);
                        let sent=std::time::Instant::now();
                        if tsock.send_to(&req,remote_timing).await.is_ok() {
                            let mut origin=[0;8];
                            origin.copy_from_slice(&req[24..32]);
                            outstanding=Some((origin,sent));
                        }
                    }
                }
            }
        }
    });
}

fn exchange(local: std::time::Duration, stamps: &[u8]) -> Option<(std::time::Duration, u64)> {
    use std::time::Duration;
    let receive = u64::from_be_bytes(stamps.get(..8)?.try_into().ok()?);
    let transmit = u64::from_be_bytes(stamps.get(8..16)?.try_into().ok()?);
    if receive == 0 || transmit == 0 || local > Duration::from_secs(1) {
        return None;
    }
    let remote_ns = (u128::from(transmit.wrapping_sub(receive)) * 1_000_000_000) >> 32;
    let rtt = local.checked_sub(Duration::from_nanos(u64::try_from(remote_ns).ok()?))?;
    Some((rtt, receive))
}

#[cfg(test)]
mod tests {
    use super::exchange;
    use std::time::Duration;

    fn round_trip(local: Duration, stamps: &[u8]) -> Option<Duration> {
        exchange(local, stamps).map(|(rtt, _)| rtt)
    }

    #[test]
    fn peer_reference_is_receive_time_even_when_processing_crosses_an_era() {
        let receive = u64::MAX - (1 << 23) + 1;
        let transmit = 1 << 23;
        let mut data = [0; 16];
        data[..8].copy_from_slice(&receive.to_be_bytes());
        data[8..].copy_from_slice(&u64::to_be_bytes(transmit));
        let local = Duration::from_nanos(3_906_250) + Duration::from_millis(8);
        assert_eq!(
            exchange(local, &data),
            Some((Duration::from_millis(8), receive))
        );
        assert!(exchange(local, &data[..15]).is_none());
    }

    #[test]
    fn excludes_peer_work_and_rejects_stale_or_reversed_stamps() {
        let stamps = |a: u64, b: u64| [a.to_be_bytes(), b.to_be_bytes()].concat();
        let rtt = Duration::from_millis(20);
        let receive = 2u64 << 32;
        let send = receive + (1 << 25);
        assert_eq!(
            round_trip(rtt, &stamps(receive, send)),
            Some(Duration::from_nanos(12_187_500))
        );
        assert_eq!(round_trip(rtt, &stamps(send, receive)), None);
        assert_eq!(round_trip(rtt, &stamps(0, 0)), None);
        assert_eq!(
            round_trip(Duration::from_secs(2), &stamps(receive, send)),
            None
        );
        assert_eq!(
            round_trip(Duration::from_millis(1), &stamps(receive, send)),
            None
        );
    }
}
