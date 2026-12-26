//! What a client sends to a pane it is attached to.
//!
//! Input is semantic: a key press, a pointer event, a paste. The server turns
//! it into bytes for the program, because only the server knows the terminal's
//! modes at the moment the event is processed. That removes a whole class of
//! races in which a client encodes for a mode the program has just left.

use bitflags::bitflags;
use minicbor::{Decode, Encode};

use crate::cbor::{flags_as_number, is_default};
use crate::screen::Size;

/// One input event for a pane.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub enum Input {
    /// A key was pressed, repeated or released.
    #[n(0)]
    Key(#[n(0)] KeyEvent),
    /// Text to deliver verbatim, such as an input-method commit or a saved
    /// command.
    #[n(1)]
    Text(#[n(0)] String),
    /// Clipboard contents; bracketed and sanitised by the server.
    #[n(2)]
    Paste(#[n(0)] String),
    /// A pointer button or motion event.
    #[n(3)]
    Mouse(#[n(0)] MouseEvent),
    /// The pointer wheel moved.
    #[n(4)]
    Wheel(#[n(0)] WheelEvent),
    /// The pane gained or lost keyboard focus.
    #[n(5)]
    Focus(#[n(0)] bool),
    /// The pane's grid changed size.
    #[n(6)]
    Resize(#[n(0)] Size),
    /// Move the viewport through the scrollback.
    #[n(7)]
    Scroll(#[n(0)] Scroll),
    /// Change the selection without the pointer.
    #[n(8)]
    Selection(#[n(0)] SelectionCommand),
}

/// A key identified by meaning, not by scan code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum Key {
    /// A key that produces a character. Holds the character the key yields
    /// without any modifier (`a` for Shift+A, `1` for Shift+1).
    #[n(0)]
    Char(#[n(0)] char),
    /// A key without a character of its own.
    #[n(1)]
    Named(#[n(0)] NamedKey),
}

/// Keys that do not produce a character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
#[allow(missing_docs, reason = "the variant names are the documentation")]
pub enum NamedKey {
    #[n(0)]
    Enter,
    #[n(1)]
    Tab,
    #[n(2)]
    Backspace,
    #[n(3)]
    Escape,
    #[n(4)]
    Insert,
    #[n(5)]
    Delete,
    #[n(6)]
    Home,
    #[n(7)]
    End,
    #[n(8)]
    PageUp,
    #[n(9)]
    PageDown,
    #[n(10)]
    ArrowUp,
    #[n(11)]
    ArrowDown,
    #[n(12)]
    ArrowLeft,
    #[n(13)]
    ArrowRight,
    /// Function key 1 to 35.
    #[n(14)]
    F(#[n(0)] u8),
    #[n(15)]
    CapsLock,
    #[n(16)]
    ScrollLock,
    #[n(17)]
    NumLock,
    #[n(18)]
    PrintScreen,
    #[n(19)]
    Pause,
    #[n(20)]
    Menu,
    #[n(21)]
    Shift,
    #[n(22)]
    Control,
    #[n(23)]
    Alt,
    #[n(24)]
    Super,
}

/// What happened to a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum KeyKind {
    /// The key went down.
    #[default]
    #[n(0)]
    Press,
    /// The key is held and auto-repeating.
    #[n(1)]
    Repeat,
    /// The key went up.
    #[n(2)]
    Release,
}

/// Which of several identical keys was used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum KeyLocation {
    /// The main block, or a key that exists only once.
    #[default]
    #[n(0)]
    Standard,
    /// The left one of a pair, such as Left Shift.
    #[n(1)]
    Left,
    /// The right one of a pair.
    #[n(2)]
    Right,
    /// The numeric keypad.
    #[n(3)]
    Numpad,
}

bitflags! {
    /// Modifier keys held during an event.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Mods: u8 {
        /// Shift.
        const SHIFT = 1;
        /// Alt (Option).
        const ALT = 1 << 1;
        /// Control.
        const CTRL = 1 << 2;
        /// Super (Logo).
        const SUPER = 1 << 3;
        /// Caps Lock is on.
        const CAPS_LOCK = 1 << 4;
        /// Num Lock is on.
        const NUM_LOCK = 1 << 5;
    }
}

flags_as_number!(Mods);

/// A key press, repeat or release.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct KeyEvent {
    /// The key.
    #[n(0)]
    pub key: Key,
    /// Text the event inserts under the current layout and modifiers, if any.
    #[n(1)]
    pub text: Option<String>,
    /// Modifiers held.
    #[n(2)]
    #[cbor(default, skip_if = "is_default")]
    pub mods: Mods,
    /// Press, repeat or release.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    pub kind: KeyKind,
    /// Which physical instance of the key.
    #[n(4)]
    #[cbor(default, skip_if = "is_default")]
    pub location: KeyLocation,
}

impl KeyEvent {
    /// A plain press of `key` with `mods` and no text.
    #[must_use]
    pub const fn press(key: Key, mods: Mods) -> Self {
        Self {
            key,
            text: None,
            mods,
            kind: KeyKind::Press,
            location: KeyLocation::Standard,
        }
    }

    /// A press of a character key that inserts that character.
    #[must_use]
    pub fn char(ch: char) -> Self {
        Self {
            text: Some(ch.to_string()),
            ..Self::press(Key::Char(ch), Mods::empty())
        }
    }

    /// Sets the text the event inserts.
    #[must_use]
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }
}

/// A pointer button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum MouseButton {
    /// Primary button.
    #[n(0)]
    Left,
    /// Wheel button.
    #[n(1)]
    Middle,
    /// Secondary button.
    #[n(2)]
    Right,
}

/// What the pointer did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum MouseKind {
    /// A button went down. `clicks` counts rapid presses: 2 is a double click.
    #[n(0)]
    Press {
        /// The button.
        #[n(0)]
        button: MouseButton,
        /// Consecutive presses, starting at 1.
        #[n(1)]
        clicks: u8,
    },
    /// A button went up.
    #[n(1)]
    Release(#[n(0)] MouseButton),
    /// The pointer moved, possibly with a button held.
    #[n(2)]
    Move(#[n(0)] Option<MouseButton>),
}

/// Half of a cell, which decides whether a selection includes the cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum CellSide {
    /// Left half.
    #[default]
    #[n(0)]
    Left,
    /// Right half.
    #[n(1)]
    Right,
}

/// A pointer event at a cell of the pane.
///
/// The server either reports it to the program (when the program asked for
/// mouse events and Shift is not held) or uses it to drive the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct MouseEvent {
    /// What happened.
    #[n(0)]
    pub kind: MouseKind,
    /// Column under the pointer.
    #[n(1)]
    pub col: u16,
    /// Row under the pointer, from the top of the viewport.
    #[n(2)]
    pub row: u16,
    /// Which half of the cell the pointer is over.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    pub side: CellSide,
    /// Modifiers held.
    #[n(4)]
    #[cbor(default, skip_if = "is_default")]
    pub mods: Mods,
}

/// The pointer wheel moved over a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct WheelEvent {
    /// Lines to scroll: positive scrolls back into history.
    #[n(0)]
    pub lines: i16,
    /// Column under the pointer.
    #[n(1)]
    pub col: u16,
    /// Row under the pointer.
    #[n(2)]
    pub row: u16,
    /// Modifiers held.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    pub mods: Mods,
}

/// A movement of the viewport through the scrollback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum Scroll {
    /// By a number of lines; positive goes back into history.
    #[n(0)]
    Lines(#[n(0)] i32),
    /// Back by one screen.
    #[n(1)]
    PageUp,
    /// Forward by one screen.
    #[n(2)]
    PageDown,
    /// To the oldest line.
    #[n(3)]
    Top,
    /// To the live screen.
    #[n(4)]
    Bottom,
    /// To an absolute distance from the live screen, in lines.
    #[n(5)]
    To(#[n(0)] u32),
}

/// A selection change that does not come from the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum SelectionCommand {
    /// Select the whole scrollback and screen.
    #[n(0)]
    All,
    /// Drop the selection.
    #[n(1)]
    Clear,
}
