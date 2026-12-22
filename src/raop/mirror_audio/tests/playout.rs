//! Exercise the production UDP wakeup and drain without opening any sockets.
use super::*;
use crate::raop::rtp::udp::{Event, Playout};
use std::future::pending;
use tokio::{
    sync::watch,
    time::{Duration, Instant, advance, timeout},
};

struct Rig {
    stop: watch::Sender<bool>,
    flush: watch::Sender<i32>,
    playout: Playout,
    buf: RaopBuffer,
    out: Vec<f32>,
}

impl Rig {
    fn new(no_resend: bool) -> Self {
        let (stop, shutdown) = watch::channel(false);
        let (flush, commands) = watch::channel(-1);
        Self {
            stop,
            flush,
            playout: Playout::new(shutdown, Some(commands), no_resend),
            buf: buffer(8),
            out: Vec::new(),
        }
    }

    fn drain(&mut self, event: Event<'_>) {
        let out = &mut self.out;
        assert!(
            self.playout
                .drain(event, &mut self.buf, Instant::now(), |pcm, _| {
                    assert_eq!(pcm.len(), 960);
                    out.push(pcm[0]);
                })
        );
    }

    fn gap(&mut self) {
        self.drain(Event::Data(&packet(11, &[1])));
        self.drain(Event::Data(&packet(13, &[3])));
    }
}

#[tokio::test(start_paused = true)]
async fn original_and_control_repairs_deliver_the_tail_immediately() {
    for repair in [true, false] {
        let mut r = Rig::new(false);
        r.gap();
        assert_eq!(r.out, [1.0]);
        advance(Duration::from_millis(19)).await;
        let missing = packet(12, &[2]);
        r.drain(if repair {
            Event::Repair(&missing)
        } else {
            Event::Data(&missing)
        });
        assert_eq!(r.out, [1.0, 3.0, 6.0]);
        advance(Duration::from_millis(30)).await;
        assert!(matches!(
            r.playout.next(async { Event::Ignore }).await,
            Event::Ignore
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_releases_tail_without_another_datagram() {
    let mut r = Rig::new(false);
    let start = Instant::now();
    r.gap();
    let event = timeout(Duration::from_millis(25), r.playout.next(pending()))
        .await
        .unwrap();
    assert!(matches!(event, Event::Timeout));
    assert!(start.elapsed() >= Duration::from_millis(20));
    r.drain(event);
    assert_eq!(r.out, [1.0, 0.0, 3.0]);
    assert_eq!(r.buf.mirror_deadline(), None);
    r.drain(Event::Repair(&packet(12, &[2])));
    assert_eq!(r.out, [1.0, 0.0, 3.0]);
}

#[tokio::test(start_paused = true)]
async fn no_resend_releases_tail_on_arrival() {
    let mut r = Rig::new(true);
    r.gap();
    assert_eq!(r.out, [1.0, 0.0, 3.0]);
    r.drain(Event::Data(&packet(14, &[])));
    r.drain(Event::Data(&packet(15, &[5])));
    assert_eq!(r.out, [1.0, 0.0, 3.0, 8.0]);
}

#[tokio::test(start_paused = true)]
async fn stop_and_flush_take_priority_over_expired_audio() {
    let mut r = Rig::new(false);
    r.gap();
    advance(Duration::from_millis(25)).await;
    r.flush.send(21).unwrap();
    let Event::Flush(seq) = r.playout.next(pending()).await else {
        panic!("expected FLUSH")
    };
    r.buf.flush(seq);
    assert_eq!(seq, 21);
    assert!(matches!(
        r.playout.next(async { Event::Ignore }).await,
        Event::Ignore
    ));
    r.drain(Event::Data(&packet(21, &[5])));
    r.drain(Event::Data(&packet(23, &[7])));
    assert_eq!(r.out, [1.0, 5.0]);
    advance(Duration::from_millis(25)).await;
    r.flush.send(30).unwrap();
    r.stop.send(true).unwrap();
    assert!(matches!(r.playout.next(pending()).await, Event::Stop));
}

#[tokio::test(start_paused = true)]
async fn stop_or_flush_after_selection_still_blocks_delivery() {
    for stop in [false, true] {
        let mut r = Rig::new(false);
        r.gap();
        let event = timeout(Duration::from_millis(25), r.playout.next(pending()))
            .await
            .unwrap();
        if stop {
            r.stop.send(true).unwrap();
        } else {
            r.flush.send(14).unwrap();
        }
        assert!(
            !r.playout
                .drain(event, &mut r.buf, Instant::now(), |_, _| panic!(
                    "stale audio"
                ))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn classic_pcm_keeps_window_wait_and_queue_only_repairs() {
    let (_stop, shutdown) = watch::channel(false);
    let mut playout = Playout::new(shutdown, None, false);
    let mut buf = RaopBuffer::new_unencrypted("96 L16/44100/1", "").unwrap();
    let mut out = Vec::new();
    let mut emit = |pcm: &[f32], _| out.push(pcm[0]);
    assert!(playout.drain(
        Event::Data(&packet(1, &[16, 0])),
        &mut buf,
        Instant::now(),
        &mut emit
    ));
    assert!(playout.drain(
        Event::Data(&packet(3, &[48, 0])),
        &mut buf,
        Instant::now(),
        &mut emit
    ));
    advance(Duration::from_millis(100)).await;
    assert_eq!(buf.mirror_deadline(), None);
    assert!(buf.dequeue(false).is_none());
    assert!(!playout.drain(
        Event::Repair(&packet(2, &[32, 0])),
        &mut buf,
        Instant::now(),
        &mut emit
    ));
    assert_eq!(out, [0.125]);
    assert_eq!(buf.dequeue(false).unwrap(), &[0.25]);
    assert_eq!(buf.dequeue(false).unwrap(), &[0.375]);
}

#[tokio::test(start_paused = true)]
async fn queued_and_repaired_units_retain_their_individual_clocks() {
    let mut r = Rig::new(false);
    r.gap();
    advance(Duration::from_millis(15)).await;
    let mut ages = Vec::new();
    assert!(r.playout.drain(
        Event::Repair(&packet(12, &[2])),
        &mut r.buf,
        Instant::now(),
        |_, time| {
            let stamp = time.unwrap();
            ages.push(
                stamp
                    .decode_start
                    .duration_since(stamp.received)
                    .as_millis(),
            );
        }
    ));
    assert_eq!(ages, [0, 15]);
}
