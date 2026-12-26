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
    /// More to do, in a menu.
    More,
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
    /// A new pane to the right of this one.
    SplitRight,
    /// A new pane below this one.
    SplitDown,
    /// Let one pane fill the tab.
    Zoom,
    /// Show all panes of the tab again.
    Restore,
    /// What is typed goes to every pane of the tab.
    Broadcast,
}

impl Icon {
    const fn svg(self) -> &'static [u8] {
        match self {
            Self::Add => include_bytes!("../icons/add.svg"),
            Self::Close => include_bytes!("../icons/close.svg"),
            Self::More => include_bytes!("../icons/more.svg"),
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
            Self::SplitRight => include_bytes!("../icons/split-right.svg"),
            Self::SplitDown => include_bytes!("../icons/split-down.svg"),
            Self::Zoom => include_bytes!("../icons/zoom.svg"),
            Self::Restore => include_bytes!("../icons/restore.svg"),
            Self::Broadcast => include_bytes!("../icons/broadcast.svg"),
        }
    }

    /// The icon, to be drawn in the colour of the text around it.
    pub(crate) fn handle(self) -> Handle {
        icon::from_svg_bytes(self.svg()).symbolic(true)
    }
}

/// How many pixels wide and high the window's icon is.
const APPLICATION_SIZE: u32 = 128;

/// The application's icon as pixels: red, green, blue and alpha of each,
/// row by row, and how many there are to a side.
///
/// A desktop finds the icon of an installed application by its name. A
/// window that carries its icon has one also where rttx is run from the
/// build tree, or where the desktop asks the window.
pub(crate) fn application() -> Option<(Vec<u8>, u32)> {
    use resvg::{tiny_skia, usvg};

    let drawing = include_bytes!("../../../resources/io.github.IllyaYalovyy.rttx.svg");
    let tree = usvg::Tree::from_data(drawing, &usvg::Options::default()).ok()?;
    let mut pixels = tiny_skia::Pixmap::new(APPLICATION_SIZE, APPLICATION_SIZE)?;
    #[expect(
        clippy::cast_precision_loss,
        reason = "a side of an icon is far below what f32 holds exactly"
    )]
    let scale = APPLICATION_SIZE as f32 / tree.size().width().max(tree.size().height());
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixels.as_mut(),
    );
    // Drawn with the colours multiplied by the alpha; wanted without.
    let rgba = pixels
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    Some((rgba, APPLICATION_SIZE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_application_icon_is_drawn_for_the_window() {
        let (rgba, side) = application().expect("the icon can be drawn");
        let side = side as usize;
        assert_eq!(rgba.len(), side * side * 4);
        let alpha = |x: usize, y: usize| rgba[(y * side + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "nothing in the corner");
        assert_eq!(alpha(side / 2, side / 2), 255, "the drawing in the middle");
    }
}
