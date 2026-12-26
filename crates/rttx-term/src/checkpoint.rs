//! Saving and restoring the complete state of a terminal.
//!
//! A [`Checkpoint`] is what lets a pane survive the server process: it is
//! written before a planned restart and periodically in case of a crash. It
//! is expressed in rttx types only, so it does not depend on the emulator's
//! memory layout or version.
//!
//! The emulator hides part of its state. What cannot be read back is either
//! recorded as the program sets it (scroll region, title, see
//! [`crate::scanner`]) or reached through a documented detour (the screen that
//! is not currently shown).
//!
//! A checkpoint is kept on disk and read by the build that replaces the one
//! that wrote it, so it is written by the rules of [`rttx_proto::cbor`]:
//! what a later build adds to it does not make an older one unreadable.
//!
//! Not preserved: custom tab stops, the stack of saved titles, keyboard modes
//! pushed below the top of each screen's stack, and an ongoing search. A
//! restored terminal has default tab stops, an empty title stack and keyboard
//! stacks at most one deep.

use alacritty_terminal::event::Event;
use alacritty_terminal::grid::{Cursor as GridCursor, Dimensions, Grid as CellGrid, Row};
use alacritty_terminal::index::{Column, Line as GridLine, Point};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{
    CharsetIndex, Color as AnsiColor, CursorShape as AnsiCursorShape, CursorStyle, Handler,
    KeyboardModes, KeyboardModesApplyBehavior, NamedColor, NamedMode, NamedPrivateMode,
    Rgb as AnsiRgb, StandardCharset,
};
use minicbor::{Decode, Encode};
use rttx_proto::cbor::{is_default, open};
use rttx_proto::screen::{Attrs, Color, CursorShape, Line, PALETTE_CURSOR, Rgb, Size, Style};

use crate::emulator::{Emulator, EventSink, Options, Output};
use crate::render;

/// Everything needed to rebuild a terminal exactly as it was.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Checkpoint {
    #[n(0)]
    size: Size,
    /// The normal screen with its scrollback.
    #[n(1)]
    #[cbor(default)]
    primary: Screen,
    /// The alternate screen. It has no rows unless it is shown: its contents
    /// are discarded whenever a program enters it.
    #[n(2)]
    #[cbor(default)]
    alternate: Screen,
    /// A full-screen program is showing the alternate screen.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    alternate_shown: bool,
    /// The modes that are on, a bit for each (see [`Mode`]).
    #[n(4)]
    #[cbor(default)]
    modes: u32,
    /// The modes the build that wrote the checkpoint knew of. A mode it
    /// did not know is left as a new terminal has it.
    #[n(5)]
    #[cbor(default)]
    modes_known: u32,
    /// Kitty keyboard protocol flags in effect.
    #[n(6)]
    #[cbor(default, skip_if = "is_default")]
    keyboard: u8,
    #[n(7)]
    #[cbor(default, skip_if = "is_default", decode_with = "open")]
    cursor_shape: CursorShape,
    #[n(8)]
    #[cbor(default, skip_if = "is_default")]
    cursor_blinking: bool,
    #[n(9)]
    scroll_region: Option<(u32, Option<u32>)>,
    #[n(10)]
    title: Option<String>,
    #[n(11)]
    #[cbor(default, skip_if = "is_default")]
    palette: Vec<(u16, Rgb)>,
    /// Bytes of an escape sequence the stream was in the middle of.
    #[n(12)]
    #[cbor(default, skip_if = "is_default", with = "minicbor::bytes")]
    unfinished: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct Screen {
    /// Scrollback first, then the visible rows.
    #[n(0)]
    #[cbor(default, skip_if = "is_default")]
    lines: Vec<Line>,
    /// Cells whose bookkeeping does not follow from the text of their row,
    /// as (index into `lines`, column, what is unusual).
    #[n(1)]
    #[cbor(default, skip_if = "is_default")]
    quirks: Vec<(u32, u16, Quirks)>,
    #[n(2)]
    #[cbor(default)]
    cursor: Pen,
    #[n(3)]
    #[cbor(default)]
    saved_cursor: Pen,
    /// Keyboard protocol flags the terminal reports when asked on this
    /// screen. They can differ from the ones in effect: the report reads the
    /// top of the screen's stack of pushed modes.
    #[n(4)]
    #[cbor(default, skip_if = "is_default")]
    keyboard_reported: u8,
}

/// Bookkeeping of a cell that does not follow from the text of its row.
///
/// A wide character normally occupies a cell and the spacer after it, and
/// only the last cell of a row says that the row continues on the next one.
/// Editing sequences can tear a wide character apart, a wide character that
/// did not fit at the end of a row leaves a marker there, and resizing can
/// leave continuation marks inside a row. The emulator treats such cells
/// specially when it edits or reflows the row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(transparent)]
struct Quirks(#[n(0)] u8);

impl Quirks {
    /// Marks the last column, left empty because a wide character wrapped.
    const LEADING_SPACER: u8 = 1;
    /// A wide character that lost its spacer.
    const WIDE_WITHOUT_SPACER: u8 = 1 << 1;
    /// A spacer that lost its wide character.
    const SPACER_WITHOUT_WIDE: u8 = 1 << 2;
    /// A continuation mark that is not in the last column.
    const WRAP_INSIDE_ROW: u8 = 1 << 3;

    const FLAGS: [(u8, Flags); 4] = [
        (Self::LEADING_SPACER, Flags::LEADING_WIDE_CHAR_SPACER),
        (Self::WIDE_WITHOUT_SPACER, Flags::WIDE_CHAR),
        (Self::SPACER_WITHOUT_WIDE, Flags::WIDE_CHAR_SPACER),
        (Self::WRAP_INSIDE_ROW, Flags::WRAPLINE),
    ];

    /// Classifies the cell at `col` of a row.
    fn of(row: &Row<Cell>, col: usize) -> Option<Self> {
        let flags = row[Column(col)].flags;
        let neighbour = |col: Option<usize>, flag| {
            col.filter(|col| *col < row.len())
                .is_some_and(|col| row[Column(col)].flags.contains(flag))
        };
        let checks = [
            (
                Self::LEADING_SPACER,
                flags.contains(Flags::LEADING_WIDE_CHAR_SPACER),
            ),
            (
                Self::WIDE_WITHOUT_SPACER,
                flags.contains(Flags::WIDE_CHAR)
                    && !neighbour(col.checked_add(1), Flags::WIDE_CHAR_SPACER),
            ),
            (
                Self::SPACER_WITHOUT_WIDE,
                flags.contains(Flags::WIDE_CHAR_SPACER)
                    && !neighbour(col.checked_sub(1), Flags::WIDE_CHAR),
            ),
            (
                Self::WRAP_INSIDE_ROW,
                flags.contains(Flags::WRAPLINE) && col + 1 < row.len(),
            ),
        ];
        let bits = checks
            .iter()
            .filter(|(_, found)| *found)
            .fold(0, |bits, (bit, _)| bits | bit);
        (bits != 0).then_some(Self(bits))
    }

    /// The cell flags these quirks stand for.
    fn flags(self) -> Flags {
        Self::FLAGS
            .iter()
            .filter(|(bit, _)| self.0 & bit != 0)
            .fold(Flags::empty(), |flags, (_, flag)| flags | *flag)
    }
}

/// A cursor with the attributes it writes with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
struct Pen {
    #[n(0)]
    #[cbor(default, skip_if = "is_default")]
    col: u16,
    /// Row from the top of the screen.
    #[n(1)]
    #[cbor(default, skip_if = "is_default")]
    row: u16,
    /// The cursor sits past the last column and wraps on the next character.
    #[n(2)]
    #[cbor(default, skip_if = "is_default")]
    pending_wrap: bool,
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    style: Style,
    #[n(4)]
    link: Option<String>,
    /// Which of the four character sets is the line-drawing set.
    #[n(5)]
    #[cbor(default, skip_if = "is_default")]
    line_drawing: [bool; 4],
}

/// Terminal modes that survive a checkpoint. The alternate screen and the
/// keyboard protocol are handled separately.
///
/// A checkpoint knows a mode by its number here, which therefore never
/// changes and is never given to another mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Mode {
    ShowCursor = 0,
    AppCursor = 1,
    AppKeypad = 2,
    MouseClicks = 3,
    MouseDrag = 4,
    MouseMotion = 5,
    SgrMouse = 6,
    Utf8Mouse = 7,
    BracketedPaste = 8,
    FocusEvents = 9,
    LineWrap = 10,
    LineFeedNewLine = 11,
    Origin = 12,
    Insert = 13,
    AlternateScroll = 14,
    UrgencyHints = 15,
}

impl Mode {
    const ALL: [(Self, TermMode); 16] = [
        (Self::ShowCursor, TermMode::SHOW_CURSOR),
        (Self::AppCursor, TermMode::APP_CURSOR),
        (Self::AppKeypad, TermMode::APP_KEYPAD),
        (Self::MouseClicks, TermMode::MOUSE_REPORT_CLICK),
        (Self::MouseDrag, TermMode::MOUSE_DRAG),
        (Self::MouseMotion, TermMode::MOUSE_MOTION),
        (Self::SgrMouse, TermMode::SGR_MOUSE),
        (Self::Utf8Mouse, TermMode::UTF8_MOUSE),
        (Self::BracketedPaste, TermMode::BRACKETED_PASTE),
        (Self::FocusEvents, TermMode::FOCUS_IN_OUT),
        (Self::LineWrap, TermMode::LINE_WRAP),
        (Self::LineFeedNewLine, TermMode::LINE_FEED_NEW_LINE),
        (Self::Origin, TermMode::ORIGIN),
        (Self::Insert, TermMode::INSERT),
        (Self::AlternateScroll, TermMode::ALTERNATE_SCROLL),
        (Self::UrgencyHints, TermMode::URGENCY_HINTS),
    ];

    /// The bit that stands for the mode in a checkpoint.
    const fn bit(self) -> u32 {
        1 << self as u8
    }

    fn apply(self, term: &mut Term<EventSink>, on: bool) {
        let private = |term: &mut Term<EventSink>, mode: NamedPrivateMode| {
            if on {
                term.set_private_mode(mode.into());
            } else {
                term.unset_private_mode(mode.into());
            }
        };
        let ansi = |term: &mut Term<EventSink>, mode: NamedMode| {
            if on {
                term.set_mode(mode.into());
            } else {
                term.unset_mode(mode.into());
            }
        };
        match self {
            Self::ShowCursor => private(term, NamedPrivateMode::ShowCursor),
            Self::AppCursor => private(term, NamedPrivateMode::CursorKeys),
            Self::AppKeypad if on => term.set_keypad_application_mode(),
            Self::AppKeypad => term.unset_keypad_application_mode(),
            Self::MouseClicks => private(term, NamedPrivateMode::ReportMouseClicks),
            Self::MouseDrag => private(term, NamedPrivateMode::ReportCellMouseMotion),
            Self::MouseMotion => private(term, NamedPrivateMode::ReportAllMouseMotion),
            Self::SgrMouse => private(term, NamedPrivateMode::SgrMouse),
            Self::Utf8Mouse => private(term, NamedPrivateMode::Utf8Mouse),
            Self::BracketedPaste => private(term, NamedPrivateMode::BracketedPaste),
            Self::FocusEvents => private(term, NamedPrivateMode::ReportFocusInOut),
            Self::LineWrap => private(term, NamedPrivateMode::LineWrap),
            Self::LineFeedNewLine => ansi(term, NamedMode::LineFeedNewLine),
            Self::Origin => private(term, NamedPrivateMode::Origin),
            Self::Insert => ansi(term, NamedMode::Insert),
            Self::AlternateScroll => private(term, NamedPrivateMode::AlternateScroll),
            Self::UrgencyHints => private(term, NamedPrivateMode::UrgencyHints),
        }
    }
}

impl Emulator {
    /// Captures the terminal's complete state.
    ///
    /// A synchronized update in progress is ended first: the changes it held
    /// back become part of the checkpoint. The returned output carries what
    /// ending it produced and is empty otherwise.
    pub fn checkpoint(&mut self) -> (Checkpoint, Output) {
        let output = if self.synchronized_update_deadline().is_some() {
            self.end_synchronized_update()
        } else {
            Output::default()
        };

        let mode = *self.term.mode();
        let alternate_shown = mode.contains(TermMode::ALT_SCREEN);
        let shown = self.capture_screen(!alternate_shown);
        let hidden = self.with_hidden_screen(|emulator| {
            let mut screen = emulator.capture_screen(alternate_shown);
            if !alternate_shown {
                screen.lines.clear();
            }
            screen
        });
        let (primary, alternate) = if alternate_shown {
            (hidden, shown)
        } else {
            (shown, hidden)
        };

        let style = self.term.cursor_style();
        let checkpoint = Checkpoint {
            size: self.size,
            primary,
            alternate,
            alternate_shown,
            modes: Mode::ALL
                .iter()
                .filter(|(_, flag)| mode.contains(*flag))
                .fold(0, |modes, (saved, _)| modes | saved.bit()),
            modes_known: Mode::ALL
                .iter()
                .fold(0, |modes, (saved, _)| modes | saved.bit()),
            keyboard: keyboard_modes(mode).bits(),
            cursor_shape: match style.shape {
                AnsiCursorShape::Block | AnsiCursorShape::HollowBlock => CursorShape::Block,
                AnsiCursorShape::Underline => CursorShape::Underline,
                AnsiCursorShape::Beam => CursorShape::Beam,
                AnsiCursorShape::Hidden => CursorShape::Hidden,
            },
            cursor_blinking: style.blinking,
            scroll_region: self
                .scanner
                .scroll_region()
                .map(|(top, bottom)| (narrow(top), bottom.map(narrow))),
            title: self.title.clone(),
            palette: (0..=PALETTE_CURSOR)
                .filter_map(|index| {
                    let rgb = self.term.colors()[usize::from(index)]?;
                    Some((index, Rgb::new(rgb.r, rgb.g, rgb.b)))
                })
                .collect(),
            unfinished: self.scanner.unfinished().to_vec(),
        };
        (checkpoint, output)
    }

    /// Captures the screen in use.
    fn capture_screen(&mut self, with_history: bool) -> Screen {
        // Asked the way a program would: the stack itself is not exposed.
        self.term.report_keyboard_mode();
        let keyboard_reported = self
            .events
            .drain()
            .into_iter()
            .find_map(|event| match event {
                Event::PtyWrite(reply) => reply
                    .strip_prefix("\x1b[?")?
                    .strip_suffix('u')?
                    .parse()
                    .ok(),
                _ => None,
            })
            .unwrap_or(0);

        let grid = self.term.grid();
        let top = if with_history {
            grid.topmost_line().0
        } else {
            0
        };
        let bottom = i32::try_from(grid.screen_lines()).unwrap_or(i32::MAX);
        let cols = grid.columns();
        let mut quirks = Vec::new();
        let lines =
            (top..bottom)
                .enumerate()
                .map(|(index, line)| {
                    let row = &grid[GridLine(line)];
                    quirks.extend((0..cols).filter_map(|col| {
                        Some((narrow(index), narrow(col), Quirks::of(row, col)?))
                    }));
                    render::row_to_line((0..cols).map(|col| &row[Column(col)]))
                })
                .collect();
        Screen {
            lines,
            quirks,
            cursor: capture_pen(&grid.cursor),
            saved_cursor: capture_pen(&grid.saved_cursor),
            keyboard_reported,
        }
    }

    /// Runs `read` with the screen that is not shown switched in.
    ///
    /// The emulator only exposes the screen in use, so switching away and
    /// back is the one way to reach the other. Entering the alternate screen
    /// clears it and overwrites the primary screen's saved cursor, and every
    /// switch drops the selection and resets the keyboard mode; all of that
    /// is put back.
    pub(crate) fn with_hidden_screen<R>(&mut self, read: impl FnOnce(&mut Self) -> R) -> R {
        let alternate = self
            .term
            .mode()
            .contains(TermMode::ALT_SCREEN)
            .then(|| self.term.grid().clone());
        let saved_cursor = self.term.grid().saved_cursor.clone();
        let selection = self.term.selection.take();
        let keyboard = keyboard_modes(*self.term.mode());

        self.term.swap_alt();
        let result = read(self);
        self.term.swap_alt();

        match alternate {
            Some(alternate) => *self.term.grid_mut() = alternate,
            None => self.term.grid_mut().saved_cursor = saved_cursor,
        }
        self.term.selection = selection;
        self.term
            .set_keyboard_mode(keyboard, KeyboardModesApplyBehavior::Replace);
        result
    }

    /// Makes the emulator treat every cell of every row as written.
    ///
    /// When it clears a row, the emulator skips the cells after the last one
    /// written, taking them to look like the row's final cell. A row that
    /// was filled with a background colour and then widened breaks that
    /// assumption: its coloured cells would survive being cleared. Called
    /// after rows change width, this keeps clearing complete.
    pub(crate) fn account_for_every_cell(&mut self) {
        touch_last_cells(self.term.grid_mut());
        // The other screen changes width as well. The alternate one is
        // cleared whenever it is entered, so only the primary one matters.
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.with_hidden_screen(|emulator| touch_last_cells(emulator.term.grid_mut()));
        }
    }

    /// Rebuilds a terminal from a checkpoint.
    #[must_use]
    pub fn restore(checkpoint: &Checkpoint, options: Options) -> Self {
        let mut emulator = Self::new(checkpoint.size, options);
        let term = &mut emulator.term;

        write_lines(term.grid_mut(), &checkpoint.primary, false);

        // Modes and the scroll region move the cursor, so they come before
        // the cursors are placed.
        for (mode, flag) in Mode::ALL {
            if checkpoint.modes_known & mode.bit() == 0 {
                continue;
            }
            let on = checkpoint.modes & mode.bit() != 0;
            if on != term.mode().contains(flag) {
                mode.apply(term, on);
            }
        }
        if let Some((top, bottom)) = checkpoint.scroll_region {
            term.set_scrolling_region(widen(top), bottom.map(widen));
        }
        let (primary, alternate) = (&checkpoint.primary, &checkpoint.alternate);
        if checkpoint.alternate_shown {
            restore_screen_state(term, primary);
            term.swap_alt();
            // Entering the alternate screen fills it with the pen's
            // background, so every cell has to be written.
            write_lines(term.grid_mut(), alternate, true);
            restore_screen_state(term, alternate);
        } else {
            term.swap_alt();
            restore_screen_state(term, alternate);
            term.swap_alt();
            restore_screen_state(term, primary);
        }
        let keyboard = KeyboardModes::from_bits_truncate(checkpoint.keyboard);
        if keyboard != keyboard_modes(*term.mode()) {
            term.set_keyboard_mode(keyboard, KeyboardModesApplyBehavior::Replace);
        }
        term.set_cursor_style(Some(CursorStyle {
            shape: match checkpoint.cursor_shape {
                CursorShape::Block => AnsiCursorShape::Block,
                CursorShape::Underline => AnsiCursorShape::Underline,
                CursorShape::Beam => AnsiCursorShape::Beam,
                CursorShape::Hidden => AnsiCursorShape::Hidden,
            },
            blinking: checkpoint.cursor_blinking,
        }));
        // What is on disk may be damaged: a colour of an entry that the
        // palette does not have is left out.
        let known = |&&(index, _): &&(u16, Rgb)| index <= PALETTE_CURSOR;
        for &(index, rgb) in checkpoint.palette.iter().filter(known) {
            term.set_color(
                usize::from(index),
                AnsiRgb {
                    r: rgb.r,
                    g: rgb.g,
                    b: rgb.b,
                },
            );
        }
        if let Some(title) = &checkpoint.title {
            term.set_title(Some(title.clone()));
        }

        emulator.scanner.set_scroll_region(
            checkpoint
                .scroll_region
                .map(|(top, bottom)| (widen(top), bottom.map(widen))),
        );
        // Restoring is not something the program did: drop the events it
        // caused, then resume the sequence the stream was in the middle of.
        emulator.collect(&mut Output::default());
        emulator.title.clone_from(&checkpoint.title);
        emulator.advance(&checkpoint.unfinished);
        emulator
    }
}

/// The kitty keyboard protocol flags within the terminal's mode.
fn keyboard_modes(mode: TermMode) -> KeyboardModes {
    const MAP: [(TermMode, KeyboardModes); 5] = [
        (
            TermMode::DISAMBIGUATE_ESC_CODES,
            KeyboardModes::DISAMBIGUATE_ESC_CODES,
        ),
        (
            TermMode::REPORT_EVENT_TYPES,
            KeyboardModes::REPORT_EVENT_TYPES,
        ),
        (
            TermMode::REPORT_ALTERNATE_KEYS,
            KeyboardModes::REPORT_ALTERNATE_KEYS,
        ),
        (
            TermMode::REPORT_ALL_KEYS_AS_ESC,
            KeyboardModes::REPORT_ALL_KEYS_AS_ESC,
        ),
        (
            TermMode::REPORT_ASSOCIATED_TEXT,
            KeyboardModes::REPORT_ASSOCIATED_TEXT,
        ),
    ];
    MAP.iter()
        .filter(|(flag, _)| mode.contains(*flag))
        .fold(KeyboardModes::NO_MODE, |modes, (_, keyboard)| {
            modes | *keyboard
        })
}

fn narrow<T: TryFrom<usize> + From<u16>>(value: usize) -> T {
    T::try_from(value).unwrap_or_else(|_| T::from(u16::MAX))
}

fn widen(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn capture_pen(cursor: &GridCursor<Cell>) -> Pen {
    let (style, link) = render::cell_style(&cursor.template);
    let sets = [
        CharsetIndex::G0,
        CharsetIndex::G1,
        CharsetIndex::G2,
        CharsetIndex::G3,
    ];
    Pen {
        col: narrow(cursor.point.column.0),
        row: u16::try_from(cursor.point.line.0).unwrap_or(0),
        pending_wrap: cursor.input_needs_wrap,
        style,
        link,
        line_drawing: sets
            .map(|set| cursor.charsets[set] == StandardCharset::SpecialCharacterAndLineDrawing),
    }
}

/// Reaches for the last cell of every row, which records the whole row as
/// in use.
fn touch_last_cells(grid: &mut CellGrid<Cell>) {
    let last = grid.last_column();
    for line in grid.topmost_line().0..=grid.bottommost_line().0 {
        let _: &mut Cell = &mut grid[GridLine(line)][last];
    }
}

/// Writes saved rows into a grid: the last rows fill the screen, the ones
/// before them become scrollback. With `overwrite`, cells the rows leave
/// blank are reset too; without it the grid is assumed to be empty.
fn write_lines(grid: &mut CellGrid<Cell>, saved: &Screen, overwrite: bool) {
    let lines = &saved.lines;
    let mut quirks = saved.quirks.iter().peekable();
    let rows = grid.screen_lines();
    let Some(last_row) = rows.checked_sub(1) else {
        return;
    };
    let screen = GridLine(0)..GridLine(i32::try_from(rows).unwrap_or(i32::MAX));
    for (index, line) in lines.iter().enumerate() {
        if index >= rows {
            grid.scroll_up::<AnsiColor>(&screen, 1);
        }
        let row = GridLine(i32::try_from(index.min(last_row)).unwrap_or(i32::MAX));
        if overwrite {
            for col in 0..grid.columns() {
                grid[row][Column(col)] = Cell::default();
            }
        }
        write_line(grid, row, line);
        while let Some((_, col, quirks)) =
            quirks.next_if(|(line, ..)| usize::try_from(*line).is_ok_and(|line| line <= index))
        {
            let col = usize::from(*col);
            if col < grid.columns() {
                grid[row][Column(col)].flags.insert(quirks.flags());
            }
        }
    }
}

fn write_line(grid: &mut CellGrid<Cell>, row: GridLine, line: &Line) {
    let cols = grid.columns();
    for saved in line.cells() {
        let col = usize::from(saved.col);
        let width = usize::from(saved.width);
        if col + width > cols {
            break;
        }
        let mut cell = styled_cell(saved.style, line.link(saved.style));
        if cell == Cell::default() && saved.text.is_empty() {
            continue;
        }
        let mut chars = saved.text.chars();
        cell.c = chars.next().unwrap_or(' ');
        for mark in chars {
            cell.push_zerowidth(mark);
        }
        if width == 2 {
            let mut spacer = cell.clone();
            spacer.c = ' ';
            spacer.flags.insert(Flags::WIDE_CHAR_SPACER);
            grid[row][Column(col + 1)] = spacer;
            cell.flags.insert(Flags::WIDE_CHAR);
        }
        grid[row][Column(col)] = cell;
    }
    if line.wrapped && cols > 0 {
        grid[row][Column(cols - 1)].flags.insert(Flags::WRAPLINE);
    }
}

/// Restores what a screen keeps besides its rows, on the screen in use.
fn restore_screen_state(term: &mut Term<EventSink>, screen: &Screen) {
    let grid = term.grid_mut();
    let cursor = restore_pen(grid, &screen.cursor);
    let saved_cursor = restore_pen(grid, &screen.saved_cursor);
    grid.cursor = cursor;
    grid.saved_cursor = saved_cursor;

    let keyboard = KeyboardModes::from_bits_truncate(screen.keyboard_reported);
    if !keyboard.is_empty() {
        term.push_keyboard_mode(keyboard);
    }
}

fn restore_pen(grid: &CellGrid<Cell>, pen: &Pen) -> GridCursor<Cell> {
    let row = usize::from(pen.row).min(grid.screen_lines().saturating_sub(1));
    let col = usize::from(pen.col).min(grid.columns().saturating_sub(1));
    let mut cursor = GridCursor {
        point: Point::new(
            GridLine(i32::try_from(row).unwrap_or(i32::MAX)),
            Column(col),
        ),
        template: styled_cell(&pen.style, pen.link.as_deref()),
        input_needs_wrap: pen.pending_wrap,
        ..GridCursor::default()
    };
    let sets = [
        CharsetIndex::G0,
        CharsetIndex::G1,
        CharsetIndex::G2,
        CharsetIndex::G3,
    ];
    for (set, line_drawing) in sets.into_iter().zip(pen.line_drawing) {
        if line_drawing {
            cursor.charsets[set] = StandardCharset::SpecialCharacterAndLineDrawing;
        }
    }
    cursor
}

/// A blank cell with the given style.
fn styled_cell(style: &Style, link: Option<&str>) -> Cell {
    let mut cell = Cell {
        fg: ansi_color(style.fg, NamedColor::Foreground),
        bg: ansi_color(style.bg, NamedColor::Background),
        flags: flags(style.attrs),
        ..Cell::default()
    };
    if let Some(color) = style.underline {
        cell.set_underline_color(Some(ansi_color(color, NamedColor::Foreground)));
    }
    if let Some(uri) = link {
        // The target doubles as the identifier, so cells of one link written
        // separately still belong together.
        cell.set_hyperlink(Some(Hyperlink::new(Some(uri), uri.to_owned())));
    }
    cell
}

fn ansi_color(color: Color, default: NamedColor) -> AnsiColor {
    match color {
        Color::Default => AnsiColor::Named(default),
        Color::Indexed(index) => AnsiColor::Indexed(index),
        Color::Rgb(rgb) => AnsiColor::Spec(AnsiRgb {
            r: rgb.r,
            g: rgb.g,
            b: rgb.b,
        }),
    }
}

fn flags(attrs: Attrs) -> Flags {
    const MAP: [(Attrs, Flags); 11] = [
        (Attrs::BOLD, Flags::BOLD),
        (Attrs::DIM, Flags::DIM),
        (Attrs::ITALIC, Flags::ITALIC),
        (Attrs::INVERSE, Flags::INVERSE),
        (Attrs::HIDDEN, Flags::HIDDEN),
        (Attrs::STRIKE, Flags::STRIKEOUT),
        (Attrs::UNDERLINE, Flags::UNDERLINE),
        (Attrs::DOUBLE_UNDERLINE, Flags::DOUBLE_UNDERLINE),
        (Attrs::UNDERCURL, Flags::UNDERCURL),
        (Attrs::DOTTED_UNDERLINE, Flags::DOTTED_UNDERLINE),
        (Attrs::DASHED_UNDERLINE, Flags::DASHED_UNDERLINE),
    ];
    MAP.iter()
        .filter(|(attr, _)| attrs.contains(*attr))
        .fold(Flags::empty(), |flags, (_, flag)| flags | *flag)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use rttx_proto::cbor;

    use super::*;

    fn emulator(bytes: &[u8]) -> Emulator {
        let mut emulator = Emulator::new(Size::new(20, 5), Options::default());
        emulator.advance(bytes);
        emulator
    }

    fn round_trip(emulator: &mut Emulator) -> Emulator {
        let (checkpoint, _) = emulator.checkpoint();
        let bytes = cbor::to_vec(&checkpoint).unwrap();
        let checkpoint: Checkpoint = cbor::from_slice(&bytes).unwrap().unwrap();
        Emulator::restore(&checkpoint, Options::default())
    }

    #[test]
    fn every_saved_mode_round_trips_alone() {
        for (mode, flag) in Mode::ALL {
            for on in [true, false] {
                let mut original = emulator(b"");
                mode.apply(&mut original.term, on);
                assert_eq!(
                    original.term.mode().contains(flag),
                    on,
                    "{mode:?} set to {on}"
                );
                let restored = round_trip(&mut original);
                assert_eq!(
                    restored.term.mode(),
                    original.term.mode(),
                    "{mode:?} set to {on}"
                );
            }
        }
    }

    #[test]
    fn a_mode_the_writer_of_a_checkpoint_did_not_know_is_left_as_a_new_terminal_has_it() {
        // Line wrap is on in a new terminal and insert mode is off. A build
        // that knew neither wrote nothing about them.
        let mut original = emulator(b"\x1b[?2004h");
        let (mut checkpoint, _) = original.checkpoint();
        let unknown = Mode::LineWrap.bit() | Mode::Insert.bit();
        checkpoint.modes &= !unknown;
        checkpoint.modes_known &= !unknown;
        let restored = Emulator::restore(&checkpoint, Options::default());
        let mode = *restored.term.mode();
        assert!(mode.contains(TermMode::LINE_WRAP));
        assert!(!mode.contains(TermMode::INSERT));
        assert!(mode.contains(TermMode::BRACKETED_PASTE));

        // And one that says nothing about modes at all changes none.
        checkpoint.modes = 0;
        checkpoint.modes_known = 0;
        let restored = Emulator::restore(&checkpoint, Options::default());
        assert_eq!(
            *restored.term.mode(),
            *emulator(b"").term.mode(),
            "the modes of a new terminal"
        );
    }

    #[test]
    fn taking_a_checkpoint_on_the_alternate_screen_leaves_the_terminal_untouched() {
        let mut original =
            emulator(b"primary\r\n\x1b[?1049h\x1b[>5u\x1b[=9;1ufull screen\x1b[2;3H");
        original.term.selection = None;
        let mode = *original.term.mode();
        let grid = original.term.grid().clone();
        let frame = original.frame();

        let _ = original.checkpoint();

        assert_eq!(*original.term.mode(), mode);
        assert_eq!(original.term.grid().cursor, grid.cursor);
        assert_eq!(original.term.grid().saved_cursor, grid.saved_cursor);
        assert_eq!(original.frame(), frame);
        // Leaving the alternate screen still reveals the primary one.
        original.advance(b"\x1b[?1049l");
        assert_eq!(original.text()[0], "primary");
    }

    #[test]
    fn taking_a_checkpoint_on_the_primary_screen_leaves_the_terminal_untouched() {
        let mut original = emulator(b"one\x1b7\r\ntwo\x1b[>3u");
        let mode = *original.term.mode();
        let grid = original.term.grid().clone();
        let frame = original.frame();

        let _ = original.checkpoint();

        assert_eq!(*original.term.mode(), mode);
        assert_eq!(original.term.grid().cursor, grid.cursor);
        assert_eq!(original.term.grid().saved_cursor, grid.saved_cursor);
        assert_eq!(original.frame(), frame);
    }

    #[test]
    fn what_a_program_left_behind_on_the_alternate_screen_survives() {
        // A full-screen program that quit without tidying up: its saved cursor
        // and keyboard mode are still there for the next one.
        let mut original = emulator(b"\x1b[?1049h\x1b[3;7H\x1b7\x1b[>5u\x1b[?1049l");
        let mut restored = round_trip(&mut original);
        for emulator in [&mut original, &mut restored] {
            emulator.advance(b"\x1b[?1049h\x1b8x");
        }
        assert_eq!(restored.frame(), original.frame());
        assert_eq!(restored.frame().cursor.col, 7);
        assert_eq!(restored.advance(b"\x1b[?u").reply, b"\x1b[?5u");
    }

    #[test]
    fn a_wide_character_torn_apart_by_an_insertion_stays_torn() {
        // Insert mode pushes the wide character's second half off the row.
        let mut original = emulator("\x1b[4h\x1b[1;19H日\x1b[1;1Hx".as_bytes());
        let mut restored = round_trip(&mut original);
        assert_eq!(
            restored.term.grid()[GridLine(0)][Column(19)].flags,
            Flags::WIDE_CHAR
        );
        for emulator in [&mut original, &mut restored] {
            emulator.advance(b"y");
        }
        assert_eq!(restored.frame(), original.frame());
    }

    #[test]
    fn a_wide_character_that_wrapped_is_rejoined_when_the_terminal_widens() {
        let mut original = emulator("1234567890123456789日".as_bytes());
        let mut restored = round_trip(&mut original);
        for emulator in [&mut original, &mut restored] {
            emulator.resize(Size::new(40, 5));
        }
        assert_eq!(restored.text()[0], "1234567890123456789日");
        assert_eq!(restored.frame(), original.frame());
    }

    #[test]
    fn pen_and_character_sets_are_restored() {
        let mut original = emulator(b"\x1b[1;35m\x1b(0");
        let mut restored = round_trip(&mut original);
        for emulator in [&mut original, &mut restored] {
            emulator.advance(b"qqq");
        }
        assert_eq!(restored.frame(), original.frame());
        assert_eq!(restored.text()[0], "───");
    }
}
