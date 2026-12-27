//! Runs widgets without a window, for tests: events go in, messages come
//! out, and what they draw becomes a picture that is compared with the one
//! kept in `tests/screens`.
//!
//! Pictures are the same on every computer: the renderer works without a
//! graphics card, and the only fonts are those in `tests/fonts`.

use std::path::{Path, PathBuf};
use std::sync::Once;

use cosmic::iced::advanced::graphics::text::cosmic_text::fontdb::Source;
use cosmic::iced::advanced::graphics::text::font_system;
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::advanced::{clipboard, renderer};
use cosmic::iced::event::Status;
use cosmic::iced::futures::executor::block_on;
use cosmic::iced::keyboard::key::{Code, Physical};
use cosmic::iced::keyboard::{self, Key, Location, Modifiers};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Color, Event, Font, Pixels, Point, Size, mouse};
use cosmic::{Element, Renderer, Theme};

/// Set to `update` to replace the pictures kept in `tests/screens` with
/// what the tests draw now.
const UPDATE: &str = "RTTX_SCREENS";
/// The colour of places where a window draws nothing.
pub(crate) const NOTHING: Color = Color::from_rgb(1.0, 0.0, 1.0);
/// How far a colour may be from the kept one and still be the same.
const TOLERANCE: u8 = 2;

/// Leaves only the fonts of `tests/fonts`, so that text is drawn the same
/// wherever the tests run.
pub(crate) fn only_test_fonts() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let mut fonts = font_system().write().expect("the fonts");
        let database = fonts.raw().db_mut();
        let system: Vec<_> = database
            .faces()
            .filter(|face| !matches!(face.source, Source::Binary(_)))
            .map(|face| face.id)
            .collect();
        for face in system {
            database.remove_face(face);
        }
        for font in [
            include_bytes!("../tests/fonts/NotoSansMono-Regular.ttf").as_slice(),
            include_bytes!("../tests/fonts/NotoSansMono-Bold.ttf").as_slice(),
            include_bytes!("../tests/fonts/OpenSans-Regular.ttf").as_slice(),
            include_bytes!("../tests/fonts/OpenSans-Semibold.ttf").as_slice(),
            include_bytes!("../tests/fonts/OpenSans-Bold.ttf").as_slice(),
        ] {
            database.load_font_data(font.to_vec());
        }
        database.set_monospace_family("Noto Sans Mono");
        database.set_sans_serif_family("Open Sans");
    });
}

/// What a window showed, as pixels.
pub(crate) struct Picture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Red, green, blue and alpha of every pixel, row by row.
    pub(crate) rgba: Vec<u8>,
}

impl Picture {
    /// The colour at a place, in pixels of the picture.
    pub(crate) fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let start = (y * self.width + x) as usize * 4;
        [self.rgba[start], self.rgba[start + 1], self.rgba[start + 2]]
    }

    fn save(&self, path: &Path) {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory).expect("a directory for pictures");
        }
        let file = std::fs::File::create(path).expect("a file for a picture");
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("a picture's header");
        writer
            .write_image_data(&self.rgba)
            .expect("a picture's pixels");
    }

    fn load(path: &Path) -> Option<Self> {
        let file = std::fs::File::open(path).ok()?;
        let mut reader = png::Decoder::new(std::io::BufReader::new(file))
            .read_info()
            .expect("a picture");
        let mut rgba = vec![0; reader.output_buffer_size().expect("a picture's size")];
        let info = reader.next_frame(&mut rgba).expect("a picture's pixels");
        assert_eq!(info.color_type, png::ColorType::Rgba, "{}", path.display());
        rgba.truncate(info.buffer_size());
        Some(Self {
            width: info.width,
            height: info.height,
            rgba,
        })
    }

    /// How many pixels are not those of `other`.
    fn differing(&self, other: &Self) -> usize {
        if (self.width, self.height) != (other.width, other.height) {
            return usize::MAX;
        }
        let (ours, theirs) = (self.rgba.as_chunks::<4>().0, other.rgba.as_chunks::<4>().0);
        ours.iter()
            .zip(theirs)
            .filter(|(ours, theirs)| {
                ours.iter()
                    .zip(theirs.iter())
                    .any(|(a, b)| a.abs_diff(*b) > TOLERANCE)
            })
            .count()
    }

    /// Fails unless this is the picture kept under `name`.
    ///
    /// With `RTTX_SCREENS=update` in the environment the kept picture is
    /// replaced instead; `just screens` does that. A picture that differs is
    /// left in `target/screens` to look at.
    #[track_caller]
    pub(crate) fn expect(&self, name: &str) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let kept = root.join("tests/screens").join(format!("{name}.png"));
        if std::env::var_os(UPDATE).is_some_and(|value| value == "update") {
            self.save(&kept);
            return;
        }
        let Some(expected) = Self::load(&kept) else {
            panic!(
                "there is no picture {}; `just screens` draws it",
                kept.display()
            );
        };
        let differing = self.differing(&expected);
        if differing > 0 {
            let seen = seen_directory().join(format!("{name}.png"));
            self.save(&seen);
            panic!(
                "{name} is not drawn as in {}: {differing} pixels differ. \
                 What was drawn is in {}; `just screens` keeps it if it is right.",
                kept.display(),
                seen.display()
            );
        }
    }
}

/// Where pictures that differ from the kept ones are left.
fn seen_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/screens")
}

/// A widget tree in a window that does not exist.
pub(crate) struct Stage<'a, Message> {
    interface: UserInterface<'a, Message, Theme, Renderer>,
    renderer: Renderer,
    size: Size,
    pointer: mouse::Cursor,
    messages: Vec<Message>,
}

impl<'a, Message> Stage<'a, Message> {
    /// Lays the widgets out in a window of the given size.
    pub(crate) fn new(size: Size, element: impl Into<Element<'a, Message>>) -> Self {
        Self::after(size, element, Kept::default())
    }

    /// Lays the widgets out in a window that showed others before. As in
    /// a real window, a widget finds what the one before it at its place
    /// kept, if that was a widget of its kind.
    pub(crate) fn after(size: Size, element: impl Into<Element<'a, Message>>, kept: Kept) -> Self {
        only_test_fonts();
        let renderer = <Renderer as Headless>::new(Font::DEFAULT, Pixels(14.0), Some("tiny-skia"));
        let mut renderer = block_on(renderer).expect("a renderer that needs no screen");
        let interface = UserInterface::build(element, size, kept.0, &mut renderer);
        let mut stage = Self {
            interface,
            renderer,
            size,
            pointer: mouse::Cursor::Unavailable,
            messages: Vec::new(),
        };
        // What widgets say when they first see their place.
        stage.send([Event::Window(cosmic::iced::window::Event::RedrawRequested(
            std::time::Instant::now(),
        ))]);
        stage
    }

    /// Hands events to the widgets, and says for each whether one took it.
    pub(crate) fn send(&mut self, events: impl IntoIterator<Item = Event>) -> Vec<Status> {
        let events: Vec<Event> = events.into_iter().collect();
        let (_, statuses) = self.interface.update(
            &events,
            self.pointer,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut self.messages,
        );
        statuses
    }

    /// Moves the pointer.
    pub(crate) fn point_at(&mut self, x: f32, y: f32) -> Vec<Status> {
        let position = Point::new(x, y);
        self.pointer = mouse::Cursor::Available(position);
        self.send([Event::Mouse(mouse::Event::CursorMoved { position })])
    }

    /// Presses or releases a mouse button where the pointer is.
    pub(crate) fn button(&mut self, button: mouse::Button, pressed: bool) -> Vec<Status> {
        let event = if pressed {
            mouse::Event::ButtonPressed(button)
        } else {
            mouse::Event::ButtonReleased(button)
        };
        self.send([Event::Mouse(event)])
    }

    /// Draws everything, as a window would.
    pub(crate) fn draw(&mut self) {
        let style = renderer::Style {
            text_color: Color::WHITE,
            icon_color: Color::WHITE,
            scale_factor: 1.0,
        };
        self.interface
            .draw(&mut self.renderer, &Theme::dark(), &style, self.pointer);
    }

    /// What a window of the given scale would show, tooltips and menus
    /// included.
    pub(crate) fn picture(&mut self, theme: &Theme, scale: f32) -> Picture {
        self.send([Event::Window(cosmic::iced::window::Event::RedrawRequested(
            std::time::Instant::now(),
        ))]);
        let text = Color::from(theme.cosmic().on_bg_color());
        let style = renderer::Style {
            text_color: text,
            icon_color: text,
            scale_factor: f64::from(scale),
        };
        self.interface
            .draw(&mut self.renderer, theme, &style, self.pointer);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "window sizes are small and positive"
        )]
        let physical = Size::new(
            (self.size.width * scale).round() as u32,
            (self.size.height * scale).round() as u32,
        );
        // A real window is see-through where nothing is drawn. Here such
        // places get a colour that no theme has, so that they show.
        let rgba = self.renderer.screenshot(physical, scale, NOTHING);
        Picture {
            width: physical.width,
            height: physical.height,
            rgba,
        }
    }

    /// The messages the widgets published since this was last called.
    pub(crate) fn take(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.messages)
    }

    /// What the widgets keep for those shown next: see [`Stage::after`].
    pub(crate) fn leave(self) -> Kept {
        Kept(self.interface.into_cache())
    }
}

/// What the widgets of a window keep from one view of it to the next.
#[derive(Default)]
pub(crate) struct Kept(Cache);

/// A key going down, as the toolkit reports it.
pub(crate) fn key_down(key: Key, code: Code, modifiers: Modifiers, text: Option<&str>) -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: Physical::Code(code),
        location: Location::Standard,
        modifiers,
        text: text.map(Into::into),
        repeat: false,
    })
}

/// A character key.
pub(crate) fn character(text: &str) -> Key {
    Key::Character(text.into())
}
