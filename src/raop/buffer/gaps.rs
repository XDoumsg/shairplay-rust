//! Ordering evidence for UDP mirror AAC. An empty header never proves loss.
use super::{Codec, RAOP_BUFFER_LENGTH, RaopBuffer, seqnum_cmp};
use tokio::time::{Duration, Instant};

const REORDER_WAIT: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Arrival {
    None,
    Header(u16),
    Payload(Instant),
}

impl RaopBuffer {
    /// An exact RTP header can fill an in-window sequence position, but cannot
    /// start a sequence, advance the tail, evict audio, or reset a decoder.
    pub(super) fn queue_header(&mut self, seq: u16, data: &[u8]) -> i32 {
        if self.is_empty || data[0] != 0x80 || data[1] & 0x7f != 96 {
            return -1;
        }
        if usize::from(seq.wrapping_sub(self.first_seqnum)) >= RAOP_BUFFER_LENGTH {
            return 0;
        }
        let entry = &mut self.entries[usize::from(seq) % RAOP_BUFFER_LENGTH];
        if entry.available || entry.arrival == Arrival::Header(seq) {
            return 0;
        }
        entry.arrival = Arrival::Header(seq);
        1
    }

    /// After draining, every queued payload is later in sequence than the
    /// missing head. The earliest arrival therefore dates this particular gap.
    /// Scanning at most 32 slots also keeps a later gap's original deadline
    /// when an earlier gap is resolved. No timer runs after the last payload.
    pub(in crate::raop) fn mirror_deadline(&self) -> Option<Instant> {
        if !matches!(self.codec, Codec::Mirror(_))
            || self.is_empty
            || seqnum_cmp(self.last_seqnum, self.first_seqnum) < 0
        {
            return None;
        }
        let head = &self.entries[usize::from(self.first_seqnum) % RAOP_BUFFER_LENGTH];
        if head.available || head.arrival == Arrival::Header(self.first_seqnum) {
            return None;
        }
        self.entries
            .iter()
            .filter_map(|entry| match entry.arrival {
                Arrival::Payload(at) if entry.available => Some(at),
                _ => None,
            })
            .min()
            .map(|at| at + REORDER_WAIT)
    }
}
