//! In-memory codec selection and reorder queue with a deterministic decoder.
use super::*;
use crate::raop::{AudioFormat, AudioHandler, AudioSession, buffer::RaopBuffer};
use MirrorCodec::{AacEld, AacLc};

mod gaps;
mod playout;

fn fields(items: &[(&str, u32)]) -> Dictionary {
    items
        .iter()
        .map(|&(name, n)| (name.to_owned(), Value::from(n)))
        .collect()
}

#[test]
fn codec_and_rate_come_from_format_or_ct() {
    use ScreenAudioCodec::{Aac, Alac, Pcm};
    for (bit, ct, codec, rate, frames) in [
        (11, 1, Pcm, 44100, 4096),
        (15, 1, Pcm, 48000, 4096),
        (18, 2, Alac, 44100, 352),
        (20, 2, Alac, 48000, 352),
        (22, 4, Aac(AacLc), 44100, 1024),
        (23, 4, Aac(AacLc), 48000, 1024),
        (24, 8, Aac(AacEld), 44100, 480),
        (25, 8, Aac(AacEld), 48000, 480),
    ] {
        let mut stream = fields(&[("audioFormat", 1 << bit)]);
        let expected = Selection {
            codec,
            rate,
            frames,
        };
        assert_eq!(select(&stream).unwrap(), expected);
        stream.insert("ct".into(), Value::from(ct));
        stream.insert("sr".into(), Value::Real(f64::from(rate)));
        assert_eq!(select(&stream).unwrap(), expected);
        stream.remove("audioFormat");
        assert_eq!(select(&stream).unwrap(), expected);
        let buffer = RaopBuffer::for_rtp(expected.input(), None, &Host).unwrap();
        assert_eq!(buffer.input_codec(), codec);
        assert_eq!(buffer.format().sample_rate, rate);
        assert_eq!(buffer.format().num_channels, 2);
    }
    assert_eq!(select(&fields(&[("spf", 480)])).unwrap().codec, Alac);
}

#[test]
fn conflicts_and_unsupported_fields_are_not_treated_as_alac() {
    for stream in [
        fields(&[("audioFormat", 1 << 24), ("ct", 2)]),
        fields(&[("audioFormat", 1 << 23), ("sr", 44100)]),
        fields(&[("audioFormat", 3 << 24)]),
        fields(&[("ct", 8), ("spf", 1024)]),
        fields(&[("ct", 4), ("spf", 480)]),
        fields(&[("ct", 9)]),
        fields(&[("spf", 0)]),
        fields(&[("spf", 4097)]),
        fields(&[("sr", 44100), ("sampleRate", 48000)]),
    ] {
        assert!(select(&stream).is_none());
    }
    for value in [
        Value::from(-1i64),
        Value::from(1u64 << 40),
        Value::Real(44100.2),
        Value::Real(f64::NAN),
        Value::from("44100"),
    ] {
        let mut stream = fields(&[("ct", 8)]);
        stream.insert("sr".into(), value);
        assert!(select(&stream).is_none());
    }
}

struct Host;
impl AudioHandler for Host {
    fn mirror_decoder(&self, _: MirrorCodec, _: u32) -> Option<Box<dyn MirrorDecoder>> {
        Some(Box::new(Sum(0.0)))
    }
    fn audio_init(&self, _: AudioFormat) -> Box<dyn AudioSession> {
        unreachable!()
    }
}

struct Sum(f32);
impl MirrorDecoder for Sum {
    fn decode(&mut self, data: &[u8], out: &mut [f32]) -> bool {
        let [n] = data else {
            self.reset();
            return false;
        };
        self.0 += f32::from(*n);
        out.fill(self.0);
        true
    }
    fn reset(&mut self) {
        self.0 = 0.0;
    }
}

#[derive(Default)]
struct Report(Option<(MirrorCodec, u32, u64, u64)>);
impl AudioSession for Report {
    fn audio_process(&mut self, _: &[f32]) {
        unreachable!()
    }
    fn on_mirror_aac(&mut self, codec: MirrorCodec, rate: u32, ok: u64, bad: u64) {
        self.0 = Some((codec, rate, ok, bad));
    }
}

fn packet(seq: u16, data: &[u8]) -> Vec<u8> {
    let mut rtp = vec![0x80, 96, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    rtp[2..4].copy_from_slice(&seq.to_be_bytes());
    rtp.extend_from_slice(data);
    rtp
}

fn buffer(ct: u32) -> RaopBuffer {
    let input = select(&fields(&[("ct", ct)])).unwrap().input();
    RaopBuffer::for_rtp(input, None, &Host).unwrap()
}

#[test]
fn aac_requires_a_host_decoder() {
    struct Plain;
    impl AudioHandler for Plain {
        fn audio_init(&self, _: AudioFormat) -> Box<dyn AudioSession> {
            unreachable!()
        }
    }
    let selection = select(&fields(&[("ct", 8)])).unwrap();
    assert!(RaopBuffer::for_rtp(selection.input(), None, &Plain).is_none());
    let legacy = select(&Dictionary::new()).unwrap();
    assert!(RaopBuffer::for_rtp(legacy.input(), None, &Plain).is_some());
}

#[tokio::test(start_paused = true)]
async fn reorder_retransmit_wrap_and_duplicate_are_decoded_in_playback_order() {
    let mut buf = buffer(8);
    let mut report = Report::default();
    buf.report_mirror(&mut report);
    assert_eq!(report.0, Some((AacEld, 44100, 0, 0)));
    assert_eq!(buf.queue(&packet(65534, &[1]), true), 1);
    assert_eq!(buf.queue(&packet(0, &[3]), true), 1);
    assert_eq!(buf.queue(&packet(0, &[50]), true), 0);
    assert_eq!(buf.dequeue(false).unwrap(), &[1.0; 960]);
    tokio::time::advance(std::time::Duration::from_millis(1)).await;
    assert!(buf.dequeue(false).is_none());
    assert_eq!(buf.queue(&packet(65535, &[2]), true), 1);
    assert_eq!(buf.dequeue(false).unwrap(), &[3.0; 960]);
    assert_eq!(buf.dequeue(false).unwrap(), &[6.0; 960]);
    assert!(buf.dequeue(false).is_none());
    buf.report_mirror(&mut report);
    assert_eq!(report.0, Some((AacEld, 44100, 3, 0)));
}

#[test]
fn loss_and_flush_drop_history_without_faking_decode_success() {
    let mut buf = buffer(4);
    assert_eq!(buf.queue(&packet(8, &[1]), true), 1);
    assert_eq!(buf.queue(&packet(10, &[3]), true), 1);
    assert_eq!(buf.dequeue(true).unwrap(), &[1.0; 2048]);
    assert_eq!(buf.dequeue(true).unwrap(), &[0.0; 2048]);
    assert_eq!(buf.dequeue(true).unwrap(), &[3.0; 2048]);
    assert_eq!(buf.queue(&packet(11, &[4]), true), 1);
    buf.flush(12);
    assert!(buf.dequeue(true).is_none());
    assert_eq!(buf.queue(&packet(12, &[5]), true), 1);
    assert_eq!(buf.dequeue(true).unwrap(), &[5.0; 2048]);
    let mut report = Report::default();
    buf.report_mirror(&mut report);
    assert_eq!(report.0, Some((AacLc, 44100, 3, 0)));
}

#[test]
fn bad_units_do_not_replay_old_output_or_stall_ready_frames() {
    let mut buf = buffer(8);
    assert_eq!(buf.queue(&packet(1, &[]), true), -1);
    assert_eq!(buf.queue(&packet(1, &[9; 32768]), true), -1);
    for (seq, payload) in [(1, &[1][..]), (2, &[9, 9]), (3, &[2])] {
        assert_eq!(buf.queue(&packet(seq, payload), true), 1);
    }
    assert_eq!(buf.dequeue(true).unwrap(), &[1.0; 960]);
    assert_eq!(buf.dequeue(true).unwrap(), &[2.0; 960]);
    assert!(buf.dequeue(true).is_none());
    let mut report = Report::default();
    buf.report_mirror(&mut report);
    assert_eq!(report.0, Some((AacEld, 44100, 2, 1)));
}

#[test]
fn mirror_pcm_is_s16le_stereo_and_classic_l16_remains_network_order() {
    let selection = select(&fields(&[("ct", 1), ("spf", 1), ("audioFormat", 1 << 15)])).unwrap();
    let mut pcm = RaopBuffer::for_rtp(selection.input(), None, &Host).unwrap();
    assert_eq!(pcm.queue(&packet(1, &[0, 64, 0, 128]), true), 1);
    assert_eq!(pcm.dequeue(false).unwrap(), &[0.5, -1.0]);
    assert_eq!(pcm.queue(&packet(2, &[1, 2]), true), -1);
    assert_eq!(pcm.queue(&packet(2, &[0; 8]), true), -1);
    let mut classic = RaopBuffer::for_rtp(
        super::super::rtp::RtpInput::Sdp {
            rtpmap: "96 L16/48000/2".into(),
            fmtp: None,
        },
        None,
        &Host,
    )
    .unwrap();
    assert_eq!(classic.queue(&packet(1, &[64, 0, 128, 0]), true), 1);
    assert_eq!(classic.dequeue(false).unwrap(), &[0.5, -1.0]);
}
