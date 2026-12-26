//! The widget that shows a pane.
//!
//! It draws a frame as the server sent it and turns what the user does over
//! it into events for the server. It keeps nothing of the pane itself.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cosmic::iced::advanced::graphics::text::Raw;
use cosmic::iced::advanced::input_method::{self, InputMethod};
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Quad, Renderer as _};
use cosmic::iced::advanced::text::Renderer as _;
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell};
use cosmic::iced::keyboard::{self, Modifiers};
use cosmic::iced::{Border, Color, Element, Event, Length, Point, Rectangle, Size, mouse, window};
use cosmic::{Renderer, Theme};
use rttx_proto::input::{
    CellSide, KeyEvent, KeyKind, Mods, MouseButton, MouseEvent, MouseKind, WheelEvent,
};
use rttx_proto::screen::{CursorShape, Frame, Modes, Rgb, Size as Cells, Span};

use crate::keys;
use crate::links::link_at;
use crate::paint::{Colors, Underline, paint};
use crate::text::{Shaped, Typeface};

/// Room between the edge of the widget and the cells.
pub(crate) const PADDING: f32 = 4.0;
/// Clicks this close in time count together as a double or triple click.
const CLICK_INTERVAL: Duration = Duration::from_millis(400);
/// Rows a notch of the wheel scrolls.
const WHEEL_LINES: f32 = 3.0;
/// Width of the mark that shows where the view is in the scrollback.
const SCROLL_MARK: f32 = 3.0;

/// What the user did over a pane.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Happened {
    /// A key, for the application or the program in the pane.
    Key(KeyEvent),
    /// A mouse button or movement.
    Mouse(MouseEvent),
    /// The wheel.
    Wheel(WheelEvent),
    /// The widget has room for this many cells.
    Resized(Cells),
    /// Text from an input method.
    Text(String),
    /// A link was chosen.
    Link(String),
    /// The menu was asked for.
    Menu {
        /// Where, in pixels from the widget's top left corner.
        at: (f32, f32),
        /// The link under the pointer.
        link: Option<String>,
    },
    /// A press that only says that whatever is open should close.
    Dismiss,
}

/// How many cells fit a widget of the given size.
pub(crate) fn cells_in(size: Size, typeface: &Typeface) -> Cells {
    let fit = |room: f32, cell: f32| {
        let count = (2.0_f32.mul_add(-PADDING, room) / cell)
            .floor()
            .clamp(1.0, 1000.0);
        // Within 1..=1000 by the clamp.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "see above"
        )]
        let count = count as u16;
        count
    };
    let mut cells = Cells::new(
        fit(size.width, typeface.cell_width),
        fit(size.height, typeface.cell_height),
    );
    cells.cell_width = pixels(typeface.cell_width);
    cells.cell_height = pixels(typeface.cell_height);
    cells
}

fn pixels(length: f32) -> u16 {
    // A cell is a few dozen pixels at most.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "see above"
    )]
    let pixels = length.round().clamp(0.0, 1000.0) as u16;
    pixels
}

/// Shows a pane.
pub(crate) struct Terminal<'a, Message> {
    frame: &'a Frame,
    shaped: &'a Shaped,
    typeface: &'a Typeface,
    colors: Colors<'a>,
    focused: bool,
    keyboard: bool,
    inert: bool,
    on: Box<dyn Fn(Happened) -> Message + 'a>,
}

impl<'a, Message> Terminal<'a, Message> {
    /// A widget for a pane's frame and its shaped text.
    pub(crate) fn new(
        frame: &'a Frame,
        shaped: &'a Shaped,
        typeface: &'a Typeface,
        colors: Colors<'a>,
        on: impl Fn(Happened) -> Message + 'a,
    ) -> Self {
        Self {
            frame,
            shaped,
            typeface,
            colors,
            focused: false,
            keyboard: false,
            inert: false,
            on: Box::new(on),
        }
    }

    /// Whether something lies open over the panes, a menu for one: a
    /// press then closes it, and is nothing to the pane.
    #[must_use]
    pub(crate) const fn inert(mut self, inert: bool) -> Self {
        self.inert = inert;
        self
    }

    /// Whether the pane is the one the user works in.
    #[must_use]
    pub(crate) const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// Whether keys pressed are meant for this pane.
    #[must_use]
    pub(crate) const fn keyboard(mut self, keyboard: bool) -> Self {
        self.keyboard = keyboard;
        self
    }

    /// The cell at a position in the widget, and the half of it.
    fn cell_at(&self, bounds: Rectangle, position: Point) -> (u16, u16, CellSide) {
        let across = (position.x - bounds.x - PADDING) / self.typeface.cell_width;
        let down = (position.y - bounds.y - PADDING) / self.typeface.cell_height;
        let index = |value: f32, count: u16| {
            let last = f32::from(count.saturating_sub(1));
            // Within the grid by the clamp.
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "see above"
            )]
            let index = value.floor().clamp(0.0, last) as u16;
            index
        };
        let side = if across.rem_euclid(1.0) < 0.5 {
            CellSide::Left
        } else {
            CellSide::Right
        };
        (
            index(across, self.frame.size.cols),
            index(down, self.frame.size.rows),
            side,
        )
    }

    fn rectangle(&self, bounds: Rectangle, row: u16, start: u16, end: u16) -> Rectangle {
        Rectangle {
            x: f32::from(start).mul_add(self.typeface.cell_width, bounds.x + PADDING),
            y: f32::from(row).mul_add(self.typeface.cell_height, bounds.y + PADDING),
            width: f32::from(end.saturating_sub(start)) * self.typeface.cell_width,
            height: self.typeface.cell_height,
        }
    }

    /// The same on whole pixels of a screen that has `scale` of them to
    /// the point. Neighbouring cells share the edge between them, so that
    /// backgrounds meet without a seam whatever the scale.
    fn pixels(&self, bounds: Rectangle, scale: f32, row: u16, start: u16, end: u16) -> Rectangle {
        let snap = |value: f32| (value * scale).round() / scale;
        let across = |column: u16| {
            snap(f32::from(column).mul_add(self.typeface.cell_width, bounds.x + PADDING))
        };
        let down =
            |row: u16| snap(f32::from(row).mul_add(self.typeface.cell_height, bounds.y + PADDING));
        let (left, top) = (across(start), down(row));
        Rectangle {
            x: left,
            y: top,
            width: across(end) - left,
            height: down(row.saturating_add(1)) - top,
        }
    }

    fn reports_mouse(&self) -> bool {
        self.frame.modes.contains(Modes::MOUSE_REPORT)
    }
}

/// What the widget remembers between events.
#[derive(Debug, Default)]
struct State {
    /// The size last told to the application.
    told: Option<Cells>,
    modifiers: Modifiers,
    /// The button that is down, if it went down here.
    pressed: Option<MouseButton>,
    /// The last press: when, where and the how-manieth in a row.
    click: Option<(Instant, u16, u16, u8)>,
    /// The cell the pointer was last reported in.
    pointer: Option<(u16, u16)>,
    /// Wheel movement not yet worth a row.
    wheel: f32,
    /// What an input method is composing.
    composing: Option<String>,
}

/// The modifiers a program is told with a mouse event. Shift with the
/// right button is how a click gets past the menu to the program: it is
/// no part of what the program is told.
fn told_mods(kind: MouseKind, held: Mods) -> Mods {
    let right = Some(MouseButton::Right);
    let past_menu = match kind {
        MouseKind::Press { button, .. } | MouseKind::Release(button) => Some(button) == right,
        MouseKind::Move(button) => button == right,
    };
    if past_menu { held - Mods::SHIFT } else { held }
}

/// What a button going down turned out to be.
enum Pressed {
    /// The choice of a link.
    Link(String),
    /// The wish for the menu, with the link under the pointer.
    Menu(Option<String>),
    /// A click for the pane: the first, second or third in a row.
    Clicks(u8),
}

const fn color(rgb: Rgb) -> Color {
    Color::from_rgb8(rgb.r, rgb.g, rgb.b)
}

fn fill(renderer: &mut Renderer, bounds: Rectangle, color: Color) {
    renderer.fill_quad(
        Quad {
            bounds,
            ..Quad::default()
        },
        color,
    );
}

impl<Message> Widget<Message, Theme, Renderer> for Terminal<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();

        let fits = cells_in(bounds.size(), self.typeface);
        if state.told != Some(fits) {
            state.told = Some(fits);
            shell.publish((self.on)(Happened::Resized(fits)));
        }

        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                state.modifiers = *modifiers;
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                physical_key,
                location,
                modifiers,
                text,
                repeat,
                ..
            }) if self.keyboard => {
                state.modifiers = *modifiers;
                let kind = if *repeat {
                    KeyKind::Repeat
                } else {
                    KeyKind::Press
                };
                let text = text.as_deref();
                if let Some(event) =
                    keys::translate(key, *physical_key, *location, *modifiers, text, kind)
                {
                    shell.publish((self.on)(Happened::Key(event)));
                    shell.capture_event();
                }
            }
            Event::Keyboard(keyboard::Event::KeyReleased {
                key,
                physical_key,
                location,
                modifiers,
                ..
            }) if self.keyboard => {
                state.modifiers = *modifiers;
                if let Some(event) = keys::translate(
                    key,
                    *physical_key,
                    *location,
                    *modifiers,
                    None,
                    KeyKind::Release,
                ) {
                    shell.publish((self.on)(Happened::Key(event)));
                }
            }
            Event::InputMethod(event) if self.keyboard => match event {
                input_method::Event::Preedit(text, _) => {
                    state.composing = Some(text.clone()).filter(|text| !text.is_empty());
                    shell.request_redraw();
                    shell.capture_event();
                }
                input_method::Event::Commit(text) => {
                    state.composing = None;
                    shell.publish((self.on)(Happened::Text(text.clone())));
                    shell.capture_event();
                }
                input_method::Event::Opened | input_method::Event::Closed => state.composing = None,
            },
            // An input method composes at the cursor of the pane that has
            // the keyboard.
            Event::Window(window::Event::RedrawRequested(_)) if self.keyboard => {
                let cursor = self.frame.cursor;
                shell.request_input_method(&InputMethod::Enabled {
                    cursor: self.rectangle(bounds, cursor.row, cursor.col, cursor.col + 1),
                    purpose: input_method::Purpose::Terminal,
                    preedit: state
                        .composing
                        .as_ref()
                        .map(|content| input_method::Preedit {
                            content: content.clone(),
                            selection: None,
                            text_size: None,
                        }),
                });
            }
            Event::Mouse(event) => self.mouse(state, *event, bounds, cursor, shell),
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if !cursor.is_over(layout.bounds()) {
            mouse::Interaction::None
        } else if self.reports_mouse() {
            mouse::Interaction::Idle
        } else {
            mouse::Interaction::Text
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        #[expect(clippy::cast_possible_truncation, reason = "a scale is a small number")]
        let scale = (style.scale_factor as f32).max(0.25);
        fill(renderer, bounds, color(self.colors.background()));
        // In a layer of its own, so that nothing is drawn outside the pane.
        renderer.with_layer(bounds, |renderer| {
            self.draw_cells(renderer, bounds, scale);
            self.draw_scroll_mark(renderer, bounds);
        });
        self.draw_cursor(renderer, bounds, scale);
    }
}

impl<Message> Terminal<'_, Message> {
    fn mouse(
        &self,
        state: &mut State,
        event: mouse::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
        shell: &mut Shell<'_, Message>,
    ) {
        let mods = keys::mods(state.modifiers);
        let button = |button: mouse::Button| match button {
            mouse::Button::Left => Some(MouseButton::Left),
            mouse::Button::Middle => Some(MouseButton::Middle),
            mouse::Button::Right => Some(MouseButton::Right),
            _ => None,
        };
        let tell = |shell: &mut Shell<'_, Message>, kind: MouseKind, (col, row, side)| {
            let mods = told_mods(kind, mods);
            let event = MouseEvent {
                kind,
                col,
                row,
                side,
                mods,
            };
            shell.publish((self.on)(Happened::Mouse(event)));
        };
        match event {
            mouse::Event::ButtonPressed(pressed) => {
                let (Some(position), Some(button)) =
                    (cursor.position_over(bounds), button(pressed))
                else {
                    return;
                };
                if self.inert {
                    shell.publish((self.on)(Happened::Dismiss));
                    shell.capture_event();
                    return;
                }
                let cell = self.cell_at(bounds, position);
                match self.press(state, button, cell) {
                    Pressed::Link(link) => shell.publish((self.on)(Happened::Link(link))),
                    Pressed::Menu(link) => {
                        let at = (position.x - bounds.x, position.y - bounds.y);
                        shell.publish((self.on)(Happened::Menu { at, link }));
                    }
                    Pressed::Clicks(clicks) => {
                        tell(shell, MouseKind::Press { button, clicks }, cell);
                    }
                }
                shell.capture_event();
            }
            mouse::Event::ButtonReleased(released) => {
                let Some(button) = button(released).filter(|button| state.pressed == Some(*button))
                else {
                    return;
                };
                state.pressed = None;
                // Released outside, the nearest cell stands in.
                let position = cursor.position().unwrap_or_else(|| bounds.position());
                tell(
                    shell,
                    MouseKind::Release(button),
                    self.cell_at(bounds, position),
                );
            }
            mouse::Event::CursorMoved { position } => {
                // Movement matters while a button is down, to select or to
                // drag, and to programs that follow the pointer.
                let follows =
                    self.frame.modes.contains(Modes::MOUSE_MOTION) && cursor.is_over(bounds);
                if state.pressed.is_none() && !follows {
                    return;
                }
                let cell = self.cell_at(bounds, position);
                if state.pointer != Some((cell.0, cell.1)) || state.pressed.is_some() {
                    state.pointer = Some((cell.0, cell.1));
                    tell(shell, MouseKind::Move(state.pressed), cell);
                }
            }
            mouse::Event::WheelScrolled { delta } => {
                let Some(position) = cursor.position_over(bounds) else {
                    return;
                };
                state.wheel += match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y * WHEEL_LINES,
                    mouse::ScrollDelta::Pixels { y, .. } => y / self.typeface.cell_height,
                };
                let whole = state.wheel.trunc();
                state.wheel -= whole;
                // A flick is a few dozen rows at most.
                #[expect(clippy::cast_possible_truncation, reason = "see above")]
                let lines = whole.clamp(-1000.0, 1000.0) as i16;
                if lines != 0 {
                    let (col, row, _) = self.cell_at(bounds, position);
                    let event = WheelEvent {
                        lines,
                        col,
                        row,
                        mods,
                    };
                    shell.publish((self.on)(Happened::Wheel(event)));
                }
                shell.capture_event();
            }
            _ => {}
        }
    }

    /// What a button going down in a cell means.
    fn press(&self, state: &mut State, button: MouseButton, cell: (u16, u16, CellSide)) -> Pressed {
        let (col, row, _) = cell;
        // Ctrl and a click follow a link, unless the program in the pane
        // wants the mouse for itself.
        let follows =
            button == MouseButton::Left && state.modifiers.control() && !self.reports_mouse();
        let link = follows
            .then(|| self.frame.lines.get(usize::from(row)))
            .flatten()
            .and_then(|line| link_at(line, col));
        if let Some(link) = link {
            return Pressed::Link(link);
        }
        // The right button opens the menu; with Shift it is the program's.
        if button == MouseButton::Right && !state.modifiers.shift() {
            let link = self
                .frame
                .lines
                .get(usize::from(row))
                .and_then(|line| link_at(line, col));
            return Pressed::Menu(link);
        }

        let now = Instant::now();
        let clicks = match state.click {
            Some((at, last_col, last_row, count))
                if now.duration_since(at) < CLICK_INTERVAL
                    && (last_col, last_row) == (col, row) =>
            {
                count % 3 + 1
            }
            _ => 1,
        };
        state.click = Some((now, col, row, clicks));
        state.pressed = Some(button);
        state.pointer = Some((col, row));
        Pressed::Clicks(clicks)
    }

    fn draw_cells(&self, renderer: &mut Renderer, bounds: Rectangle, scale: f32) {
        let highlight = |renderer: &mut Renderer, spans: &[Span], rgb: Rgb| {
            for span in spans {
                fill(
                    renderer,
                    self.pixels(bounds, scale, span.row, span.start, span.end),
                    color(rgb),
                );
            }
        };
        let thickness = (self.typeface.cell_height / 14.0).round().max(1.0);

        for (row, line) in (0_u16..).zip(&self.frame.lines) {
            let mut column = 0_u16;
            for run in &line.runs {
                let end = column.saturating_add(run.columns());
                let paint = paint(&run.style, &self.colors);
                let cells = self.pixels(bounds, scale, row, column, end);
                if let Some(background) = paint.background {
                    fill(renderer, cells, color(background));
                }
                if let Some((kind, rgb)) = paint.underline {
                    let line = Rectangle {
                        y: 2.0_f32.mul_add(-thickness, cells.y + cells.height),
                        height: thickness,
                        ..cells
                    };
                    self.underline(renderer, kind, line, color(rgb));
                }
                if paint.strike {
                    let line = Rectangle {
                        y: cells.y + (cells.height / 2.0).round(),
                        height: thickness,
                        ..cells
                    };
                    fill(renderer, line, color(paint.foreground));
                }
                column = end;
            }
        }
        highlight(
            renderer,
            &self.frame.matches,
            self.colors.scheme.search_match,
        );
        highlight(
            renderer,
            &self.frame.selection,
            self.colors.scheme.selection,
        );

        for (row, segments) in (0_u16..).zip(self.shaped.rows()) {
            for segment in segments.iter() {
                let cell = self.pixels(bounds, scale, row, segment.column, segment.column);
                renderer.fill_raw(Raw {
                    buffer: Arc::downgrade(&segment.buffer),
                    position: cell.position(),
                    color: color(self.colors.foreground()),
                    clip_bounds: bounds,
                });
            }
        }
    }

    fn underline(&self, renderer: &mut Renderer, kind: Underline, line: Rectangle, color: Color) {
        let step = self.typeface.cell_width;
        // Dots, dashes and waves are drawn as a pattern of pieces per cell.
        let pattern = |renderer: &mut Renderer, pieces: &[(f32, f32, f32)]| {
            // The line covers whole cells.
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "see above"
            )]
            let cells = (line.width / step).round().max(0.0) as u16;
            for cell in 0..cells {
                let x = f32::from(cell).mul_add(step, line.x);
                for (start, length, lift) in pieces {
                    let piece = Rectangle {
                        x: start.mul_add(step, x),
                        y: lift.mul_add(-line.height, line.y),
                        width: length * step,
                        height: line.height,
                    };
                    fill(renderer, piece, color);
                }
            }
        };
        match kind {
            Underline::Single => fill(renderer, line, color),
            Underline::Double => {
                fill(renderer, line, color);
                fill(
                    renderer,
                    Rectangle {
                        y: 2.0_f32.mul_add(-line.height, line.y),
                        ..line
                    },
                    color,
                );
            }
            Underline::Dotted => pattern(renderer, &[(0.0, 0.25, 0.0), (0.5, 0.25, 0.0)]),
            Underline::Dashed => pattern(renderer, &[(0.0, 0.6, 0.0)]),
            Underline::Curly => pattern(renderer, &[(0.0, 0.5, 0.0), (0.5, 0.5, 1.0)]),
        }
    }

    /// A mark at the right edge that shows which part of the scrollback is
    /// in view, while it is not the end.
    fn draw_scroll_mark(&self, renderer: &mut Renderer, bounds: Rectangle) {
        if self.frame.offset == 0 || self.frame.history == 0 {
            return;
        }
        // Precise enough for a mark a few pixels high.
        #[expect(clippy::cast_precision_loss, reason = "see above")]
        let (history, offset) = (self.frame.history as f32, self.frame.offset as f32);
        let rows = f32::from(self.frame.size.rows);
        let total = history + rows;
        let height = (bounds.height * rows / total).max(12.0);
        let top = (bounds.height - height) * (1.0 - offset / history);
        let mark = Rectangle {
            x: bounds.x + bounds.width - SCROLL_MARK,
            y: bounds.y + top,
            width: SCROLL_MARK,
            height,
        };
        let foreground = color(self.colors.foreground());
        fill(
            renderer,
            mark,
            Color {
                a: 0.45,
                ..foreground
            },
        );
    }

    fn draw_cursor(&self, renderer: &mut Renderer, bounds: Rectangle, scale: f32) {
        let cursor = self.frame.cursor;
        if cursor.shape == CursorShape::Hidden || self.frame.offset != 0 {
            return;
        }
        let wide = self
            .frame
            .lines
            .get(usize::from(cursor.row))
            .and_then(|line| {
                line.cells()
                    .find(|cell| (cell.col..cell.col + u16::from(cell.width)).contains(&cursor.col))
            })
            .map_or(1, |cell| u16::from(cell.width));
        let cell = self.pixels(bounds, scale, cursor.row, cursor.col, cursor.col + wide);
        let tint = color(self.colors.cursor());
        let stroke = (self.typeface.cell_width / 4.0).round().clamp(1.0, 3.0);

        if !self.focused {
            // A pane that is not typed into shows where its cursor is
            // without claiming the eye.
            let outline = Quad {
                bounds: cell,
                border: Border {
                    color: tint,
                    width: 1.0,
                    radius: 0.0.into(),
                },
                ..Quad::default()
            };
            renderer.fill_quad(outline, Color::TRANSPARENT);
            return;
        }
        match cursor.shape {
            CursorShape::Block => {
                // On top of the text, with the character drawn again in the
                // colour that shows on the cursor.
                renderer.with_layer(cell, |renderer| {
                    fill(renderer, cell, tint);
                    if let Some(under) = self.shaped.cursor() {
                        renderer.fill_raw(Raw {
                            buffer: Arc::downgrade(&under.buffer),
                            position: cell.position(),
                            color: color(self.colors.background()),
                            clip_bounds: cell,
                        });
                    }
                });
            }
            CursorShape::Beam => fill(
                renderer,
                Rectangle {
                    width: stroke,
                    ..cell
                },
                tint,
            ),
            CursorShape::Underline => {
                let line = Rectangle {
                    y: cell.y + cell.height - stroke,
                    height: stroke,
                    ..cell
                };
                fill(renderer, line, tint);
            }
            CursorShape::Hidden => {}
        }
    }
}

impl<'a, Message: 'a> From<Terminal<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(terminal: Terminal<'a, Message>) -> Self {
        Self::new(terminal)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use cosmic::iced::event::Status;
    use cosmic::iced::keyboard::Key as ToolkitKey;
    use cosmic::iced::keyboard::key::{Code, Named};
    use pretty_assertions::assert_eq;
    use rttx_model::colors::{Scheme, nightfall};
    use rttx_proto::input::{Key, Mods, NamedKey};
    use rttx_proto::screen::{Cursor, Line, Run};

    use super::*;
    use crate::testing::{Stage, character, key_down};

    /// A pane's worth of what the widget borrows.
    struct Shown {
        frame: Frame,
        shaped: Shaped,
        typeface: Typeface,
        scheme: Scheme,
        changed: BTreeMap<u16, Rgb>,
    }

    impl Shown {
        fn new(lines: &[&str]) -> Self {
            let mut frame = Frame::blank(Cells::new(40, 10));
            for (row, text) in lines.iter().enumerate() {
                let cells = u16::try_from(text.chars().count()).unwrap();
                frame.lines[row] = Line {
                    runs: vec![Run {
                        width: 1,
                        cells,
                        text: (*text).to_owned(),
                        ..Run::default()
                    }],
                    ..Line::default()
                };
            }
            let typeface = Typeface::new("monospace", 14.0);
            let scheme = nightfall();
            let changed = BTreeMap::new();
            let mut shaped = Shaped::default();
            shaped.update(
                &frame,
                1,
                &Colors {
                    scheme: &scheme,
                    changed: &changed,
                },
                &typeface,
            );
            Self {
                frame,
                shaped,
                typeface,
                scheme,
                changed,
            }
        }

        fn widget(&self) -> Terminal<'_, Happened> {
            let colors = Colors {
                scheme: &self.scheme,
                changed: &self.changed,
            };
            Terminal::new(
                &self.frame,
                &self.shaped,
                &self.typeface,
                colors,
                |happened| happened,
            )
            .focused(true)
            .keyboard(true)
        }

        /// A window that fits the frame exactly.
        fn size(&self) -> Size {
            Size::new(
                40.0_f32.mul_add(self.typeface.cell_width, 2.0 * PADDING),
                10.0_f32.mul_add(self.typeface.cell_height, 2.0 * PADDING),
            )
        }

        /// The middle of a cell.
        fn middle(&self, col: u16, row: u16) -> (f32, f32) {
            (
                (f32::from(col) + 0.5).mul_add(self.typeface.cell_width, PADDING),
                (f32::from(row) + 0.5).mul_add(self.typeface.cell_height, PADDING),
            )
        }
    }

    #[test]
    fn the_cells_that_fit_leave_room_for_the_padding() {
        let typeface = Typeface::new("monospace", 14.0);
        let width = 80.0_f32.mul_add(typeface.cell_width, 2.0 * PADDING);
        let height = 24.0_f32.mul_add(typeface.cell_height, 2.0 * PADDING);
        let cells = cells_in(Size::new(width + 0.01, height + 0.01), &typeface);
        assert_eq!((cells.cols, cells.rows), (80, 24));
        assert_eq!(cells.cell_height, 18);

        let fewer = cells_in(Size::new(width - 1.0, height - 1.0), &typeface);
        assert_eq!((fewer.cols, fewer.rows), (79, 23));
    }

    #[test]
    fn a_widget_too_small_for_anything_still_has_one_cell() {
        let typeface = Typeface::new("monospace", 14.0);
        let cells = cells_in(Size::new(0.0, 0.0), &typeface);
        assert_eq!((cells.cols, cells.rows), (1, 1));
    }

    #[test]
    fn the_widget_says_how_many_cells_it_has_room_for_once() {
        let shown = Shown::new(&[]);
        let mut stage = Stage::new(shown.size(), shown.widget());
        let said = stage.take();
        assert_eq!(said.len(), 1, "{said:?}");
        let Happened::Resized(cells) = &said[0] else {
            panic!("{said:?}")
        };
        assert_eq!((cells.cols, cells.rows), (40, 10));

        stage.point_at(5.0, 5.0);
        assert_eq!(stage.take(), Vec::new(), "the size is not repeated");
    }

    #[test]
    fn keys_are_taken_and_passed_on_as_the_server_wants_them() {
        let shown = Shown::new(&[]);
        let mut stage = Stage::new(shown.size(), shown.widget());
        stage.take();

        let statuses = stage.send([
            key_down(character("a"), Code::KeyA, Modifiers::empty(), Some("a")),
            key_down(character("c"), Code::KeyC, Modifiers::CTRL, Some("\u{3}")),
            key_down(
                ToolkitKey::Named(Named::ArrowUp),
                Code::ArrowUp,
                Modifiers::SHIFT,
                None,
            ),
        ]);
        assert_eq!(statuses, vec![Status::Captured; 3]);

        let keys: Vec<KeyEvent> = stage
            .take()
            .into_iter()
            .map(|happened| match happened {
                Happened::Key(event) => event,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(keys.len(), 3);
        assert_eq!(
            (keys[0].key, keys[0].text.as_deref(), keys[0].mods),
            (Key::Char('a'), Some("a"), Mods::empty())
        );
        assert_eq!(
            (keys[1].key, keys[1].text.as_deref(), keys[1].mods),
            (Key::Char('c'), None, Mods::CTRL)
        );
        assert_eq!(
            (keys[2].key, keys[2].mods),
            (Key::Named(NamedKey::ArrowUp), Mods::SHIFT)
        );
    }

    #[test]
    fn a_pane_without_the_keyboard_leaves_keys_alone() {
        let shown = Shown::new(&[]);
        let mut stage = Stage::new(shown.size(), shown.widget().keyboard(false));
        stage.take();
        let statuses = stage.send([key_down(
            character("a"),
            Code::KeyA,
            Modifiers::empty(),
            Some("a"),
        )]);
        assert_eq!(statuses, vec![Status::Ignored]);
        assert_eq!(stage.take(), Vec::new());
    }

    #[test]
    fn the_mouse_is_reported_by_cell_with_clicks_counted() {
        let shown = Shown::new(&["hello world"]);
        let mut stage = Stage::new(shown.size(), shown.widget());
        stage.take();

        let (x, y) = shown.middle(6, 0);
        stage.point_at(x - 1.0, y);
        stage.button(mouse::Button::Left, true);
        stage.button(mouse::Button::Left, false);
        stage.button(mouse::Button::Left, true);
        let (x, y) = shown.middle(9, 2);
        stage.point_at(x + 1.0, y);
        stage.button(mouse::Button::Left, false);

        let events: Vec<(MouseKind, u16, u16, CellSide)> = stage
            .take()
            .into_iter()
            .map(|happened| match happened {
                Happened::Mouse(event) => (event.kind, event.col, event.row, event.side),
                other => panic!("{other:?}"),
            })
            .collect();
        let left = MouseButton::Left;
        assert_eq!(
            events,
            vec![
                (
                    MouseKind::Press {
                        button: left,
                        clicks: 1
                    },
                    6,
                    0,
                    CellSide::Left
                ),
                (MouseKind::Release(left), 6, 0, CellSide::Left),
                (
                    MouseKind::Press {
                        button: left,
                        clicks: 2
                    },
                    6,
                    0,
                    CellSide::Left
                ),
                (MouseKind::Move(Some(left)), 9, 2, CellSide::Right),
                (MouseKind::Release(left), 9, 2, CellSide::Right),
            ]
        );
    }

    #[test]
    fn the_right_button_asks_for_the_menu_and_with_shift_it_is_the_programs() {
        let shown = Shown::new(&["see https://example.org now"]);
        let mut stage = Stage::new(shown.size(), shown.widget());
        stage.take();
        let (x, y) = shown.middle(8, 0);
        stage.point_at(x, y);
        stage.button(mouse::Button::Right, true);
        stage.button(mouse::Button::Right, false);
        assert_eq!(
            stage.take(),
            vec![Happened::Menu {
                at: (x, y),
                link: Some("https://example.org".to_owned()),
            }],
            "the pane is told nothing of the press, nor of its release"
        );

        stage.send([Event::Keyboard(keyboard::Event::ModifiersChanged(
            Modifiers::SHIFT,
        ))]);
        stage.button(mouse::Button::Right, true);
        stage.button(mouse::Button::Right, false);
        let events: Vec<(MouseKind, Mods)> = stage
            .take()
            .into_iter()
            .map(|happened| match happened {
                Happened::Mouse(event) => (event.kind, event.mods),
                other => panic!("{other:?}"),
            })
            .collect();
        let right = MouseButton::Right;
        assert_eq!(
            events,
            vec![
                (
                    MouseKind::Press {
                        button: right,
                        clicks: 1
                    },
                    Mods::empty()
                ),
                (MouseKind::Release(right), Mods::empty()),
            ],
            "Shift got the click past the menu and is not told to the program"
        );
    }

    #[test]
    fn while_something_lies_open_a_press_only_closes_it() {
        let shown = Shown::new(&["hello world"]);
        let mut stage = Stage::new(shown.size(), shown.widget().inert(true));
        stage.take();
        let (x, y) = shown.middle(3, 0);
        stage.point_at(x, y);
        let statuses = stage.button(mouse::Button::Left, true);
        stage.button(mouse::Button::Left, false);
        assert_eq!(statuses, vec![Status::Captured]);
        assert_eq!(stage.take(), vec![Happened::Dismiss]);
    }

    #[test]
    fn the_pointer_moving_without_a_button_is_only_told_to_programs_that_ask() {
        let mut shown = Shown::new(&[]);
        {
            let mut stage = Stage::new(shown.size(), shown.widget());
            stage.take();
            stage.point_at(50.0, 50.0);
            assert_eq!(stage.take(), Vec::new());
        }
        shown.frame.modes = Modes::MOUSE_REPORT | Modes::MOUSE_MOTION;
        let mut stage = Stage::new(shown.size(), shown.widget());
        stage.take();
        let (x, y) = shown.middle(3, 4);
        stage.point_at(x, y);
        let said = stage.take();
        assert!(
            matches!(
                &said[..],
                [Happened::Mouse(MouseEvent {
                    kind: MouseKind::Move(None),
                    col: 3,
                    row: 4,
                    ..
                })]
            ),
            "{said:?}"
        );
    }

    #[test]
    fn the_wheel_scrolls_by_rows_and_keeps_what_is_less_than_one() {
        let shown = Shown::new(&[]);
        let mut stage = Stage::new(shown.size(), shown.widget());
        stage.take();
        let (x, y) = shown.middle(2, 3);
        stage.point_at(x, y);

        stage.send([Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 },
        })]);
        let half = mouse::ScrollDelta::Pixels {
            x: 0.0,
            y: -shown.typeface.cell_height * 0.6,
        };
        stage.send([Event::Mouse(mouse::Event::WheelScrolled { delta: half })]);
        stage.send([Event::Mouse(mouse::Event::WheelScrolled { delta: half })]);

        let lines: Vec<(i16, u16, u16)> = stage
            .take()
            .into_iter()
            .map(|happened| match happened {
                Happened::Wheel(event) => (event.lines, event.col, event.row),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(lines, vec![(3, 2, 3), (-1, 2, 3)]);
    }

    #[test]
    fn ctrl_and_a_click_on_a_link_opens_it_instead_of_clicking() {
        let shown = Shown::new(&["see https://example.com/docs now"]);
        let mut stage = Stage::new(shown.size(), shown.widget());
        stage.take();
        let (x, y) = shown.middle(10, 0);
        stage.point_at(x, y);
        stage.send([Event::Keyboard(keyboard::Event::ModifiersChanged(
            Modifiers::CTRL,
        ))]);
        stage.button(mouse::Button::Left, true);
        stage.button(mouse::Button::Left, false);
        assert_eq!(
            stage.take(),
            vec![Happened::Link("https://example.com/docs".to_owned())]
        );

        // Not when the program in the pane has the mouse.
        let mut busy = Shown::new(&["see https://example.com/docs now"]);
        busy.frame.modes = Modes::MOUSE_REPORT;
        let mut stage = Stage::new(busy.size(), busy.widget());
        stage.take();
        stage.point_at(x, y);
        stage.send([Event::Keyboard(keyboard::Event::ModifiersChanged(
            Modifiers::CTRL,
        ))]);
        stage.button(mouse::Button::Left, true);
        let said = stage.take();
        assert!(matches!(&said[..], [Happened::Mouse(_)]), "{said:?}");
    }

    #[test]
    fn everything_a_frame_can_hold_is_drawn_without_trouble() {
        use rttx_proto::screen::{Attrs, Color as CellColor, Span, Style};
        let mut shown = Shown::new(&["plain text", "", "日本語 and e\u{301}"]);
        let styled = |attrs: Attrs| Style {
            fg: CellColor::Indexed(2),
            bg: CellColor::Rgb(Rgb::new(40, 0, 0)),
            attrs,
            underline: Some(CellColor::Indexed(1)),
            ..Style::default()
        };
        shown.frame.lines[4] = Line {
            runs: [
                Attrs::BOLD | Attrs::UNDERLINE,
                Attrs::ITALIC | Attrs::UNDERCURL,
                Attrs::DIM | Attrs::DOUBLE_UNDERLINE,
                Attrs::INVERSE | Attrs::DOTTED_UNDERLINE,
                Attrs::STRIKE | Attrs::DASHED_UNDERLINE,
                Attrs::HIDDEN,
            ]
            .into_iter()
            .map(|attrs| Run {
                style: styled(attrs),
                width: 1,
                cells: 4,
                text: "abcd".to_owned(),
            })
            .collect(),
            ..Line::default()
        };
        shown.frame.selection = vec![Span {
            row: 0,
            start: 2,
            end: 7,
        }];
        shown.frame.matches = vec![Span {
            row: 4,
            start: 0,
            end: 3,
        }];
        shown.frame.history = 500;
        let cursors = [
            (CursorShape::Block, 0),
            (CursorShape::Beam, 0),
            (CursorShape::Underline, 0),
            (CursorShape::Hidden, 0),
            (CursorShape::Block, 120),
        ];
        for (revision, (shape, offset)) in (2_u64..).zip(cursors) {
            shown.frame.cursor = Cursor {
                col: 1,
                row: 0,
                shape,
                blinking: false,
            };
            shown.frame.offset = offset;
            let colors = Colors {
                scheme: &shown.scheme,
                changed: &shown.changed,
            };
            shown
                .shaped
                .update(&shown.frame, revision, &colors, &shown.typeface);
            for focused in [true, false] {
                let mut stage = Stage::new(shown.size(), shown.widget().focused(focused));
                stage.draw();
            }
        }
    }
}
