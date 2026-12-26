//! The server's settings, as it keeps them in `config.json`.
//!
//! The file is read with what is missing filled in, and what is in it that
//! this build does not know is written back as it was. A client changes
//! the settings it names and no others, so that one which is older than
//! the server does not undo what a newer one has set.

use std::io;
use std::path::Path;

use rttx_proto::message::{RerunRule, ServerConfig};
use serde::{Deserialize, Serialize};

use super::store::Unknown;

/// Settings a server keeps for all its panes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Config {
    /// Lines of scrollback kept per pane.
    pub(crate) scrollback_lines: u32,
    /// Commands to start again in a pane restored after its program was
    /// lost to a reboot. The first matching rule wins.
    pub(crate) rerun_rules: Vec<RerunRule>,
    #[serde(flatten)]
    unknown: Unknown,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            scrollback_lines: 20_000,
            rerun_rules: Vec::new(),
            unknown: Unknown::new(),
        }
    }
}

impl Config {
    /// Reads the settings. A file that cannot be read is moved out of the
    /// way, not written over, and the settings start as new.
    pub(crate) fn load(path: &Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(%error, "cannot read the settings");
                }
                return Self::default();
            }
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            let aside = path.with_extension("json.unreadable");
            tracing::warn!(%error, aside = %aside.display(), "set unreadable settings aside");
            if let Err(error) = std::fs::rename(path, &aside) {
                tracing::warn!(%error, "could not set the settings aside");
            }
            Self::default()
        })
    }

    /// Writes the settings.
    pub(crate) fn save(&self, path: &Path) -> io::Result<()> {
        std::fs::write(path, serde_json::to_vec_pretty(self)?)
    }

    /// The settings with those changed that the client names.
    pub(crate) fn with(&self, change: ServerConfig) -> Self {
        Self {
            scrollback_lines: change.scrollback_lines.unwrap_or(self.scrollback_lines),
            rerun_rules: change
                .rerun_rules
                .unwrap_or_else(|| self.rerun_rules.clone()),
            unknown: self.unknown.clone(),
        }
    }

    /// The settings as a client is told them.
    pub(crate) fn told(&self) -> ServerConfig {
        ServerConfig {
            scrollback_lines: Some(self.scrollback_lines),
            rerun_rules: Some(self.rerun_rules.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn rule() -> RerunRule {
        RerunRule {
            pattern: "^claude( .*)?$".to_owned(),
            command: "claude --continue".to_owned(),
        }
    }

    /// `config.json` as the first build with this format wrote it. This
    /// text is never changed.
    const KEPT: &str = r#"{
  "scrollback_lines": 5000,
  "rerun_rules": [
    {
      "pattern": "^claude( .*)?$",
      "command": "claude --continue"
    }
  ]
}"#;

    #[test]
    fn settings_of_an_older_build_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, KEPT).unwrap();
        let config = Config::load(&path);
        assert_eq!(
            config,
            Config {
                scrollback_lines: 5000,
                rerun_rules: vec![rule()],
                unknown: Unknown::new(),
            }
        );
        config.save(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), KEPT);
    }

    #[test]
    fn what_is_missing_is_filled_in_and_no_file_is_new_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        assert_eq!(Config::load(&path), Config::default());
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(Config::load(&path), Config::default());
        std::fs::write(&path, r#"{"scrollback_lines": 7}"#).unwrap();
        assert_eq!(Config::load(&path).scrollback_lines, 7);
    }

    #[test]
    fn a_client_changes_what_it_names_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        // A newer server keeps a setting this build does not know.
        let newer = KEPT.replace(
            "\"scrollback_lines\": 5000,",
            "\"scrollback_lines\": 5000, \"idle_minutes\": 30,",
        );
        std::fs::write(&path, newer).unwrap();
        let config = Config::load(&path);

        let unchanged = config.with(ServerConfig::default());
        assert_eq!(unchanged, config);

        let changed = config.with(ServerConfig {
            scrollback_lines: Some(100),
            rerun_rules: None,
        });
        assert_eq!(changed.scrollback_lines, 100);
        assert_eq!(changed.rerun_rules, vec![rule()]);
        assert_eq!(
            changed.told(),
            ServerConfig {
                scrollback_lines: Some(100),
                rerun_rules: Some(vec![rule()]),
            }
        );

        changed.save(&path).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["idle_minutes"], 30);
        assert_eq!(written["scrollback_lines"], 100);
    }

    #[test]
    fn settings_that_cannot_be_read_are_set_aside_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Config::load(&path), Config::default());
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.json.unreadable")).unwrap(),
            "{ not json"
        );
    }
}
