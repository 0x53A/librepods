//! AACP microphone wire format, based on Luan Ademi's LibrePods PR #655.
//! Copyright (C) LibrePods contributors. SPDX-License-Identifier: GPL-3.0-or-later
use anyhow::{Result, bail};
pub const RATE: u32 = 64_000;
pub const FRAME_SAMPLES: usize = 480;
pub const HANDSHAKE: &[u8] = &[0, 0, 4, 0, 1, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
pub const FEATURES: &[u8] = &[4, 0, 4, 0, 0x4d, 0, 0xff, 0, 0, 0, 0, 0, 0, 0];
pub const NOTIFICATIONS: &[u8] = &[4, 0, 4, 0, 0x0f, 0, 0xff, 0xff, 0xff, 0xff];
pub const START: &[u8] = &[
    4, 0, 4, 0, 0x58, 0, 0, 0, 9, 0, 0, 1, 0x82, 0, 0, 0, 4, 0x96, 0,
];
pub const STOP: &[u8] = &[4, 0, 4, 0, 0x58, 0, 0, 0, 2, 0, 3, 1];

pub fn is_audio(packet: &[u8]) -> bool {
    packet.starts_with(&[4, 0, 4, 0, 0x58, 0, 1, 0])
}
/// Validate the entire SDU before passing any unit to the decoder.
/// Timestamps are preserved for diagnostics; their clock semantics are not assumed.
pub fn access_units(packet: &[u8]) -> Result<Vec<(u32, &[u8])>> {
    if !is_audio(packet) || packet.len() < 22 {
        bail!("invalid audio header");
    }
    let mut units = Vec::with_capacity(8);
    let mut at = 22;
    while at < packet.len() {
        if packet.len() - at < 5 {
            bail!("truncated audio unit header");
        }
        let stamp = u32::from_le_bytes(packet[at..at + 4].try_into().unwrap());
        let size = packet[at + 4] as usize;
        at += 5;
        if size == 0 || size > packet.len() - at {
            bail!("invalid audio unit length");
        }
        if units.len() >= 64 {
            bail!("too many audio units in one SDU");
        }
        units.push((stamp, &packet[at..at + size]));
        at += size;
    }
    if units.is_empty() {
        bail!("empty audio SDU");
    }
    Ok(units)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_tail_rejects_whole_packet() {
        let mut p = vec![0; 22];
        p[..8].copy_from_slice(&[4, 0, 4, 0, 0x58, 0, 1, 0]);
        p.extend_from_slice(&[1, 0, 0, 0, 2, 0xab, 0xcd]);
        assert_eq!(access_units(&p).unwrap(), vec![(1, &[0xab, 0xcd][..])]);
        p.push(0);
        assert!(access_units(&p).is_err());
    }
    #[test]
    fn every_truncation_is_bounded() {
        for n in 0..100 {
            let p = vec![0; n];
            assert!(access_units(&p).is_err());
        }
        assert!(!is_audio(START));
        assert!(!is_audio(STOP));
    }
}

#[cfg(test)]
mod bounds_tests {
    use super::*;
    #[test]
    fn oversized_audio_batch_is_rejected_before_decode() {
        let mut p = vec![0; 22];
        p[..8].copy_from_slice(&[4, 0, 4, 0, 0x58, 0, 1, 0]);
        for _ in 0..64 {
            p.extend_from_slice(&[0, 0, 0, 0, 1, 0]);
        }
        assert_eq!(access_units(&p).unwrap().len(), 64);
        p.extend_from_slice(&[0, 0, 0, 0, 1, 0]);
        assert!(access_units(&p).is_err());
    }
}
