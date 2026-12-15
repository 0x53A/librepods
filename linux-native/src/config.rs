//! Startup preferences. Headset settings remain owned by the headset and are not
//! replayed on reconnect, so another host's changes are not silently overwritten.
use serde::Deserialize;
use std::path::{Path, PathBuf};
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub device: Option<String>,
    pub media: Option<crate::media::Config>,
    #[serde(default)]
    pub publish_battery: bool,
    #[serde(default)]
    pub recover_after_stop: bool,
    #[serde(default = "enabled")]
    pub microphone_enabled: bool,
}
fn enabled() -> bool {
    true
}
impl Default for Config {
    fn default() -> Self {
        Self {
            device: None,
            media: None,
            publish_battery: false,
            recover_after_stop: false,
            microphone_enabled: true,
        }
    }
}
impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        use anyhow::Context;
        use std::io::Read;
        let mut data = Vec::new();
        std::fs::File::open(path)
            .with_context(|| format!("opening {}", path.display()))?
            .take(16385)
            .read_to_end(&mut data)
            .with_context(|| format!("reading {}", path.display()))?;
        anyhow::ensure!(data.len() <= 16384, "configuration is too large");
        serde_json::from_slice(&data).context("invalid LibrePods configuration")
    }
    pub fn default_path() -> Option<PathBuf> {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|p| Path::new(p).is_absolute())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|p| p.join("librepods/config.json"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_is_strict_and_has_explicit_capture_default() {
        let c: Config = serde_json::from_str(r#"{"device":"AA:BB:CC:DD:EE:FF"}"#).unwrap();
        assert!(c.microphone_enabled);
        assert!(!c.recover_after_stop);
        assert!(serde_json::from_str::<Config>(r#"{"microfone_enabled":false}"#).is_err());
    }
}
