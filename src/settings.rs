//! Settings kept between runs: connection profiles and the last queue used.
//! Stored as JSON in the user's config folder. Passwords are never written.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{GroupOptions, Profile};
use crate::props::PropsOnGet;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub profiles: Vec<Profile>,
    pub selected: usize,
    pub queue: String,
    pub browse_limit: u32,
    /// How get and browse return message properties.
    pub props_on_get: PropsOnGet,
    /// Ask MQ to convert messages on get and browse (MQGMO_CONVERT to UTF-8).
    pub convert_on_get: bool,
    /// Queues used, most recent first.
    pub recent_queues: Vec<String>,
    /// How long Get waits for a message, in seconds.
    pub wait_secs: u32,
    /// Get and put under syncpoint.
    pub syncpoint: bool,
    pub group: GroupOptions,
    /// Where Request awaits the reply; blank for a temporary dynamic queue.
    pub reply_queue: String,
    /// How long Request waits for the reply, in seconds.
    pub reply_wait_secs: u32,
}

/// Recent queues kept.
pub const RECENT_QUEUES: usize = 12;
/// The longest Get waits, in seconds.
pub const MAX_WAIT_SECS: u32 = 600;

impl Default for Settings {
    fn default() -> Self {
        Settings {
            profiles: vec![Profile::local_dev()],
            selected: 0,
            queue: "DEV.QUEUE.1".into(),
            browse_limit: 500,
            props_on_get: PropsOnGet::Handle,
            convert_on_get: false,
            recent_queues: Vec::new(),
            wait_secs: 0,
            syncpoint: false,
            group: GroupOptions::default(),
            reply_queue: String::new(),
            reply_wait_secs: 30,
        }
    }
}

impl Settings {
    pub fn default_path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("mqutil").join("settings.json"))
    }

    /// Reads settings, falling back to defaults if the file is missing or unreadable.
    pub fn load(path: &Path) -> Settings {
        let mut s: Settings = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        if s.profiles.is_empty() {
            s.profiles.push(Profile::local_dev());
        }
        s.selected = s.selected.min(s.profiles.len() - 1);
        s.browse_limit = s.browse_limit.clamp(1, 10_000);
        s.wait_secs = s.wait_secs.min(MAX_WAIT_SECS);
        s.recent_queues.truncate(RECENT_QUEUES);
        s
    }

    /// Puts `queue` first in the recent queues.
    pub fn used_queue(&mut self, queue: &str) {
        let queue = queue.trim();
        if queue.is_empty() {
            return;
        }
        self.recent_queues.retain(|q| q != queue);
        self.recent_queues.insert(0, queue.to_string());
        self.recent_queues.truncate(RECENT_QUEUES);
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ConnectMode;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("mqutil-test-{}-{name}", std::process::id()))
            .join("settings.json")
    }

    #[test]
    fn recent_queues_are_most_recent_first_without_repeats() {
        let mut s = Settings::default();
        for q in ["A", "B", " A ", ""] {
            s.used_queue(q);
        }
        assert_eq!(s.recent_queues, ["A", "B"]);
        for i in 0..20 {
            s.used_queue(&format!("Q{i}"));
        }
        assert_eq!(s.recent_queues.len(), RECENT_QUEUES);
        assert_eq!(s.recent_queues[0], "Q19");
    }

    #[test]
    fn missing_file_gives_defaults() {
        let s = Settings::load(Path::new("/nonexistent/mqutil/settings.json"));
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = temp_path("roundtrip");
        let mut s = Settings::default();
        s.profiles.push(Profile {
            name: "Prod".into(),
            qmgr: "PQM1".into(),
            mode: ConnectMode::Ccdt {
                url: "file:///tmp/ccdt.json".into(),
            },
            user: "ops".into(),
            tls: crate::model::TlsConfig {
                enabled: true,
                key_repo: "/keys/ops.p12".into(),
                cipher: "TLS_AES_256_GCM_SHA384".into(),
                cert_label: "ops".into(),
            },
        });
        s.selected = 1;
        s.queue = "APP.IN".into();
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn bad_values_are_repaired() {
        let path = temp_path("repair");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"profiles":[],"selected":7,"browse_limit":0}"#).unwrap();
        let s = Settings::load(&path);
        assert_eq!(s.profiles.len(), 1);
        assert_eq!(s.selected, 0);
        assert_eq!(s.browse_limit, 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
