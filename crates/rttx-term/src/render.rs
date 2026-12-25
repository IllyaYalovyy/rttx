//! Turns the emulator's grid into a [`Frame`].

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line as GridLine, Point};
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Term, TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{
    Color as AnsiColor, CursorShape as AnsiCursorShape, NamedColor,
};
use rttx_proto::screen::{
    Attrs, Color, Cursor, CursorShape, Frame, Line, Modes, PALETTE_CURSOR, Rgb, Run, Size, Span,
    Style,
};

/// Renders everything a client needs to paint the terminal's viewport.
pub(crate) fn frame<T: EventListener>(term: &Term<T>, size: Size) -> Frame {
    let grid = term.grid();
    let offset = grid.display_offset();
    let rows = grid.screen_lines();
    let cols = grid.columns();

    let lines = (0..rows)
        .map(|row| {
            let line = viewport_line(row, offset);
            let cells = (0..cols).map(|col| &grid[line][Column(col)]);
            row_to_line(cells)
        })
        .collect();

    let content = term.renderable_content();
    Frame {
        size,
        lines,
        cursor: cursor(term, content.cursor.shape, content.cursor.point),
        modes: modes(*term.mode()),
        history: saturate(grid.history_size()),
        offset: saturate(offset),
        selection: content
            .selection
            .map(|range| spans(&range, offset, rows, cols))
            .unwrap_or_default(),
        matches: Vec::new(),
        palette: (0..=PALETTE_CURSOR)
            .filter_map(|index| {
                term.colors()[usize::from(index)].map(|rgb| (index, Rgb::new(rgb.r, rgb.g, rgb.b)))
            })
            .collect(),
    }
}

/// Grid line shown on a row of the viewport.
pub(crate) fn viewport_line(row: usize, display_offset: usize) -> GridLine {
    let row = i32::try_from(row).unwrap_or(i32::MAX);
    let offset = i32::try_from(display_offset).unwrap_or(i32::MAX);
    GridLine(row.saturating_sub(offset))
}

/// Narrows a grid dimension, saturating instead of wrapping.
fn saturate<T: TryFrom<usize> + From<u16>>(value: usize) -> T {
    T::try_from(value).unwrap_or_else(|_| T::from(u16::MAX))
}

fn cursor<T>(term: &Term<T>, shape: AnsiCursorShape, point: Point) -> Cursor {
    let grid = term.grid();
    // Scrolled back far enough, the cursor's row is below the viewport.
    let visible = point_to_viewport(grid.display_offset(), point)
        .filter(|position| position.line < grid.screen_lines());
    let Some(position) = visible else {
        return Cursor {
            shape: CursorShape::Hidden,
            ..Cursor::default()
        };
    };
    Cursor {
        col: saturate(position.column.0),
        row: saturate(position.line),
        shape: match shape {
            AnsiCursorShape::Block | AnsiCursorShape::HollowBlock => CursorShape::Block,
            AnsiCursorShape::Underline => CursorShape::Underline,
            AnsiCursorShape::Beam => CursorShape::Beam,
            AnsiCursorShape::Hidden => CursorShape::Hidden,
        },
        blinking: term.cursor_style().blinking,
    }
}

fn modes(mode: TermMode) -> Modes {
    let mut modes = Modes::empty();
    modes.set(Modes::ALT_SCREEN, mode.contains(TermMode::ALT_SCREEN));
    modes.set(Modes::MOUSE_REPORT, mode.intersects(TermMode::MOUSE_MODE));
    modes.set(Modes::MOUSE_DRAG, mode.contains(TermMode::MOUSE_DRAG));
    modes.set(Modes::MOUSE_MOTION, mode.contains(TermMode::MOUSE_MOTION));
    modes.set(
        Modes::BRACKETED_PASTE,
        mode.contains(TermMode::BRACKETED_PASTE),
    );
    modes
}

/// Splits a selection into one span per visible row.
pub(crate) fn spans(range: &SelectionRange, offset: usize, rows: usize, cols: usize) -> Vec<Span> {
    let last_col = cols.saturating_sub(1);
    (0..rows)
        .filter_map(|row| {
            let line = viewport_line(row, offset);
            if line < range.start.line || line > range.end.line {
                return None;
            }
            let (start, end) = if range.is_block {
                (range.start.column.0, range.end.column.0)
            } else {
                let start = if line == range.start.line {
                    range.start.column.0
                } else {
                    0
                };
                let end = if line == range.end.line {
                    range.end.column.0
                } else {
                    last_col
                };
                (start, end)
            };
            (start <= end).then(|| Span {
                row: saturate(row),
                start: saturate(start),
                end: saturate::<u16>(end).saturating_add(1),
            })
        })
        .collect()
}

/// Converts the cells of one grid row.
///
/// Every grid cell maps to exactly one column of the line, including the
/// halves of wide characters that editing sequences have torn apart: a wide
/// character without its spacer becomes one narrow cell, and a spacer without
/// its character becomes a blank.
pub(crate) fn row_to_line<'a>(cells: impl Iterator<Item = &'a Cell>) -> Line {
    let mut builder = LineBuilder::default();
    let mut wrapped = false;
    let mut cells = cells.peekable();
    while let Some(cell) = cells.next() {
        wrapped = cell.flags.contains(Flags::WRAPLINE);
        let spacer = cells.next_if(|next| {
            cell.flags.contains(Flags::WIDE_CHAR) && next.flags.contains(Flags::WIDE_CHAR_SPACER)
        });
        if let Some(spacer) = spacer {
            wrapped = spacer.flags.contains(Flags::WRAPLINE);
        }
        builder.push(cell, if spacer.is_some() { 2 } else { 1 });
    }
    builder.finish(wrapped)
}

#[derive(Default)]
struct LineBuilder {
    line: Line,
    /// Run being extended; always holds one character per cell.
    open: Option<Run>,
}

impl LineBuilder {
    fn push(&mut self, cell: &Cell, width: u8) {
        let style = self.style(cell);
        // Tab stops are resolved by the emulator; the cell only marks where
        // the tab character was written. Spacers hold no character.
        let spacers = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        let ch = if cell.c == '\t' || cell.flags.intersects(spacers) {
            ' '
        } else {
            cell.c
        };

        if let Some(marks) = cell.zerowidth().filter(|marks| !marks.is_empty()) {
            self.close();
            let text = std::iter::once(ch).chain(marks.iter().copied()).collect();
            self.line.runs.push(Run {
                style,
                width,
                cells: 1,
                text,
            });
            return;
        }

        match &mut self.open {
            Some(run) if run.style == style && run.width == width => {
                run.cells += 1;
                run.text.push(ch);
            }
            _ => {
                self.close();
                self.open = Some(Run {
                    style,
                    width,
                    cells: 1,
                    text: ch.to_string(),
                });
            }
        }
    }

    fn style(&mut self, cell: &Cell) -> Style {
        let link = cell.hyperlink().map(|link| {
            let uri = link.uri();
            let index = self
                .line
                .links
                .iter()
                .position(|known| known == uri)
                .unwrap_or_else(|| {
                    self.line.links.push(uri.to_owned());
                    self.line.links.len() - 1
                });
            saturate::<u16>(index)
        });
        Style {
            fg: color(cell.fg),
            bg: color(cell.bg),
            attrs: attrs(cell.flags),
            underline: cell.underline_color().map(color),
            link,
        }
    }

    fn close(&mut self) {
        if let Some(mut run) = self.open.take() {
            if run.text.chars().all(|ch| ch == ' ') {
                run.text.clear();
            }
            self.line.runs.push(run);
        }
    }

    fn finish(mut self, wrapped: bool) -> Line {
        // Blank cells at the end of a row carry no information unless their
        // style paints something.
        if let Some(run) = &mut self.open
            && blank_is_invisible(&run.style)
        {
            let kept = run.text.trim_end_matches(' ').chars().count();
            run.text.truncate(run.text.trim_end_matches(' ').len());
            run.cells = saturate(kept);
            if run.cells == 0 {
                self.open = None;
            }
        }
        self.close();
        while self
            .line
            .runs
            .last()
            .is_some_and(|run| run.is_blank() && blank_is_invisible(&run.style))
        {
            self.line.runs.pop();
        }
        self.line.wrapped = wrapped;
        self.line
    }
}

/// Style and hyperlink target of a single cell, outside the context of a row.
pub(crate) fn cell_style(cell: &Cell) -> (Style, Option<String>) {
    let style = Style {
        fg: color(cell.fg),
        bg: color(cell.bg),
        attrs: attrs(cell.flags),
        underline: cell.underline_color().map(color),
        link: None,
    };
    (style, cell.hyperlink().map(|link| link.uri().to_owned()))
}

fn blank_is_invisible(style: &Style) -> bool {
    let painting = Attrs::INVERSE | Attrs::STRIKE | Attrs::ANY_UNDERLINE;
    style.bg == Color::Default && !style.attrs.intersects(painting) && style.link.is_none()
}

fn color(color: AnsiColor) -> Color {
    match color {
        AnsiColor::Spec(rgb) => Color::Rgb(Rgb::new(rgb.r, rgb.g, rgb.b)),
        AnsiColor::Indexed(index) => Color::Indexed(index),
        AnsiColor::Named(named) => named_color(named),
    }
}

fn named_color(named: NamedColor) -> Color {
    // The sixteen ANSI colours are the first palette entries. Every other
    // name is a default that the client's theme resolves; dimming is carried
    // by the DIM attribute, not by the colour.
    u8::try_from(named as usize)
        .ok()
        .filter(|index| *index < 16)
        .map_or(Color::Default, Color::Indexed)
}

fn attrs(flags: Flags) -> Attrs {
    const MAP: [(Flags, Attrs); 11] = [
        (Flags::BOLD, Attrs::BOLD),
        (Flags::DIM, Attrs::DIM),
        (Flags::ITALIC, Attrs::ITALIC),
        (Flags::INVERSE, Attrs::INVERSE),
        (Flags::HIDDEN, Attrs::HIDDEN),
        (Flags::STRIKEOUT, Attrs::STRIKE),
        (Flags::UNDERLINE, Attrs::UNDERLINE),
        (Flags::DOUBLE_UNDERLINE, Attrs::DOUBLE_UNDERLINE),
        (Flags::UNDERCURL, Attrs::UNDERCURL),
        (Flags::DOTTED_UNDERLINE, Attrs::DOTTED_UNDERLINE),
        (Flags::DASHED_UNDERLINE, Attrs::DASHED_UNDERLINE),
    ];
    MAP.iter()
        .filter(|(flag, _)| flags.contains(*flag))
        .fold(Attrs::empty(), |attrs, (_, attr)| attrs | *attr)
}
