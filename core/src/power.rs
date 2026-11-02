//! Locking, sleeping and waking the desktop from the phone. The desktop only
//! obeys with its switch on, since a stolen paired phone could otherwise keep
//! locking it. Waking is Wake-on-LAN: a magic packet to the desktop's network
//! cards, the only thing that reaches a machine that's asleep.

/// Most network cards a desktop tells phones about.
pub const MAX_MACS: usize = 8;

/// The UDP port magic packets usually go to.
pub const WAKE_PORT: u16 = 9;

/// `aa:bb:cc:dd:ee:ff` (or with dashes), as six bytes. All zeros, and
/// multicast addresses, aren't a network card's.
pub fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let mut mac = [0u8; 6];
    let mut parts = text.trim().split([':', '-']);
    for byte in &mut mac {
        let part = parts.next()?;
        if part.len() != 2 {
            return None;
        }
        *byte = u8::from_str_radix(part, 16).ok()?;
    }
    let real = parts.next().is_none() && mac != [0; 6] && mac[0] & 1 == 0;
    real.then_some(mac)
}

/// Six bytes of `ff`, then the address sixteen times.
pub fn magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut packet = [0xff; 102];
    for chunk in packet[6..].as_chunks_mut::<6>().0 {
        *chunk = mac;
    }
    packet
}

/// The addresses in `macs` that make sense, in a tidy form and at most
/// [`MAX_MACS`] of them: what came over the link is untrusted.
pub fn clean_macs<'a>(macs: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut clean: Vec<String> = Vec::new();
    for text in macs {
        let Some(mac) = parse_mac(text) else {
            continue;
        };
        let tidy = mac
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":");
        if !clean.contains(&tidy) {
            clean.push(tidy);
        }
        if clean.len() == MAX_MACS {
            break;
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses() {
        let mac = [0xaa, 0xbb, 0xcc, 0x01, 0x02, 0x03];
        assert_eq!(parse_mac("aa:bb:cc:01:02:03"), Some(mac));
        assert_eq!(parse_mac("AA-BB-CC-01-02-03\n"), Some(mac));
    }

    #[test]
    fn refuses_what_isnt_a_card() {
        for text in [
            "",
            "aa:bb:cc:01:02",
            "aa:bb:cc:01:02:03:04",
            "aa:bb:cc:01:02:0",
            "aa:bb:cc:01:02:zz",
            "00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff",
            "01:00:5e:00:00:01",
        ] {
            assert_eq!(parse_mac(text), None, "{text}");
        }
    }

    #[test]
    fn magic_packet_is_as_specified() {
        let mac = [1, 2, 3, 4, 5, 6];
        let packet = magic_packet(mac);
        assert_eq!(packet[..6], [0xff; 6]);
        for repeat in packet[6..].chunks(6) {
            assert_eq!(repeat, mac);
        }
    }

    #[test]
    fn cleans_what_came_over_the_link() {
        let many: Vec<String> = (0..20).map(|i| format!("02:00:00:00:00:{i:02x}")).collect();
        assert_eq!(clean_macs(many.iter().map(String::as_str)).len(), MAX_MACS);
        assert_eq!(
            clean_macs(["AA-BB-CC-01-02-03", "aa:bb:cc:01:02:03", "rubbish"]),
            ["aa:bb:cc:01:02:03"]
        );
    }
}
