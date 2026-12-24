//! Listener scope for desktop-managed mirror sessions.
use crate::net::access::Profile;
use std::net::IpAddr;

/// Never let an empty list reach the HTTP server's wildcard default.
/// Loopback is a separate local-only profile, never mixed with a LAN.
pub(super) fn transient_targets(addrs: &[IpAddr]) -> bool {
    if let [IpAddr::V4(ip)] = addrs
        && ip.is_loopback()
    {
        return true;
    }
    !addrs.is_empty()
        && addrs.iter().enumerate().all(|(index, addr)| {
            matches!(addr, IpAddr::V4(ip) if ip.is_private()) && !addrs[..index].contains(addr)
        })
}

pub(super) fn allowed(profile: Profile, addrs: &[IpAddr], has_pin: bool) -> bool {
    match profile {
        Profile::TransientMirror => transient_targets(addrs),
        Profile::Protected => {
            // A PIN-protected desktop receiver may have Ethernet and Wi-Fi
            // active together. Every additional binding must be explicit,
            // distinct and private, with the same PIN policy for all of them.
            matches!(addrs, [addr] if !addr.is_unspecified() && (addr.is_loopback() || has_pin))
                || (has_pin && addrs.len() > 1 && transient_targets(addrs))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAN: [IpAddr; 3] = [
        IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 20, 2)),
        IpAddr::V4(std::net::Ipv4Addr::new(10, 8, 1, 7)),
        IpAddr::V4(std::net::Ipv4Addr::new(172, 21, 4, 11)),
    ];

    #[test]
    fn transient_addresses_are_distinct_and_private_or_just_loopback() {
        assert!(allowed(Profile::TransientMirror, &LAN, false));
        assert!(transient_targets(&LAN[..1]));
        assert!(transient_targets(&["127.0.0.1".parse().unwrap()]));
        assert!(!transient_targets(&[]));
        assert!(!transient_targets(&[LAN[0], LAN[1], LAN[0]]));
        for invalid in [
            "0.0.0.0",
            "127.0.0.1",
            "169.254.10.2",
            "172.32.0.3",
            "224.0.0.251",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:10.1.2.3",
            "fd00::2",
        ] {
            let ip = invalid.parse().unwrap();
            assert!(!transient_targets(&[LAN[0], ip]));
            assert!(!transient_targets(&[ip, LAN[1]]));
        }
    }

    #[test]
    fn protected_receiver_requires_pin_on_every_lan_and_never_mixes_in_loopback() {
        assert!(!allowed(Profile::Protected, &[], true));
        assert!(allowed(Profile::Protected, &LAN, true));
        assert!(!allowed(Profile::Protected, &LAN, false));
        for bad in [
            LAN[0],
            "127.0.0.1".parse().unwrap(),
            "0.0.0.0".parse().unwrap(),
            "192.0.2.1".parse().unwrap(),
        ] {
            assert!(!allowed(Profile::Protected, &[LAN[0], bad], true));
        }
        assert!(!allowed(Profile::Protected, &LAN[..1], false));
        assert!(allowed(Profile::Protected, &LAN[..1], true));
        assert!(allowed(
            Profile::Protected,
            &["127.0.0.1".parse().unwrap()],
            false
        ));
        assert!(!allowed(
            Profile::Protected,
            &["0.0.0.0".parse().unwrap()],
            true
        ));
    }
}
