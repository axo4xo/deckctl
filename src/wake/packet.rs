use crate::config::MacAddr;

pub const LENGTH: usize = 102;

/// Six 0xff bytes, then the target MAC sixteen times.
pub fn magic_packet(mac: MacAddr) -> [u8; LENGTH] {
    let mut packet = [0xff; LENGTH];
    for chunk in packet[6..].as_chunks_mut::<6>().0 {
        *chunk = mac.0;
    }
    packet
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn exact_bytes() {
        let packet = magic_packet(MacAddr([0x02, 0x00, 0x5e, 0x10, 0x20, 0x30]));
        assert_eq!(packet.len(), 102);
        let mut expected = vec![0xff; 6];
        for _ in 0..16 {
            expected.extend([0x02, 0x00, 0x5e, 0x10, 0x20, 0x30]);
        }
        assert_eq!(packet.as_slice(), expected);
    }

    proptest! {
        #[test]
        fn every_mac_is_repeated_sixteen_times(mac: [u8; 6]) {
            let packet = magic_packet(MacAddr(mac));
            prop_assert!(packet[..6].iter().all(|b| *b == 0xff));
            prop_assert!(packet[6..].chunks(6).all(|c| c == mac));
            prop_assert_eq!(packet[6..].chunks(6).count(), 16);
        }
    }
}
