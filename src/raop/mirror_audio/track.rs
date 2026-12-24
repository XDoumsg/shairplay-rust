//! AAC overlap belongs to the playback sequence, independent of arrival order.
use super::{MirrorCodec, MirrorDecoder};
use crate::raop::AudioSession;

#[derive(Default)]
pub(crate) struct Unit(Vec<u8>);

impl Unit {
    pub(crate) fn store(&mut self, data: &[u8]) -> bool {
        self.clear();
        self.0.extend_from_slice(data);
        !data.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.0.fill(0);
        self.0.clear();
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        self.clear();
    }
}

pub(crate) struct Track {
    pub(in crate::raop) codec: MirrorCodec,
    pub(crate) rate: u32,
    decoder: Box<dyn MirrorDecoder>,
    decoded: u64,
    rejected: u64,
}

impl Track {
    pub(crate) fn new(codec: MirrorCodec, rate: u32, decoder: Box<dyn MirrorDecoder>) -> Self {
        Self {
            codec,
            rate,
            decoder,
            decoded: 0,
            rejected: 0,
        }
    }

    pub(crate) fn decode(&mut self, unit: &mut Unit, samples: &mut [f32]) -> bool {
        let ok = self.decoder.decode(&unit.0, samples);
        unit.clear();
        if ok {
            self.decoded = self.decoded.saturating_add(1);
        } else {
            self.rejected = self.rejected.saturating_add(1);
            samples.fill(0.0);
        }
        ok
    }

    pub(crate) fn reset(&mut self) {
        self.decoder.reset();
    }

    pub(crate) fn report(&self, session: &mut dyn AudioSession) {
        session.on_mirror_aac(self.codec, self.rate, self.decoded, self.rejected);
    }
}
