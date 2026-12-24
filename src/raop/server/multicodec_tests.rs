//! Loopback only. No discovery, device connection or media.
use super::*;
use crate::net::access::{Policy, Stage};
use std::{future::Future, net::SocketAddr, pin::Pin};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

struct Probe;

impl AudioHandler for Probe {
    fn audio_init(&self, _: AudioFormat) -> Box<dyn AudioSession> {
        unreachable!()
    }
}

impl crate::VideoHandler for Probe {
    fn video_init(&self) -> Box<dyn crate::VideoSession> {
        unreachable!()
    }
}

impl Policy for Probe {
    fn accepts(&self, local: SocketAddr, peer: SocketAddr) -> bool {
        local.ip().is_loopback() && peer.ip().is_loopback()
    }

    fn approve(&self, _: SocketAddr) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async { false })
    }

    fn progress(&self, _: Stage, _: Option<u16>) {}
    fn retired(&self) {}
}

async fn info(port: u16) -> plist::Value {
    let mut tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    tcp.write_all(b"GET /info?txtAirPlay&txtRAOP RTSP/1.0\r\nCSeq: 1\r\n\r\n")
        .await
        .unwrap();
    let mut reader = BufReader::new(tcp);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(line.contains(" 200 "));
    let mut length = 0;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
        if line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
    }
    assert!((1..65536).contains(&length));
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).await.unwrap();
    plist::Value::from_reader(std::io::Cursor::new(bytes)).unwrap()
}

#[tokio::test]
async fn multicodec_is_opt_in_and_consistent_across_discovery_and_info() {
    for enabled in [false, true] {
        let mut server = RaopServer::builder()
            .mode(AirPlayMode::AirPlay2)
            .bind(
                BindConfig::new()
                    .addrs(["127.0.0.1".parse().unwrap()])
                    .port(0)
                    .exact_port(),
            )
            .display_size(3840, 2160)
            .display_fps(60)
            .screen_multicodec(enabled)
            .video_handler(Arc::new(Probe))
            .access_policy(Arc::new(Probe))
            .build(Arc::new(Probe))
            .unwrap();
        let records = server.start_managed().await.unwrap();
        let value = tokio::time::timeout(std::time::Duration::from_secs(4), info(records.port))
            .await
            .unwrap();
        server.stop().await;
        let fields = value.as_dictionary().unwrap();
        let expected = if enabled {
            "0x527FFEE6,0x400"
        } else {
            "0x527FFEE6,0x0"
        };
        for (items, key) in [
            (&records.airplay_txt, "features"),
            (&records.raop_txt, "ft"),
        ] {
            assert_eq!(
                items.iter().find(|(name, _)| name == key).unwrap().1,
                expected
            );
        }
        let flags = 0x527FFEE6_u64 | (u64::from(enabled) << 42);
        assert_eq!(fields["features"].as_unsigned_integer(), Some(flags));
        let (airplay, raop) = records.txt_records().unwrap();
        assert_eq!(fields["txtAirPlay"].as_data().unwrap(), airplay);
        assert_eq!(fields["txtRAOP"].as_data().unwrap(), raop);
        let display = fields["displays"].as_array().unwrap()[0]
            .as_dictionary()
            .unwrap();
        assert_eq!(display["widthPixels"].as_unsigned_integer(), Some(3840));
        assert_eq!(display["heightPixels"].as_unsigned_integer(), Some(2160));
        assert_eq!(display["maxFPS"].as_unsigned_integer(), Some(60));
        assert_eq!(display["refreshRate"].as_real(), Some(1.0 / 60.0));
    }
}

#[tokio::test]
async fn screen_audio_offers_only_the_selected_codec_in_txt_and_info() {
    use crate::raop::{MirrorCodec::*, ScreenAudioCodec::*};
    for (codec, cn, mask) in [
        (Alac, "1", 0x140000),
        (Aac(AacEld), "3", 0x3000000),
        (Pcm, "0", 0x8800),
        (Aac(AacLc), "2", 0xc00000),
    ] {
        let mut server = RaopServer::builder()
            .mode(AirPlayMode::AirPlay2)
            .bind(
                BindConfig::new()
                    .addrs(["127.0.0.1".parse().unwrap()])
                    .port(0)
                    .exact_port(),
            )
            .screen_audio(codec)
            .video_handler(Arc::new(Probe))
            .access_policy(Arc::new(Probe))
            .build(Arc::new(Probe))
            .unwrap();
        let records = server.start_managed().await.unwrap();
        let value = tokio::time::timeout(std::time::Duration::from_secs(4), info(records.port))
            .await
            .unwrap();
        server.stop().await;
        assert_eq!(
            records
                .raop_txt
                .iter()
                .find(|(key, _)| key == "cn")
                .unwrap()
                .1,
            cn
        );
        let fields = value.as_dictionary().unwrap();
        let (_, raop) = records.txt_records().unwrap();
        assert_eq!(fields["txtRAOP"].as_data().unwrap(), raop);
        let formats = fields["audioFormats"].as_array().unwrap();
        assert_eq!(formats.len(), 2);
        for (kind, entry) in [100, 101].into_iter().zip(formats) {
            let entry = entry.as_dictionary().unwrap();
            assert_eq!(entry["type"].as_unsigned_integer(), Some(kind));
            assert_eq!(entry["audioInputFormats"].as_unsigned_integer(), Some(0));
            assert_eq!(
                entry["audioOutputFormats"].as_unsigned_integer(),
                Some(mask)
            );
        }
    }
}
