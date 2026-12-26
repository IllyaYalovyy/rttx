//! Key combinations as text and as matchers for key events.

use std::fmt;
use std::str::FromStr;

use rttx_proto::input::{Key, KeyEvent, Mods, NamedKey};

/// The modifiers a chord can require; lock states never take part.
const CHORD_MODS: Mods = Mods::CTRL
    .union(Mods::ALT)
    .union(Mods::SHIFT)
    .union(Mods::SUPER);

/// Modifiers in the order they are written, with their canonical names.
const MODIFIER_NAMES: [(Mods, &str); 4] = [
    (Mods::CTRL, "Ctrl"),
    (Mods::ALT, "Alt"),
    (Mods::SHIFT, "Shift"),
    (Mods::SUPER, "Super"),
];

/// Names of the keys that have no character, apart from function keys.
const NAMED_KEYS: [(&str, NamedKey); 18] = [
    ("Tab", NamedKey::Tab),
    ("Enter", NamedKey::Enter),
    ("Escape", NamedKey::Escape),
    ("Backspace", NamedKey::Backspace),
    ("Delete", NamedKey::Delete),
    ("Insert", NamedKey::Insert),
    ("Home", NamedKey::Home),
    ("End", NamedKey::End),
    ("PageUp", NamedKey::PageUp),
    ("PageDown", NamedKey::PageDown),
    ("Left", NamedKey::ArrowLeft),
    ("Right", NamedKey::ArrowRight),
    ("Up", NamedKey::ArrowUp),
    ("Down", NamedKey::ArrowDown),
    ("PrintScreen", NamedKey::PrintScreen),
    ("Pause", NamedKey::Pause),
    ("Menu", NamedKey::Menu),
    ("ScrollLock", NamedKey::ScrollLock),
];

/// Names of the character keys that cannot be written as themselves.
const NAMED_CHARS: [(&str, char); 3] = [("Space", ' '), ("Plus", '+'), ("Minus", '-')];

/// A key together with the modifiers held while pressing it.
///
/// As text a chord is the modifiers in the order `Ctrl`, `Alt`, `Shift`,
/// `Super`, then the key, joined by `+`: `Ctrl+Shift+T`, `Alt+]`, `F11`.
/// Letters are written in upper case; punctuation is written as itself
/// except for `Space`, `Plus` and `Minus`; other keys are called `Tab`,
/// `Enter`, `Escape`, `Backspace`, `Delete`, `Insert`, `Home`, `End`,
/// `PageUp`, `PageDown`, `Left`, `Right`, `Up`, `Down`, `PrintScreen`,
/// `Pause`, `Menu`, `ScrollLock` and `F1` to `F35`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    /// The modifiers that must be held: any of Ctrl, Alt, Shift and Super.
    pub mods: Mods,
    /// The key. A letter is stored in lower case, like the unmodified key
    /// of a [`KeyEvent`].
    pub key: Key,
}

/// Why a text is not a chord.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ChordError {
    /// The text names no key.
    #[error("no key is named")]
    MissingKey,
    /// A part before the key is not a modifier.
    #[error("{0:?} is not a modifier; use Ctrl, Alt, Shift or Super")]
    UnknownModifier(String),
    /// The last part is not a key.
    #[error("{0:?} is not a key")]
    UnknownKey(String),
}

impl Chord {
    /// A chord in canonical form: lock modifiers are dropped and a letter
    /// is lower-cased.
    pub fn new(mods: Mods, key: Key) -> Self {
        let key = match key {
            Key::Char(ch) => Key::Char(fold(ch)),
            named @ Key::Named(_) => named,
        };
        Self {
            mods: mods & CHORD_MODS,
            key,
        }
    }

    /// Reads a chord such as `Ctrl+Shift+T`.
    ///
    /// Letter case and blanks around the parts do not matter. `Control` is
    /// accepted for `Ctrl`; `Cmd`, `Meta` and `Logo` for `Super`; `Esc` for
    /// `Escape`; `Return` for `Enter`; and `+` and `-` for `Plus` and
    /// `Minus`, so `Ctrl++` works.
    ///
    /// # Errors
    ///
    /// Returns a [`ChordError`] saying which part was not understood.
    pub fn parse(text: &str) -> Result<Self, ChordError> {
        let text = text.trim();
        let (modifiers, key) = if text == "+" {
            ("", text)
        } else if let Some(modifiers) = text.strip_suffix("++") {
            (modifiers, "+")
        } else {
            text.rsplit_once('+').unwrap_or(("", text))
        };

        let mut mods = Mods::empty();
        if !modifiers.trim().is_empty() {
            for name in modifiers.split('+') {
                mods |= parse_modifier(name.trim())
                    .ok_or_else(|| ChordError::UnknownModifier(name.trim().to_owned()))?;
            }
        }
        let key = key.trim();
        if key.is_empty() {
            return Err(ChordError::MissingKey);
        }
        let key = parse_key(key).ok_or_else(|| ChordError::UnknownKey(key.to_owned()))?;
        Ok(Self { mods, key })
    }

    /// Whether a key event is this chord.
    ///
    /// Caps Lock and Num Lock are ignored and letters match in either case.
    /// A chord on `Plus` also matches the `=` key pressed with Shift, which
    /// is how a US keyboard produces a plus sign.
    pub fn matches(&self, event: &KeyEvent) -> bool {
        self.matches_exactly(event)
            || (self.key == Key::Char('+')
                && event.key == Key::Char('=')
                && event.mods & CHORD_MODS == self.mods | Mods::SHIFT)
    }

    /// Like [`Chord::matches`] without the allowance for `Plus`.
    pub(crate) fn matches_exactly(&self, event: &KeyEvent) -> bool {
        let same_key = match (self.key, event.key) {
            (Key::Char(wanted), Key::Char(pressed)) => fold(wanted) == fold(pressed),
            (Key::Named(wanted), Key::Named(pressed)) => wanted == pressed,
            _ => false,
        };
        same_key && event.mods & CHORD_MODS == self.mods
    }
}

impl FromStr for Chord {
    type Err = ChordError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (modifier, name) in MODIFIER_NAMES {
            if self.mods.contains(modifier) {
                write!(f, "{name}+")?;
            }
        }
        match self.key {
            Key::Char(ch) => match NAMED_CHARS.iter().find(|(_, named)| *named == ch) {
                Some((name, _)) => f.write_str(name),
                None => write!(f, "{}", upper(ch)),
            },
            Key::Named(NamedKey::F(number)) => write!(f, "F{number}"),
            Key::Named(key) => match NAMED_KEYS.iter().find(|(_, named)| *named == key) {
                Some((name, _)) => f.write_str(name),
                // Lock and modifier keys cannot be bound; show them anyway.
                None => write!(f, "{key:?}"),
            },
        }
    }
}

fn parse_modifier(name: &str) -> Option<Mods> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(Mods::CTRL),
        "alt" => Some(Mods::ALT),
        "shift" => Some(Mods::SHIFT),
        "super" | "cmd" | "meta" | "logo" => Some(Mods::SUPER),
        _ => None,
    }
}

fn parse_key(name: &str) -> Option<Key> {
    let mut chars = name.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        let printable = !ch.is_control() && !ch.is_whitespace();
        return printable.then(|| Key::Char(fold(ch)));
    }
    let lower = name.to_ascii_lowercase();
    let alias = match lower.as_str() {
        "esc" => "escape",
        "return" => "enter",
        other => other,
    };
    if let Some((_, ch)) = NAMED_CHARS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(alias))
    {
        return Some(Key::Char(*ch));
    }
    if let Some((_, key)) = NAMED_KEYS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(alias))
    {
        return Some(Key::Named(*key));
    }
    let digits = alias.strip_prefix('f')?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: u8 = digits.parse().ok()?;
    (1..=35)
        .contains(&number)
        .then_some(Key::Named(NamedKey::F(number)))
}

/// The lower-case form of a character, when that is a single character.
fn fold(ch: char) -> char {
    let mut lower = ch.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(only), None) => only,
        _ => ch,
    }
}

/// The upper-case form of a character, when [`fold`] leads back from it.
fn upper(ch: char) -> char {
    let mut upper = ch.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(only), None) if fold(only) == ch => only,
        _ => ch,
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;
    use rttx_proto::input::KeyKind;

    use super::*;

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    fn press(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent::press(key, mods)
    }

    const CTRL_SHIFT: Mods = Mods::CTRL.union(Mods::SHIFT);

    #[test]
    fn chords_are_parsed_from_text() {
        let cases = [
            ("Ctrl+Shift+T", CTRL_SHIFT, Key::Char('t')),
            ("t", Mods::empty(), Key::Char('t')),
            ("Alt+1", Mods::ALT, Key::Char('1')),
            ("Ctrl+;", Mods::CTRL, Key::Char(';')),
            ("Ctrl+,", Mods::CTRL, Key::Char(',')),
            ("Alt+]", Mods::ALT, Key::Char(']')),
            ("Ctrl+Plus", Mods::CTRL, Key::Char('+')),
            ("Ctrl++", Mods::CTRL, Key::Char('+')),
            ("+", Mods::empty(), Key::Char('+')),
            ("Ctrl+Minus", Mods::CTRL, Key::Char('-')),
            ("Ctrl+-", Mods::CTRL, Key::Char('-')),
            ("Ctrl+Space", Mods::CTRL, Key::Char(' ')),
            ("Ctrl+Tab", Mods::CTRL, Key::Named(NamedKey::Tab)),
            ("Shift+Insert", Mods::SHIFT, Key::Named(NamedKey::Insert)),
            ("Alt+Left", Mods::ALT, Key::Named(NamedKey::ArrowLeft)),
            ("Alt+Up", Mods::ALT, Key::Named(NamedKey::ArrowUp)),
            ("Ctrl+PageDown", Mods::CTRL, Key::Named(NamedKey::PageDown)),
            ("Enter", Mods::empty(), Key::Named(NamedKey::Enter)),
            ("Escape", Mods::empty(), Key::Named(NamedKey::Escape)),
            ("Backspace", Mods::empty(), Key::Named(NamedKey::Backspace)),
            ("Delete", Mods::empty(), Key::Named(NamedKey::Delete)),
            ("Home", Mods::empty(), Key::Named(NamedKey::Home)),
            ("End", Mods::empty(), Key::Named(NamedKey::End)),
            ("F1", Mods::empty(), Key::Named(NamedKey::F(1))),
            ("Shift+F2", Mods::SHIFT, Key::Named(NamedKey::F(2))),
            ("F35", Mods::empty(), Key::Named(NamedKey::F(35))),
            ("Super+Д", Mods::SUPER, Key::Char('д')),
            (
                "Ctrl+Alt+Shift+Super+Delete",
                Mods::all().difference(Mods::CAPS_LOCK.union(Mods::NUM_LOCK)),
                Key::Named(NamedKey::Delete),
            ),
        ];
        for (text, mods, key) in cases {
            assert_eq!(Chord::parse(text), Ok(Chord { mods, key }), "{text:?}");
        }
    }

    #[test]
    fn parsing_ignores_case_blanks_and_modifier_order_and_knows_aliases() {
        let cases = [
            ("ctrl+shift+t", "Ctrl+Shift+T"),
            ("SHIFT+CTRL+T", "Ctrl+Shift+T"),
            ("  Ctrl + Shift + T ", "Ctrl+Shift+T"),
            ("Control+T", "Ctrl+T"),
            ("Cmd+T", "Super+T"),
            ("meta+t", "Super+T"),
            ("Logo+T", "Super+T"),
            ("ctrl+pageup", "Ctrl+PageUp"),
            ("alt+f4", "Alt+F4"),
            ("Esc", "Escape"),
            ("ctrl+return", "Ctrl+Enter"),
            ("ctrl+plus", "Ctrl+Plus"),
            ("ctrl+SPACE", "Ctrl+Space"),
            ("Ctrl+Ctrl+T", "Ctrl+T"),
        ];
        for (text, canonical) in cases {
            assert_eq!(Chord::parse(text), Ok(chord(canonical)), "{text:?}");
            assert_eq!(chord(text).to_string(), canonical, "{text:?}");
        }
    }

    #[test]
    fn malformed_chords_are_refused_with_the_offending_part() {
        let cases = [
            ("", ChordError::MissingKey),
            ("   ", ChordError::MissingKey),
            ("Ctrl+", ChordError::MissingKey),
            ("Ctrl+Shift+", ChordError::MissingKey),
            ("Hyper+T", ChordError::UnknownModifier("Hyper".to_owned())),
            ("T+Ctrl", ChordError::UnknownModifier("T".to_owned())),
            ("Ctrl++T", ChordError::UnknownModifier(String::new())),
            ("Ctrl+Nope", ChordError::UnknownKey("Nope".to_owned())),
            ("F0", ChordError::UnknownKey("F0".to_owned())),
            ("F36", ChordError::UnknownKey("F36".to_owned())),
            ("Ctrl+F+1", ChordError::UnknownModifier("F".to_owned())),
            ("Ctrl+Shift", ChordError::UnknownKey("Shift".to_owned())),
            ("CapsLock", ChordError::UnknownKey("CapsLock".to_owned())),
        ];
        for (text, error) in cases {
            assert_eq!(Chord::parse(text), Err(error), "{text:?}");
        }
    }

    #[test]
    fn chords_are_written_in_canonical_form() {
        let cases = [
            (Mods::CTRL | Mods::SHIFT, Key::Char('t'), "Ctrl+Shift+T"),
            (Mods::all(), Key::Char('a'), "Ctrl+Alt+Shift+Super+A"),
            (Mods::ALT, Key::Char(']'), "Alt+]"),
            (Mods::CTRL, Key::Char('+'), "Ctrl+Plus"),
            (Mods::CTRL, Key::Char('-'), "Ctrl+Minus"),
            (Mods::empty(), Key::Char(' '), "Space"),
            (Mods::CTRL, Key::Char('0'), "Ctrl+0"),
            (Mods::ALT, Key::Named(NamedKey::ArrowDown), "Alt+Down"),
            (Mods::empty(), Key::Named(NamedKey::F(11)), "F11"),
            (Mods::CAPS_LOCK, Key::Char('Q'), "Q"),
            (Mods::empty(), Key::Named(NamedKey::CapsLock), "CapsLock"),
        ];
        for (mods, key, text) in cases {
            assert_eq!(Chord::new(mods, key).to_string(), text);
        }
    }

    #[test]
    fn from_str_reads_like_parse() {
        assert_eq!("Ctrl+T".parse::<Chord>(), Ok(chord("Ctrl+T")));
        assert_eq!("".parse::<Chord>(), Err(ChordError::MissingKey));
    }

    #[test]
    fn a_chord_matches_its_key_with_exactly_its_modifiers() {
        let copy = chord("Ctrl+Shift+C");
        assert!(copy.matches(&press(Key::Char('c'), CTRL_SHIFT)));
        assert!(!copy.matches(&press(Key::Char('c'), Mods::CTRL)));
        assert!(!copy.matches(&press(Key::Char('c'), CTRL_SHIFT | Mods::ALT)));
        assert!(!copy.matches(&press(Key::Char('v'), CTRL_SHIFT)));

        let next = chord("Ctrl+Tab");
        assert!(next.matches(&press(Key::Named(NamedKey::Tab), Mods::CTRL)));
        assert!(!next.matches(&press(Key::Named(NamedKey::Enter), Mods::CTRL)));
        assert!(!next.matches(&press(Key::Char('\t'), Mods::CTRL)));
    }

    #[test]
    fn lock_modifiers_do_not_matter() {
        let copy = chord("Ctrl+Shift+C");
        let locks = Mods::CAPS_LOCK | Mods::NUM_LOCK;
        assert!(copy.matches(&press(Key::Char('c'), CTRL_SHIFT | locks)));
        assert!(chord("F11").matches(&press(Key::Named(NamedKey::F(11)), Mods::NUM_LOCK)));
    }

    #[test]
    fn letters_match_in_either_case() {
        assert!(chord("Ctrl+Shift+T").matches(&press(Key::Char('T'), CTRL_SHIFT)));
        assert!(chord("Ctrl+t").matches(&press(Key::Char('t'), Mods::CTRL)));
        assert!(chord("Super+Д").matches(&press(Key::Char('д'), Mods::SUPER)));
    }

    #[test]
    fn space_is_the_space_character() {
        assert!(chord("Ctrl+Space").matches(&press(Key::Char(' '), Mods::CTRL)));
    }

    #[test]
    fn plus_matches_the_plus_key_and_shifted_equals() {
        let larger = chord("Ctrl+Plus");
        assert!(larger.matches(&press(Key::Char('+'), Mods::CTRL)));
        assert!(larger.matches(&press(Key::Char('='), CTRL_SHIFT)));
        assert!(!larger.matches(&press(Key::Char('='), Mods::CTRL)));
        assert!(!larger.matches(&press(Key::Char('+'), CTRL_SHIFT)));
        assert!(!larger.matches(&press(Key::Char('='), CTRL_SHIFT | Mods::ALT)));

        assert!(!chord("Ctrl+=").matches(&press(Key::Char('+'), Mods::CTRL)));
        assert!(!chord("Ctrl+Minus").matches(&press(Key::Char('='), CTRL_SHIFT)));
    }

    #[test]
    fn matching_does_not_depend_on_the_kind_of_event() {
        let mut event = press(Key::Char('t'), Mods::CTRL);
        event.kind = KeyKind::Release;
        assert!(chord("Ctrl+T").matches(&event));
    }

    fn mods() -> impl Strategy<Value = Mods> {
        (0_u8..16).prop_map(Mods::from_bits_truncate)
    }

    fn key() -> impl Strategy<Value = Key> {
        let named = prop::sample::select(NAMED_KEYS.to_vec()).prop_map(|(_, key)| Key::Named(key));
        let function = (1_u8..=35).prop_map(|number| Key::Named(NamedKey::F(number)));
        let ascii = (0x20_u8..0x7f).prop_map(|byte| Key::Char(char::from(byte)));
        let any_char = any::<char>()
            .prop_filter("a key character is printable", |ch| {
                !ch.is_control() && !ch.is_whitespace()
            })
            .prop_map(Key::Char);
        prop_oneof![named, function, ascii, any_char]
    }

    proptest! {
        #[test]
        fn display_and_parse_round_trip(mods in mods(), key in key()) {
            let chord = Chord::new(mods, key);
            let text = chord.to_string();
            prop_assert_eq!(Chord::parse(&text), Ok(chord), "{}", text);
        }

        #[test]
        fn a_chord_matches_the_event_it_was_made_from(mods in mods(), key in key()) {
            let chord = Chord::new(mods, key);
            prop_assert!(chord.matches(&KeyEvent::press(key, mods | Mods::CAPS_LOCK)));
        }

        #[test]
        fn parsing_never_panics(text in "\\PC{0,24}") {
            let _ = Chord::parse(&text);
        }
    }
}
