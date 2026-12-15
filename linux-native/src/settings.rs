//! Validated device controls. Values follow upstream AAP Definitions and linux/rust.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub struct Setting {
    pub name: &'static str,
    pub label: &'static str,
    pub id: u8,
    pub kind: Kind,
}
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Toggle,
    Mode,
    Percent,
    Cycle,
}
pub const SETTINGS: &[Setting] = &[
    Setting {
        name: "noise-control",
        label: "Noise control",
        id: 0x0d,
        kind: Kind::Mode,
    },
    Setting {
        name: "conversation-awareness",
        label: "Conversation Awareness",
        id: 0x28,
        kind: Kind::Toggle,
    },
    Setting {
        name: "personalized-volume",
        label: "Personalized Volume",
        id: 0x26,
        kind: Kind::Toggle,
    },
    Setting {
        name: "allow-off",
        label: "Allow Off listening mode",
        id: 0x34,
        kind: Kind::Toggle,
    },
    Setting {
        name: "adaptive-strength",
        label: "Adaptive noise filtering",
        id: 0x2e,
        kind: Kind::Percent,
    },
    Setting {
        name: "noise-cycle",
        label: "Stem noise-control cycle",
        id: 0x1a,
        kind: Kind::Cycle,
    },
];
impl Setting {
    pub fn parse(&self, value: &str) -> Result<u8> {
        let n = match self.kind {
            Kind::Toggle => match value {
                "on" => 1,
                "off" => 2,
                _ => bail!("expected on or off"),
            },
            Kind::Mode => match value {
                "off" => 1,
                "anc" => 2,
                "transparency" => 3,
                "adaptive" => 4,
                _ => bail!("expected off, anc, transparency or adaptive"),
            },
            Kind::Percent => {
                let n: u8 = value.parse()?;
                if n > 100 {
                    bail!("expected 0..100");
                }
                n
            }
            Kind::Cycle => {
                let mut mask = 0u8;
                for mode in value.split(',') {
                    mask |= match mode {
                        "off" => 1,
                        "anc" => 2,
                        "transparency" => 4,
                        "adaptive" => 8,
                        _ => bail!("invalid cycle mode"),
                    };
                }
                if mask.count_ones() < 2 {
                    bail!("cycle requires at least two distinct modes");
                }
                mask
            }
        };
        Ok(n)
    }
    pub fn display(&self, value: [u8; 4]) -> Option<String> {
        if value[1..] != [0, 0, 0] {
            return None;
        }
        let n = value[0];
        Some(match self.kind {
            Kind::Toggle => match n {
                1 => "on".into(),
                2 => "off".into(),
                _ => return None,
            },
            Kind::Mode => match n {
                1 => "off".into(),
                2 => "anc".into(),
                3 => "transparency".into(),
                4 => "adaptive".into(),
                _ => return None,
            },
            Kind::Percent if n <= 100 => n.to_string(),
            Kind::Percent => return None,
            Kind::Cycle if n <= 15 && n.count_ones() >= 2 => {
                [(1, "off"), (2, "anc"), (4, "transparency"), (8, "adaptive")]
                    .into_iter()
                    .filter(|(bit, _)| n & bit != 0)
                    .map(|(_, s)| s)
                    .collect::<Vec<_>>()
                    .join(",")
            }
            Kind::Cycle => return None,
        })
    }
}
#[derive(Clone, Debug)]
pub enum Command {
    Set { id: u8, value: u8 },
    Rename(String),
    Refresh,
}
impl Command {
    pub fn setting(name: &str, value: &str) -> Result<Self> {
        let setting = SETTINGS
            .iter()
            .find(|s| s.name == name)
            .ok_or_else(|| anyhow::anyhow!("unknown setting"))?;
        Ok(Self::Set {
            id: setting.id,
            value: setting.parse(value)?,
        })
    }
    pub fn rename(name: &str) -> Result<Self> {
        if name.trim().is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
            bail!("name must contain 1..64 UTF-8 bytes and no control characters");
        }
        Ok(Self::Rename(name.into()))
    }
    pub fn packet(&self) -> Vec<u8> {
        match self {
            Self::Set { id, value } => vec![4, 0, 4, 0, 9, 0, *id, *value, 0, 0, 0],
            Self::Rename(name) => {
                let mut p = vec![4, 0, 4, 0, 0x1a, 0, 1, name.len() as u8, 0];
                p.extend(name.as_bytes());
                p
            }
            Self::Refresh => crate::protocol::NOTIFICATIONS.to_vec(),
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceState {
    pub batteries: BTreeMap<String, Battery>,
    /// Primary and secondary roles, NOT left and right.
    pub ears: Option<[String; 2]>,
    pub settings: BTreeMap<String, String>,
    pub information: BTreeMap<String, String>,
    pub conversation_level: Option<u8>,
}
impl DeviceState {
    pub fn wearing(&self) -> Option<bool> {
        let ears = self.ears.as_ref()?;
        if ears.iter().any(|s| s == "in-ear") {
            return Some(true);
        }
        ears.iter()
            .all(|s| matches!(s.as_str(), "out-of-ear" | "in-case" | "disconnected"))
            .then_some(false)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Battery {
    pub percent: Option<u8>,
    pub state: String,
}

/// Parse into a copy, then commit. Malformed packets never partially change status.
pub fn apply(packet: &[u8], state: &mut DeviceState) -> Result<bool> {
    if !packet.starts_with(&[4, 0, 4, 0]) || packet.len() < 6 || packet[5] != 0 {
        return Ok(false);
    }
    let mut next = state.clone();
    match packet[4] {
        4 => {
            let count = *packet
                .get(6)
                .ok_or_else(|| anyhow::anyhow!("short battery packet"))?
                as usize;
            if packet.len() != 7 + count * 5 || count > 4 {
                bail!("invalid battery length");
            }
            for p in packet[7..].chunks_exact(5) {
                let component = match p[0] {
                    1 => "headphone",
                    2 => "right",
                    4 => "left",
                    8 => "case",
                    _ => continue,
                };
                let status = match p[3] {
                    0 => "unknown",
                    1 => "charging",
                    2 => "discharging",
                    4 => "disconnected",
                    5 => "optimized-charging",
                    _ => "unknown",
                };
                next.batteries.insert(
                    component.into(),
                    Battery {
                        percent: (p[2] <= 100 && p[3] != 4).then_some(p[2]),
                        state: status.into(),
                    },
                );
            }
        }
        9 => {
            if packet.len() != 11 {
                bail!("invalid control packet length");
            }
            if let Some(s) = SETTINGS.iter().find(|s| s.id == packet[6]) {
                if let Some(value) = s.display(packet[7..11].try_into().unwrap()) {
                    next.settings.insert(s.name.into(), value);
                } else {
                    next.settings.remove(s.name);
                }
            }
        }
        6 => {
            if packet.len() != 8 {
                bail!("invalid ear packet length");
            }
            let ear = |n| {
                match n {
                    0 => "in-ear",
                    1 => "out-of-ear",
                    2 => "in-case",
                    3 => "disconnected",
                    _ => "unknown",
                }
                .to_string()
            };
            next.ears = Some([ear(packet[6]), ear(packet[7])]);
        }
        0x4b => {
            if packet.len() != 10 || packet[6..9] != [2, 0, 1] {
                bail!("invalid conversation packet");
            }
            next.conversation_level = Some(packet[9]);
        }
        0x1d => {
            // Captured Pro 2 envelope: type 02, length u16 (includes field tag),
            // field-list tag 04 00. Empty strings are positional, not padding.
            if packet.len() < 11 || packet[6] != 2 || packet[9..11] != [4, 0] {
                bail!("unknown information envelope");
            }
            let length = u16::from_le_bytes([packet[7], packet[8]]) as usize;
            if length != packet.len() - 9 {
                bail!("information envelope length mismatch");
            }
            let mut strings = packet[11..].split_inclusive(|b| *b == 0);
            let mut info = BTreeMap::new();
            for key in [
                "name",
                "model",
                "manufacturer",
                "serial",
                "firmware",
                "firmware-secondary",
                "hardware",
                "updater",
                "left-serial",
                "right-serial",
                "version",
            ] {
                let bytes = strings
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("incomplete device information"))?;
                let bytes = bytes
                    .strip_suffix(&[0])
                    .ok_or_else(|| anyhow::anyhow!("unterminated information field"))?;
                if bytes.len() > 255 {
                    bail!("oversize information field");
                }
                let value = std::str::from_utf8(bytes)?;
                if value.chars().any(char::is_control) {
                    bail!("invalid information field");
                }
                info.insert(key.into(), value.into());
            }
            if info.values().all(|s: &String| s.is_empty()) {
                bail!("empty device information");
            }
            next.information = info;
        }
        _ => return Ok(false),
    }
    let changed = next != *state;
    *state = next;
    Ok(changed)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_roundtrips_and_rejects_unvalidated_input() {
        for s in SETTINGS {
            for v in [
                "on",
                "off",
                "anc",
                "adaptive",
                "transparency",
                "0",
                "50",
                "100",
                "off,anc",
            ] {
                if let Ok(cmd) = Command::setting(s.name, v) {
                    let mut state = DeviceState::default();
                    apply(&cmd.packet(), &mut state).unwrap();
                    assert_eq!(state.settings.get(s.name).unwrap(), v);
                }
            }
        }
        for (k, v) in [
            ("adaptive-strength", "101"),
            ("noise-cycle", "anc,anc"),
            ("noise-control", "5"),
            ("raw", "1"),
        ] {
            assert!(Command::setting(k, v).is_err());
        }
        assert!(Command::rename("bad\0name").is_err());
        assert!(Command::rename(&"é".repeat(33)).is_err());
    }
    #[test]
    fn battery_atomicity_and_primary_secondary_roles() {
        let mut state = DeviceState::default();
        let p = [
            4, 0, 4, 0, 4, 0, 3, 2, 1, 100, 2, 1, 4, 1, 99, 1, 1, 8, 1, 17, 2, 1,
        ];
        apply(&p, &mut state).unwrap();
        assert_eq!(state.batteries["right"].percent, Some(100));
        let before = state.clone();
        for n in 6..p.len() {
            assert!(apply(&p[..n], &mut state).is_err());
            assert_eq!(state, before);
        }
        apply(&[4, 0, 4, 0, 6, 0, 0, 2], &mut state).unwrap();
        assert_eq!(state.ears.unwrap(), ["in-ear", "in-case"]);
    }
    #[test]
    fn arbitrary_packets_do_not_panic() {
        let mut seed = 7u64;
        for len in 0..512 {
            let mut p = vec![0; len];
            for b in &mut p {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                *b = (seed >> 32) as u8;
            }
            for op in [4, 6, 9, 0x1d, 0x4b, 0xff] {
                if len >= 6 {
                    p[..6].copy_from_slice(&[4, 0, 4, 0, op, 0]);
                }
                let _ = apply(&p, &mut DeviceState::default());
            }
        }
    }
}

#[cfg(test)]
mod metadata_tests {
    use super::*;
    #[test]
    fn information_layout_and_all_truncations() {
        // Binary prelude from the AAP Definitions.md Pro 2 metadata example.
        let mut packet = vec![4, 0, 4, 0, 0x1d, 0, 2, 0xd5, 0, 4, 0];
        for value in [
            "Test Pods",
            "A3048",
            "Apple Inc.",
            "serial",
            "firmware",
            "",
            "1.0.0",
            "updater",
            "left",
            "right",
            "version",
        ] {
            packet.extend_from_slice(value.as_bytes());
            packet.push(0);
        }
        let length = (packet.len() - 9) as u16;
        packet[7..9].copy_from_slice(&length.to_le_bytes());
        let mut state = DeviceState::default();
        apply(&packet, &mut state).unwrap();
        assert_eq!(state.information["name"], "Test Pods");
        assert_eq!(state.information["model"], "A3048");
        assert_eq!(state.information["firmware-secondary"], "");
        assert_eq!(state.information["hardware"], "1.0.0");
        for n in 6..packet.len() {
            let mut unchanged = state.clone();
            assert!(apply(&packet[..n], &mut unchanged).is_err());
            assert_eq!(state, unchanged);
        }
    }
}
