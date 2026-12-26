//! Preferences, stored as the TOML document `settings.toml`.
//!
//! Every key is optional: a missing key takes its default, and a key or a
//! choice this build does not know is kept as it is, so a file written by
//! another version loads and loses nothing when it is saved (see
//! [`crate::store`]).

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::hosts::HostKey;
use crate::keymap::{DEFAULT_LEADER, Keymap, KeymapError};
use crate::store::{self, StoreError, Unknown};

/// Smallest font size, in points, that [`Settings::normalize`] allows.
pub const MIN_FONT_SIZE: f32 = 6.0;
/// Largest font size, in points, that [`Settings::normalize`] allows.
pub const MAX_FONT_SIZE: f32 = 72.0;
/// Font size, in points, of a fresh installation.
pub const DEFAULT_FONT_SIZE: f32 = 12.0;

/// Whether the application looks light or dark.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Follow the desktop's setting.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
    /// A choice this build does not know, as the file names it. The
    /// desktop's setting is followed, and the name is kept.
    #[serde(untagged)]
    Other(String),
}

/// A command that a host starts again in a pane restored after a reboot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RerunRule {
    /// Regular expression the interrupted command line must match.
    pub pattern: String,
    /// What to run instead; `$0`, `$1`, ... refer to the match.
    pub command: String,
    /// What the file says about the rule that this build does not know.
    #[serde(flatten)]
    pub unknown: Unknown,
}

impl RerunRule {
    /// A rule that runs `command` for a command line matching `pattern`.
    pub fn new(pattern: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            command: command.into(),
            unknown: Unknown::default(),
        }
    }

    /// The rule as a server is told it.
    pub fn to_wire(&self) -> rttx_proto::message::RerunRule {
        rttx_proto::message::RerunRule {
            pattern: self.pattern.clone(),
            command: self.command.clone(),
        }
    }
}

/// When a paste asks for confirmation first (see
/// [`crate::clipboard::paste_needs_confirmation`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PasteGuard {
    /// Check pastes at all.
    pub enabled: bool,
    /// Ask before pasting several lines into a program that would run them
    /// one by one.
    pub multiline: bool,
    /// Ask before pasting more than this many bytes.
    pub max_bytes: usize,
    /// What the file says about pasting that this build does not know.
    #[serde(flatten)]
    pub unknown: Unknown,
}

impl Default for PasteGuard {
    fn default() -> Self {
        Self {
            enabled: true,
            multiline: true,
            max_bytes: 2000,
            unknown: Unknown::default(),
        }
    }
}

/// The user's preferences.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Font family of the terminal text.
    pub font_family: String,
    /// Font size in points, between [`MIN_FONT_SIZE`] and [`MAX_FONT_SIZE`].
    pub font_size: f32,
    /// Light or dark appearance.
    pub theme: ThemeChoice,
    /// Name of the colour scheme used when the appearance is dark.
    pub color_scheme_dark: String,
    /// Name of the colour scheme used when the appearance is light.
    pub color_scheme_light: String,
    /// Lines of scrollback each new pane keeps.
    pub scrollback_lines: u32,
    /// Typing returns a scrolled-back pane to the live screen.
    pub scroll_on_keystroke: bool,
    /// New output returns a scrolled-back pane to the live screen.
    pub scroll_on_output: bool,
    /// The bell plays a sound.
    pub audible_bell: bool,
    /// The bell flashes the pane and marks its tab.
    pub visual_bell: bool,
    /// Notify when a command finishes in a pane that is not being watched.
    pub notify_on_command_finish: bool,
    /// Only commands that ran at least this many seconds notify.
    pub notify_min_seconds: u32,
    /// Selecting text copies it without a further key.
    pub copy_on_select: bool,
    /// Ctrl+C copies while text is selected and Ctrl+V pastes, as in
    /// other applications. Without a selection Ctrl+C is the program's.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub smart_clipboard: bool,
    /// Copied lines lose their trailing blanks (see
    /// [`crate::clipboard::clean_copied_text`]).
    pub trim_trailing_whitespace_on_copy: bool,
    /// Programs may set the clipboard with the OSC 52 escape sequence.
    pub osc52_clipboard_write: bool,
    /// When a paste asks for confirmation first.
    pub paste_guard: PasteGuard,
    /// Ask before closing a pane in which a program is still running.
    pub confirm_close_running: bool,
    /// A tab shows one pane at a time when a pane would be narrower than
    /// this many columns.
    pub min_pane_columns: u16,
    /// A tab shows one pane at a time when a pane would be lower than this
    /// many rows.
    pub min_pane_rows: u16,
    /// Host on which new tabs open their first pane.
    pub default_host: HostKey,
    /// Directory new panes start in; `None` means the home directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_directory: Option<String>,
    /// Chord that starts a leader sequence, or `none`.
    pub leader: String,
    /// Key bindings that differ from the built-in ones: chord to action
    /// name, or to `none` to free the chord.
    pub bindings: BTreeMap<String, String>,
    /// Which commands a host starts again in a pane restored after a
    /// reboot; the first matching rule wins.
    pub rerun_rules: Vec<RerunRule>,
    /// What the file holds besides that this build does not know.
    #[serde(flatten)]
    pub unknown: Unknown,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_family: "monospace".to_owned(),
            font_size: DEFAULT_FONT_SIZE,
            theme: ThemeChoice::System,
            color_scheme_dark: "Rttx Nightfall".to_owned(),
            color_scheme_light: "Rttx Daybreak".to_owned(),
            scrollback_lines: 20_000,
            scroll_on_keystroke: true,
            scroll_on_output: false,
            audible_bell: false,
            visual_bell: true,
            notify_on_command_finish: true,
            notify_min_seconds: 10,
            copy_on_select: false,
            smart_clipboard: false,
            trim_trailing_whitespace_on_copy: true,
            osc52_clipboard_write: true,
            paste_guard: PasteGuard::default(),
            confirm_close_running: true,
            min_pane_columns: 40,
            min_pane_rows: 8,
            default_host: HostKey::local(),
            default_directory: None,
            leader: DEFAULT_LEADER.to_owned(),
            bindings: BTreeMap::new(),
            rerun_rules: vec![RerunRule::new(r"^claude(\s.*)?$", "claude --continue")],
            unknown: Unknown::default(),
        }
    }
}

impl Settings {
    /// Loads `settings.toml`; a missing file yields the defaults.
    ///
    /// The result is passed through [`Settings::normalize`].
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, StoreError> {
        let mut settings: Self = store::load_toml(path)?;
        settings.normalize();
        Ok(settings)
    }

    /// Saves the preferences as `settings.toml`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        store::save_toml(path, self)
    }

    /// Brings values into their valid range: the font size is kept between
    /// [`MIN_FONT_SIZE`] and [`MAX_FONT_SIZE`], and one that is not a
    /// number becomes [`DEFAULT_FONT_SIZE`].
    pub fn normalize(&mut self) {
        self.font_size = if self.font_size.is_nan() {
            DEFAULT_FONT_SIZE
        } else {
            self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
        };
    }

    /// The key bindings these preferences describe: the built-in ones with
    /// `leader` and `bindings` applied, plus the entries that could not be
    /// understood.
    pub fn keymap(&self) -> (Keymap, Vec<KeymapError>) {
        Keymap::with_leader(&self.leader, &self.bindings)
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use rttx_proto::input::{Key, KeyEvent, Mods};

    use super::*;
    use crate::keymap::Action;

    fn parse(text: &str) -> Settings {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn the_defaults_are_the_documented_ones() {
        let settings = Settings::default();
        assert_eq!(settings.font_family, "monospace");
        assert_eq!(settings.font_size.to_bits(), 12.0_f32.to_bits());
        assert_eq!(settings.theme, ThemeChoice::System);
        assert_eq!(settings.color_scheme_dark, "Rttx Nightfall");
        assert_eq!(settings.color_scheme_light, "Rttx Daybreak");
        assert_eq!(settings.scrollback_lines, 20_000);
        assert!(settings.scroll_on_keystroke);
        assert!(!settings.scroll_on_output);
        assert!(!settings.audible_bell);
        assert!(settings.visual_bell);
        assert!(settings.notify_on_command_finish);
        assert_eq!(settings.notify_min_seconds, 10);
        assert!(!settings.copy_on_select);
        assert!(
            !settings.smart_clipboard,
            "Ctrl+C and Ctrl+V are the program's unless asked for"
        );
        assert!(settings.trim_trailing_whitespace_on_copy);
        assert!(settings.osc52_clipboard_write);
        assert_eq!(
            settings.paste_guard,
            PasteGuard {
                enabled: true,
                multiline: true,
                max_bytes: 2000,
                unknown: Unknown::default(),
            }
        );
        assert!(settings.confirm_close_running);
        assert_eq!((settings.min_pane_columns, settings.min_pane_rows), (40, 8));
        assert_eq!(settings.default_host, HostKey::local());
        assert_eq!(settings.default_directory, None);
        assert_eq!(settings.leader, "Ctrl+;");
        assert_eq!(settings.bindings, BTreeMap::new());
        assert_eq!(
            settings.rerun_rules,
            vec![RerunRule::new(r"^claude(\s.*)?$", "claude --continue")]
        );
    }

    #[test]
    fn the_color_scheme_defaults_name_built_in_schemes() {
        let settings = Settings::default();
        assert!(crate::colors::find(&settings.color_scheme_dark).is_some_and(|scheme| scheme.dark));
        assert!(
            crate::colors::find(&settings.color_scheme_light).is_some_and(|scheme| !scheme.dark)
        );
    }

    #[test]
    fn an_empty_document_gives_the_defaults() {
        assert_eq!(parse(""), Settings::default());
    }

    #[test]
    fn missing_keys_take_their_defaults() {
        let settings = parse(
            r#"
            font_size = 14
            theme = "dark"
            default_directory = "~/src"
            audible_bell = true

            [paste_guard]
            max_bytes = 100
            "#,
        );
        let expected = Settings {
            font_size: 14.0,
            theme: ThemeChoice::Dark,
            default_directory: Some("~/src".to_owned()),
            audible_bell: true,
            paste_guard: PasteGuard {
                max_bytes: 100,
                ..PasteGuard::default()
            },
            ..Settings::default()
        };
        assert_eq!(settings, expected);
    }

    #[test]
    fn unknown_keys_do_not_get_in_the_way_of_the_known_ones() {
        let mut settings = parse(
            r#"
            from_a_newer_version = true
            scrollback_lines = 500

            [paste_guard]
            colour = "red"
            multiline = false

            [telemetry]
            enabled = false
            "#,
        );
        assert!(!settings.unknown.is_empty());
        assert!(!settings.paste_guard.unknown.is_empty());
        settings.unknown = Unknown::default();
        settings.paste_guard.unknown = Unknown::default();
        let expected = Settings {
            scrollback_lines: 500,
            paste_guard: PasteGuard {
                multiline: false,
                ..PasteGuard::default()
            },
            ..Settings::default()
        };
        assert_eq!(settings, expected);
    }

    #[test]
    fn a_value_of_the_wrong_type_is_an_error() {
        assert!(toml::from_str::<Settings>("font_size = \"big\"").is_err());
        assert!(toml::from_str::<Settings>("theme = 5").is_err());
        assert!(toml::from_str::<Settings>("default_host = \"Not A Key\"").is_err());
    }

    #[test]
    fn preferences_round_trip_through_their_file() {
        let settings = Settings {
            font_family: "Fira Code".to_owned(),
            font_size: 13.5,
            theme: ThemeChoice::Light,
            default_host: "build-box".parse().unwrap(),
            default_directory: Some("/srv/work".to_owned()),
            leader: "Ctrl+Space".to_owned(),
            scroll_on_keystroke: false,
            scroll_on_output: true,
            audible_bell: true,
            visual_bell: false,
            notify_on_command_finish: false,
            notify_min_seconds: 60,
            copy_on_select: true,
            trim_trailing_whitespace_on_copy: false,
            osc52_clipboard_write: false,
            paste_guard: PasteGuard {
                enabled: false,
                multiline: false,
                max_bytes: 1,
                unknown: Unknown::default(),
            },
            confirm_close_running: false,
            min_pane_columns: 20,
            min_pane_rows: 4,
            bindings: BTreeMap::from([
                ("Ctrl+Q".to_owned(), "quit".to_owned()),
                ("Ctrl+Shift+T".to_owned(), "none".to_owned()),
            ]),
            rerun_rules: vec![
                RerunRule::new(r#"^vim\s+"(.+)"$"#, "vim $1"),
                RerunRule::new("^htop$", "$0"),
            ],
            ..Settings::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), settings);
    }

    /// `settings.toml` as the first build wrote it. This text is never
    /// changed: every later build has to read it as this one does.
    const KEPT: &str = r#"font_family = "Fira Code"
font_size = 14.5
theme = "dark"
color_scheme_dark = "Rttx Nightfall"
color_scheme_light = "Rttx Daybreak"
scrollback_lines = 5000
scroll_on_keystroke = true
scroll_on_output = false
audible_bell = false
visual_bell = true
notify_on_command_finish = true
notify_min_seconds = 10
copy_on_select = true
trim_trailing_whitespace_on_copy = true
osc52_clipboard_write = true
confirm_close_running = true
min_pane_columns = 40
min_pane_rows = 8
default_host = "local"
default_directory = "~/src"
leader = "Ctrl+;"

[paste_guard]
enabled = true
multiline = false
max_bytes = 2000

[bindings]
"Ctrl+Q" = "quit"

[[rerun_rules]]
pattern = '^claude(\s.*)?$'
command = "claude --continue"
"#;

    fn kept() -> Settings {
        Settings {
            font_family: "Fira Code".to_owned(),
            font_size: 14.5,
            theme: ThemeChoice::Dark,
            scrollback_lines: 5000,
            copy_on_select: true,
            paste_guard: PasteGuard {
                multiline: false,
                ..PasteGuard::default()
            },
            default_directory: Some("~/src".to_owned()),
            bindings: BTreeMap::from([("Ctrl+Q".to_owned(), "quit".to_owned())]),
            ..Settings::default()
        }
    }

    #[test]
    fn preferences_of_an_older_build_are_read() {
        assert_eq!(toml::from_str::<Settings>(KEPT).unwrap(), kept());
        assert_eq!(toml::to_string_pretty(&kept()).unwrap(), KEPT);
    }

    #[test]
    fn what_was_added_since_is_written_only_where_it_is_set() {
        let mut settings = kept();
        settings.smart_clipboard = true;
        let written = toml::to_string_pretty(&settings).unwrap();
        assert_eq!(
            written,
            KEPT.replace(
                "copy_on_select = true\n",
                "copy_on_select = true\nsmart_clipboard = true\n"
            )
        );
        assert_eq!(toml::from_str::<Settings>(&written).unwrap(), settings);
    }

    #[test]
    fn nothing_of_preferences_of_a_newer_build_is_lost_when_they_are_saved() {
        let newer = KEPT
            .replace("theme = \"dark\"", "theme = \"sepia\"\nligatures = true")
            .replace("max_bytes = 2000", "max_bytes = 2000\nwarn_on = [\"sudo\"]")
            .replace(
                "\"Ctrl+Q\" = \"quit\"",
                "\"Ctrl+Q\" = \"quit\"\n\"Ctrl+J\" = \"jump-to-mark\"",
            )
            .replace(
                "command = \"claude --continue\"",
                "command = \"claude --continue\"\nonly_on = [\"build-box\"]",
            )
            + "\n[sync]\nurl = \"https://example.org\"\n";
        let settings: Settings = store::testing::assert_toml_is_kept(&newer);

        // A choice this build does not know is as if none was made.
        assert_eq!(settings.theme, ThemeChoice::Other("sepia".to_owned()));
        // An action it does not know is bound to nothing and reported.
        let (_, errors) = settings.keymap();
        assert_eq!(errors.len(), 1);
        // What it knows is as it was.
        let mut known = settings;
        known.unknown = Unknown::default();
        known.paste_guard.unknown = Unknown::default();
        known.rerun_rules[0].unknown = Unknown::default();
        known.theme = ThemeChoice::Dark;
        known.bindings.remove("Ctrl+J");
        assert_eq!(known, kept());
    }

    #[test]
    fn the_defaults_round_trip_and_a_missing_file_gives_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
        Settings::default().save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    }

    #[test]
    fn the_font_size_is_kept_in_range() {
        let cases = [
            (2.0, MIN_FONT_SIZE),
            (6.0, 6.0),
            (11.5, 11.5),
            (72.0, 72.0),
            (500.0, MAX_FONT_SIZE),
            (-3.0, MIN_FONT_SIZE),
            (f32::INFINITY, MAX_FONT_SIZE),
            (f32::NAN, DEFAULT_FONT_SIZE),
        ];
        for (given, expected) in cases {
            let mut settings = Settings {
                font_size: given,
                ..Settings::default()
            };
            settings.normalize();
            assert_eq!(settings.font_size.to_bits(), expected.to_bits(), "{given}");
        }
    }

    #[test]
    fn loading_normalizes_the_font_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        std::fs::write(&path, "font_size = 400\n").unwrap();
        let settings = Settings::load(&path).unwrap();
        assert_eq!(settings.font_size.to_bits(), MAX_FONT_SIZE.to_bits());
    }

    #[test]
    fn the_keymap_follows_the_leader_and_the_bindings() {
        let settings = Settings {
            leader: "Ctrl+Space".to_owned(),
            bindings: BTreeMap::from([
                ("Ctrl+Q".to_owned(), "quit".to_owned()),
                ("Ctrl+Y".to_owned(), "fly".to_owned()),
            ]),
            ..Settings::default()
        };
        let (keymap, errors) = settings.keymap();
        assert_eq!(errors.len(), 1);

        let ctrl = |ch| KeyEvent::press(Key::Char(ch), Mods::CTRL);
        assert_eq!(keymap.action(&ctrl(' ')), Some(Action::Leader));
        assert_eq!(keymap.action(&ctrl(';')), None);
        assert_eq!(keymap.action(&ctrl('q')), Some(Action::Quit));
    }

    #[test]
    fn default_preferences_give_the_default_keymap() {
        let (keymap, errors) = Settings::default().keymap();
        assert_eq!(errors, vec![]);
        assert_eq!(keymap, Keymap::default());
    }
}
