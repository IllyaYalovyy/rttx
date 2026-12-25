//! Encodes key events as the byte sequences a terminal program expects.
//!
//! There are two encodings. By default a program gets the xterm-compatible
//! legacy encoding. Once it has switched on an enhancement of the
//! [kitty keyboard protocol] that changes how keys are encoded, key events
//! follow that protocol instead.
//!
//! The kitty half is a port of the key handling in Alacritty
//! (`alacritty/src/input/keyboard.rs`, Apache-2.0), adapted to [`KeyEvent`].
//!
//! [kitty keyboard protocol]: https://sw.kovidgoyal.net/kitty/keyboard-protocol/

use alacritty_terminal::term::TermMode;
use rttx_proto::input::{Key, KeyEvent, KeyKind, KeyLocation, Mods, NamedKey};

/// The kitty enhancements that change how keys are encoded.
///
/// The other two, alternate keys and associated text, only add fields to
/// sequences that are sent anyway. On their own they leave the legacy encoding
/// in place, as they do in kitty and Alacritty.
const KITTY_ENCODING: TermMode = TermMode::DISAMBIGUATE_ESC_CODES
    .union(TermMode::REPORT_EVENT_TYPES)
    .union(TermMode::REPORT_ALL_KEYS_AS_ESC);

/// The kitty enhancements under which keypad keys are keys of their own.
const KITTY_KEYPAD: TermMode =
    TermMode::DISAMBIGUATE_ESC_CODES.union(TermMode::REPORT_ALL_KEYS_AS_ESC);

/// Modifiers that are keys held down, as opposed to lock states.
const HELD: Mods = Mods::SHIFT
    .union(Mods::ALT)
    .union(Mods::CTRL)
    .union(Mods::SUPER);

/// Encodes a key event for a program whose terminal is in `mode`.
///
/// Returns an empty vector when the event produces no input, such as a key
/// release outside the kitty keyboard protocol or a bare modifier key in the
/// legacy encoding.
///
/// Control characters are derived from the key and its modifiers; the event's
/// text is used only where it is printable.
#[must_use]
pub fn encode_key(event: &KeyEvent, mode: TermMode) -> Vec<u8> {
    let kitty = mode.intersects(KITTY_ENCODING);
    match event.kind {
        KeyKind::Release if kitty && reports_release(event, mode) => kitty_sequence(event, mode),
        KeyKind::Release => Vec::new(),
        KeyKind::Press | KeyKind::Repeat if kitty && needs_sequence(event, mode) => {
            kitty_sequence(event, mode)
        }
        KeyKind::Press | KeyKind::Repeat => legacy(event, mode),
    }
}

// Legacy (xterm) encoding.

/// Encodes a press or repeat the way xterm does.
///
/// Keypad keys are encoded like their main-block equivalents: the `SS3`
/// sequences of the application keypad (`APP_KEYPAD`) are not implemented.
fn legacy(event: &KeyEvent, mode: TermMode) -> Vec<u8> {
    match event.key {
        Key::Char(ch) => legacy_char(ch, event),
        Key::Named(named) => legacy_named(named, event.mods & HELD, mode),
    }
}

/// A character key: its control character with Ctrl, its text otherwise.
fn legacy_char(ch: char, event: &KeyEvent) -> Vec<u8> {
    let control = if event.mods.contains(Mods::CTRL) {
        control_code(ch, event)
    } else {
        None
    };
    match control {
        Some(code) => alt_prefixed(event.mods, &[code]),
        None => alt_prefixed(event.mods, typed_text(ch, event).as_bytes()),
    }
}

/// The control character Ctrl turns a character key into, if any.
///
/// The character the event types is tried before the key's own character, so
/// that Ctrl+Shift+/ is Ctrl+? on a layout where `?` is Shift+/.
fn control_code(ch: char, event: &KeyEvent) -> Option<u8> {
    let typed = printable_text(event).and_then(|text| only(text.chars()));
    typed.and_then(c0_code).or_else(|| c0_code(ch))
}

/// The xterm mapping from a character to the control character Ctrl makes of it.
fn c0_code(ch: char) -> Option<u8> {
    let byte = u8::try_from(ch).ok()?;
    match byte {
        b'a'..=b'z' | b'A'..=b'Z' => Some(byte & 0x1f),
        b' ' | b'@' | b'2' => Some(0x00),
        b'[' | b'3' => Some(0x1b),
        b'\\' | b'4' => Some(0x1c),
        b']' | b'5' => Some(0x1d),
        b'^' | b'6' => Some(0x1e),
        b'_' | b'-' | b'7' | b'/' => Some(0x1f),
        b'8' | b'?' => Some(0x7f),
        _ => None,
    }
}

/// What a character key types: the event's text, or failing that the key's
/// character, upper-cased by Shift if it is an ASCII letter.
fn typed_text(ch: char, event: &KeyEvent) -> String {
    printable_text(event).map_or_else(
        || {
            let shift = event.mods.contains(Mods::SHIFT);
            String::from(if shift { ch.to_ascii_uppercase() } else { ch })
        },
        str::to_owned,
    )
}

/// A key without a character. `held` is the modifiers without the lock states.
fn legacy_named(named: NamedKey, held: Mods, mode: TermMode) -> Vec<u8> {
    let bytes: &[u8] = match named {
        NamedKey::Enter => b"\r",
        NamedKey::Tab if held.contains(Mods::SHIFT) => b"\x1b[Z",
        NamedKey::Tab => b"\t",
        NamedKey::Backspace if held.contains(Mods::CTRL) => b"\x08",
        NamedKey::Backspace => b"\x7f",
        NamedKey::Escape => b"\x1b",
        _ => return legacy_functional(named, held, mode),
    };
    alt_prefixed(held, bytes)
}

/// Cursor, editing and function keys; nothing for any other key.
fn legacy_functional(named: NamedKey, held: Mods, mode: TermMode) -> Vec<u8> {
    let Some(key) = legacy_functional_key(named) else {
        return Vec::new();
    };
    let app_cursor = mode.contains(TermMode::APP_CURSOR) && is_cursor_key(named);
    if held.is_empty() && (app_cursor || matches!(named, NamedKey::F(1..=4))) {
        format!("\x1bO{}", key.terminator).into_bytes()
    } else {
        key.encode(modifier_bits(held), None, None)
    }
}

/// The xterm sequence of a functional key.
fn legacy_functional_key(named: NamedKey) -> Option<CsiKey> {
    let key = match named {
        NamedKey::F(3) => CsiKey::letter('R'),
        NamedKey::F(13) => CsiKey::tilde(25),
        NamedKey::F(14) => CsiKey::tilde(26),
        NamedKey::F(15) => CsiKey::tilde(28),
        NamedKey::F(16) => CsiKey::tilde(29),
        NamedKey::F(17) => CsiKey::tilde(31),
        NamedKey::F(18) => CsiKey::tilde(32),
        NamedKey::F(19) => CsiKey::tilde(33),
        NamedKey::F(20) => CsiKey::tilde(34),
        _ => return common_functional_key(named),
    };
    Some(key)
}

/// Whether application cursor mode (DECCKM) changes the key's sequence.
fn is_cursor_key(named: NamedKey) -> bool {
    use NamedKey::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Home};
    matches!(
        named,
        ArrowUp | ArrowDown | ArrowLeft | ArrowRight | Home | End
    )
}

/// `bytes`, preceded by ESC if Alt is held.
fn alt_prefixed(mods: Mods, bytes: &[u8]) -> Vec<u8> {
    let prefix: &[u8] = if mods.contains(Mods::ALT) {
        b"\x1b"
    } else {
        b""
    };
    [prefix, bytes].concat()
}

// Kitty keyboard protocol.

/// Whether a press or repeat is sent as an escape sequence, as opposed to the
/// legacy bytes of the key.
fn needs_sequence(event: &KeyEvent, mode: TermMode) -> bool {
    if mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC) {
        return true;
    }
    let held = event.mods & HELD;
    let ambiguous = event.key == Key::Named(NamedKey::Escape)
        || keypad_code(event, mode).is_some()
        || (!held.is_empty() && (held != Mods::SHIFT || is_shell_key(event.key)));
    if mode.contains(TermMode::DISAMBIGUATE_ESC_CODES) && ambiguous {
        return true;
    }
    // Everything else that has a legacy text form keeps it.
    !matches!(event.key, Key::Char(_) | Key::Named(NamedKey::Escape)) && !is_shell_key(event.key)
}

/// Whether a release is reported at all.
fn reports_release(event: &KeyEvent, mode: TermMode) -> bool {
    mode.contains(TermMode::REPORT_EVENT_TYPES)
        && (mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC)
            || !is_shell_key(event.key)
            || keypad_code(event, mode).is_some())
}

/// Enter, Tab and Backspace: the protocol keeps them free of escape sequences
/// where it can, so that a shell stays usable if a program leaves the
/// protocol switched on.
fn is_shell_key(key: Key) -> bool {
    matches!(
        key,
        Key::Named(NamedKey::Enter | NamedKey::Tab | NamedKey::Backspace)
    )
}

/// Builds the escape sequence of an event; empty if the key has none in `mode`.
fn kitty_sequence(event: &KeyEvent, mode: TermMode) -> Vec<u8> {
    let Some(key) = kitty_key(event, mode) else {
        return Vec::new();
    };
    let event_type = match event.kind {
        KeyKind::Repeat if mode.contains(TermMode::REPORT_EVENT_TYPES) => Some(2),
        KeyKind::Release if mode.contains(TermMode::REPORT_EVENT_TYPES) => Some(3),
        KeyKind::Press | KeyKind::Repeat | KeyKind::Release => None,
    };
    key.encode(
        kitty_modifier_bits(event),
        event_type,
        associated_text(event, mode),
    )
}

/// The key's number and form in the protocol.
fn kitty_key(event: &KeyEvent, mode: TermMode) -> Option<CsiKey> {
    if let Some(code) = keypad_code(event, mode) {
        return Some(CsiKey::unicode(code));
    }
    match event.key {
        Key::Char(ch) => Some(kitty_char_key(ch, event, mode)),
        Key::Named(named) => {
            let all_keys = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
            kitty_named_key(named, event.location, all_keys)
        }
    }
}

/// The dedicated number of a keypad key, in the modes that tell the keypad
/// from the main block.
fn keypad_code(event: &KeyEvent, mode: TermMode) -> Option<u32> {
    if event.location != KeyLocation::Numpad || !mode.intersects(KITTY_KEYPAD) {
        return None;
    }
    let code = match event.key {
        Key::Char(digit @ '0'..='9') => 57399 + digit.to_digit(10)?,
        Key::Char('.') => 57409,
        Key::Char('/') => 57410,
        Key::Char('*') => 57411,
        Key::Char('-') => 57412,
        Key::Char('+') => 57413,
        Key::Named(NamedKey::Enter) => 57414,
        Key::Char('=') => 57415,
        Key::Named(NamedKey::ArrowLeft) => 57417,
        Key::Named(NamedKey::ArrowRight) => 57418,
        Key::Named(NamedKey::ArrowUp) => 57419,
        Key::Named(NamedKey::ArrowDown) => 57420,
        Key::Named(NamedKey::PageUp) => 57421,
        Key::Named(NamedKey::PageDown) => 57422,
        Key::Named(NamedKey::Home) => 57423,
        Key::Named(NamedKey::End) => 57424,
        Key::Named(NamedKey::Insert) => 57425,
        Key::Named(NamedKey::Delete) => 57426,
        _ => return None,
    };
    Some(code)
}

/// A character key: the code point of its unshifted character and, if
/// alternate keys are reported and Shift is held, of its shifted one.
fn kitty_char_key(ch: char, event: &KeyEvent, mode: TermMode) -> CsiKey {
    let base = only(ch.to_lowercase()).unwrap_or(ch);
    let shifted = if mode.contains(TermMode::REPORT_ALTERNATE_KEYS) {
        shifted_char(base, event)
    } else {
        None
    };
    CsiKey {
        shifted: shifted.map(u32::from),
        ..CsiKey::unicode(u32::from(base))
    }
}

/// The character Shift makes of a key whose unshifted character is `base`.
///
/// That is what the event types, if it differs from `base`. Where the text
/// does not tell (Ctrl suppresses it, Caps Lock cancels Shift), a letter's
/// upper case stands in.
fn shifted_char(base: char, event: &KeyEvent) -> Option<char> {
    if !event.mods.contains(Mods::SHIFT) {
        return None;
    }
    let typed = printable_text(event).and_then(|text| only(text.chars()));
    let upper = only(base.to_uppercase());
    typed
        .into_iter()
        .chain(upper)
        .find(|&shifted| shifted != base)
}

/// A key without a character. Modifier and lock keys are keys in their own
/// right only when all keys are reported as escape sequences.
fn kitty_named_key(named: NamedKey, location: KeyLocation, all_keys: bool) -> Option<CsiKey> {
    let code = match named {
        NamedKey::Tab => 9,
        NamedKey::Enter => 13,
        NamedKey::Escape => 27,
        NamedKey::Backspace => 127,
        // xterm's F3 would read as a cursor position report once it has parameters.
        NamedKey::F(3) => return Some(CsiKey::tilde(13)),
        NamedKey::F(n @ 13..=35) => 57376 + u32::from(n - 13),
        NamedKey::ScrollLock => 57359,
        NamedKey::PrintScreen => 57361,
        NamedKey::Pause => 57362,
        NamedKey::Menu => 57363,
        NamedKey::CapsLock if all_keys => 57358,
        NamedKey::NumLock if all_keys => 57360,
        NamedKey::Shift if all_keys => sided(57441, location),
        NamedKey::Control if all_keys => sided(57442, location),
        NamedKey::Alt if all_keys => sided(57443, location),
        NamedKey::Super if all_keys => sided(57444, location),
        _ => return common_functional_key(named),
    };
    Some(CsiKey::unicode(code))
}

/// The number of a modifier key, given the number of the left one of the pair.
fn sided(left: u32, location: KeyLocation) -> u32 {
    if location == KeyLocation::Right {
        left + 6
    } else {
        left
    }
}

/// The modifier bits of a kitty sequence.
///
/// For an event of a modifier key itself the protocol wants the state the
/// event leaves behind: the modifier set by a press and cleared by a release,
/// whichever way the client reported it.
fn kitty_modifier_bits(event: &KeyEvent) -> u32 {
    let own = match event.key {
        Key::Named(NamedKey::Shift) => Mods::SHIFT,
        Key::Named(NamedKey::Control) => Mods::CTRL,
        Key::Named(NamedKey::Alt) => Mods::ALT,
        Key::Named(NamedKey::Super) => Mods::SUPER,
        _ => Mods::empty(),
    };
    let mut mods = event.mods;
    mods.set(own, event.kind != KeyKind::Release);
    modifier_bits(mods)
}

/// The text to report with a press or repeat, if the program asked for it.
///
/// Ctrl never inserts text, so an event with Ctrl held has none, even if the
/// client supplied the text the key would have typed without Ctrl.
fn associated_text(event: &KeyEvent, mode: TermMode) -> Option<&str> {
    let wanted = mode.contains(TermMode::REPORT_ASSOCIATED_TEXT)
        && event.kind != KeyKind::Release
        && !event.mods.contains(Mods::CTRL);
    if wanted { printable_text(event) } else { None }
}

// Shared by both encodings.

/// A key encoded as `CSI code[:shifted] [; modifiers[:event-type] [; text]] terminator`.
#[derive(Clone, Copy)]
struct CsiKey {
    code: u32,
    /// The code point of the shifted key, reported as an alternate key.
    shifted: Option<u32>,
    terminator: char,
}

impl CsiKey {
    /// `CSI 1 ; modifiers <letter>`, shortened to `CSI <letter>` when it has
    /// no parameters.
    const fn letter(terminator: char) -> Self {
        Self {
            code: 1,
            shifted: None,
            terminator,
        }
    }

    /// `CSI code ; modifiers ~`.
    const fn tilde(code: u32) -> Self {
        Self {
            code,
            shifted: None,
            terminator: '~',
        }
    }

    /// `CSI code ; modifiers u`, the form the kitty protocol adds.
    const fn unicode(code: u32) -> Self {
        Self {
            code,
            shifted: None,
            terminator: 'u',
        }
    }

    /// Writes the sequence. `modifier_bits` is the sum of the modifiers' bit
    /// values; the parameter sent is one more than that.
    fn encode(self, modifier_bits: u32, event_type: Option<u8>, text: Option<&str>) -> Vec<u8> {
        let has_parameters = modifier_bits != 0 || event_type.is_some() || text.is_some();
        let key = match self.shifted {
            Some(shifted) => format!("{}:{shifted}", self.code),
            None if self.terminator.is_ascii_uppercase() && !has_parameters => String::new(),
            None => self.code.to_string(),
        };
        let modifiers = if has_parameters {
            format!(";{}", modifier_bits + 1)
        } else {
            String::new()
        };
        let event_type = event_type.map_or_else(String::new, |kind| format!(":{kind}"));
        let text = text.map_or_else(String::new, |text| {
            let code_points: Vec<_> = text.chars().map(|ch| u32::from(ch).to_string()).collect();
            format!(";{}", code_points.join(":"))
        });
        format!("\x1b[{key}{modifiers}{event_type}{text}{}", self.terminator).into_bytes()
    }
}

/// The functional keys that xterm and the kitty protocol encode alike.
fn common_functional_key(named: NamedKey) -> Option<CsiKey> {
    let key = match named {
        NamedKey::ArrowUp => CsiKey::letter('A'),
        NamedKey::ArrowDown => CsiKey::letter('B'),
        NamedKey::ArrowRight => CsiKey::letter('C'),
        NamedKey::ArrowLeft => CsiKey::letter('D'),
        NamedKey::End => CsiKey::letter('F'),
        NamedKey::Home => CsiKey::letter('H'),
        NamedKey::Insert => CsiKey::tilde(2),
        NamedKey::Delete => CsiKey::tilde(3),
        NamedKey::PageUp => CsiKey::tilde(5),
        NamedKey::PageDown => CsiKey::tilde(6),
        NamedKey::F(1) => CsiKey::letter('P'),
        NamedKey::F(2) => CsiKey::letter('Q'),
        NamedKey::F(4) => CsiKey::letter('S'),
        NamedKey::F(5) => CsiKey::tilde(15),
        NamedKey::F(6) => CsiKey::tilde(17),
        NamedKey::F(7) => CsiKey::tilde(18),
        NamedKey::F(8) => CsiKey::tilde(19),
        NamedKey::F(9) => CsiKey::tilde(20),
        NamedKey::F(10) => CsiKey::tilde(21),
        NamedKey::F(11) => CsiKey::tilde(23),
        NamedKey::F(12) => CsiKey::tilde(24),
        _ => return None,
    };
    Some(key)
}

/// The sum of the bit values that escape sequences give to modifiers. The
/// lock states have values in the kitty protocol only; legacy callers mask
/// them out first.
fn modifier_bits(mods: Mods) -> u32 {
    const VALUES: [(Mods, u32); 6] = [
        (Mods::SHIFT, 1),
        (Mods::ALT, 2),
        (Mods::CTRL, 4),
        (Mods::SUPER, 8),
        (Mods::CAPS_LOCK, 64),
        (Mods::NUM_LOCK, 128),
    ];
    VALUES
        .iter()
        .filter(|(modifier, _)| mods.contains(*modifier))
        .map(|(_, value)| value)
        .sum()
}

/// The text an event inserts, unless it is empty or has control characters in
/// it: those are derived from the key, never taken from the client.
fn printable_text(event: &KeyEvent) -> Option<&str> {
    event
        .text
        .as_deref()
        .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
}

/// The item of an iterator that yields exactly one.
fn only<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;

    use super::*;
    use KeyKind::{Release, Repeat};
    use KeyLocation::Numpad;
    use NamedKey::{
        Alt, ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Backspace, CapsLock, Control, Delete, End,
        Enter, Escape, Home, Insert, Menu, NumLock, PageDown, PageUp, Pause, PrintScreen,
        ScrollLock, Shift, Super, Tab,
    };

    const NONE: Mods = Mods::empty();
    const SHIFT: Mods = Mods::SHIFT;
    const ALT: Mods = Mods::ALT;
    const CTRL: Mods = Mods::CTRL;
    const SUPER: Mods = Mods::SUPER;
    const CAPS_LOCK: Mods = Mods::CAPS_LOCK;
    const NUM_LOCK: Mods = Mods::NUM_LOCK;

    const LEGACY: TermMode = TermMode::empty();
    const APP_CURSOR: TermMode = TermMode::APP_CURSOR;
    const DISAMBIGUATE: TermMode = TermMode::DISAMBIGUATE_ESC_CODES;
    const EVENT_TYPES: TermMode = TermMode::REPORT_EVENT_TYPES;
    const ALTERNATE_KEYS: TermMode = TermMode::REPORT_ALTERNATE_KEYS;
    const ALL_KEYS: TermMode = TermMode::REPORT_ALL_KEYS_AS_ESC;
    const ASSOCIATED_TEXT: TermMode = TermMode::REPORT_ASSOCIATED_TEXT;

    /// Shorthand for building the events of a table.
    trait EventExt {
        fn mods(self, mods: Mods) -> Self;
        fn kind(self, kind: KeyKind) -> Self;
        fn at(self, location: KeyLocation) -> Self;
    }

    impl EventExt for KeyEvent {
        fn mods(self, mods: Mods) -> Self {
            Self { mods, ..self }
        }

        fn kind(self, kind: KeyKind) -> Self {
            Self { kind, ..self }
        }

        fn at(self, location: KeyLocation) -> Self {
            Self { location, ..self }
        }
    }

    /// A press of a character key that types that character.
    fn ch(ch: char) -> KeyEvent {
        KeyEvent::char(ch)
    }

    /// A press of a character key for which the client supplied no text.
    fn textless(ch: char) -> KeyEvent {
        KeyEvent::press(Key::Char(ch), NONE)
    }

    /// A press of a key without a character.
    fn named(key: NamedKey) -> KeyEvent {
        KeyEvent::press(Key::Named(key), NONE)
    }

    /// A press of function key `n`.
    fn f(n: u8) -> KeyEvent {
        named(NamedKey::F(n))
    }

    fn encoded(event: &KeyEvent, mode: TermMode) -> String {
        String::from_utf8(encode_key(event, mode)).unwrap()
    }

    /// Asserts that each event of a table encodes to the string next to it.
    fn check(mode: TermMode, cases: &[(KeyEvent, &str)]) {
        for (event, expected) in cases {
            assert_eq!(encoded(event, mode), *expected, "{event:?} in {mode:?}");
        }
    }

    /// Every combination of the held modifiers, with the value xterm and kitty
    /// give it.
    fn held_combinations() -> Vec<(Mods, u8)> {
        (0_u8..16)
            .map(|bits| {
                let mut mods = Mods::empty();
                mods.set(SHIFT, bits & 1 != 0);
                mods.set(ALT, bits & 2 != 0);
                mods.set(CTRL, bits & 4 != 0);
                mods.set(SUPER, bits & 8 != 0);
                (mods, bits + 1)
            })
            .collect()
    }

    const CURSOR_KEYS: [(NamedKey, char); 6] = [
        (ArrowUp, 'A'),
        (ArrowDown, 'B'),
        (ArrowRight, 'C'),
        (ArrowLeft, 'D'),
        (Home, 'H'),
        (End, 'F'),
    ];

    const EDITING_KEYS: [(NamedKey, u8); 4] =
        [(Insert, 2), (Delete, 3), (PageUp, 5), (PageDown, 6)];

    /// F5 to F12 and their `CSI n ~` numbers, the same in both encodings.
    const F5_TO_F12: [(u8, u8); 8] = [
        (5, 15),
        (6, 17),
        (7, 18),
        (8, 19),
        (9, 20),
        (10, 21),
        (11, 23),
        (12, 24),
    ];

    /// Keys that only exist as escape sequences when all keys are reported.
    const MODIFIER_AND_LOCK_KEYS: [NamedKey; 6] = [Shift, Control, Alt, Super, CapsLock, NumLock];

    /// One event of each kind of key, for rules that hold for all of them.
    fn assorted_events() -> Vec<KeyEvent> {
        vec![
            ch('a'),
            ch('a').with_text("A").mods(SHIFT),
            textless('c').mods(CTRL),
            ch('é'),
            ch('1').at(Numpad),
            named(Enter),
            named(Tab),
            named(Backspace),
            named(Escape),
            named(ArrowUp),
            named(Delete).mods(CTRL),
            f(1),
            f(5),
            f(13),
            named(Shift).at(KeyLocation::Left),
            named(CapsLock),
            named(Menu),
        ]
    }

    // Legacy encoding: character keys.

    #[test]
    fn legacy_character_key_sends_its_text() {
        check(
            LEGACY,
            &[
                (ch('a'), "a"),
                (ch('z'), "z"),
                (ch('1'), "1"),
                (ch(' '), " "),
                (ch(';'), ";"),
                (ch('a').with_text("A").mods(SHIFT), "A"),
                (ch('1').with_text("!").mods(SHIFT), "!"),
                (ch('a').with_text("A").mods(CAPS_LOCK), "A"),
                (ch('a').mods(SUPER), "a"),
                // A dead key or compose sequence may yield more than one character.
                (ch('a').with_text("´a"), "´a"),
            ],
        );
    }

    #[test]
    fn legacy_character_key_sends_non_ascii_text_as_utf8() {
        check(
            LEGACY,
            &[
                (ch('é'), "é"),
                (ch('日'), "日"),
                (ch('é').with_text("É").mods(SHIFT), "É"),
                (ch('😀'), "😀"),
            ],
        );
        assert_eq!(encode_key(&ch('é'), LEGACY), [0xc3, 0xa9]);
        assert_eq!(encode_key(&ch('日'), LEGACY), [0xe6, 0x97, 0xa5]);
    }

    #[test]
    fn legacy_character_key_without_usable_text_sends_its_character() {
        check(
            LEGACY,
            &[
                (textless('a'), "a"),
                (textless('é'), "é"),
                (ch('a').with_text(""), "a"),
                // Text with control characters in it is never passed on.
                (ch('a').with_text("\x01"), "a"),
                (ch('a').with_text("a\x1b[2J"), "a"),
                (ch('a').with_text("\u{9b}"), "a"),
            ],
        );
    }

    #[test]
    fn legacy_shift_upper_cases_an_ascii_letter_that_has_no_text() {
        check(
            LEGACY,
            &[
                (textless('a').mods(SHIFT), "A"),
                (textless('z').mods(SHIFT | ALT), "\x1bZ"),
                // Only ASCII letters: what Shift does to other keys depends on the layout.
                (textless('1').mods(SHIFT), "1"),
                (textless('é').mods(SHIFT), "é"),
            ],
        );
    }

    #[test]
    fn legacy_alt_prefixes_escape_to_a_character_key() {
        check(
            LEGACY,
            &[
                (ch('a').mods(ALT), "\x1ba"),
                (ch('i').with_text("I").mods(ALT | SHIFT), "\x1bI"),
                (ch('3').mods(ALT), "\x1b3"),
                (ch(';').mods(ALT), "\x1b;"),
                (ch(' ').mods(ALT), "\x1b "),
                (ch('é').mods(ALT), "\x1bé"),
                (ch('日').mods(ALT), "\x1b日"),
                (textless('a').mods(ALT), "\x1ba"),
            ],
        );
    }

    #[test]
    fn legacy_ctrl_letter_is_the_letter_masked_to_five_bits() {
        for (letter, code) in ('a'..='z').zip(1_u8..) {
            let expected = vec![code];
            let upper = letter.to_ascii_uppercase();
            let events = [
                textless(letter).mods(CTRL),
                ch(letter).mods(CTRL),
                ch(letter).with_text(char::from(code)).mods(CTRL),
                textless(letter).mods(CTRL | SHIFT),
                ch(letter).with_text(upper).mods(CTRL | SHIFT),
                textless(upper).mods(CTRL),
                textless(letter).mods(CTRL | CAPS_LOCK | NUM_LOCK | SUPER),
            ];
            for event in events {
                assert_eq!(encode_key(&event, LEGACY), expected, "{event:?}");
            }
        }
        assert_eq!(encode_key(&textless('a').mods(CTRL), LEGACY), [0x01]);
        assert_eq!(encode_key(&textless('c').mods(CTRL), LEGACY), [0x03]);
        assert_eq!(encode_key(&textless('z').mods(CTRL), LEGACY), [0x1a]);
    }

    #[test]
    fn legacy_ctrl_maps_punctuation_and_digits_to_control_characters() {
        let cases = [
            (' ', 0x00),
            ('@', 0x00),
            ('2', 0x00),
            ('[', 0x1b),
            ('3', 0x1b),
            ('\\', 0x1c),
            ('4', 0x1c),
            (']', 0x1d),
            ('5', 0x1d),
            ('^', 0x1e),
            ('6', 0x1e),
            ('_', 0x1f),
            ('-', 0x1f),
            ('7', 0x1f),
            ('/', 0x1f),
            ('8', 0x7f),
            ('?', 0x7f),
        ];
        for (key, code) in cases {
            for event in [textless(key).mods(CTRL), ch(key).mods(CTRL)] {
                assert_eq!(encode_key(&event, LEGACY), [code], "{event:?}");
                let event = event.mods(CTRL | ALT);
                assert_eq!(encode_key(&event, LEGACY), [0x1b, code], "{event:?}");
            }
        }
    }

    #[test]
    fn legacy_ctrl_maps_the_shifted_character_when_the_text_reveals_it() {
        let cases: [(KeyEvent, &[u8]); 6] = [
            // US layout: `?` is Shift+/, `@` is Shift+2, `^` is Shift+6, `_` is Shift+-.
            (ch('/').with_text("?").mods(CTRL | SHIFT), &[0x7f]),
            (ch('2').with_text("@").mods(CTRL | SHIFT), &[0x00]),
            (ch('6').with_text("^").mods(CTRL | SHIFT), &[0x1e]),
            (ch('-').with_text("_").mods(CTRL | SHIFT), &[0x1f]),
            // German layout: `?` is Shift+ß.
            (ch('ß').with_text("?").mods(CTRL | SHIFT), &[0x7f]),
            // A shifted character without a mapping falls back to the key's own.
            (ch('[').with_text("{").mods(CTRL | SHIFT), &[0x1b]),
        ];
        for (event, expected) in cases {
            assert_eq!(encode_key(&event, LEGACY), expected, "{event:?}");
        }
    }

    #[test]
    fn legacy_ctrl_leaves_other_characters_unchanged() {
        check(
            LEGACY,
            &[
                (ch(';').mods(CTRL), ";"),
                (textless(';').mods(CTRL), ";"),
                (ch('1').mods(CTRL), "1"),
                (ch('9').mods(CTRL), "9"),
                (ch('0').mods(CTRL), "0"),
                (ch('=').mods(CTRL), "="),
                (ch(',').mods(CTRL), ","),
                (ch('.').mods(CTRL), "."),
                (ch('\'').mods(CTRL), "'"),
                (ch('`').mods(CTRL), "`"),
                (ch('é').mods(CTRL), "é"),
                (ch('日').mods(CTRL), "日"),
                (ch(';').with_text(":").mods(CTRL | SHIFT), ":"),
                (ch(';').mods(CTRL | ALT), "\x1b;"),
                (ch('é').mods(CTRL | ALT), "\x1bé"),
            ],
        );
    }

    #[test]
    fn legacy_ctrl_alt_prefixes_escape_to_the_control_character() {
        check(
            LEGACY,
            &[
                (textless('a').mods(CTRL | ALT), "\x1b\x01"),
                (textless('i').mods(CTRL | ALT), "\x1b\t"),
                (textless('3').mods(CTRL | ALT), "\x1b\x1b"),
                (textless(' ').mods(CTRL | ALT), "\x1b\0"),
                (textless('z').mods(CTRL | ALT | SHIFT), "\x1b\x1a"),
            ],
        );
    }

    // Legacy encoding: keys without a character.

    #[test]
    fn legacy_enter_tab_backspace_and_escape_send_their_control_character() {
        check(
            LEGACY,
            &[
                (named(Enter), "\r"),
                (named(Tab), "\t"),
                (named(Backspace), "\x7f"),
                (named(Escape), "\x1b"),
                // Modifiers without a legacy meaning change nothing.
                (named(Enter).mods(SHIFT), "\r"),
                (named(Enter).mods(CTRL), "\r"),
                (named(Tab).mods(CTRL), "\t"),
                (named(Backspace).mods(SHIFT), "\x7f"),
                (named(Escape).mods(SHIFT | CTRL | SUPER), "\x1b"),
                // The client's text for these keys is not needed.
                (named(Enter).with_text("\r"), "\r"),
                (named(Backspace).with_text("\x08"), "\x7f"),
            ],
        );
    }

    #[test]
    fn legacy_shift_tab_is_back_tab() {
        check(
            LEGACY,
            &[
                (named(Tab).mods(SHIFT), "\x1b[Z"),
                (named(Tab).mods(SHIFT | CTRL), "\x1b[Z"),
                (named(Tab).mods(SHIFT | ALT), "\x1b\x1b[Z"),
            ],
        );
    }

    #[test]
    fn legacy_ctrl_backspace_is_backspace_character() {
        check(
            LEGACY,
            &[
                (named(Backspace).mods(CTRL), "\x08"),
                (named(Backspace).mods(CTRL | SHIFT), "\x08"),
                (named(Backspace).mods(CTRL | ALT), "\x1b\x08"),
            ],
        );
    }

    #[test]
    fn legacy_alt_prefixes_escape_to_enter_tab_backspace_and_escape() {
        check(
            LEGACY,
            &[
                (named(Enter).mods(ALT), "\x1b\r"),
                (named(Tab).mods(ALT), "\x1b\t"),
                (named(Tab).mods(ALT | CTRL), "\x1b\t"),
                (named(Backspace).mods(ALT), "\x1b\x7f"),
                (named(Escape).mods(ALT), "\x1b\x1b"),
            ],
        );
    }

    #[test]
    fn legacy_cursor_keys_are_csi_letters() {
        for (key, letter) in CURSOR_KEYS {
            let event = named(key);
            assert_eq!(
                encoded(&event, LEGACY),
                format!("\x1b[{letter}"),
                "{event:?}"
            );
        }
    }

    #[test]
    fn legacy_cursor_keys_are_ss3_letters_in_application_cursor_mode() {
        for (key, letter) in CURSOR_KEYS {
            let event = named(key);
            assert_eq!(
                encoded(&event, APP_CURSOR),
                format!("\x1bO{letter}"),
                "{event:?}"
            );
        }
    }

    #[test]
    fn legacy_cursor_keys_with_modifiers_are_csi_1_m_letter_in_either_cursor_mode() {
        for (key, letter) in CURSOR_KEYS {
            for (mods, value) in held_combinations().into_iter().skip(1) {
                let event = named(key).mods(mods);
                let expected = format!("\x1b[1;{value}{letter}");
                assert_eq!(encoded(&event, LEGACY), expected, "{event:?}");
                assert_eq!(encoded(&event, APP_CURSOR), expected, "{event:?}");
            }
        }
    }

    #[test]
    fn legacy_editing_keys_are_csi_number_tilde() {
        for (key, number) in EDITING_KEYS {
            let event = named(key);
            let expected = format!("\x1b[{number}~");
            assert_eq!(encoded(&event, LEGACY), expected, "{event:?}");
            assert_eq!(encoded(&event, APP_CURSOR), expected, "{event:?}");
            for (mods, value) in held_combinations().into_iter().skip(1) {
                let event = named(key).mods(mods);
                assert_eq!(
                    encoded(&event, LEGACY),
                    format!("\x1b[{number};{value}~"),
                    "{event:?}"
                );
            }
        }
        check(
            LEGACY,
            &[
                (named(Insert), "\x1b[2~"),
                (named(Delete), "\x1b[3~"),
                (named(PageUp), "\x1b[5~"),
                (named(PageDown), "\x1b[6~"),
                (named(Delete).mods(CTRL), "\x1b[3;5~"),
                (named(PageUp).mods(SHIFT), "\x1b[5;2~"),
            ],
        );
    }

    #[test]
    fn legacy_f1_to_f4_are_ss3_letters() {
        check(
            LEGACY,
            &[
                (f(1), "\x1bOP"),
                (f(2), "\x1bOQ"),
                (f(3), "\x1bOR"),
                (f(4), "\x1bOS"),
            ],
        );
        check(APP_CURSOR, &[(f(1), "\x1bOP"), (f(4), "\x1bOS")]);
    }

    #[test]
    fn legacy_f1_to_f4_with_modifiers_are_csi_1_m_letter() {
        for (n, letter) in [(1, 'P'), (2, 'Q'), (3, 'R'), (4, 'S')] {
            for (mods, value) in held_combinations().into_iter().skip(1) {
                let event = f(n).mods(mods);
                assert_eq!(
                    encoded(&event, LEGACY),
                    format!("\x1b[1;{value}{letter}"),
                    "{event:?}"
                );
            }
        }
        check(
            LEGACY,
            &[
                (f(1).mods(SHIFT), "\x1b[1;2P"),
                (f(3).mods(CTRL), "\x1b[1;5R"),
            ],
        );
    }

    #[test]
    fn legacy_f5_to_f20_are_csi_number_tilde() {
        let later = [
            (13, 25),
            (14, 26),
            (15, 28),
            (16, 29),
            (17, 31),
            (18, 32),
            (19, 33),
            (20, 34),
        ];
        for (n, number) in F5_TO_F12.into_iter().chain(later) {
            let event = f(n);
            assert_eq!(
                encoded(&event, LEGACY),
                format!("\x1b[{number}~"),
                "{event:?}"
            );
            for (mods, value) in held_combinations().into_iter().skip(1) {
                let event = f(n).mods(mods);
                assert_eq!(
                    encoded(&event, LEGACY),
                    format!("\x1b[{number};{value}~"),
                    "{event:?}"
                );
            }
        }
        check(
            LEGACY,
            &[
                (f(5), "\x1b[15~"),
                (f(12), "\x1b[24~"),
                (f(13), "\x1b[25~"),
                (f(20), "\x1b[34~"),
                (f(5).mods(SHIFT), "\x1b[15;2~"),
                (f(12).mods(CTRL | ALT), "\x1b[24;7~"),
            ],
        );
    }

    #[test]
    fn legacy_function_keys_outside_f1_to_f20_send_nothing() {
        for n in [0, 21, 24, 35, 36, 255] {
            check(LEGACY, &[(f(n), ""), (f(n).mods(SHIFT), "")]);
        }
    }

    #[test]
    fn legacy_modifier_parameter_is_one_plus_shift_1_alt_2_ctrl_4_super_8() {
        check(
            LEGACY,
            &[
                (named(ArrowUp).mods(SHIFT), "\x1b[1;2A"),
                (named(ArrowUp).mods(ALT), "\x1b[1;3A"),
                (named(ArrowUp).mods(SHIFT | ALT), "\x1b[1;4A"),
                (named(ArrowUp).mods(CTRL), "\x1b[1;5A"),
                (named(ArrowUp).mods(CTRL | SHIFT), "\x1b[1;6A"),
                (named(ArrowUp).mods(CTRL | ALT), "\x1b[1;7A"),
                (named(ArrowUp).mods(CTRL | ALT | SHIFT), "\x1b[1;8A"),
                (named(ArrowUp).mods(SUPER), "\x1b[1;9A"),
                (
                    named(ArrowUp).mods(SUPER | CTRL | ALT | SHIFT),
                    "\x1b[1;16A",
                ),
            ],
        );
    }

    #[test]
    fn legacy_lock_states_never_count_as_modifiers() {
        let locks = CAPS_LOCK | NUM_LOCK;
        check(
            LEGACY,
            &[
                (named(ArrowUp).mods(locks), "\x1b[A"),
                (named(ArrowUp).mods(locks | CTRL), "\x1b[1;5A"),
                (named(Delete).mods(locks), "\x1b[3~"),
                (f(1).mods(locks), "\x1bOP"),
                (f(5).mods(locks | SHIFT), "\x1b[15;2~"),
                (named(Enter).mods(locks), "\r"),
                (ch('a').mods(NUM_LOCK), "a"),
            ],
        );
        check(APP_CURSOR, &[(named(ArrowUp).mods(locks), "\x1bOA")]);
    }

    #[test]
    fn legacy_modifier_and_lock_keys_send_nothing() {
        let keys = [ScrollLock, PrintScreen, Pause, Menu];
        for key in MODIFIER_AND_LOCK_KEYS.into_iter().chain(keys) {
            check(
                LEGACY,
                &[
                    (named(key), ""),
                    (named(key).mods(SHIFT | CTRL), ""),
                    (named(key).at(KeyLocation::Left), ""),
                    (named(key).at(KeyLocation::Right), ""),
                    (named(key).kind(Repeat), ""),
                ],
            );
        }
    }

    #[test]
    fn legacy_release_sends_nothing() {
        for event in assorted_events() {
            let event = event.kind(Release);
            assert_eq!(encoded(&event, LEGACY), "", "{event:?}");
            assert_eq!(encoded(&event, APP_CURSOR), "", "{event:?}");
        }
    }

    #[test]
    fn legacy_repeat_sends_the_same_as_press() {
        for event in assorted_events() {
            let repeat = event.clone().kind(Repeat);
            assert_eq!(
                encoded(&repeat, LEGACY),
                encoded(&event, LEGACY),
                "{event:?}"
            );
        }
        check(
            LEGACY,
            &[
                (ch('a').kind(Repeat), "a"),
                (named(Backspace).kind(Repeat), "\x7f"),
                (named(ArrowLeft).kind(Repeat), "\x1b[D"),
            ],
        );
    }

    #[test]
    fn legacy_keypad_keys_are_encoded_like_the_main_block() {
        let cases = [
            (ch('0').at(Numpad), "0"),
            (ch('9').at(Numpad), "9"),
            (ch('.').at(Numpad), "."),
            (ch('+').at(Numpad), "+"),
            (ch('/').mods(CTRL).at(Numpad), "\x1f"),
            (named(Enter).at(Numpad), "\r"),
            (named(Home).at(Numpad), "\x1b[H"),
            (named(Delete).at(Numpad), "\x1b[3~"),
        ];
        check(LEGACY, &cases);
        // The application keypad's SS3 sequences are not implemented.
        check(TermMode::APP_KEYPAD, &cases);
    }

    #[test]
    fn legacy_left_and_right_locations_do_not_matter() {
        for location in [KeyLocation::Left, KeyLocation::Right] {
            check(
                LEGACY,
                &[
                    (ch('a').at(location), "a"),
                    (named(Enter).at(location), "\r"),
                ],
            );
        }
    }

    #[test]
    fn alternate_keys_and_associated_text_alone_keep_the_legacy_encoding() {
        for mode in [
            ALTERNATE_KEYS,
            ASSOCIATED_TEXT,
            ALTERNATE_KEYS | ASSOCIATED_TEXT,
        ] {
            check(
                mode,
                &[
                    (ch('a'), "a"),
                    (ch('a').with_text("A").mods(SHIFT), "A"),
                    (textless('c').mods(CTRL), "\x03"),
                    (ch('a').mods(ALT), "\x1ba"),
                    (named(Escape), "\x1b"),
                    (named(Tab).mods(SHIFT), "\x1b[Z"),
                    (named(ArrowUp).mods(NUM_LOCK), "\x1b[A"),
                    (f(1), "\x1bOP"),
                    (f(3), "\x1bOR"),
                    (f(13), "\x1b[25~"),
                    (named(Menu), ""),
                    (named(ArrowUp).kind(Release), ""),
                    (ch('a').kind(Release), ""),
                ],
            );
            check(mode | APP_CURSOR, &[(named(ArrowUp), "\x1bOA")]);
        }
    }

    // Kitty protocol: disambiguate escape codes.

    #[test]
    fn disambiguate_text_keys_still_send_their_text() {
        check(
            DISAMBIGUATE,
            &[
                (ch('a'), "a"),
                (ch(' '), " "),
                (ch('é'), "é"),
                (ch('日'), "日"),
                (ch('a').with_text("A").mods(SHIFT), "A"),
                (ch('1').with_text("!").mods(SHIFT), "!"),
                (textless('a').mods(SHIFT), "A"),
                (textless('a'), "a"),
                // Lock states alone do not make a key ambiguous.
                (ch('a').with_text("A").mods(CAPS_LOCK), "A"),
                (ch('1').mods(NUM_LOCK), "1"),
                (ch('a').with_text("A").mods(SHIFT | NUM_LOCK), "A"),
            ],
        );
    }

    #[test]
    fn disambiguate_escape_is_csi_27_u() {
        check(
            DISAMBIGUATE,
            &[
                (named(Escape), "\x1b[27u"),
                (named(Escape).mods(SHIFT), "\x1b[27;2u"),
                (named(Escape).mods(ALT), "\x1b[27;3u"),
                (named(Escape).mods(CTRL), "\x1b[27;5u"),
            ],
        );
    }

    #[test]
    fn disambiguate_enter_tab_and_backspace_without_modifiers_stay_legacy() {
        check(
            DISAMBIGUATE,
            &[
                (named(Enter), "\r"),
                (named(Tab), "\t"),
                (named(Backspace), "\x7f"),
                (named(Enter).mods(NUM_LOCK), "\r"),
                (named(Tab).mods(CAPS_LOCK), "\t"),
                (named(Backspace).mods(CAPS_LOCK | NUM_LOCK), "\x7f"),
            ],
        );
    }

    #[test]
    fn disambiguate_enter_tab_and_backspace_with_modifiers_are_csi_u() {
        check(
            DISAMBIGUATE,
            &[
                (named(Enter).mods(SHIFT), "\x1b[13;2u"),
                (named(Enter).mods(ALT), "\x1b[13;3u"),
                (named(Enter).mods(CTRL), "\x1b[13;5u"),
                (named(Tab).mods(SHIFT), "\x1b[9;2u"),
                (named(Tab).mods(CTRL), "\x1b[9;5u"),
                // The spec's example of what fixterms gets wrong.
                (named(Tab).mods(CTRL | SHIFT), "\x1b[9;6u"),
                (named(Backspace).mods(SHIFT), "\x1b[127;2u"),
                (named(Backspace).mods(ALT), "\x1b[127;3u"),
                (named(Backspace).mods(CTRL), "\x1b[127;5u"),
                (named(Backspace).mods(SUPER), "\x1b[127;9u"),
            ],
        );
    }

    #[test]
    fn disambiguate_ctrl_alt_and_super_keys_are_csi_u_with_the_unshifted_code_point() {
        check(
            DISAMBIGUATE,
            &[
                // The spec's example: Ctrl+C.
                (textless('c').mods(CTRL), "\x1b[99;5u"),
                (ch('c').with_text("\x03").mods(CTRL), "\x1b[99;5u"),
                (ch('c').mods(CTRL), "\x1b[99;5u"),
                (ch('a').mods(ALT), "\x1b[97;3u"),
                (ch('a').mods(SUPER), "\x1b[97;9u"),
                (textless('a').mods(CTRL | ALT), "\x1b[97;7u"),
                (textless('a').mods(CTRL | ALT | SUPER), "\x1b[97;15u"),
                (textless(' ').mods(CTRL), "\x1b[32;5u"),
                (textless('[').mods(CTRL), "\x1b[91;5u"),
                (ch('é').mods(ALT), "\x1b[233;3u"),
                (ch('日').mods(CTRL), "\x1b[26085;5u"),
            ],
        );
    }

    #[test]
    fn disambiguate_shift_combined_with_other_modifiers_keeps_the_unshifted_code_point() {
        check(
            DISAMBIGUATE,
            &[
                (textless('c').mods(CTRL | SHIFT), "\x1b[99;6u"),
                (ch('a').with_text("A").mods(ALT | SHIFT), "\x1b[97;4u"),
                (ch('a').with_text("A").mods(SUPER | SHIFT), "\x1b[97;10u"),
                // The spec's examples for i, 3 and ;.
                (textless('i').mods(CTRL | SHIFT), "\x1b[105;6u"),
                (ch('3').with_text("#").mods(CTRL | SHIFT), "\x1b[51;6u"),
                (ch(';').with_text(":").mods(CTRL | SHIFT), "\x1b[59;6u"),
                // A client that reports the shifted letter as the key is corrected.
                (textless('A').mods(CTRL | SHIFT), "\x1b[97;6u"),
                (textless('É').mods(CTRL), "\x1b[233;5u"),
            ],
        );
    }

    #[test]
    fn disambiguate_functional_keys_keep_their_legacy_csi_forms() {
        check(
            DISAMBIGUATE,
            &[
                (named(ArrowUp), "\x1b[A"),
                (named(ArrowDown), "\x1b[B"),
                (named(ArrowRight), "\x1b[C"),
                (named(ArrowLeft), "\x1b[D"),
                (named(Home), "\x1b[H"),
                (named(End), "\x1b[F"),
                (named(Insert), "\x1b[2~"),
                (named(Delete), "\x1b[3~"),
                (named(PageUp), "\x1b[5~"),
                (named(PageDown), "\x1b[6~"),
                (named(ArrowUp).mods(CTRL), "\x1b[1;5A"),
                (named(ArrowLeft).mods(SHIFT), "\x1b[1;2D"),
                (named(Home).mods(SHIFT | CTRL), "\x1b[1;6H"),
                (named(Delete).mods(SHIFT), "\x1b[3;2~"),
                (named(PageDown).mods(ALT), "\x1b[6;3~"),
            ],
        );
        for (n, number) in F5_TO_F12 {
            check(
                DISAMBIGUATE,
                &[
                    (f(n), format!("\x1b[{number}~").as_str()),
                    (f(n).mods(CTRL), format!("\x1b[{number};5~").as_str()),
                ],
            );
        }
    }

    #[test]
    fn kitty_f1_to_f4_are_csi_not_ss3_and_f3_is_csi_13_tilde() {
        for mode in [DISAMBIGUATE, EVENT_TYPES, ALL_KEYS] {
            check(
                mode,
                &[
                    (f(1), "\x1b[P"),
                    (f(2), "\x1b[Q"),
                    (f(3), "\x1b[13~"),
                    (f(4), "\x1b[S"),
                    (f(1).mods(SHIFT), "\x1b[1;2P"),
                    (f(2).mods(ALT), "\x1b[1;3Q"),
                    (f(3).mods(SHIFT), "\x1b[13;2~"),
                    (f(4).mods(CTRL), "\x1b[1;5S"),
                ],
            );
        }
    }

    #[test]
    fn kitty_f13_to_f35_are_csi_u_from_57376() {
        for mode in [DISAMBIGUATE, EVENT_TYPES, ALL_KEYS] {
            for n in 13..=35_u8 {
                let code = 57376 + u32::from(n) - 13;
                check(
                    mode,
                    &[
                        (f(n), format!("\x1b[{code}u").as_str()),
                        (f(n).mods(SHIFT), format!("\x1b[{code};2u").as_str()),
                    ],
                );
            }
            check(
                mode,
                &[
                    (f(13), "\x1b[57376u"),
                    (f(20), "\x1b[57383u"),
                    (f(35), "\x1b[57398u"),
                ],
            );
            check(mode, &[(f(0), ""), (f(36), ""), (f(255), "")]);
        }
    }

    #[test]
    fn kitty_ignores_application_cursor_mode() {
        for mode in [DISAMBIGUATE, EVENT_TYPES, ALL_KEYS] {
            for (key, letter) in CURSOR_KEYS {
                let event = named(key);
                assert_eq!(encoded(&event, mode | APP_CURSOR), format!("\x1b[{letter}"));
            }
        }
    }

    #[test]
    fn kitty_modifier_parameter_adds_caps_lock_64_and_num_lock_128() {
        for (mods, value) in held_combinations().into_iter().skip(1) {
            let value = u32::from(value);
            check(
                DISAMBIGUATE,
                &[
                    (
                        named(ArrowUp).mods(mods),
                        format!("\x1b[1;{value}A").as_str(),
                    ),
                    (
                        named(ArrowUp).mods(mods | CAPS_LOCK),
                        format!("\x1b[1;{}A", value + 64).as_str(),
                    ),
                    (
                        named(ArrowUp).mods(mods | NUM_LOCK),
                        format!("\x1b[1;{}A", value + 128).as_str(),
                    ),
                    (
                        named(ArrowUp).mods(mods | CAPS_LOCK | NUM_LOCK),
                        format!("\x1b[1;{}A", value + 192).as_str(),
                    ),
                ],
            );
        }
    }

    #[test]
    fn kitty_lock_states_are_reported_only_in_sequences_built_anyway() {
        check(
            DISAMBIGUATE,
            &[
                (named(Escape).mods(NUM_LOCK), "\x1b[27;129u"),
                (named(Escape).mods(CAPS_LOCK), "\x1b[27;65u"),
                (named(ArrowUp).mods(NUM_LOCK), "\x1b[1;129A"),
                (named(Delete).mods(CAPS_LOCK), "\x1b[3;65~"),
                (f(1).mods(NUM_LOCK), "\x1b[1;129P"),
                (
                    textless('c').mods(CTRL | CAPS_LOCK | NUM_LOCK),
                    "\x1b[99;197u",
                ),
                // No sequence is built for these, so the lock states go unreported.
                (ch('a').mods(NUM_LOCK), "a"),
                (named(Enter).mods(NUM_LOCK), "\r"),
            ],
        );
    }

    #[test]
    fn disambiguate_reports_keys_that_have_no_legacy_encoding() {
        check(
            DISAMBIGUATE,
            &[
                (named(ScrollLock), "\x1b[57359u"),
                (named(PrintScreen), "\x1b[57361u"),
                (named(Pause), "\x1b[57362u"),
                (named(Menu), "\x1b[57363u"),
                (named(Menu).mods(SHIFT), "\x1b[57363;2u"),
            ],
        );
    }

    #[test]
    fn modifier_and_lock_keys_send_nothing_unless_all_keys_are_reported() {
        let modes = [
            DISAMBIGUATE,
            EVENT_TYPES,
            DISAMBIGUATE | EVENT_TYPES | ALTERNATE_KEYS,
        ];
        for mode in modes {
            for key in MODIFIER_AND_LOCK_KEYS {
                check(
                    mode,
                    &[
                        (named(key), ""),
                        (named(key).at(KeyLocation::Left), ""),
                        (named(key).at(KeyLocation::Right).mods(SHIFT), ""),
                        (named(key).kind(Repeat), ""),
                        (named(key).kind(Release), ""),
                    ],
                );
            }
        }
    }

    #[test]
    fn disambiguate_keypad_keys_have_their_own_code_points() {
        for (digit, code) in ('0'..='9').zip(57399_u32..) {
            let event = ch(digit).at(Numpad);
            assert_eq!(
                encoded(&event, DISAMBIGUATE),
                format!("\x1b[{code}u"),
                "{event:?}"
            );
        }
        check(
            DISAMBIGUATE,
            &[
                (ch('0').at(Numpad), "\x1b[57399u"),
                (ch('9').at(Numpad), "\x1b[57408u"),
                (ch('.').at(Numpad), "\x1b[57409u"),
                (ch('/').at(Numpad), "\x1b[57410u"),
                (ch('*').at(Numpad), "\x1b[57411u"),
                (ch('-').at(Numpad), "\x1b[57412u"),
                (ch('+').at(Numpad), "\x1b[57413u"),
                (named(Enter).at(Numpad), "\x1b[57414u"),
                (ch('=').at(Numpad), "\x1b[57415u"),
                (named(ArrowLeft).at(Numpad), "\x1b[57417u"),
                (named(ArrowRight).at(Numpad), "\x1b[57418u"),
                (named(ArrowUp).at(Numpad), "\x1b[57419u"),
                (named(ArrowDown).at(Numpad), "\x1b[57420u"),
                (named(PageUp).at(Numpad), "\x1b[57421u"),
                (named(PageDown).at(Numpad), "\x1b[57422u"),
                (named(Home).at(Numpad), "\x1b[57423u"),
                (named(End).at(Numpad), "\x1b[57424u"),
                (named(Insert).at(Numpad), "\x1b[57425u"),
                (named(Delete).at(Numpad), "\x1b[57426u"),
                (ch('1').mods(CTRL).at(Numpad), "\x1b[57400;5u"),
                (ch('1').mods(NUM_LOCK).at(Numpad), "\x1b[57400;129u"),
                (named(Enter).mods(SHIFT).at(Numpad), "\x1b[57414;2u"),
            ],
        );
    }

    #[test]
    fn keypad_keys_without_a_keypad_code_are_encoded_like_the_main_block() {
        check(
            DISAMBIGUATE,
            &[
                (ch(',').at(Numpad), ","),
                (ch(',').mods(CTRL).at(Numpad), "\x1b[44;5u"),
                (named(Tab).at(Numpad), "\t"),
                (f(5).at(Numpad), "\x1b[15~"),
            ],
        );
        check(ALL_KEYS, &[(ch(',').at(Numpad), "\x1b[44u")]);
    }

    #[test]
    fn disambiguate_alone_reports_neither_releases_nor_repeats() {
        for event in assorted_events() {
            let release = event.clone().kind(Release);
            assert_eq!(encoded(&release, DISAMBIGUATE), "", "{release:?}");
            let repeat = event.clone().kind(Repeat);
            assert_eq!(
                encoded(&repeat, DISAMBIGUATE),
                encoded(&event, DISAMBIGUATE),
                "{event:?}"
            );
        }
        check(
            DISAMBIGUATE,
            &[
                (textless('c').mods(CTRL).kind(Repeat), "\x1b[99;5u"),
                (named(ArrowUp).kind(Repeat), "\x1b[A"),
                (named(Escape).kind(Release), ""),
            ],
        );
    }

    // Kitty protocol: report event types.

    #[test]
    fn event_types_mark_repeat_with_2_and_release_with_3() {
        check(
            DISAMBIGUATE | EVENT_TYPES,
            &[
                // A press is the default and stays unmarked.
                (named(ArrowUp), "\x1b[A"),
                (named(ArrowUp).kind(Repeat), "\x1b[1;1:2A"),
                (named(ArrowUp).kind(Release), "\x1b[1;1:3A"),
                (named(ArrowUp).mods(CTRL), "\x1b[1;5A"),
                (named(ArrowUp).mods(CTRL).kind(Repeat), "\x1b[1;5:2A"),
                (named(ArrowUp).mods(CTRL).kind(Release), "\x1b[1;5:3A"),
                (named(Delete).kind(Repeat), "\x1b[3;1:2~"),
                (named(Delete).kind(Release), "\x1b[3;1:3~"),
                (f(1).kind(Release), "\x1b[1;1:3P"),
                (f(3).kind(Release), "\x1b[13;1:3~"),
                (f(5).kind(Release), "\x1b[15;1:3~"),
                (f(13).kind(Repeat), "\x1b[57376;1:2u"),
                (textless('c').mods(CTRL), "\x1b[99;5u"),
                (textless('c').mods(CTRL).kind(Repeat), "\x1b[99;5:2u"),
                (textless('c').mods(CTRL).kind(Release), "\x1b[99;5:3u"),
                (named(Escape), "\x1b[27u"),
                (named(Escape).kind(Repeat), "\x1b[27;1:2u"),
                (named(Escape).kind(Release), "\x1b[27;1:3u"),
                (named(Menu).kind(Release), "\x1b[57363;1:3u"),
                (named(ArrowUp).mods(NUM_LOCK).kind(Release), "\x1b[1;129:3A"),
            ],
        );
    }

    #[test]
    fn event_types_text_keys_send_text_on_press_and_repeat_and_a_sequence_on_release() {
        for mode in [EVENT_TYPES, DISAMBIGUATE | EVENT_TYPES] {
            check(
                mode,
                &[
                    (ch('a'), "a"),
                    (ch('a').kind(Repeat), "a"),
                    (ch('a').kind(Release), "\x1b[97;1:3u"),
                    (textless('a').kind(Release), "\x1b[97;1:3u"),
                    (ch('a').with_text("A").mods(SHIFT), "A"),
                    (ch('a').with_text("A").mods(SHIFT).kind(Repeat), "A"),
                    (
                        ch('a').with_text("A").mods(SHIFT).kind(Release),
                        "\x1b[97;2:3u",
                    ),
                    (ch('é').kind(Release), "\x1b[233;1:3u"),
                    (ch(' ').kind(Release), "\x1b[32;1:3u"),
                ],
            );
        }
    }

    #[test]
    fn event_types_do_not_report_releases_of_enter_tab_and_backspace() {
        for key in [Enter, Tab, Backspace] {
            for mode in [EVENT_TYPES, DISAMBIGUATE | EVENT_TYPES] {
                check(
                    mode,
                    &[
                        (named(key).kind(Release), ""),
                        (named(key).mods(SHIFT).kind(Release), ""),
                        (named(key).mods(CTRL).kind(Release), ""),
                        (named(key).mods(NUM_LOCK).kind(Release), ""),
                    ],
                );
            }
        }
        check(
            DISAMBIGUATE | EVENT_TYPES,
            &[
                (named(Enter).kind(Repeat), "\r"),
                (named(Tab).kind(Repeat), "\t"),
                (named(Backspace).kind(Repeat), "\x7f"),
                (named(Enter).mods(CTRL).kind(Repeat), "\x1b[13;5:2u"),
            ],
        );
    }

    #[test]
    fn event_types_report_releases_of_enter_tab_and_backspace_when_all_keys_are_reported() {
        check(
            ALL_KEYS | EVENT_TYPES,
            &[
                (named(Enter), "\x1b[13u"),
                (named(Enter).kind(Repeat), "\x1b[13;1:2u"),
                (named(Enter).kind(Release), "\x1b[13;1:3u"),
                (named(Tab).kind(Release), "\x1b[9;1:3u"),
                (named(Backspace).kind(Release), "\x1b[127;1:3u"),
                (named(Tab).mods(SHIFT).kind(Release), "\x1b[9;2:3u"),
            ],
        );
    }

    #[test]
    fn event_types_report_the_release_of_keypad_enter_as_a_key_of_its_own() {
        let enter = named(Enter).at(Numpad);
        check(
            DISAMBIGUATE | EVENT_TYPES,
            &[
                (enter.clone(), "\x1b[57414u"),
                (enter.clone().kind(Repeat), "\x1b[57414;1:2u"),
                (enter.clone().kind(Release), "\x1b[57414;1:3u"),
            ],
        );
        // Without disambiguation it is the main Enter key, press and release.
        check(
            EVENT_TYPES,
            &[(enter.clone(), "\r"), (enter.kind(Release), "")],
        );
    }

    #[test]
    fn event_types_alone_keep_legacy_bytes_for_keys_that_have_a_text_form() {
        check(
            EVENT_TYPES,
            &[
                (textless('c').mods(CTRL), "\x03"),
                (textless('c').mods(CTRL).kind(Repeat), "\x03"),
                (textless('c').mods(CTRL).kind(Release), "\x1b[99;5:3u"),
                (ch('a').mods(ALT), "\x1ba"),
                (named(Escape), "\x1b"),
                (named(Escape).kind(Release), "\x1b[27;1:3u"),
                (named(Enter).mods(ALT), "\x1b\r"),
                (named(Tab).mods(SHIFT), "\x1b[Z"),
                (named(Backspace).mods(CTRL), "\x08"),
                (named(ArrowUp), "\x1b[A"),
                (named(ArrowUp).kind(Repeat), "\x1b[1;1:2A"),
                (named(ArrowUp).kind(Release), "\x1b[1;1:3A"),
                // The keypad is not told apart from the main block.
                (ch('1').at(Numpad), "1"),
                (ch('1').at(Numpad).kind(Release), "\x1b[49;1:3u"),
                (named(Home).at(Numpad), "\x1b[H"),
            ],
        );
    }

    #[test]
    fn releases_are_not_reported_without_event_types() {
        let modes = [
            DISAMBIGUATE,
            ALL_KEYS,
            DISAMBIGUATE | ALL_KEYS | ALTERNATE_KEYS | ASSOCIATED_TEXT,
        ];
        for mode in modes {
            for event in assorted_events() {
                let event = event.kind(Release);
                assert_eq!(encoded(&event, mode), "", "{event:?} in {mode:?}");
            }
        }
    }

    // Kitty protocol: report all keys as escape codes.

    #[test]
    fn all_keys_text_keys_are_csi_u() {
        check(
            ALL_KEYS,
            &[
                (ch('a'), "\x1b[97u"),
                (textless('a'), "\x1b[97u"),
                (ch('a').with_text("A").mods(SHIFT), "\x1b[97;2u"),
                (ch('1').with_text("!").mods(SHIFT), "\x1b[49;2u"),
                (ch(' '), "\x1b[32u"),
                (ch('é'), "\x1b[233u"),
                (ch('日'), "\x1b[26085u"),
                (textless('c').mods(CTRL), "\x1b[99;5u"),
                (ch('a').mods(ALT), "\x1b[97;3u"),
                (ch('a').with_text("A").mods(CAPS_LOCK), "\x1b[97;65u"),
                (ch('1').mods(NUM_LOCK), "\x1b[49;129u"),
                (textless('A'), "\x1b[97u"),
                (ch('a').kind(Repeat), "\x1b[97u"),
            ],
        );
    }

    #[test]
    fn all_keys_enter_tab_backspace_and_escape_are_csi_u() {
        check(
            ALL_KEYS,
            &[
                (named(Enter), "\x1b[13u"),
                (named(Tab), "\x1b[9u"),
                (named(Backspace), "\x1b[127u"),
                (named(Escape), "\x1b[27u"),
                (named(Tab).mods(SHIFT), "\x1b[9;2u"),
                (named(Enter).mods(NUM_LOCK), "\x1b[13;129u"),
            ],
        );
    }

    #[test]
    fn all_keys_report_lock_and_system_keys() {
        check(
            ALL_KEYS,
            &[
                // The spec's example: Caps Lock.
                (named(CapsLock), "\x1b[57358u"),
                (named(ScrollLock), "\x1b[57359u"),
                (named(NumLock), "\x1b[57360u"),
                (named(PrintScreen), "\x1b[57361u"),
                (named(Pause), "\x1b[57362u"),
                (named(Menu), "\x1b[57363u"),
                (named(CapsLock).mods(CAPS_LOCK), "\x1b[57358;65u"),
                (named(NumLock).mods(SHIFT), "\x1b[57360;2u"),
            ],
        );
    }

    #[test]
    fn all_keys_report_modifier_keys_with_right_location_selecting_the_right_hand_code() {
        let (left, right) = (KeyLocation::Left, KeyLocation::Right);
        check(
            ALL_KEYS,
            &[
                (named(Shift).at(left), "\x1b[57441;2u"),
                (named(Control).at(left), "\x1b[57442;5u"),
                (named(Alt).at(left), "\x1b[57443;3u"),
                (named(Super).at(left), "\x1b[57444;9u"),
                (named(Shift).at(right), "\x1b[57447;2u"),
                (named(Control).at(right), "\x1b[57448;5u"),
                (named(Alt).at(right), "\x1b[57449;3u"),
                (named(Super).at(right), "\x1b[57450;9u"),
                // Any other location means the left key.
                (named(Shift), "\x1b[57441;2u"),
                (named(Control), "\x1b[57442;5u"),
                (named(Alt).at(Numpad), "\x1b[57443;3u"),
                (named(Super), "\x1b[57444;9u"),
            ],
        );
    }

    #[test]
    fn modifier_key_events_carry_the_modifier_state_they_leave_behind() {
        check(
            ALL_KEYS | EVENT_TYPES,
            &[
                // Set by a press, whether or not the client already counted it.
                (named(Control), "\x1b[57442;5u"),
                (named(Control).mods(CTRL), "\x1b[57442;5u"),
                (named(Control).mods(CTRL).kind(Repeat), "\x1b[57442;5:2u"),
                // Cleared by a release, likewise.
                (named(Control).kind(Release), "\x1b[57442;1:3u"),
                (named(Control).mods(CTRL).kind(Release), "\x1b[57442;1:3u"),
                (named(Shift).mods(SHIFT).kind(Release), "\x1b[57441;1:3u"),
                (named(Alt).mods(ALT).kind(Release), "\x1b[57443;1:3u"),
                (named(Super).mods(SUPER).kind(Release), "\x1b[57444;1:3u"),
                // Other modifiers are reported as they are.
                (named(Control).mods(SHIFT), "\x1b[57442;6u"),
                (
                    named(Control).mods(SHIFT | CTRL).kind(Release),
                    "\x1b[57442;2:3u",
                ),
                (
                    named(Shift).mods(NUM_LOCK).kind(Release),
                    "\x1b[57441;129:3u",
                ),
            ],
        );
    }

    #[test]
    fn all_keys_functional_and_keypad_keys_are_encoded_as_under_disambiguate() {
        check(
            ALL_KEYS,
            &[
                (named(ArrowUp), "\x1b[A"),
                (named(ArrowUp).mods(CTRL), "\x1b[1;5A"),
                (named(Delete), "\x1b[3~"),
                (f(5), "\x1b[15~"),
                (ch('5').at(Numpad), "\x1b[57404u"),
                (ch('+').at(Numpad), "\x1b[57413u"),
                (named(Enter).at(Numpad), "\x1b[57414u"),
            ],
        );
    }

    // Kitty protocol: report alternate keys.

    #[test]
    fn alternate_keys_add_the_shifted_key_when_shift_changes_the_text() {
        check(
            ALL_KEYS | ALTERNATE_KEYS,
            &[
                // The spec's example: Shift+A.
                (ch('a').with_text("A").mods(SHIFT), "\x1b[97:65;2u"),
                (ch('1').with_text("!").mods(SHIFT), "\x1b[49:33;2u"),
                (ch('é').with_text("É").mods(SHIFT), "\x1b[233:201;2u"),
                (ch('a').with_text("A").mods(SHIFT | ALT), "\x1b[97:65;4u"),
                (
                    ch('a').with_text("A").mods(SHIFT | NUM_LOCK),
                    "\x1b[97:65;130u",
                ),
            ],
        );
    }

    #[test]
    fn alternate_keys_are_omitted_without_shift_or_a_distinct_shifted_character() {
        check(
            ALL_KEYS | ALTERNATE_KEYS,
            &[
                (ch('a'), "\x1b[97u"),
                (ch('a').mods(CTRL), "\x1b[97;5u"),
                // Caps Lock alone is not Shift.
                (ch('a').with_text("A").mods(CAPS_LOCK), "\x1b[97;65u"),
                (ch(' ').mods(SHIFT), "\x1b[32;2u"),
                (textless('1').mods(SHIFT), "\x1b[49;2u"),
                // Only a single character can be a key.
                (ch('1').with_text("!!").mods(SHIFT), "\x1b[49;2u"),
                (named(Enter).mods(SHIFT), "\x1b[13;2u"),
                (named(ArrowUp).mods(SHIFT), "\x1b[1;2A"),
                (
                    ch('1').with_text("!").mods(SHIFT).at(Numpad),
                    "\x1b[57400;2u",
                ),
            ],
        );
    }

    #[test]
    fn alternate_keys_fall_back_to_a_letters_upper_case_when_the_text_does_not_tell() {
        check(
            ALL_KEYS | ALTERNATE_KEYS | EVENT_TYPES,
            &[
                (textless('a').mods(SHIFT), "\x1b[97:65;2u"),
                (textless('a').mods(CTRL | SHIFT), "\x1b[97:65;6u"),
                (
                    ch('a').with_text("\x01").mods(CTRL | SHIFT),
                    "\x1b[97:65;6u",
                ),
                (textless('é').mods(SHIFT), "\x1b[233:201;2u"),
                // Caps Lock cancels Shift in the text, not on the key.
                (ch('a').mods(SHIFT | CAPS_LOCK), "\x1b[97:65;66u"),
                // Releases carry no text.
                (textless('a').mods(SHIFT).kind(Release), "\x1b[97:65;2:3u"),
            ],
        );
    }

    #[test]
    fn alternate_keys_apply_to_every_sequence_and_need_the_flag() {
        check(
            DISAMBIGUATE | ALTERNATE_KEYS,
            &[
                (ch('a').with_text("A").mods(SHIFT), "A"),
                (textless('a').mods(CTRL | SHIFT), "\x1b[97:65;6u"),
                (ch('2').with_text("@").mods(ALT | SHIFT), "\x1b[50:64;4u"),
            ],
        );
        check(
            EVENT_TYPES | ALTERNATE_KEYS,
            &[(
                ch('a').with_text("A").mods(SHIFT).kind(Release),
                "\x1b[97:65;2:3u",
            )],
        );
        check(
            ALL_KEYS,
            &[(ch('a').with_text("A").mods(SHIFT), "\x1b[97;2u")],
        );
    }

    // Kitty protocol: report associated text.

    #[test]
    fn associated_text_appends_the_text_code_points() {
        check(
            ALL_KEYS | ASSOCIATED_TEXT,
            &[
                (ch('a'), "\x1b[97;1;97u"),
                // The spec's example: Shift+A.
                (ch('a').with_text("A").mods(SHIFT), "\x1b[97;2;65u"),
                (ch('1').with_text("!").mods(SHIFT), "\x1b[49;2;33u"),
                (ch(' '), "\x1b[32;1;32u"),
                (ch('é'), "\x1b[233;1;233u"),
                (ch('日'), "\x1b[26085;1;26085u"),
                (ch('a').with_text("å").mods(ALT), "\x1b[97;3;229u"),
                (ch('a').with_text("A").mods(CAPS_LOCK), "\x1b[97;65;65u"),
                // Text of several characters is joined with colons.
                (ch('a').with_text("´a"), "\x1b[97;1;180:97u"),
                (ch('1').at(Numpad), "\x1b[57400;1;49u"),
            ],
        );
    }

    #[test]
    fn associated_text_is_omitted_when_the_event_inserts_no_text() {
        check(
            ALL_KEYS | ASSOCIATED_TEXT,
            &[
                (textless('a'), "\x1b[97u"),
                (ch('a').with_text(""), "\x1b[97u"),
                (ch('a').with_text("\x01"), "\x1b[97u"),
                (named(Enter).with_text("\r"), "\x1b[13u"),
                (named(Backspace).with_text("\x7f"), "\x1b[127u"),
                (named(Escape).with_text("\x1b"), "\x1b[27u"),
                (named(ArrowUp), "\x1b[A"),
                (named(Shift).at(KeyLocation::Left), "\x1b[57441;2u"),
                // Ctrl never inserts text, whatever the client supplied.
                (textless('c').mods(CTRL), "\x1b[99;5u"),
                (ch('c').with_text("\x03").mods(CTRL), "\x1b[99;5u"),
                (ch('c').mods(CTRL), "\x1b[99;5u"),
            ],
        );
    }

    #[test]
    fn associated_text_is_reported_for_press_and_repeat_but_not_release() {
        check(
            ALL_KEYS | ASSOCIATED_TEXT | EVENT_TYPES,
            &[
                (ch('a'), "\x1b[97;1;97u"),
                (ch('a').kind(Repeat), "\x1b[97;1:2;97u"),
                (ch('a').kind(Release), "\x1b[97;1:3u"),
                (
                    ch('a').with_text("A").mods(SHIFT).kind(Repeat),
                    "\x1b[97;2:2;65u",
                ),
            ],
        );
        check(
            ALL_KEYS | ASSOCIATED_TEXT,
            &[
                (ch('a').kind(Repeat), "\x1b[97;1;97u"),
                (ch('a').kind(Release), ""),
            ],
        );
    }

    #[test]
    fn associated_text_follows_the_alternate_key_and_modifier_fields() {
        check(
            ALL_KEYS | ALTERNATE_KEYS | ASSOCIATED_TEXT | EVENT_TYPES | DISAMBIGUATE,
            &[
                (ch('a').with_text("A").mods(SHIFT), "\x1b[97:65;2;65u"),
                (
                    ch('a').with_text("A").mods(SHIFT).kind(Repeat),
                    "\x1b[97:65;2:2;65u",
                ),
                (
                    ch('a').with_text("A").mods(SHIFT).kind(Release),
                    "\x1b[97:65;2:3u",
                ),
                (ch('a'), "\x1b[97;1;97u"),
            ],
        );
    }

    #[test]
    fn associated_text_does_not_turn_text_keys_into_sequences_by_itself() {
        check(
            DISAMBIGUATE | ASSOCIATED_TEXT,
            &[
                (ch('a'), "a"),
                (ch('a').with_text("A").mods(SHIFT), "A"),
                // A sequence that is built anyway carries the text.
                (ch('a').with_text("A").mods(ALT | SHIFT), "\x1b[97;4;65u"),
            ],
        );
    }

    // Properties.

    fn any_named_key() -> impl Strategy<Value = NamedKey> {
        let fixed = vec![
            Enter,
            Tab,
            Backspace,
            Escape,
            Insert,
            Delete,
            Home,
            End,
            PageUp,
            PageDown,
            ArrowUp,
            ArrowDown,
            ArrowLeft,
            ArrowRight,
            CapsLock,
            ScrollLock,
            NumLock,
            PrintScreen,
            Pause,
            Menu,
            Shift,
            Control,
            Alt,
            Super,
        ];
        prop_oneof![
            proptest::sample::select(fixed),
            any::<u8>().prop_map(NamedKey::F)
        ]
    }

    fn any_key_event() -> impl Strategy<Value = KeyEvent> {
        let key = prop_oneof![
            any::<char>().prop_map(Key::Char),
            any_named_key().prop_map(Key::Named),
        ];
        let kind = prop_oneof![Just(KeyKind::Press), Just(Repeat), Just(Release)];
        let location = prop_oneof![
            Just(KeyLocation::Standard),
            Just(KeyLocation::Left),
            Just(KeyLocation::Right),
            Just(Numpad),
        ];
        (key, any::<Option<String>>(), any::<u8>(), kind, location).prop_map(
            |(key, text, mods, kind, location)| KeyEvent {
                key,
                text,
                mods: Mods::from_bits_truncate(mods),
                kind,
                location,
            },
        )
    }

    /// C0, DEL and C1.
    fn any_control_char() -> impl Strategy<Value = char> {
        prop_oneof![0x00_u8..0x20, 0x7f_u8..0xa0].prop_map(char::from)
    }

    fn any_mode() -> impl Strategy<Value = TermMode> {
        any::<u32>().prop_map(TermMode::from_bits_truncate)
    }

    proptest! {
        #[test]
        fn never_panics_and_never_emits_invalid_utf8(event in any_key_event(), mode in any_mode()) {
            let bytes = encode_key(&event, mode);
            prop_assert!(String::from_utf8(bytes).is_ok());
        }

        #[test]
        fn release_is_empty_in_legacy_mode(event in any_key_event(), mode in any_mode()) {
            let event = event.kind(Release);
            let mode = mode - TermMode::KITTY_KEYBOARD_PROTOCOL;
            prop_assert_eq!(encode_key(&event, mode), Vec::<u8>::new());
        }

        #[test]
        fn release_is_empty_unless_event_types_are_reported(
            event in any_key_event(),
            mode in any_mode(),
        ) {
            let event = event.kind(Release);
            let mode = mode - TermMode::REPORT_EVENT_TYPES;
            prop_assert_eq!(encode_key(&event, mode), Vec::<u8>::new());
        }

        #[test]
        fn modes_outside_the_keyboard_protocol_and_cursor_mode_do_not_matter(
            event in any_key_event(),
            mode in any_mode(),
        ) {
            let relevant = TermMode::KITTY_KEYBOARD_PROTOCOL | TermMode::APP_CURSOR;
            prop_assert_eq!(encode_key(&event, mode), encode_key(&event, mode & relevant));
        }

        #[test]
        fn reported_releases_are_well_formed_csi_sequences(
            event in any_key_event(),
            mode in any_mode(),
        ) {
            let event = event.kind(Release);
            let bytes = encode_key(&event, mode | TermMode::REPORT_EVENT_TYPES);
            if let Some((terminator, rest)) = bytes.split_last() {
                let parameters = rest.strip_prefix(b"\x1b[").unwrap_or(b"not a CSI sequence");
                let is_parameter = |byte: &u8| byte.is_ascii_digit() || b";:".contains(byte);
                prop_assert!(parameters.iter().all(is_parameter));
                prop_assert!(terminator.is_ascii_uppercase() || b"u~".contains(terminator));
            }
        }

        #[test]
        fn text_with_control_characters_counts_as_no_text(
            event in any_key_event(),
            (before, control, after) in (any::<String>(), any_control_char(), any::<String>()),
            mode in any_mode(),
        ) {
            let textless = KeyEvent { text: None, ..event };
            let event = event.with_text(format!("{before}{control}{after}"));
            prop_assert_eq!(encode_key(&event, mode), encode_key(&textless, mode));
        }
    }
}
