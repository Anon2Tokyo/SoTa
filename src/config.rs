use anyhow::Result;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub device_id: String,
    #[serde(default)]
    pub cookie: String,
    #[serde(default)]
    pub bdms_path: String,
    #[serde(default = "default_volume")]
    pub volume: f32,
}

fn default_volume() -> f32 {
    0.8
}

impl AppConfig {
    pub fn config_path() -> PathBuf {
        let primary = PathBuf::from("sota.json");
        if primary.exists() {
            return primary;
        }
        let legacy = PathBuf::from("soda-tui.json");
        if legacy.exists() {
            return legacy;
        }
        primary
    }

    pub fn load_or_init() -> Result<Self> {
        let path = Self::config_path();
        let mut cfg = if path.exists() {
            let text = fs::read_to_string(&path)?;
            let clean = text.trim_start_matches('\u{feff}');
            serde_json::from_str::<Self>(clean).unwrap_or_else(|_| Self::new_default())
        } else {
            let c = Self::new_default();
            let _ = c.save();
            c
        };

        if cfg.device_id.trim().is_empty() {
            cfg.device_id = generate_device_id();
            let _ = cfg.save();
        }

        if let Ok(env_cookie) = std::env::var("SODA_COOKIE") {
            if !env_cookie.trim().is_empty() {
                cfg.cookie = env_cookie.trim().to_string();
            }
        }

        if let Ok(env_bdms) = std::env::var("QISHUI_BDMS_PATH") {
            if !env_bdms.trim().is_empty() {
                cfg.bdms_path = env_bdms.trim().to_string();
            }
        }

        Ok(cfg)
    }

    pub fn new_default() -> Self {
        Self {
            device_id: generate_device_id(),
            cookie: String::new(),
            bdms_path: String::new(),
            volume: default_volume(),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::config_path();
        let json = serde_json::to_string_pretty(self)?;
        fs::write(&path, json)?;
        Ok(())
    }

    pub fn has_cookie(&self) -> bool {
        !self.cookie.trim().is_empty()
    }

    pub fn resolve_bridge_script() -> PathBuf {
        Self::resolve_bridge_file("bdms-signer.mjs")
    }

    pub fn resolve_verify_host_script() -> PathBuf {
        Self::resolve_bridge_file("verify-host.mjs")
    }

    fn resolve_bridge_file(name: &str) -> PathBuf {
        let local = PathBuf::from("bridge").join(name);
        if local.exists() {
            return local;
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let candidate = dir.join("bridge").join(name);
                if candidate.exists() {
                    return candidate;
                }
                if let Some(parent) = dir.parent().and_then(Path::parent) {
                    let dev_candidate = parent.join("bridge").join(name);
                    if dev_candidate.exists() {
                        return dev_candidate;
                    }
                }
            }
        }
        local
    }
}

fn generate_device_id() -> String {
    let mut rng = rand::thread_rng();
    let first: u8 = rng.gen_range(1..=9);
    let mut s = String::with_capacity(16);
    s.push((b'0' + first) as char);
    for _ in 0..15 {
        let d: u8 = rng.gen_range(0..=9);
        s.push((b'0' + d) as char);
    }
    s
}
