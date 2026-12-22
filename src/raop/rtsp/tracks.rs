// AirPlay Lite, 2026-12-23. A track stop is not a disconnect.
//! Parse the optional list before retiring any track. A malformed list must
//! never tear down the entire control connection.
use plist::Value;
use std::io::Cursor;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Tracks {
    pub audio: bool,
    pub video: bool,
}

pub(super) fn selected(body: &[u8]) -> Result<Option<Tracks>, ()> {
    if body.is_empty() {
        return Ok(None);
    }
    let root = Value::from_reader(Cursor::new(body)).map_err(|_| ())?;
    let Some(streams) = root.as_dictionary().ok_or(())?.get("streams") else {
        return Ok(None);
    };
    let streams = streams.as_array().ok_or(())?;
    if streams.is_empty() {
        return Ok(None);
    }
    let mut selected = Tracks::default();
    for track in streams {
        match track
            .as_dictionary()
            .and_then(|t| t.get("type"))
            .and_then(Value::as_unsigned_integer)
        {
            Some(96 | 103) if !selected.audio => selected.audio = true,
            Some(110) if !selected.video => selected.video = true,
            _ => return Err(()),
        }
    }
    Ok(Some(selected))
}
