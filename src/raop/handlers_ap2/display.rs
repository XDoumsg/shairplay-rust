//! Advertise the virtual display's frame interval as seconds per refresh.
//! It is a request to the sender and does not prescribe the observed cadence.
use crate::raop::config;
use plist::{Dictionary, Value};

pub(super) fn describe(size: Option<(u32, u32)>, fps: i64, refresh_hz: Option<u8>) -> Value {
    let (width, height) = size.map_or(
        (config::MIRRORING_WIDTH, config::MIRRORING_HEIGHT),
        |(w, h)| (i64::from(w), i64::from(h)),
    );
    let mut display = Dictionary::new();
    display.insert("widthPixels".into(), width.into());
    display.insert("heightPixels".into(), height.into());
    display.insert("uuid".into(), config::MIRRORING_UUID.into());
    display.insert("maxFPS".into(), fps.into());
    display.insert("features".into(), config::MIRRORING_FEATURES.into());
    // Keep the upstream default presentation for callers that never
    // configured a virtual screen. Builder validation restricts the rate.
    if size.is_some() {
        display.insert("width".into(), width.into());
        display.insert("height".into(), height.into());
    }
    if size.is_some() || refresh_hz.is_some() {
        let hz = refresh_hz.map_or(fps as f64, f64::from);
        display.insert("refreshRate".into(), Value::Real(1.0 / hz));
    }
    Value::Dictionary(display)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_interval_is_in_seconds_and_max_fps_is_integral() {
        for size in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
            for fps in [30, 60, 90, 120] {
                let value = describe(Some(size), fps, None);
                let d = value.as_dictionary().unwrap();
                assert_eq!(d["widthPixels"].as_unsigned_integer(), Some(size.0.into()));
                assert_eq!(d["heightPixels"].as_unsigned_integer(), Some(size.1.into()));
                assert_eq!(d["widthPixels"], d["width"]);
                assert_eq!(d["heightPixels"], d["height"]);
                assert_eq!(d["maxFPS"].as_signed_integer(), Some(fps));
                assert_eq!(d["refreshRate"].as_real(), Some(1.0 / fps as f64));
                for hz in [30, 60, 90, 120] {
                    let value = describe(Some(size), fps, Some(hz));
                    let d = value.as_dictionary().unwrap();
                    assert_eq!(d["maxFPS"].as_signed_integer(), Some(fps));
                    assert_eq!(d["refreshRate"].as_real(), Some(1.0 / f64::from(hz)));
                }
            }
        }
        let value = describe(None, config::MIRRORING_FPS, None);
        let d = value.as_dictionary().unwrap();
        assert!(!d.contains_key("refreshRate") && !d.contains_key("width"));
    }
}
