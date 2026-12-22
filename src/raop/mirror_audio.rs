// AirPlay Lite, 2026-12-23. Negotiated screen audio and decoder boundary.
//! Codec selection uses the sender's declared format. Never guess the
//! decoder from packet contents, silence, or the size of a callback.
use plist::{Dictionary, Value};

mod track;
pub(super) use track::{Track, Unit};
#[cfg(test)]
mod tests;

/// AAC profile chosen by a type 96 mirror sender.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum MirrorCodec {
    /// Low delay AAC with 480 sample frames per access unit.
    AacEld,
    /// AAC Low Complexity with 1024 sample frames per access unit.
    AacLc,
}

impl MirrorCodec {
    pub(crate) const fn frames(self) -> u32 {
        match self {
            Self::AacEld => 480,
            Self::AacLc => 1024,
        }
    }
}

/// One decoder per negotiated AAC track. It is called only for the next
/// access unit in playback order. The PCM slice belongs to the queue.
pub trait MirrorDecoder: Send {
    /// Write a complete interleaved stereo frame block. A failed block is discarded.
    fn decode(&mut self, unit: &[u8], output: &mut [f32]) -> bool;
    /// Clear overlap and other codec history after a flush or discontinuity.
    fn reset(&mut self);
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub(super) aac: Option<MirrorCodec>,
    pub(super) rate: u32,
    pub(super) frames: u32,
}

impl Selection {
    pub(super) fn input(&self) -> super::rtp::RtpInput {
        use super::rtp::RtpInput;
        let rate = self.rate;
        match self.aac {
            Some(codec) => RtpInput::Aac { codec, rate },
            None => RtpInput::Sdp {
                rtpmap: "96 AppleLossless".into(),
                fmtp: Some(format!("96 {} 0 16 40 10 14 2 255 0 0 {rate}", self.frames)),
            },
        }
    }
}

// Missing keys may use defaults. Reject malformed values, but accept plist
// reals when they represent whole unsigned numbers (e.g. the sample rate).
fn number(fields: &Dictionary, name: &str) -> Result<Option<u32>, ()> {
    match fields.get(name) {
        None => Ok(None),
        Some(Value::Integer(n)) => u32::try_from(n.as_unsigned().ok_or(())?)
            .map(Some)
            .map_err(|_| ()),
        Some(Value::Real(n)) if (0.0..=f64::from(u32::MAX)).contains(n) && n.fract() == 0.0 => {
            Ok(Some(*n as u32))
        }
        _ => Err(()),
    }
}

pub(super) fn select(fields: &Dictionary) -> Option<Selection> {
    let kind = number(fields, "ct").ok()?;
    let (format, sample_rate) = match number(fields, "audioFormat").ok()? {
        None | Some(0) => (None, None),
        Some(0x40000) => (Some(2), Some(44_100)),
        Some(0x100000) => (Some(2), Some(48_000)),
        Some(0x400000) => (Some(4), Some(44_100)),
        Some(0x800000) => (Some(4), Some(48_000)),
        Some(0x1000000) => (Some(8), Some(44_100)),
        Some(0x2000000) => (Some(8), Some(48_000)),
        _ => return None,
    };
    if kind.zip(format).is_some_and(|(ct, fmt)| ct != fmt) {
        return None;
    }
    let aac = match kind.or(format) {
        Some(8) => Some(MirrorCodec::AacEld),
        Some(4) => Some(MirrorCodec::AacLc),
        Some(2) | None => None,
        _ => return None,
    };
    let sr = number(fields, "sr").ok()?;
    let other = number(fields, "sampleRate").ok()?;
    let rate = sr.or(other).or(sample_rate).unwrap_or(44_100);
    if !matches!(rate, 44_100 | 48_000)
        || [sr, other, sample_rate]
            .into_iter()
            .flatten()
            .any(|n| n != rate)
    {
        return None;
    }
    let frames = number(fields, "spf")
        .ok()?
        .unwrap_or_else(|| aac.map_or(352, MirrorCodec::frames));
    if !(1..=4096).contains(&frames) || aac.is_some_and(|codec| frames != codec.frames()) {
        return None;
    }
    Some(Selection { aac, rate, frames })
}
