// SPDX-License-Identifier: LGPL-3.0-or-later
//! AirPlay Lite: serialize the receiver's public fields for an external publisher.

use super::AirPlayServiceInfo;
use std::{collections::HashSet, io};

impl AirPlayServiceInfo {
    /// Return DNS-SD TXT RDATA in AirPlay, RAOP order without starting a responder.
    /// Preserve each field's original position, case and UTF-8 bytes.
    ///
    /// # Errors
    ///
    /// Invalid or duplicate keys, empty records and length overflows are rejected.
    pub fn txt_records(&self) -> io::Result<(Vec<u8>, Vec<u8>)> {
        Ok((encode(&self.airplay_txt)?, encode(&self.raop_txt)?))
    }
}

fn encode(fields: &[(String, String)]) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "invalid DNS-SD TXT record");
    if fields.is_empty() {
        return Err(invalid());
    }
    let mut keys = HashSet::new();
    let mut bytes = Vec::new();
    for (key, value) in fields {
        // RFC 6763 section 6 uses one length octet per key=value entry.
        let len = u8::try_from(key.len() + 1 + value.len()).map_err(|_| invalid())?;
        if key.is_empty()
            || !key.bytes().all(|b| (b' '..=b'~').contains(&b) && b != b'=')
            || !keys.insert(key.to_ascii_lowercase())
            || bytes.len() + 1 + usize::from(len) > usize::from(u16::MAX)
        {
            return Err(invalid());
        }
        bytes.push(len);
        bytes.extend_from_slice(key.as_bytes());
        bytes.push(b'=');
        bytes.extend_from_slice(value.as_bytes());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_wire_order_and_counts_utf8_bytes() {
        let mut info = AirPlayServiceInfo::new("Desk", 7100, &[2, 3, 4, 5, 6, 7], false);
        info.airplay_txt = vec![("Z".into(), "机".into()), ("a".into(), String::new())];
        info.raop_txt = vec![("cn".into(), "0,1".into())];
        let (screen, audio) = info.txt_records().unwrap();
        assert_eq!(screen, "\x05Z=机\x02a=".as_bytes());
        assert_eq!(audio, b"\x06cn=0,1");
    }

    #[test]
    fn refuses_partial_or_ambiguous_records() {
        assert!(encode(&[("x".into(), "a".repeat(253))]).is_ok());
        for invalid in [
            vec![],
            vec![(String::new(), "1".into())],
            vec![("x=y".into(), "z".into())],
            vec![("x".into(), "a".repeat(254))],
            vec![("x".into(), "1".into()), ("X".into(), "2".into())],
        ] {
            assert_eq!(
                encode(&invalid).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
    }

    #[cfg(feature = "ap2")]
    #[test]
    fn both_ap2_records_match_the_supplied_ordered_fields() {
        let info = AirPlayServiceInfo::new_airplay2(
            "Desk",
            7100,
            &[2, 3, 4, 5, 6, 7],
            false,
            &"ab".repeat(32),
            "12345678-1234-1234-1234-123456789abc",
            true,
            false,
        );
        let (screen, audio) = info.txt_records().unwrap();
        for (bytes, fields) in [(screen, info.airplay_txt), (audio, info.raop_txt)] {
            let mut tail = bytes.as_slice();
            for (key, value) in fields {
                let (&len, data) = tail.split_first().unwrap();
                let (entry, rest) = data.split_at(usize::from(len));
                assert_eq!(entry, format!("{key}={value}").as_bytes());
                tail = rest;
            }
            assert!(tail.is_empty());
        }
    }
}
