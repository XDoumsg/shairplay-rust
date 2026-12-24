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

/// Wire format of a screen audio track, before conversion to PCM.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum ScreenAudioCodec {
    /// Apple Lossless, 16-bit stereo.
    Alac,
    /// Signed little-endian 16-bit stereo samples.
    Pcm,
    /// AAC with a host-supplied decoder.
    Aac(MirrorCodec),
}

impl ScreenAudioCodec {
    // RAOP cn is an index. SETUP ct uses the corresponding single bit.
    pub(crate) fn index(self) -> u8 {
        match self {
            Self::Pcm => 0,
            Self::Alac => 1,
            Self::Aac(MirrorCodec::AacLc) => 2,
            Self::Aac(MirrorCodec::AacEld) => 3,
        }
    }

    // The same two stereo rates are accepted in SETUP and advertised in /info.
    fn formats(self) -> [u32; 2] {
        match self {
            Self::Pcm => [1 << 11, 1 << 15],
            Self::Alac => [1 << 18, 1 << 20],
            Self::Aac(MirrorCodec::AacLc) => [1 << 22, 1 << 23],
            Self::Aac(MirrorCodec::AacEld) => [1 << 24, 1 << 25],
        }
    }
}

pub(super) fn describe(codec: ScreenAudioCodec) -> Value {
    // Only the selected codec, with both supported stereo sample rates.
    let [cd, studio] = codec.formats();
    let mask = cd | studio;
    Value::Array(
        [100u32, 101]
            .map(|kind| {
                let mut entry = Dictionary::new();
                entry.insert("type".into(), kind.into());
                entry.insert("audioInputFormats".into(), 0u32.into());
                entry.insert("audioOutputFormats".into(), mask.into());
                Value::Dictionary(entry)
            })
            .into(),
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub(super) codec: ScreenAudioCodec,
    pub(super) rate: u32,
    pub(super) frames: u32,
}

impl Selection {
    pub(super) fn input(&self) -> super::rtp::RtpInput {
        use super::rtp::RtpInput;
        let rate = self.rate;
        match self.codec {
            ScreenAudioCodec::Aac(codec) => RtpInput::Aac { codec, rate },
            ScreenAudioCodec::Pcm => RtpInput::ScreenPcm {
                rate,
                frames: self.frames,
            },
            ScreenAudioCodec::Alac => RtpInput::Sdp {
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
    use ScreenAudioCodec::{Aac, Alac, Pcm};
    const CODECS: [ScreenAudioCodec; 4] =
        [Alac, Pcm, Aac(MirrorCodec::AacLc), Aac(MirrorCodec::AacEld)];
    let ct = number(fields, "ct").ok()?;
    let format = number(fields, "audioFormat").ok()?.filter(|&bit| bit != 0);
    // Old senders that omit both fields retain the ALAC default. A listener
    // preference must never override the format actually selected by a sender.
    let codec = CODECS.into_iter().find(|codec| {
        ct.is_none_or(|ct| ct == 1 << codec.index())
            && format.is_none_or(|bit| codec.formats().contains(&bit))
    })?;
    let sample_rate = format.map(|bit| {
        if bit == codec.formats()[0] {
            44_100
        } else {
            48_000
        }
    });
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
    let declared = number(fields, "spf").ok()?;
    let frames = match codec {
        Aac(profile) if declared.is_some_and(|n| n != profile.frames()) => return None,
        Aac(profile) => profile.frames(),
        Alac => declared.unwrap_or(352),
        Pcm => declared.unwrap_or(4096),
    };
    if !(1..=4096).contains(&frames) {
        return None;
    }
    Some(Selection {
        codec,
        rate,
        frames,
    })
}
