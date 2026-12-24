//! A sender may announce the mirror and its sound in one SETUP or separately.
//! Keep each answer in request order and only advertise ports owned by the track.
use super::{RaopConnection, prepare_stream_rc, setup_stream_buffered, setup_stream_realtime};
use plist::{Dictionary, Value};

pub(super) fn setup(conn: &mut RaopConnection, items: &[Value]) -> Option<Dictionary> {
    // One audio track, one video track and one remote-control channel at most.
    if !(1..=3).contains(&items.len()) {
        return None;
    }
    let mut replies = Vec::with_capacity(items.len());
    let mut audio = None;
    let mut remote = None;
    #[cfg(feature = "video")]
    let mut video = None;
    for (index, item) in items.iter().enumerate() {
        let fields = item.as_dictionary()?;
        let kind = fields.get("type")?.as_unsigned_integer()?;
        match kind {
            96 | 103 if audio.is_none() => audio = Some((index, kind, fields)),
            #[cfg(feature = "video")]
            110 if video.is_none() => video = Some((index, fields)),
            130 if remote.is_none() => remote = Some((index, fields)),
            // Preserve the existing acknowledgement of an unknown single stream.
            n if items.len() == 1 => tracing::warn!(stream_type = n, "Unknown AP2 stream type"),
            _ => return None,
        }
        let mut reply = Dictionary::new();
        reply.insert("type".into(), kind.into());
        replies.push(reply);
    }

    #[cfg(feature = "video")]
    let start_video = match video {
        Some((i, fields)) => Some(super::prepare_stream_video(conn, fields, &mut replies[i])?),
        None => None,
    };
    let data_listener = match remote {
        Some((i, fields)) => match prepare_stream_rc(conn, fields, &mut replies[i])? {
            super::RcChannel::Waiting(listener) => Some(listener),
            super::RcChannel::Acknowledged => None,
        },
        None => None,
    };
    if let Some((i, kind, fields)) = audio {
        if kind == 96 {
            setup_stream_realtime(conn, fields, &mut replies[i])?;
        } else {
            setup_stream_buffered(conn, fields, &mut replies[i])?;
        }
    }
    if let Some(listener) = data_listener {
        conn.media_tasks.data.spawn(async move {
            if listener.accept().await.is_ok() {
                tracing::debug!("RC data channel connected");
            }
        });
    }
    #[cfg(feature = "video")]
    if let Some(start) = start_video {
        start(conn);
    }
    let mut result = Dictionary::new();
    result.insert(
        "streams".into(),
        Value::Array(replies.into_iter().map(Value::Dictionary).collect()),
    );
    Some(result)
}
