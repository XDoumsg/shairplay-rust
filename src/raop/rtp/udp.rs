//! One ordered drain for original packets, repairs, and mirror AAC timeouts.
use super::RaopBuffer;
use std::future::pending;
use tokio::{
    sync::watch,
    time::{Instant, sleep_until},
};

pub(in crate::raop) enum Event<'a> {
    Stop,
    Flush(i32),
    Ignore,
    Data(&'a [u8]),
    Repair(&'a [u8]),
    Timeout,
    Sync(&'a [u8; 20]),
}

pub(in crate::raop) struct Playout {
    shutdown: watch::Receiver<bool>,
    mirror_flush: Option<watch::Receiver<i32>>,
    deadline: Option<Instant>,
    no_resend: bool,
}

impl Playout {
    pub(in crate::raop) fn new(
        shutdown: watch::Receiver<bool>,
        mirror_flush: Option<watch::Receiver<i32>>,
        no_resend: bool,
    ) -> Self {
        Self {
            shutdown,
            mirror_flush,
            deadline: None,
            no_resend,
        }
    }

    /// Stop and FLUSH win even when the timer is ready on the same poll.
    /// There is no periodic wakeup. Timer precision depends on task scheduling.
    pub(in crate::raop) async fn next<'a>(
        &mut self,
        incoming: impl Future<Output = Event<'a>>,
    ) -> Event<'a> {
        let flush = async {
            let Some(rx) = &mut self.mirror_flush else {
                return pending().await;
            };
            if rx.changed().await.is_err() {
                return Event::Stop;
            }
            Event::Flush(*rx.borrow_and_update())
        };
        let deadline = self.deadline;
        let timeout = async move {
            match deadline {
                Some(at) => sleep_until(at).await,
                None => pending().await,
            }
        };
        tokio::select! {
            biased;
            _ = self.shutdown.changed() => Event::Stop,
            event = flush => {
                self.deadline = None;
                event
            }
            () = timeout => Event::Timeout,
            event = incoming => event,
        }
    }

    fn interrupted(&self) -> bool {
        self.shutdown.has_changed().unwrap_or(true)
            || self
                .mirror_flush
                .as_ref()
                .is_some_and(|rx| rx.has_changed().unwrap_or(true))
    }

    /// A control repair can unblock the very last queued mirror packet. Legacy
    /// control packets keep the original queue-only behavior.
    pub(in crate::raop) fn drain(
        &mut self,
        event: Event<'_>,
        buffer: &mut RaopBuffer,
        arrival: Instant,
        mut emit: impl FnMut(&[f32], Option<crate::raop::AudioArrival>),
    ) -> bool {
        if self.interrupted() {
            return false;
        }
        match event {
            Event::Repair(data) | Event::Data(data) => {
                buffer.queue_at(data, true, arrival);
                if matches!(event, Event::Repair(_)) && self.mirror_flush.is_none() {
                    return false;
                }
            }
            Event::Timeout => {}
            Event::Stop | Event::Flush(_) | Event::Ignore | Event::Sync(_) => return false,
        }
        while let Some((samples, timing)) = buffer.dequeue_timed(self.no_resend) {
            if self.interrupted() {
                return false;
            }
            emit(samples, timing);
        }
        #[cfg(feature = "video")]
        if self.mirror_flush.is_some() && !self.no_resend {
            self.deadline = buffer.mirror_deadline();
        }
        true
    }
}
