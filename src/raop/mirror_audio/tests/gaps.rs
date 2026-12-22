//! In-memory RTP sequences and a paused clock. The decoder sums units until reset.
use super::*;
use tokio::time::{Duration, Instant, advance};

#[tokio::test(start_paused = true)]
async fn one_wait_per_proven_gap_even_with_duplicates_and_wrap() {
    let mut buf = buffer(8);
    let start = Instant::now();
    assert_eq!(buf.queue(&packet(65534, &[1]), true), 1);
    assert_eq!(buf.dequeue(false).unwrap(), &[1.0; 960]);
    // The arrival of 1 proves both 65535 and 0 are missing.
    assert_eq!(buf.queue(&packet(1, &[3]), true), 1);
    advance(Duration::from_millis(13)).await;
    assert_eq!(buf.queue(&packet(1, &[9]), true), 0);
    assert_eq!(buf.queue(&packet(3, &[5]), true), 1);
    advance(Duration::from_millis(6)).await;
    assert!(buf.dequeue(false).is_none());
    assert_eq!(
        buf.mirror_deadline(),
        Some(start + Duration::from_millis(20))
    );
    advance(Duration::from_millis(1)).await;
    assert_eq!(buf.dequeue(false).unwrap(), &[0.0; 960]);
    assert_eq!(buf.dequeue(false).unwrap(), &[0.0; 960]);
    assert_eq!(buf.dequeue(false).unwrap(), &[3.0; 960]);
    assert!(buf.dequeue(false).is_none());
    assert_eq!(
        buf.mirror_deadline(),
        Some(start + Duration::from_millis(33))
    );
    advance(Duration::from_millis(13)).await;
    assert_eq!(buf.dequeue(false).unwrap(), &[0.0; 960]);
    assert_eq!(buf.dequeue(false).unwrap(), &[5.0; 960]);
    assert_eq!(buf.mirror_deadline(), None);
    assert_eq!(buf.queue(&packet(2, &[4]), true), 0);
    let mut report = Report::default();
    buf.report_mirror(&mut report);
    assert_eq!(report.0, Some((AacEld, 44100, 3, 0)));
}

#[tokio::test(start_paused = true)]
async fn empty_tail_does_not_block_same_sequence_payload_or_replace_audio() {
    let mut buf = buffer(8);
    assert_eq!(buf.queue(&packet(65534, &[1]), true), 1);
    assert_eq!(buf.dequeue(false).unwrap(), &[1.0; 960]);
    assert_eq!(buf.queue(&packet(65535, &[]), true), 1);
    assert_eq!(buf.queue(&packet(65535, &[]), true), 0);
    advance(Duration::from_millis(100)).await;
    assert!(buf.dequeue(true).is_none());
    assert_eq!(buf.mirror_deadline(), None);
    assert_eq!(buf.queue(&packet(65535, &[2]), true), 1);
    assert_eq!(buf.queue(&packet(65535, &[]), true), 0);
    assert_eq!(buf.dequeue(false).unwrap(), &[3.0; 960]);
    let mut marked = packet(0, &[]);
    marked[1] |= 0x80;
    assert_eq!(buf.queue(&marked, true), 1);
    assert_eq!(buf.queue(&packet(1, &[3]), true), 1);
    assert_eq!(buf.dequeue(false).unwrap(), &[6.0; 960]);
    assert_eq!(buf.queue(&packet(0, &[4]), true), 0);
    assert!(buf.dequeue(true).is_none());
    let mut report = Report::default();
    buf.report_mirror(&mut report);
    assert_eq!(report.0, Some((AacEld, 44100, 3, 0)));
}

#[tokio::test(start_paused = true)]
async fn only_exact_in_window_headers_can_satisfy_a_gap() {
    let mut buf = buffer(4);
    assert_eq!(buf.queue(&packet(10, &[1]), true), 1);
    assert_eq!(buf.dequeue(false).unwrap(), &[1.0; 2048]);
    assert_eq!(buf.queue(&packet(12, &[]), true), 1);
    advance(Duration::from_millis(50)).await;
    assert!(buf.dequeue(false).is_none());
    assert_eq!(buf.mirror_deadline(), None);
    assert_eq!(buf.queue(&packet(13, &[3]), true), 1);
    for (flags, pt) in [(0x81, 96), (0x90, 96), (0xa0, 96), (0x80, 97)] {
        let mut header = packet(11, &[]);
        header[..2].copy_from_slice(&[flags, pt]);
        assert_eq!(buf.queue(&header, true), -1);
    }
    assert_eq!(buf.queue(&packet(43, &[]), true), 0);
    assert_eq!(buf.queue(&packet(45, &[]), true), 0);
    assert!(buf.dequeue(false).is_none());
    assert_eq!(buf.queue(&packet(11, &[]), true), 1);
    assert_eq!(buf.dequeue(false).unwrap(), &[4.0; 2048]);
    assert!(buf.dequeue(false).is_none());
    assert_eq!(buf.mirror_deadline(), None);
}

#[tokio::test(start_paused = true)]
async fn flush_clears_placeholders_and_arrival_times() {
    let mut buf = buffer(8);
    assert_eq!(buf.queue(&packet(40, &[1]), true), 1);
    assert_eq!(buf.dequeue(false).unwrap(), &[1.0; 960]);
    assert_eq!(buf.queue(&packet(42, &[]), true), 1);
    assert_eq!(buf.queue(&packet(43, &[1]), true), 1);
    assert!(buf.mirror_deadline().is_some());
    buf.flush(42);
    advance(Duration::from_millis(30)).await;
    assert_eq!(buf.mirror_deadline(), None);
    assert_eq!(buf.queue(&packet(43, &[3]), true), 1);
    assert!(buf.dequeue(false).is_none());
    assert_eq!(buf.queue(&packet(42, &[2]), true), 1);
    assert_eq!(buf.dequeue(false).unwrap(), &[2.0; 960]);
    assert_eq!(buf.dequeue(false).unwrap(), &[5.0; 960]);
    buf.flush(-1);
    assert_eq!(buf.queue(&packet(44, &[]), true), -1);
}
