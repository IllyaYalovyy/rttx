//! The terminal of one pane.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll as GridScroll};
use alacritty_terminal::index::{Column, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{Config, Term, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{Processor, Rgb as AnsiRgb};
use rttx_proto::input::{
    CellSide, Input, KeyKind, Mods, MouseButton, MouseEvent, MouseKind, Scroll, SelectionCommand,
    WheelEvent,
};
use rttx_proto::screen::{
    Frame, PALETTE_BACKGROUND, PALETTE_CURSOR, PALETTE_FOREGROUND, Palette, Rgb, Size,
};

use crate::scanner::StreamScanner;
use crate::search::Search;
use crate::{keys, mouse, render};

/// Something the program in the pane did that matters outside the grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The program set the title, or reset it with `None`.
    Title(Option<String>),
    /// The program rang the bell.
    Bell,
    /// The program asked to place text on the clipboard.
    Clipboard(String),
    /// The shell reported its working directory.
    Cwd(String),
    /// The shell started drawing a prompt, so nothing is running.
    PromptStarted,
    /// The shell started a command; the command line if it reported one.
    CommandStarted(Option<String>),
    /// The command finished; the exit code if the shell reported one.
    CommandFinished(Option<i32>),
    /// The program posted a desktop notification.
    Notification {
        /// Summary line; may be empty.
        title: String,
        /// Message text; may be empty when there is a title.
        body: String,
    },
}

/// What processing PTY output produced besides a new screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// Bytes to write back to the PTY: answers to the program's queries, in
    /// the order the queries were made.
    pub reply: Vec<u8>,
    /// Side effects, in order.
    pub effects: Vec<Effect>,
}

/// Settings of an [`Emulator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Lines of scrollback to keep.
    pub scrollback_lines: usize,
    /// Colours to report when the program asks for them.
    pub palette: Palette,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            scrollback_lines: 20_000,
            palette: Palette::default(),
        }
    }
}

/// A headless terminal: PTY bytes in, frames and effects out.
///
/// The emulator is the single authority on what a pane shows. It answers the
/// program's queries itself, so they are answered even while no client is
/// attached, and it encodes input according to the modes the program has set.
pub struct Emulator {
    pub(crate) term: Term<EventSink>,
    pub(crate) parser: Processor,
    pub(crate) scanner: StreamScanner,
    pub(crate) events: EventSink,
    pub(crate) size: Size,
    palette: Palette,
    /// Title the program set, kept because the emulator does not expose it.
    pub(crate) title: Option<String>,
    /// Cell of the last reported pointer motion, to drop duplicates.
    last_motion: Option<(u16, u16)>,
    /// The search whose matches are highlighted.
    pub(crate) search: Option<Search>,
}

impl std::fmt::Debug for Emulator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Emulator")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Collects the emulator's events while it parses.
#[derive(Clone, Default)]
pub(crate) struct EventSink(Arc<Mutex<Vec<Event>>>);

impl EventSink {
    pub(crate) fn drain(&self) -> Vec<Event> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl EventListener for EventSink {
    fn send_event(&self, event: Event) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

/// Grid dimensions in the form the emulator wants them.
pub(crate) struct Grid {
    cols: usize,
    rows: usize,
}

impl From<Size> for Grid {
    fn from(size: Size) -> Self {
        Self {
            cols: usize::from(size.cols),
            rows: usize::from(size.rows),
        }
    }
}

impl Dimensions for Grid {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

impl Emulator {
    /// Creates a terminal with an empty screen.
    #[must_use]
    pub fn new(size: Size, options: Options) -> Self {
        let size = size.clamped();
        let events = EventSink::default();
        let config = Config {
            scrolling_history: options.scrollback_lines,
            kitty_keyboard: true,
            ..Config::default()
        };
        Self {
            term: Term::new(config, &Grid::from(size), events.clone()),
            parser: Processor::new(),
            scanner: StreamScanner::default(),
            events,
            size,
            palette: options.palette,
            title: None,
            last_motion: None,
            search: None,
        }
    }

    /// Current grid size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Feeds output of the program to the terminal.
    pub fn advance(&mut self, bytes: &[u8]) -> Output {
        let mut output = Output::default();
        self.scanner.scan(bytes, &mut output.effects);
        self.parser.advance(&mut self.term, bytes);
        self.collect(&mut output);
        output
    }

    /// When a synchronized update the program began must be ended by force.
    ///
    /// A program may hold back screen changes while it redraws. If it never
    /// ends the update, call [`Emulator::end_synchronized_update`] once this
    /// deadline has passed.
    #[must_use]
    pub fn synchronized_update_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Applies the changes held back by an unfinished synchronized update.
    pub fn end_synchronized_update(&mut self) -> Output {
        let mut output = Output::default();
        self.parser.stop_sync(&mut self.term);
        self.collect(&mut output);
        output
    }

    /// Changes the grid size, reflowing wrapped lines.
    ///
    /// A synchronized update in progress is ended first, so that what the
    /// program drew for the old size is not applied to the new one. The
    /// returned output carries what ending it produced.
    pub fn resize(&mut self, size: Size) -> Output {
        let mut output = Output::default();
        self.resize_grid(size);
        self.collect(&mut output);
        output
    }

    fn resize_grid(&mut self, size: Size) {
        let size = size.clamped();
        if size != self.size {
            self.parser.stop_sync(&mut self.term);
            self.size = size;
            self.term.resize(Grid::from(size));
            self.account_for_every_cell();
            // Resizing resets the scroll region to the whole screen.
            self.scanner.set_scroll_region(None);
        }
    }

    /// Sets the colours reported to programs that ask.
    pub const fn set_palette(&mut self, palette: Palette) {
        self.palette = palette;
    }

    /// Renders the current viewport.
    #[must_use]
    pub fn frame(&self) -> Frame {
        let mut frame = render::frame(&self.term, self.size);
        if let Some(search) = &self.search {
            frame.matches = search.visible(&self.term);
        }
        frame
    }

    /// The visible rows as plain text, without trailing blanks.
    #[must_use]
    pub fn text(&self) -> Vec<String> {
        self.frame().text()
    }

    /// Selected text, if there is a non-empty selection.
    #[must_use]
    pub fn selection_text(&self) -> Option<String> {
        self.term
            .selection_to_string()
            .filter(|text| !text.is_empty())
    }

    /// Handles an input event and returns the bytes to write to the PTY.
    ///
    /// Events that only change what is shown (scrolling, selecting) return
    /// nothing. [`Input::Resize`] resizes the grid; resizing the PTY itself is
    /// the caller's job, and [`Emulator::resize`] does the same while also
    /// reporting what the resize caused. Here that is reported by the next
    /// call to [`Emulator::advance`].
    pub fn input(&mut self, input: &Input) -> Vec<u8> {
        match input {
            Input::Key(event) => {
                let bytes = keys::encode_key(event, *self.term.mode());
                if !bytes.is_empty() && event.kind != KeyKind::Release {
                    self.term.scroll_display(GridScroll::Bottom);
                }
                bytes
            }
            Input::Text(text) => {
                self.term.scroll_display(GridScroll::Bottom);
                text.clone().into_bytes()
            }
            Input::Paste(text) => {
                self.term.scroll_display(GridScroll::Bottom);
                self.paste(text)
            }
            Input::Mouse(event) => self.mouse(*event),
            Input::Wheel(event) => self.wheel(*event),
            Input::Focus(focused) => self.focus(*focused),
            Input::Resize(size) => {
                self.resize_grid(*size);
                Vec::new()
            }
            Input::Scroll(scroll) => {
                self.scroll(*scroll);
                Vec::new()
            }
            Input::Selection(command) => {
                self.select(*command);
                Vec::new()
            }
        }
    }

    /// Title the program set, if any.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Turns the events the emulator queued while parsing into replies and
    /// effects, in order.
    pub(crate) fn collect(&mut self, output: &mut Output) {
        for event in self.events.drain() {
            match event {
                Event::PtyWrite(text) => output.reply.extend(text.into_bytes()),
                Event::ColorRequest(index, format) => {
                    let rgb = self.color(index);
                    output.reply.extend(
                        format(AnsiRgb {
                            r: rgb.r,
                            g: rgb.g,
                            b: rgb.b,
                        })
                        .into_bytes(),
                    );
                }
                Event::TextAreaSizeRequest(format) => {
                    let size = WindowSize {
                        num_lines: self.size.rows,
                        num_cols: self.size.cols,
                        cell_width: self.size.cell_width,
                        cell_height: self.size.cell_height,
                    };
                    output.reply.extend(format(size).into_bytes());
                }
                Event::Title(title) => {
                    self.title = Some(title.clone());
                    output.effects.push(Effect::Title(Some(title)));
                }
                Event::ResetTitle => {
                    self.title = None;
                    output.effects.push(Effect::Title(None));
                }
                Event::Bell => output.effects.push(Effect::Bell),
                Event::ClipboardStore(_, text) => output.effects.push(Effect::Clipboard(text)),
                // Reading the clipboard is refused: a program could exfiltrate
                // it without the user noticing.
                Event::ClipboardLoad(..)
                | Event::MouseCursorDirty
                | Event::CursorBlinkingChange
                | Event::Wakeup
                | Event::Exit
                | Event::ChildExit(_) => {}
            }
        }
    }

    /// Colour of a palette entry: the program's override, else the theme's.
    fn color(&self, index: usize) -> Rgb {
        if let Some(rgb) = self.term.colors()[index] {
            return Rgb::new(rgb.r, rgb.g, rgb.b);
        }
        let fixed = [
            (PALETTE_FOREGROUND, self.palette.foreground),
            (PALETTE_BACKGROUND, self.palette.background),
            (PALETTE_CURSOR, self.palette.cursor),
        ];
        fixed
            .iter()
            .find(|(fixed, _)| usize::from(*fixed) == index)
            .map(|(_, rgb)| *rgb)
            .or_else(|| self.palette.ansi.get(index).copied())
            .or_else(|| u8::try_from(index).ok().map(xterm_color))
            .unwrap_or(self.palette.foreground)
    }

    fn paste(&self, text: &str) -> Vec<u8> {
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            // Escape and Ctrl+C inside a paste could end the bracket early
            // and smuggle commands past the program's paste handling.
            let safe: String = text
                .chars()
                .filter(|ch| !matches!(ch, '\x1b' | '\x03'))
                .collect();
            format!("\x1b[200~{safe}\x1b[201~").into_bytes()
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
        }
    }

    fn focus(&self, focused: bool) -> Vec<u8> {
        if !self.term.mode().contains(TermMode::FOCUS_IN_OUT) {
            return Vec::new();
        }
        if focused {
            b"\x1b[I".to_vec()
        } else {
            b"\x1b[O".to_vec()
        }
    }

    fn mouse(&mut self, event: MouseEvent) -> Vec<u8> {
        let mode = *self.term.mode();
        let to_program = mode.intersects(TermMode::MOUSE_MODE) && !event.mods.contains(Mods::SHIFT);
        if !to_program {
            self.drive_selection(event);
            return Vec::new();
        }
        if !mouse::wanted(event.kind, mode) {
            return Vec::new();
        }
        if matches!(event.kind, MouseKind::Move(_)) {
            let cell = (event.col, event.row);
            if self.last_motion.replace(cell) == Some(cell) {
                return Vec::new();
            }
        } else {
            self.last_motion = None;
        }
        mouse::encode(event, mode)
    }

    fn wheel(&mut self, event: WheelEvent) -> Vec<u8> {
        let mode = *self.term.mode();
        if event.lines == 0 {
            return Vec::new();
        }
        if mode.intersects(TermMode::MOUSE_MODE) && !event.mods.contains(Mods::SHIFT) {
            return mouse::encode_wheel(event.lines, event.col, event.row, event.mods, mode);
        }
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
            && !event.mods.contains(Mods::SHIFT)
        {
            // Full-screen programs without mouse support (pagers, editors)
            // get arrow keys, as other terminals do.
            let intro = if mode.contains(TermMode::APP_CURSOR) {
                "\x1bO"
            } else {
                "\x1b["
            };
            let arrow = if event.lines > 0 { 'A' } else { 'B' };
            return format!("{intro}{arrow}")
                .repeat(usize::from(event.lines.unsigned_abs()))
                .into_bytes();
        }
        self.term
            .scroll_display(GridScroll::Delta(i32::from(event.lines)));
        Vec::new()
    }

    fn scroll(&mut self, scroll: Scroll) {
        let scroll = match scroll {
            Scroll::Lines(lines) => GridScroll::Delta(lines),
            Scroll::PageUp => GridScroll::PageUp,
            Scroll::PageDown => GridScroll::PageDown,
            Scroll::Top => GridScroll::Top,
            Scroll::Bottom => GridScroll::Bottom,
            Scroll::To(offset) => {
                let current = self.term.grid().display_offset();
                let target = usize::try_from(offset).unwrap_or(usize::MAX);
                let delta = if target >= current {
                    i32::try_from(target - current).unwrap_or(i32::MAX)
                } else {
                    i32::try_from(current - target).map_or(i32::MIN, |delta| -delta)
                };
                GridScroll::Delta(delta)
            }
        };
        self.term.scroll_display(scroll);
    }

    fn select(&mut self, command: SelectionCommand) {
        match command {
            SelectionCommand::Clear => self.term.selection = None,
            SelectionCommand::All => {
                let start = Point::new(self.term.topmost_line(), Column(0));
                let end = Point::new(self.term.bottommost_line(), self.term.last_column());
                let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
                selection.update(end, Side::Right);
                self.term.selection = Some(selection);
            }
        }
    }

    fn drive_selection(&mut self, event: MouseEvent) {
        let point = self.grid_point(event.col, event.row);
        let side = match event.side {
            CellSide::Left => Side::Left,
            CellSide::Right => Side::Right,
        };
        match event.kind {
            MouseKind::Press {
                button: MouseButton::Left,
                clicks,
            } => {
                let kind = match clicks {
                    0 | 1 if event.mods.contains(Mods::CTRL) => SelectionType::Block,
                    0 | 1 => SelectionType::Simple,
                    2 => SelectionType::Semantic,
                    _ => SelectionType::Lines,
                };
                self.term.selection = Some(Selection::new(kind, point, side));
            }
            MouseKind::Move(Some(MouseButton::Left)) => {
                if let Some(selection) = &mut self.term.selection {
                    selection.update(point, side);
                }
            }
            MouseKind::Release(MouseButton::Left) => {
                if self
                    .term
                    .selection
                    .as_ref()
                    .is_some_and(Selection::is_empty)
                {
                    self.term.selection = None;
                }
            }
            MouseKind::Press { .. } | MouseKind::Release(_) | MouseKind::Move(_) => {}
        }
    }

    /// Grid position of a viewport cell, clamped to the grid.
    fn grid_point(&self, col: u16, row: u16) -> Point {
        let grid = self.term.grid();
        let row = usize::from(row).min(grid.screen_lines().saturating_sub(1));
        let col = usize::from(col).min(grid.columns().saturating_sub(1));
        viewport_to_point(grid.display_offset(), Point::new(row, Column(col)))
    }
}

/// Colour of entries 16 to 255 of the standard 256-colour palette.
fn xterm_color(index: u8) -> Rgb {
    if index >= 232 {
        let level = 8 + 10 * (index - 232);
        return Rgb::new(level, level, level);
    }
    let cube = index.saturating_sub(16);
    let level = |step: u8| if step == 0 { 0 } else { 55 + 40 * step };
    Rgb::new(level(cube / 36), level(cube / 6 % 6), level(cube % 6))
}
