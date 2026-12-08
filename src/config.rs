//! JSON config file: server URL, optional API key, default generation settings
//! and per-model overrides (generation params + load options like context length).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::api::{GenerationSettings, LoadOptions};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub base_url: String,
    pub api_key: Option<String>,
    pub settings: GenerationSettings,
    /// Per-model generation parameters, keyed by model id. Applied when the
    /// model becomes the active chat model; written on save.
    pub model_profiles: BTreeMap<String, GenerationSettings>,
    /// Per-model load options (e.g. context length), keyed by model id.
    /// Pre-filled into the load modal and sent with load requests.
    pub load_configs: BTreeMap<String, LoadOptions>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            base_url: "http://127.0.0.1:1234".into(),
            api_key: None,
            settings: GenerationSettings::default(),
            model_profiles: BTreeMap::new(),
            load_configs: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Config {
            base_url: base_url.into(),
            ..Default::default()
        }
    }

    /// Default on-disk location: `$XDG_CONFIG_HOME/lmstudio-ratatui/config.json` or
    /// `~/.config/lmstudio-ratatui/config.json`.
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("lmstudio-ratatui").join("config.json")
    }

    /// Load from an explicit path; a missing file yields defaults (not an error).
    pub fn load_from(path: &Path) -> std::io::Result<Config> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let cfg: Config = serde_json::from_str(&text)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        fs::write(path, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_through_disk() {
        let dir = std::env::temp_dir().join(format!("lmstudio-ratatui-cfg-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut cfg = Config {
            base_url: "http://example:1234".into(),
            ..Default::default()
        };
        cfg.settings.temperature = 0.42;
        cfg.save_to(&path).unwrap();

        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded.base_url, "http://example:1234");
        assert!((loaded.settings.temperature - 0.42).abs() < f64::EPSILON);

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_is_defaults() {
        let cfg = Config::load_from(Path::new("/nonexistent/lmstudio-ratatui/config.json")).unwrap();
        assert_eq!(cfg.base_url, "http://127.0.0.1:1234");
    }

    #[test]
    fn partial_json_fills_defaults() {
        let dir = std::env::temp_dir().join(format!("lmstudio-ratatui-cfg-partial-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(&path, r#"{"base_url":"http://x:1"}"#).unwrap();
        let cfg = Config::load_from(&path).unwrap();
        assert_eq!(cfg.base_url, "http://x:1");
        assert!((cfg.settings.temperature - 0.8).abs() < f64::EPSILON);
        fs::remove_dir_all(&dir).ok();
    }
}