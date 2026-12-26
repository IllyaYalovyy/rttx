//! From the toolkit's keyboard events to the ones a server understands.

use cosmic::iced::keyboard::key::{Code, Named, Physical};
use cosmic::iced::keyboard::{Key as IcedKey, Location, Modifiers};
use rttx_proto::input::{Key, KeyEvent, KeyKind, KeyLocation, Mods, NamedKey};

/// Translates a key press, repeat or release.
///
/// `text` is what the press types, if anything. `None` for keys the
/// protocol has no name for, such as the media keys.
pub(crate) fn translate(
    key: &IcedKey,
    physical: Physical,
    location: Location,
    modifiers: Modifiers,
    text: Option<&str>,
    kind: KeyKind,
) -> Option<KeyEvent> {
    let mods = mods(modifiers);
    let key = match key {
        IcedKey::Named(named) => self::named(*named)?,
        IcedKey::Character(character) => {
            let ch = character.chars().next()?;
            // Shortcuts are named after the letters of a Latin layout. With
            // another layout active, the key's position stands in.
            let chorded = mods.intersects(Mods::CTRL | Mods::ALT | Mods::SUPER);
            let ch = if chorded && !ch.is_ascii() {
                latin(physical).unwrap_or(ch)
            } else {
                ch
            };
            Key::Char(ch)
        }
        IcedKey::Unidentified => Key::Char(latin(physical)?),
    };
    // Control characters are worked out by the server from the key itself.
    let text = text.filter(|text| !text.is_empty() && !text.chars().any(char::is_control));
    Some(KeyEvent {
        key,
        text: text.map(str::to_owned),
        mods,
        kind,
        location: match location {
            Location::Standard => KeyLocation::Standard,
            Location::Left => KeyLocation::Left,
            Location::Right => KeyLocation::Right,
            Location::Numpad => KeyLocation::Numpad,
        },
    })
}

/// The modifiers held, in the protocol's terms.
pub(crate) fn mods(modifiers: Modifiers) -> Mods {
    let mut mods = Mods::empty();
    mods.set(Mods::SHIFT, modifiers.shift());
    mods.set(Mods::CTRL, modifiers.control());
    mods.set(Mods::ALT, modifiers.alt());
    mods.set(Mods::SUPER, modifiers.logo());
    mods
}

fn named(named: Named) -> Option<Key> {
    let key = match named {
        Named::Enter => NamedKey::Enter,
        Named::Tab => NamedKey::Tab,
        Named::Backspace => NamedKey::Backspace,
        Named::Escape => NamedKey::Escape,
        Named::Insert => NamedKey::Insert,
        Named::Delete => NamedKey::Delete,
        Named::Home => NamedKey::Home,
        Named::End => NamedKey::End,
        Named::PageUp => NamedKey::PageUp,
        Named::PageDown => NamedKey::PageDown,
        Named::ArrowUp => NamedKey::ArrowUp,
        Named::ArrowDown => NamedKey::ArrowDown,
        Named::ArrowLeft => NamedKey::ArrowLeft,
        Named::ArrowRight => NamedKey::ArrowRight,
        Named::CapsLock => NamedKey::CapsLock,
        Named::ScrollLock => NamedKey::ScrollLock,
        Named::NumLock => NamedKey::NumLock,
        Named::PrintScreen => NamedKey::PrintScreen,
        Named::Pause => NamedKey::Pause,
        Named::ContextMenu => NamedKey::Menu,
        Named::Shift => NamedKey::Shift,
        Named::Control => NamedKey::Control,
        Named::Alt => NamedKey::Alt,
        Named::Super | Named::Meta => NamedKey::Super,
        other => NamedKey::F(function_number(other)?),
    };
    Some(Key::Named(key))
}

fn function_number(named: Named) -> Option<u8> {
    const KEYS: [Named; 24] = [
        Named::F1,
        Named::F2,
        Named::F3,
        Named::F4,
        Named::F5,
        Named::F6,
        Named::F7,
        Named::F8,
        Named::F9,
        Named::F10,
        Named::F11,
        Named::F12,
        Named::F13,
        Named::F14,
        Named::F15,
        Named::F16,
        Named::F17,
        Named::F18,
        Named::F19,
        Named::F20,
        Named::F21,
        Named::F22,
        Named::F23,
        Named::F24,
    ];
    let position = KEYS.iter().position(|key| *key == named)?;
    u8::try_from(position + 1).ok()
}

/// The character a key has on a US keyboard, by its position.
fn latin(physical: Physical) -> Option<char> {
    let Physical::Code(code) = physical else {
        return None;
    };
    let ch = match code {
        Code::KeyA => 'a',
        Code::KeyB => 'b',
        Code::KeyC => 'c',
        Code::KeyD => 'd',
        Code::KeyE => 'e',
        Code::KeyF => 'f',
        Code::KeyG => 'g',
        Code::KeyH => 'h',
        Code::KeyI => 'i',
        Code::KeyJ => 'j',
        Code::KeyK => 'k',
        Code::KeyL => 'l',
        Code::KeyM => 'm',
        Code::KeyN => 'n',
        Code::KeyO => 'o',
        Code::KeyP => 'p',
        Code::KeyQ => 'q',
        Code::KeyR => 'r',
        Code::KeyS => 's',
        Code::KeyT => 't',
        Code::KeyU => 'u',
        Code::KeyV => 'v',
        Code::KeyW => 'w',
        Code::KeyX => 'x',
        Code::KeyY => 'y',
        Code::KeyZ => 'z',
        Code::Digit0 => '0',
        Code::Digit1 => '1',
        Code::Digit2 => '2',
        Code::Digit3 => '3',
        Code::Digit4 => '4',
        Code::Digit5 => '5',
        Code::Digit6 => '6',
        Code::Digit7 => '7',
        Code::Digit8 => '8',
        Code::Digit9 => '9',
        Code::Minus => '-',
        Code::Equal => '=',
        Code::BracketLeft => '[',
        Code::BracketRight => ']',
        Code::Backslash => '\\',
        Code::Semicolon => ';',
        Code::Quote => '\'',
        Code::Backquote => '`',
        Code::Comma => ',',
        Code::Period => '.',
        Code::Slash => '/',
        Code::Space => ' ',
        _ => return None,
    };
    Some(ch)
}

#[cfg(test)]
mod tests {
    use cosmic::iced::keyboard::key::NativeCode;
    use pretty_assertions::assert_eq;

    use super::*;

    fn press(key: &IcedKey, code: Code, modifiers: Modifiers, text: Option<&str>) -> KeyEvent {
        translate(
            key,
            Physical::Code(code),
            Location::Standard,
            modifiers,
            text,
            KeyKind::Press,
        )
        .unwrap()
    }

    fn character(text: &str) -> IcedKey {
        IcedKey::Character(text.into())
    }

    #[test]
    fn a_letter_carries_its_unshifted_character_and_what_it_types() {
        let event = press(&character("a"), Code::KeyA, Modifiers::SHIFT, Some("A"));
        assert_eq!(event.key, Key::Char('a'));
        assert_eq!(event.text.as_deref(), Some("A"));
        assert_eq!(event.mods, Mods::SHIFT);
    }

    #[test]
    fn control_characters_are_not_passed_as_text() {
        let event = press(&character("c"), Code::KeyC, Modifiers::CTRL, Some("\u{3}"));
        assert_eq!(
            (event.key, event.text, event.mods),
            (Key::Char('c'), None, Mods::CTRL)
        );
        let enter = press(
            &IcedKey::Named(Named::Enter),
            Code::Enter,
            Modifiers::empty(),
            Some("\r"),
        );
        assert_eq!((enter.key, enter.text), (Key::Named(NamedKey::Enter), None));
    }

    #[test]
    fn with_another_layout_shortcuts_go_by_the_position_of_the_key() {
        // The key that is C on a Latin keyboard, with a Cyrillic layout.
        let typed = press(&character("с"), Code::KeyC, Modifiers::empty(), Some("с"));
        assert_eq!(typed.key, Key::Char('с'), "typing is left alone");
        let chord = press(
            &character("с"),
            Code::KeyC,
            Modifiers::CTRL | Modifiers::SHIFT,
            None,
        );
        assert_eq!(chord.key, Key::Char('c'));
    }

    #[test]
    fn named_keys_and_function_keys_are_translated() {
        let home = press(
            &IcedKey::Named(Named::Home),
            Code::Home,
            Modifiers::empty(),
            None,
        );
        assert_eq!(home.key, Key::Named(NamedKey::Home));
        let f11 = press(
            &IcedKey::Named(Named::F11),
            Code::F11,
            Modifiers::empty(),
            None,
        );
        assert_eq!(f11.key, Key::Named(NamedKey::F(11)));
        let space = press(&character(" "), Code::Space, Modifiers::empty(), Some(" "));
        assert_eq!(
            (space.key, space.text.as_deref()),
            (Key::Char(' '), Some(" "))
        );
    }

    #[test]
    fn keys_without_a_name_in_the_protocol_are_dropped() {
        let media = translate(
            &IcedKey::Named(Named::AudioVolumeUp),
            Physical::Unidentified(NativeCode::Unidentified),
            Location::Standard,
            Modifiers::empty(),
            None,
            KeyKind::Press,
        );
        assert_eq!(media, None);
    }

    #[test]
    fn the_numpad_and_the_side_of_a_modifier_are_kept() {
        let event = translate(
            &character("5"),
            Physical::Code(Code::Numpad5),
            Location::Numpad,
            Modifiers::empty(),
            Some("5"),
            KeyKind::Repeat,
        )
        .unwrap();
        assert_eq!(
            (event.location, event.kind),
            (KeyLocation::Numpad, KeyKind::Repeat)
        );
    }
}
