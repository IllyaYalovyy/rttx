//! Key bindings: which key combination triggers which action.
//!
//! The defaults are built in. The `bindings` table of the preferences maps
//! chords to action names and is applied on top; binding a chord to `none`
//! frees it so the key reaches the program in the pane.

mod action;
mod chord;
mod leader;

use std::collections::BTreeMap;

use rttx_proto::input::{KeyEvent, KeyKind};

pub use action::Action;
pub use chord::{Chord, ChordError};
pub use leader::{LeaderMatcher, LeaderState};

/// The action name that unbinds a chord in the preferences.
pub const UNBOUND: &str = "none";

/// The chord that starts a leader sequence unless the preferences say
/// otherwise.
pub const DEFAULT_LEADER: &str = "Ctrl+;";

/// The built-in bindings. `quit` has none.
const DEFAULTS: [(&str, Action); 55] = [
    ("Ctrl+Shift+T", Action::NewTab),
    ("Ctrl+Shift+W", Action::ClosePane),
    ("Ctrl+Shift+Q", Action::CloseTab),
    ("Ctrl+Tab", Action::NextTab),
    ("Ctrl+Shift+Tab", Action::PreviousTab),
    ("Ctrl+PageDown", Action::NextTab),
    ("Ctrl+PageUp", Action::PreviousTab),
    ("Alt+1", Action::Tab(1)),
    ("Alt+2", Action::Tab(2)),
    ("Alt+3", Action::Tab(3)),
    ("Alt+4", Action::Tab(4)),
    ("Alt+5", Action::Tab(5)),
    ("Alt+6", Action::Tab(6)),
    ("Alt+7", Action::Tab(7)),
    ("Alt+8", Action::Tab(8)),
    ("Alt+9", Action::Tab(9)),
    ("F2", Action::RenamePane),
    ("Shift+F2", Action::RenameTab),
    ("Ctrl+Shift+PageUp", Action::MoveTabUp),
    ("Ctrl+Shift+PageDown", Action::MoveTabDown),
    ("Ctrl+Shift+E", Action::SplitRight),
    ("Ctrl+Shift+O", Action::SplitDown),
    ("Ctrl+Shift+Z", Action::ZoomPane),
    ("Ctrl+Shift+R", Action::RotateSplit),
    ("Alt+Left", Action::FocusLeft),
    ("Alt+Right", Action::FocusRight),
    ("Alt+Up", Action::FocusUp),
    ("Alt+Down", Action::FocusDown),
    ("Alt+]", Action::FocusNext),
    ("Alt+[", Action::FocusPrevious),
    ("Alt+Shift+Left", Action::ResizeLeft),
    ("Alt+Shift+Right", Action::ResizeRight),
    ("Alt+Shift+Up", Action::ResizeUp),
    ("Alt+Shift+Down", Action::ResizeDown),
    ("Ctrl+Shift+C", Action::Copy),
    ("Ctrl+Shift+V", Action::Paste),
    ("Shift+Insert", Action::PasteSelection),
    ("Ctrl+Shift+A", Action::SelectAll),
    ("Ctrl+Shift+F", Action::Search),
    ("Shift+PageUp", Action::ScrollPageUp),
    ("Shift+PageDown", Action::ScrollPageDown),
    ("Shift+Home", Action::ScrollTop),
    ("Shift+End", Action::ScrollBottom),
    ("Ctrl+Plus", Action::FontLarger),
    ("Ctrl+Minus", Action::FontSmaller),
    ("Ctrl+0", Action::FontReset),
    ("Ctrl+Shift+B", Action::ToggleTabs),
    ("Ctrl+Shift+L", Action::ToggleTools),
    ("Ctrl+Shift+I", Action::ToggleBroadcast),
    ("F11", Action::ToggleFullscreen),
    ("Ctrl+Shift+H", Action::ConnectHost),
    ("Ctrl+Shift+J", Action::AttachExisting),
    ("Ctrl+,", Action::Preferences),
    (DEFAULT_LEADER, Action::Leader),
    ("Ctrl+Shift+N", Action::NewWindow),
];

/// A problem with one entry of the user's bindings.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum KeymapError {
    /// The key combination could not be read.
    #[error("cannot bind {chord:?}: {source}")]
    InvalidChord {
        /// The combination as written.
        chord: String,
        /// What is wrong with it.
        #[source]
        source: ChordError,
    },
    /// The entry names an action that does not exist.
    #[error("cannot bind {chord} to {action:?}: there is no such action")]
    UnknownAction {
        /// The combination as written.
        chord: String,
        /// The action name as written.
        action: String,
    },
}

/// The key bindings in effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keymap {
    /// At most one entry per chord, defaults first.
    bindings: Vec<(Chord, Action)>,
}

impl Default for Keymap {
    /// The built-in bindings.
    fn default() -> Self {
        let bindings = DEFAULTS
            .iter()
            .filter_map(|(chord, action)| Some((Chord::parse(chord).ok()?, *action)))
            .collect();
        Self { bindings }
    }
}

impl Keymap {
    /// The built-in bindings with the user's `overrides` applied.
    ///
    /// Each override maps a chord to an action name. The chord is taken
    /// away from whatever used it before, so rebinding a default chord
    /// moves it; the action name `none` leaves the chord unbound. Entries
    /// that cannot be read are skipped and reported.
    pub fn new(overrides: &BTreeMap<String, String>) -> (Self, Vec<KeymapError>) {
        Self::with_leader(DEFAULT_LEADER, overrides)
    }

    /// Like [`Keymap::new`], with `leader` in place of the default chord
    /// for [`Action::Leader`]. `none` leaves the leader unbound. The
    /// `overrides` are applied afterwards and win over it.
    pub fn with_leader(
        leader: &str,
        overrides: &BTreeMap<String, String>,
    ) -> (Self, Vec<KeymapError>) {
        let mut keymap = Self::default();
        let mut errors = Vec::new();

        if leader.trim().eq_ignore_ascii_case(UNBOUND) {
            keymap
                .bindings
                .retain(|(_, action)| *action != Action::Leader);
        } else {
            match Chord::parse(leader) {
                Ok(chord) if keymap.chords(Action::Leader) == [chord] => {}
                Ok(chord) => {
                    keymap
                        .bindings
                        .retain(|(_, action)| *action != Action::Leader);
                    keymap.bind(chord, Action::Leader);
                }
                Err(source) => errors.push(KeymapError::InvalidChord {
                    chord: leader.to_owned(),
                    source,
                }),
            }
        }

        for (chord_text, action_name) in overrides {
            let chord = match Chord::parse(chord_text) {
                Ok(chord) => chord,
                Err(source) => {
                    errors.push(KeymapError::InvalidChord {
                        chord: chord_text.clone(),
                        source,
                    });
                    continue;
                }
            };
            if action_name.trim().eq_ignore_ascii_case(UNBOUND) {
                keymap.unbind(chord);
            } else if let Some(action) = Action::from_name(action_name) {
                keymap.bind(chord, action);
            } else {
                errors.push(KeymapError::UnknownAction {
                    chord: chord_text.clone(),
                    action: action_name.clone(),
                });
            }
        }
        (keymap, errors)
    }

    /// The action a key event triggers, if any. Key releases trigger
    /// nothing; a held key repeats its action.
    pub fn action(&self, event: &KeyEvent) -> Option<Action> {
        if event.kind == KeyKind::Release {
            return None;
        }
        // A binding for the very key wins over the `Plus` allowance.
        self.bindings
            .iter()
            .find(|(chord, _)| chord.matches_exactly(event))
            .or_else(|| self.bindings.iter().find(|(chord, _)| chord.matches(event)))
            .map(|(_, action)| *action)
    }

    /// The chords bound to `action`, for showing shortcuts in menus;
    /// built-in ones first.
    pub fn chords(&self, action: Action) -> Vec<Chord> {
        self.bindings
            .iter()
            .filter(|(_, bound)| *bound == action)
            .map(|(chord, _)| *chord)
            .collect()
    }

    /// Every binding, ordered for display: by action in the order of
    /// [`Action::all`], then by the chord's text.
    pub fn bindings(&self) -> Vec<(Chord, Action)> {
        let mut bindings = self.bindings.clone();
        bindings.sort_by_cached_key(|(chord, action)| (*action, chord.to_string()));
        bindings
    }

    fn bind(&mut self, chord: Chord, action: Action) {
        self.unbind(chord);
        self.bindings.push((chord, action));
    }

    fn unbind(&mut self, chord: Chord) {
        self.bindings.retain(|(bound, _)| *bound != chord);
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use rttx_proto::input::{Key, Mods, NamedKey};

    use super::*;

    const CTRL_SHIFT: Mods = Mods::CTRL.union(Mods::SHIFT);

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    fn overrides(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(chord, action)| ((*chord).to_owned(), (*action).to_owned()))
            .collect()
    }

    fn keymap(pairs: &[(&str, &str)]) -> Keymap {
        let (keymap, errors) = Keymap::new(&overrides(pairs));
        assert_eq!(errors, vec![]);
        keymap
    }

    fn press(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent::press(key, mods)
    }

    fn ch(ch: char, mods: Mods) -> KeyEvent {
        press(Key::Char(ch), mods)
    }

    #[test]
    fn every_default_binding_is_valid_and_canonical() {
        let keymap = Keymap::default();
        assert_eq!(keymap.bindings.len(), DEFAULTS.len());
        for ((text, action), (chord, bound)) in DEFAULTS.iter().zip(&keymap.bindings) {
            assert_eq!(chord.to_string(), *text);
            assert_eq!(bound, action);
            assert!(Action::all().contains(action));
        }
    }

    #[test]
    fn default_chords_are_distinct() {
        let keymap = Keymap::default();
        for (index, (chord, _)) in keymap.bindings.iter().enumerate() {
            let earlier = keymap.bindings.iter().take(index);
            assert!(
                earlier.clone().all(|(other, _)| other != chord),
                "{chord} twice"
            );
        }
    }

    #[test]
    fn the_defaults_trigger_their_actions() {
        let keymap = Keymap::default();
        let cases = [
            (ch('t', CTRL_SHIFT), Action::NewTab),
            (ch('w', CTRL_SHIFT), Action::ClosePane),
            (ch('q', CTRL_SHIFT), Action::CloseTab),
            (
                press(Key::Named(NamedKey::Tab), Mods::CTRL),
                Action::NextTab,
            ),
            (
                press(Key::Named(NamedKey::Tab), CTRL_SHIFT),
                Action::PreviousTab,
            ),
            (
                press(Key::Named(NamedKey::PageDown), Mods::CTRL),
                Action::NextTab,
            ),
            (ch('1', Mods::ALT), Action::Tab(1)),
            (ch('9', Mods::ALT), Action::Tab(9)),
            (
                press(Key::Named(NamedKey::F(2)), Mods::empty()),
                Action::RenamePane,
            ),
            (
                press(Key::Named(NamedKey::F(2)), Mods::SHIFT),
                Action::RenameTab,
            ),
            (
                press(Key::Named(NamedKey::PageUp), CTRL_SHIFT),
                Action::MoveTabUp,
            ),
            (
                press(Key::Named(NamedKey::PageDown), CTRL_SHIFT),
                Action::MoveTabDown,
            ),
            (ch('e', CTRL_SHIFT), Action::SplitRight),
            (ch('o', CTRL_SHIFT), Action::SplitDown),
            (
                press(Key::Named(NamedKey::ArrowLeft), Mods::ALT),
                Action::FocusLeft,
            ),
            (
                press(Key::Named(NamedKey::ArrowLeft), Mods::ALT | Mods::SHIFT),
                Action::ResizeLeft,
            ),
            (ch(']', Mods::ALT), Action::FocusNext),
            (ch('[', Mods::ALT), Action::FocusPrevious),
            (ch('c', CTRL_SHIFT), Action::Copy),
            (ch('v', CTRL_SHIFT), Action::Paste),
            (
                press(Key::Named(NamedKey::Insert), Mods::SHIFT),
                Action::PasteSelection,
            ),
            (
                press(Key::Named(NamedKey::PageUp), Mods::SHIFT),
                Action::ScrollPageUp,
            ),
            (
                press(Key::Named(NamedKey::End), Mods::SHIFT),
                Action::ScrollBottom,
            ),
            (ch('=', CTRL_SHIFT), Action::FontLarger),
            (ch('+', Mods::CTRL), Action::FontLarger),
            (ch('-', Mods::CTRL), Action::FontSmaller),
            (ch('0', Mods::CTRL), Action::FontReset),
            (
                press(Key::Named(NamedKey::F(11)), Mods::empty()),
                Action::ToggleFullscreen,
            ),
            (ch(',', Mods::CTRL), Action::Preferences),
            (ch(';', Mods::CTRL), Action::Leader),
            (ch('n', CTRL_SHIFT), Action::NewWindow),
        ];
        for (event, action) in cases {
            assert_eq!(keymap.action(&event), Some(action), "{event:?}");
        }
    }

    #[test]
    fn keys_without_a_binding_trigger_nothing() {
        let keymap = Keymap::default();
        assert_eq!(keymap.action(&ch('t', Mods::empty())), None);
        assert_eq!(keymap.action(&ch('t', Mods::CTRL)), None);
        assert_eq!(
            keymap.action(&press(Key::Named(NamedKey::Enter), Mods::empty())),
            None
        );
        assert_eq!(keymap.chords(Action::Quit), vec![]);
    }

    #[test]
    fn presses_and_repeats_trigger_but_releases_do_not() {
        let keymap = Keymap::default();
        let mut event = ch('t', CTRL_SHIFT);
        assert_eq!(keymap.action(&event), Some(Action::NewTab));
        event.kind = KeyKind::Repeat;
        assert_eq!(keymap.action(&event), Some(Action::NewTab));
        event.kind = KeyKind::Release;
        assert_eq!(keymap.action(&event), None);
    }

    #[test]
    fn an_action_lists_all_its_chords() {
        let keymap = Keymap::default();
        assert_eq!(
            keymap.chords(Action::NextTab),
            vec![chord("Ctrl+Tab"), chord("Ctrl+PageDown")]
        );
        assert_eq!(keymap.chords(Action::Copy), vec![chord("Ctrl+Shift+C")]);
    }

    #[test]
    fn an_override_adds_a_binding() {
        let keymap = keymap(&[("Ctrl+Q", "quit"), ("ctrl+alt+t", "New-Tab")]);
        assert_eq!(keymap.action(&ch('q', Mods::CTRL)), Some(Action::Quit));
        assert_eq!(
            keymap.chords(Action::NewTab),
            vec![chord("Ctrl+Shift+T"), chord("Ctrl+Alt+T")]
        );
    }

    #[test]
    fn none_unbinds_a_default_chord() {
        let keymap = keymap(&[("Ctrl+Shift+T", "none"), ("F11", " NONE ")]);
        assert_eq!(keymap.action(&ch('t', CTRL_SHIFT)), None);
        assert_eq!(keymap.chords(Action::NewTab), vec![]);
        assert_eq!(keymap.chords(Action::ToggleFullscreen), vec![]);
    }

    #[test]
    fn binding_a_default_chord_moves_it_to_the_new_action() {
        let keymap = keymap(&[("Ctrl+Shift+T", "quit")]);
        assert_eq!(keymap.action(&ch('t', CTRL_SHIFT)), Some(Action::Quit));
        assert_eq!(keymap.chords(Action::NewTab), vec![]);
        assert_eq!(keymap.chords(Action::Quit), vec![chord("Ctrl+Shift+T")]);
        assert_eq!(keymap.bindings().len(), DEFAULTS.len());
    }

    #[test]
    fn bad_entries_are_reported_and_the_rest_still_applies() {
        let (keymap, errors) = Keymap::new(&overrides(&[
            ("Ctrl+Q", "quit"),
            ("Hyper+Q", "quit"),
            ("Ctrl+Y", "fly"),
        ]));
        assert_eq!(
            errors,
            vec![
                KeymapError::UnknownAction {
                    chord: "Ctrl+Y".to_owned(),
                    action: "fly".to_owned(),
                },
                KeymapError::InvalidChord {
                    chord: "Hyper+Q".to_owned(),
                    source: ChordError::UnknownModifier("Hyper".to_owned()),
                },
            ]
        );
        assert_eq!(keymap.action(&ch('q', Mods::CTRL)), Some(Action::Quit));
        assert_eq!(keymap.action(&ch('y', Mods::CTRL)), None);
        assert!(errors[0].to_string().contains("fly"));
        assert!(errors[1].to_string().contains("Hyper"));
    }

    #[test]
    fn a_binding_for_the_very_key_wins_over_the_plus_allowance() {
        let keymap = keymap(&[("Ctrl+Shift+=", "font-reset")]);
        assert_eq!(keymap.action(&ch('=', CTRL_SHIFT)), Some(Action::FontReset));
        assert_eq!(
            keymap.action(&ch('+', Mods::CTRL)),
            Some(Action::FontLarger)
        );
    }

    #[test]
    fn bindings_are_sorted_by_action_then_chord() {
        let keymap = keymap(&[("Ctrl+Alt+T", "new-tab"), ("Ctrl+Q", "quit")]);
        let bindings = keymap.bindings();
        assert_eq!(
            bindings[..3],
            [
                (chord("Ctrl+Alt+T"), Action::NewTab),
                (chord("Ctrl+Shift+T"), Action::NewTab),
                (chord("Ctrl+Shift+Q"), Action::CloseTab),
            ]
        );
        assert_eq!(bindings.last(), Some(&(chord("Ctrl+Q"), Action::Quit)));
        let actions: Vec<Action> = bindings.iter().map(|(_, action)| *action).collect();
        assert!(actions.is_sorted());
    }

    #[test]
    fn the_leader_chord_can_be_replaced() {
        let (keymap, errors) = Keymap::with_leader("Ctrl+Space", &BTreeMap::new());
        assert_eq!(errors, vec![]);
        assert_eq!(keymap.chords(Action::Leader), vec![chord("Ctrl+Space")]);
        assert_eq!(keymap.action(&ch(';', Mods::CTRL)), None);
        assert_eq!(keymap.action(&ch(' ', Mods::CTRL)), Some(Action::Leader));
    }

    #[test]
    fn a_leader_on_a_default_chord_takes_it_over() {
        let (keymap, _) = Keymap::with_leader("Ctrl+,", &BTreeMap::new());
        assert_eq!(keymap.action(&ch(',', Mods::CTRL)), Some(Action::Leader));
        assert_eq!(keymap.chords(Action::Preferences), vec![]);
    }

    #[test]
    fn the_leader_can_be_unbound_or_overridden() {
        let (keymap, errors) = Keymap::with_leader("none", &BTreeMap::new());
        assert_eq!(errors, vec![]);
        assert_eq!(keymap.chords(Action::Leader), vec![]);

        let (keymap, _) = Keymap::with_leader("Ctrl+Space", &overrides(&[("Ctrl+Space", "copy")]));
        assert_eq!(keymap.action(&ch(' ', Mods::CTRL)), Some(Action::Copy));
        assert_eq!(keymap.chords(Action::Leader), vec![]);
    }

    #[test]
    fn an_unreadable_leader_is_reported_and_the_default_stays() {
        let (keymap, errors) = Keymap::with_leader("Ctrl+", &BTreeMap::new());
        assert_eq!(
            errors,
            vec![KeymapError::InvalidChord {
                chord: "Ctrl+".to_owned(),
                source: ChordError::MissingKey,
            }]
        );
        assert_eq!(keymap, Keymap::default());
    }

    #[test]
    fn no_overrides_give_the_defaults() {
        assert_eq!(keymap(&[]), Keymap::default());
    }
}
