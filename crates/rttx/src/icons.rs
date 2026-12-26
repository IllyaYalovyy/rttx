//! The icons of the application, drawn for it and built in, so that they
//! are there whatever icon theme a desktop has.

use cosmic::widget::icon::{self, Handle};

/// An icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Icon {
    /// Something new.
    Add,
    /// End or dismiss.
    Close,
    /// Put aside without ending.
    Hide,
    /// More to choose from.
    Menu,
    /// The list of tabs.
    Sidebar,
    /// Backwards.
    Previous,
    /// Onwards.
    Next,
    /// Earlier.
    Up,
    /// Later.
    Down,
    /// Less.
    Remove,
    /// Throw away.
    Delete,
    /// This computer.
    Computer,
    /// Another computer.
    Server,
    /// Look for something.
    Search,
}

impl Icon {
    const fn svg(self) -> &'static [u8] {
        match self {
            Self::Add => include_bytes!("../icons/add.svg"),
            Self::Close => include_bytes!("../icons/close.svg"),
            Self::Hide => include_bytes!("../icons/hide.svg"),
            Self::Menu => include_bytes!("../icons/menu.svg"),
            Self::Sidebar => include_bytes!("../icons/sidebar.svg"),
            Self::Previous => include_bytes!("../icons/previous.svg"),
            Self::Next => include_bytes!("../icons/next.svg"),
            Self::Up => include_bytes!("../icons/up.svg"),
            Self::Down => include_bytes!("../icons/down.svg"),
            Self::Remove => include_bytes!("../icons/remove.svg"),
            Self::Delete => include_bytes!("../icons/delete.svg"),
            Self::Computer => include_bytes!("../icons/computer.svg"),
            Self::Server => include_bytes!("../icons/server.svg"),
            Self::Search => include_bytes!("../icons/search.svg"),
        }
    }

    /// The icon, to be drawn in the colour of the text around it.
    pub(crate) fn handle(self) -> Handle {
        icon::from_svg_bytes(self.svg()).symbolic(true)
    }
}
