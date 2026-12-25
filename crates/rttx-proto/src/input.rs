//! What a client sends to a pane it is attached to.
//!
//! Input is semantic: a key press, a pointer event, a paste. The server turns
//! it into bytes for the program, because only the server knows the terminal's
//! modes at the moment the event is processed. That removes a whole class of
//! races in which a client encodes for a mode the program has just left.

use bitflags::bitflags;
use serde::{Deserialize, Serialize};

use crate::screen::Size;

/// One input event for a pane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Input {
    /// A key was pressed, repeated or released.
    Key(KeyEvent),
    /// Text to deliver verbatim, such as an input-method commit or a saved
    /// command.
    Text(String),
    /// Clipboard contents; bracketed and sanitised by the server.
    Paste(String),
    /// A pointer button or motion event.
    Mouse(MouseEvent),
    /// The pointer wheel moved.
    Wheel(WheelEvent),
    /// The pane gained or lost keyboard focus.
    Focus(bool),
    /// The pane's grid changed size.
    Resize(Size),
    /// Move the viewport through the scrollback.
    Scroll(Scroll),
    /// Change the selection without the pointer.
    Selection(SelectionCommand),
}

/// A key identified by meaning, not by scan code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Key {
    /// A key that produces a character. Holds the character the key yields
    /// without any modifier (`a` for Shift+A, `1` for Shift+1).
    Char(char),
    /// A key without a character of its own.
    Named(NamedKey),
}

/// Keys that do not produce a character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[allow(missing_docs, reason = "the variant names are the documentation")]
pub enum NamedKey {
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
    /// Function key 1 to 35.
    F(u8),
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
}

/// What happened to a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyKind {
    /// The key went down.
    #[default]
    Press,
    /// The key is held and auto-repeating.
    Repeat,
    /// The key went up.
    Release,
}

/// Which of several identical keys was used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyLocation {
    /// The main block, or a key that exists only once.
    #[default]
    Standard,
    /// The left one of a pair, such as Left Shift.
    Left,
    /// The right one of a pair.
    Right,
    /// The numeric keypad.
    Numpad,
}

bitflags! {
    /// Modifier keys held during an event.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
    #[serde(transparent)]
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

/// A key press, repeat or release.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyEvent {
    /// The key.
    pub key: Key,
    /// Text the event inserts under the current layout and modifiers, if any.
    pub text: Option<String>,
    /// Modifiers held.
    pub mods: Mods,
    /// Press, repeat or release.
    pub kind: KeyKind,
    /// Which physical instance of the key.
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseButton {
    /// Primary button.
    Left,
    /// Wheel button.
    Middle,
    /// Secondary button.
    Right,
}

/// What the pointer did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MouseKind {
    /// A button went down. `clicks` counts rapid presses: 2 is a double click.
    Press {
        /// The button.
        button: MouseButton,
        /// Consecutive presses, starting at 1.
        clicks: u8,
    },
    /// A button went up.
    Release(MouseButton),
    /// The pointer moved, possibly with a button held.
    Move(Option<MouseButton>),
}

/// Half of a cell, which decides whether a selection includes the cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CellSide {
    /// Left half.
    #[default]
    Left,
    /// Right half.
    Right,
}

/// A pointer event at a cell of the pane.
///
/// The server either reports it to the program (when the program asked for
/// mouse events and Shift is not held) or uses it to drive the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MouseEvent {
    /// What happened.
    pub kind: MouseKind,
    /// Column under the pointer.
    pub col: u16,
    /// Row under the pointer, from the top of the viewport.
    pub row: u16,
    /// Which half of the cell the pointer is over.
    pub side: CellSide,
    /// Modifiers held.
    pub mods: Mods,
}

/// The pointer wheel moved over a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WheelEvent {
    /// Lines to scroll: positive scrolls back into history.
    pub lines: i16,
    /// Column under the pointer.
    pub col: u16,
    /// Row under the pointer.
    pub row: u16,
    /// Modifiers held.
    pub mods: Mods,
}

/// A movement of the viewport through the scrollback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Scroll {
    /// By a number of lines; positive goes back into history.
    Lines(i32),
    /// Back by one screen.
    PageUp,
    /// Forward by one screen.
    PageDown,
    /// To the oldest line.
    Top,
    /// To the live screen.
    Bottom,
    /// To an absolute distance from the live screen, in lines.
    To(u32),
}

/// A selection change that does not come from the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SelectionCommand {
    /// Select the whole scrollback and screen.
    All,
    /// Drop the selection.
    Clear,
}
