//! Runs widgets without a window, for tests: events go in, messages come
//! out, and drawing goes to a renderer that shows nothing.

use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::advanced::{clipboard, renderer};
use cosmic::iced::event::Status;
use cosmic::iced::futures::executor::block_on;
use cosmic::iced::keyboard::key::{Code, Physical};
use cosmic::iced::keyboard::{self, Key, Location, Modifiers};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Color, Event, Font, Pixels, Point, Size, mouse};
use cosmic::{Element, Renderer, Theme};

/// A widget tree in a window that does not exist.
pub(crate) struct Stage<'a, Message> {
    interface: UserInterface<'a, Message, Theme, Renderer>,
    renderer: Renderer,
    pointer: mouse::Cursor,
    messages: Vec<Message>,
}

impl<'a, Message> Stage<'a, Message> {
    /// Lays the widgets out in a window of the given size.
    pub(crate) fn new(size: Size, element: impl Into<Element<'a, Message>>) -> Self {
        let renderer = <Renderer as Headless>::new(Font::DEFAULT, Pixels(14.0), Some("tiny-skia"));
        let mut renderer = block_on(renderer).expect("a renderer that needs no screen");
        let interface = UserInterface::build(element, size, Cache::default(), &mut renderer);
        let mut stage = Self {
            interface,
            renderer,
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

    /// The messages the widgets published since this was last called.
    pub(crate) fn take(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.messages)
    }
}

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
