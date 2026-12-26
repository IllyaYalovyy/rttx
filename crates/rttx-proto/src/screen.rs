//! What a pane looks like: rows of styled cells, a cursor and a few modes.
//!
//! The server renders each pane into a [`Frame`] and ships the difference from
//! the frame the client already has as a [`FrameUpdate`]. The client keeps a
//! mirror [`Frame`] per attached pane and paints it; it never interprets
//! terminal bytes. [`Frame::diff`] and [`Frame::apply`] are exact inverses,
//! which is the property the rest of the system leans on.

use std::collections::BTreeMap;

use bitflags::bitflags;
use minicbor::{Decode, Encode};
use serde::{Deserialize, Serialize};

use crate::cbor::{flags_as_number, is_default, open};

/// Dimensions of a pane.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Encode, Decode,
)]
#[cbor(map)]
pub struct Size {
    /// Width in cells.
    #[n(0)]
    pub cols: u16,
    /// Height in cells.
    #[n(1)]
    pub rows: u16,
    /// Width of one cell in pixels, reported to programs that ask.
    #[n(2)]
    #[cbor(default, skip_if = "is_default")]
    #[serde(default)]
    pub cell_width: u16,
    /// Height of one cell in pixels, reported to programs that ask.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    #[serde(default)]
    pub cell_height: u16,
}

impl Size {
    /// Smallest grid the server accepts; smaller requests are clamped.
    pub const MIN: Self = Self {
        cols: 2,
        rows: 1,
        cell_width: 0,
        cell_height: 0,
    };

    /// Largest grid the server accepts; larger requests are clamped. No
    /// screen shows this much, and a terminal's memory grows with it.
    pub const MAX: Self = Self {
        cols: 2000,
        rows: 1000,
        cell_width: 0,
        cell_height: 0,
    };

    /// A grid of `cols` by `rows` cells with unknown pixel metrics.
    #[must_use]
    pub const fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
        }
    }

    /// The same size with both dimensions brought between [`Size::MIN`]
    /// and [`Size::MAX`].
    #[must_use]
    pub fn clamped(self) -> Self {
        Self {
            cols: self.cols.clamp(Self::MIN.cols, Self::MAX.cols),
            rows: self.rows.clamp(Self::MIN.rows, Self::MAX.rows),
            ..self
        }
    }
}

/// A 24-bit colour. Written as its three channels, and never more.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(array)]
pub struct Rgb {
    /// Red.
    #[n(0)]
    pub r: u8,
    /// Green.
    #[n(1)]
    pub g: u8,
    /// Blue.
    #[n(2)]
    pub b: u8,
}

impl Rgb {
    /// Builds a colour from its channels.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// Colour of a cell, kept symbolic so the client's theme decides the pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum Color {
    /// The theme's default foreground or background, depending on position.
    #[default]
    #[n(0)]
    Default,
    /// An entry of the 256-colour palette.
    #[n(1)]
    Indexed(#[n(0)] u8),
    /// A colour the program specified directly.
    #[n(2)]
    Rgb(#[n(0)] Rgb),
}

bitflags! {
    /// Text attributes of a cell.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Attrs: u16 {
        /// Bold weight.
        const BOLD = 1;
        /// Faint intensity.
        const DIM = 1 << 1;
        /// Italic slant.
        const ITALIC = 1 << 2;
        /// Foreground and background swapped.
        const INVERSE = 1 << 3;
        /// Text not shown (still selectable).
        const HIDDEN = 1 << 4;
        /// Line through the text.
        const STRIKE = 1 << 5;
        /// Single underline.
        const UNDERLINE = 1 << 6;
        /// Double underline.
        const DOUBLE_UNDERLINE = 1 << 7;
        /// Curly underline.
        const UNDERCURL = 1 << 8;
        /// Dotted underline.
        const DOTTED_UNDERLINE = 1 << 9;
        /// Dashed underline.
        const DASHED_UNDERLINE = 1 << 10;
    }
}

flags_as_number!(Attrs);

impl Attrs {
    /// Every underline variant.
    pub const ANY_UNDERLINE: Self = Self::UNDERLINE
        .union(Self::DOUBLE_UNDERLINE)
        .union(Self::UNDERCURL)
        .union(Self::DOTTED_UNDERLINE)
        .union(Self::DASHED_UNDERLINE);
}

/// How a run of cells is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct Style {
    /// Text colour.
    #[n(0)]
    #[cbor(default, skip_if = "is_default", decode_with = "open")]
    pub fg: Color,
    /// Cell background.
    #[n(1)]
    #[cbor(default, skip_if = "is_default", decode_with = "open")]
    pub bg: Color,
    /// Text attributes.
    #[n(2)]
    #[cbor(default, skip_if = "is_default")]
    pub attrs: Attrs,
    /// Underline colour, when it differs from the text colour.
    #[n(3)]
    pub underline: Option<Color>,
    /// Index into [`Line::links`] when the cells belong to a hyperlink.
    #[n(4)]
    pub link: Option<u16>,
}

/// Consecutive cells of one row that share a style and a cell width.
///
/// Two encodings keep rows small without losing cell boundaries:
/// - `text` empty: `cells` blank cells.
/// - `cells == 1`: `text` is the whole content of that cell, which may be a
///   base character followed by combining marks.
/// - otherwise `text` holds exactly `cells` characters, one per cell.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct Run {
    /// Style of every cell in the run.
    #[n(0)]
    #[cbor(default, skip_if = "is_default")]
    pub style: Style,
    /// Columns each cell occupies: 1, or 2 for wide characters.
    #[n(1)]
    pub width: u8,
    /// Number of cells.
    #[n(2)]
    pub cells: u16,
    /// Cell contents, see the type documentation.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    pub text: String,
}

impl Run {
    /// Columns the run occupies.
    #[must_use]
    pub fn columns(&self) -> u16 {
        self.cells.saturating_mul(u16::from(self.width))
    }

    /// Whether the run encodes blank cells.
    #[must_use]
    pub fn is_blank(&self) -> bool {
        self.text.is_empty()
    }

    /// Whether the encoding rules of the type hold.
    #[must_use]
    pub fn is_well_formed(&self) -> bool {
        let width_ok = self.width == 1 || self.width == 2;
        let text_ok = self.text.is_empty()
            || self.cells == 1
            || self.text.chars().count() == usize::from(self.cells);
        width_ok && self.cells > 0 && text_ok
    }
}

/// One cell of a row, as yielded by [`Line::cells`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellRef<'a> {
    /// Column of the cell's first (left) half.
    pub col: u16,
    /// Columns the cell occupies.
    pub width: u8,
    /// Contents; empty for a blank cell.
    pub text: &'a str,
    /// Style of the cell.
    pub style: &'a Style,
}

/// One row of a pane.
///
/// Cells to the right of the last run are blank with the default style.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct Line {
    /// Cells from left to right.
    #[n(0)]
    #[cbor(default, skip_if = "is_default")]
    pub runs: Vec<Run>,
    /// Targets of the hyperlinks referenced by [`Style::link`].
    #[n(1)]
    #[cbor(default, skip_if = "is_default")]
    pub links: Vec<String>,
    /// Whether the row continues on the next one (soft wrap).
    #[n(2)]
    #[cbor(default, skip_if = "is_default")]
    pub wrapped: bool,
}

impl Line {
    /// Columns covered by explicit runs.
    #[must_use]
    pub fn columns(&self) -> u16 {
        self.runs
            .iter()
            .fold(0, |sum, run| sum.saturating_add(run.columns()))
    }

    /// Iterates over the cells with their column positions.
    pub fn cells(&self) -> impl Iterator<Item = CellRef<'_>> {
        let mut col = 0u16;
        self.runs.iter().flat_map(move |run| {
            let start = col;
            col = col.saturating_add(run.columns());
            RunCells {
                run,
                next: 0,
                chars: run.text.char_indices(),
                col: start,
            }
        })
    }

    /// The row as plain text, padded with spaces up to the last explicit cell.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        for cell in self.cells() {
            if cell.text.is_empty() {
                out.push(' ');
            } else {
                out.push_str(cell.text);
            }
        }
        out
    }

    /// Target of the hyperlink a style refers to.
    #[must_use]
    pub fn link(&self, style: &Style) -> Option<&str> {
        style
            .link
            .and_then(|index| self.links.get(usize::from(index)))
            .map(String::as_str)
    }
}

struct RunCells<'a> {
    run: &'a Run,
    next: u16,
    chars: std::str::CharIndices<'a>,
    col: u16,
}

impl<'a> Iterator for RunCells<'a> {
    type Item = CellRef<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.run.cells {
            return None;
        }
        let text = if self.run.text.is_empty() {
            ""
        } else if self.run.cells == 1 {
            self.run.text.as_str()
        } else {
            let (start, ch) = self.chars.next()?;
            &self.run.text[start..start + ch.len_utf8()]
        };
        let col = self.col;
        self.col = self.col.saturating_add(u16::from(self.run.width));
        self.next += 1;
        Some(CellRef {
            col,
            width: self.run.width,
            text,
            style: &self.run.style,
        })
    }
}

/// Shape of the text cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub enum CursorShape {
    /// Filled cell.
    #[default]
    #[n(0)]
    Block,
    /// Line under the cell.
    #[n(1)]
    Underline,
    /// Vertical bar at the left edge of the cell.
    #[n(2)]
    Beam,
    /// Not drawn: the program hid it, or it is scrolled out of view.
    #[n(3)]
    Hidden,
}

/// Where the text cursor is and how it is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct Cursor {
    /// Column, from the left edge.
    #[n(0)]
    #[cbor(default, skip_if = "is_default")]
    pub col: u16,
    /// Row, from the top of the viewport.
    #[n(1)]
    #[cbor(default, skip_if = "is_default")]
    pub row: u16,
    /// Shape.
    #[n(2)]
    #[cbor(default, skip_if = "is_default", decode_with = "open")]
    pub shape: CursorShape,
    /// Whether the program asked for a blinking cursor.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    pub blinking: bool,
}

bitflags! {
    /// Terminal modes the client needs in order to route pointer input.
    ///
    /// Everything else about the terminal's state stays on the server, which
    /// encodes keys and pastes itself.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Modes: u8 {
        /// The alternate screen is shown; there is no scrollback to browse.
        const ALT_SCREEN = 1;
        /// The program wants mouse clicks, so a plain drag is not a selection.
        const MOUSE_REPORT = 1 << 1;
        /// The program wants pointer motion while a button is held.
        const MOUSE_DRAG = 1 << 2;
        /// The program wants all pointer motion.
        const MOUSE_MOTION = 1 << 3;
        /// The program wants pastes bracketed.
        const BRACKETED_PASTE = 1 << 4;
    }
}

flags_as_number!(Modes);

/// A horizontal stretch of cells on one row, used for highlights. Written
/// as its three numbers, and never more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(array)]
pub struct Span {
    /// Row, from the top of the viewport.
    #[n(0)]
    pub row: u16,
    /// First column.
    #[n(1)]
    pub start: u16,
    /// One past the last column.
    #[n(2)]
    pub end: u16,
}

/// Colours a client's theme assigns, sent to the server on attach.
///
/// Rendering never needs them on the server, but programs may ask the terminal
/// what its colours are (to pick a light or dark theme, for example), and that
/// question must be answerable while no client is attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct Palette {
    /// Default text colour.
    #[n(0)]
    pub foreground: Rgb,
    /// Default background colour.
    #[n(1)]
    pub background: Rgb,
    /// Cursor colour.
    #[n(2)]
    pub cursor: Rgb,
    /// The sixteen ANSI colours.
    #[n(3)]
    pub ansi: [Rgb; 16],
}

impl Default for Palette {
    fn default() -> Self {
        const fn c(r: u8, g: u8, b: u8) -> Rgb {
            Rgb::new(r, g, b)
        }
        Self {
            foreground: c(0xd8, 0xd8, 0xd8),
            background: c(0x18, 0x18, 0x18),
            cursor: c(0xd8, 0xd8, 0xd8),
            ansi: [
                c(0x18, 0x18, 0x18),
                c(0xac, 0x42, 0x42),
                c(0x90, 0xa9, 0x59),
                c(0xf4, 0xbf, 0x75),
                c(0x6a, 0x9f, 0xb5),
                c(0xaa, 0x75, 0x9f),
                c(0x75, 0xb5, 0xaa),
                c(0xd8, 0xd8, 0xd8),
                c(0x6b, 0x6b, 0x6b),
                c(0xc5, 0x55, 0x55),
                c(0xaa, 0xc4, 0x74),
                c(0xfe, 0xca, 0x88),
                c(0x82, 0xb8, 0xc8),
                c(0xc2, 0x8c, 0xb8),
                c(0x93, 0xd3, 0xc3),
                c(0xf8, 0xf8, 0xf8),
            ],
        }
    }
}

/// Index of the default foreground in [`Frame::palette`] overrides.
pub const PALETTE_FOREGROUND: u16 = 256;
/// Index of the default background in [`Frame::palette`] overrides.
pub const PALETTE_BACKGROUND: u16 = 257;
/// Index of the cursor colour in [`Frame::palette`] overrides.
pub const PALETTE_CURSOR: u16 = 258;

/// Complete visible state of one pane.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    /// Grid dimensions; `lines` always holds exactly `size.rows` rows.
    pub size: Size,
    /// Rows from top to bottom.
    pub lines: Vec<Line>,
    /// Text cursor.
    pub cursor: Cursor,
    /// Modes relevant to input routing.
    pub modes: Modes,
    /// Lines of scrollback above the screen.
    pub history: u32,
    /// How many lines the viewport is scrolled back; 0 shows the live screen.
    pub offset: u32,
    /// Selected cells.
    pub selection: Vec<Span>,
    /// Search matches in view.
    pub matches: Vec<Span>,
    /// Colours the program redefined, by palette index (see `PALETTE_*`).
    pub palette: BTreeMap<u16, Rgb>,
}

/// The change from one [`Frame`] to the next.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FrameUpdate {
    /// Position in the pane's update stream; increases by one per update.
    #[n(0)]
    pub seq: u64,
    /// Discard the previous frame entirely before applying this update.
    #[n(1)]
    #[cbor(default, skip_if = "is_default")]
    pub reset: bool,
    /// Grid dimensions after the update.
    #[n(2)]
    pub size: Size,
    /// Rows to move existing content by before applying `rows`: positive moves
    /// content up (new rows appear at the bottom), negative moves it down.
    #[n(3)]
    #[cbor(default, skip_if = "is_default")]
    pub scroll: i16,
    /// Rows that changed, with their index from the top.
    #[n(4)]
    #[cbor(default, skip_if = "is_default")]
    pub rows: Vec<(u16, Line)>,
    /// Text cursor.
    #[n(5)]
    #[cbor(default, skip_if = "is_default")]
    pub cursor: Cursor,
    /// Modes relevant to input routing.
    #[n(6)]
    #[cbor(default, skip_if = "is_default")]
    pub modes: Modes,
    /// Lines of scrollback above the screen.
    #[n(7)]
    #[cbor(default, skip_if = "is_default")]
    pub history: u32,
    /// How many lines the viewport is scrolled back.
    #[n(8)]
    #[cbor(default, skip_if = "is_default")]
    pub offset: u32,
    /// Selected cells.
    #[n(9)]
    #[cbor(default, skip_if = "is_default")]
    pub selection: Vec<Span>,
    /// Search matches in view.
    #[n(10)]
    #[cbor(default, skip_if = "is_default")]
    pub matches: Vec<Span>,
    /// Palette entries that changed; `None` restores the theme's colour.
    #[n(11)]
    #[cbor(default, skip_if = "is_default")]
    pub palette: Vec<(u16, Option<Rgb>)>,
}

/// Why an update could not be applied to a mirror frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// A row index lies outside the grid.
    #[error("row {row} is outside a grid of {rows} rows")]
    RowOutOfRange {
        /// Offending index.
        row: u16,
        /// Rows in the grid.
        rows: u16,
    },
}

impl Frame {
    /// An empty frame of the given size.
    #[must_use]
    pub fn blank(size: Size) -> Self {
        Self {
            size,
            lines: vec![Line::default(); usize::from(size.rows)],
            ..Self::default()
        }
    }

    /// The visible text, one string per row, with trailing blanks removed.
    #[must_use]
    pub fn text(&self) -> Vec<String> {
        self.lines
            .iter()
            .map(|line| line.text().trim_end().to_owned())
            .collect()
    }

    /// Computes the update that turns `previous` into `next`.
    ///
    /// With no previous frame (first attach, or after a resync) the update
    /// carries every row and asks the receiver to reset.
    #[must_use]
    pub fn diff(previous: Option<&Self>, next: &Self, seq: u64) -> FrameUpdate {
        let mut update = FrameUpdate {
            seq,
            size: next.size,
            cursor: next.cursor,
            modes: next.modes,
            history: next.history,
            offset: next.offset,
            selection: next.selection.clone(),
            matches: next.matches.clone(),
            ..FrameUpdate::default()
        };

        let Some(previous) = previous.filter(|frame| frame.size == next.size) else {
            update.reset = true;
            update.rows = indexed(&next.lines)
                .map(|(row, line)| (row, line.clone()))
                .collect();
            update.palette = next
                .palette
                .iter()
                .map(|(&index, &rgb)| (index, Some(rgb)))
                .collect();
            return update;
        };

        update.scroll = detect_scroll(&previous.lines, &next.lines);
        let shift = isize::from(update.scroll);
        let blank = Line::default();
        for (row, line) in indexed(&next.lines) {
            let source = isize::try_from(row)
                .ok()
                .and_then(|row| usize::try_from(row + shift).ok());
            let old = source
                .and_then(|index| previous.lines.get(index))
                .unwrap_or(&blank);
            if old != line {
                update.rows.push((row, line.clone()));
            }
        }

        for (&index, &rgb) in &next.palette {
            if previous.palette.get(&index) != Some(&rgb) {
                update.palette.push((index, Some(rgb)));
            }
        }
        for &index in previous.palette.keys() {
            if !next.palette.contains_key(&index) {
                update.palette.push((index, None));
            }
        }
        update
    }

    /// Applies an update produced by [`Frame::diff`] against this frame.
    ///
    /// # Errors
    /// Fails without modifying rows if the update addresses a row outside the
    /// grid, which means sender and receiver disagree and need a resync.
    pub fn apply(&mut self, update: &FrameUpdate) -> Result<(), FrameError> {
        let rows = update.size.rows;
        if let Some(&(row, _)) = update.rows.iter().find(|(row, _)| *row >= rows) {
            return Err(FrameError::RowOutOfRange { row, rows });
        }

        if update.reset || update.size != self.size {
            self.lines.clear();
            self.palette.clear();
        }
        self.lines.resize(usize::from(rows), Line::default());
        self.size = update.size;

        scroll_lines(&mut self.lines, update.scroll);
        for (row, line) in &update.rows {
            self.lines[usize::from(*row)].clone_from(line);
        }

        self.cursor = update.cursor;
        self.modes = update.modes;
        self.history = update.history;
        self.offset = update.offset;
        self.selection.clone_from(&update.selection);
        self.matches.clone_from(&update.matches);
        for &(index, rgb) in &update.palette {
            match rgb {
                Some(rgb) => self.palette.insert(index, rgb),
                None => self.palette.remove(&index),
            };
        }
        Ok(())
    }
}

fn indexed(lines: &[Line]) -> impl Iterator<Item = (u16, &Line)> {
    (0u16..).zip(lines)
}

/// Moves rows by `scroll` positions, filling vacated rows with blanks.
fn scroll_lines(lines: &mut [Line], scroll: i16) {
    let len = lines.len();
    let by = usize::from(scroll.unsigned_abs()).min(len);
    if by == 0 {
        return;
    }
    if scroll > 0 {
        lines.rotate_left(by);
        lines[len - by..].fill(Line::default());
    } else {
        lines.rotate_right(by);
        lines[..by].fill(Line::default());
    }
}

/// Finds the vertical shift that explains most of the change between frames.
///
/// Output that scrolls is by far the most common large change. Reporting it as
/// a shift lets the update carry only the rows that are really new. Returns 0
/// unless a shift reuses at least half of the rows and beats leaving them in
/// place.
fn detect_scroll(previous: &[Line], next: &[Line]) -> i16 {
    let rows = next.len();
    if rows < 2 || previous.len() != rows {
        return 0;
    }
    let reused = |shift: isize| -> usize {
        next.iter()
            .enumerate()
            .filter(|(row, line)| {
                isize::try_from(*row)
                    .ok()
                    .and_then(|row| usize::try_from(row + shift).ok())
                    .and_then(|index| previous.get(index))
                    .is_some_and(|old| old == *line && !line.runs.is_empty())
            })
            .count()
    };

    let in_place = reused(0);
    let mut best = (0isize, in_place);
    let limit = isize::try_from(rows).unwrap_or(isize::MAX) - 1;
    for distance in 1..=limit {
        for shift in [distance, -distance] {
            let count = reused(shift);
            if count > best.1 {
                best = (shift, count);
            }
        }
    }
    if best.1 * 2 >= rows && best.1 > in_place {
        i16::try_from(best.0).unwrap_or(0)
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use proptest::prelude::*;

    use super::*;
    use crate::cbor;

    fn line(text: &str) -> Line {
        if text.is_empty() {
            return Line::default();
        }
        let cells = u16::try_from(text.chars().count()).unwrap();
        Line {
            runs: vec![Run {
                style: Style::default(),
                width: 1,
                cells,
                text: text.to_owned(),
            }],
            ..Line::default()
        }
    }

    fn frame(rows: &[&str]) -> Frame {
        let size = Size::new(20, u16::try_from(rows.len()).unwrap());
        Frame {
            lines: rows.iter().map(|text| line(text)).collect(),
            ..Frame::blank(size)
        }
    }

    #[test]
    fn line_text_pads_blank_runs_and_keeps_clusters_whole() {
        let line = Line {
            runs: vec![
                Run {
                    style: Style::default(),
                    width: 1,
                    cells: 2,
                    text: "ab".into(),
                },
                Run {
                    style: Style::default(),
                    width: 1,
                    cells: 3,
                    text: String::new(),
                },
                Run {
                    style: Style::default(),
                    width: 1,
                    cells: 1,
                    text: "e\u{301}".into(),
                },
                Run {
                    style: Style::default(),
                    width: 2,
                    cells: 2,
                    text: "日本".into(),
                },
            ],
            ..Line::default()
        };
        assert_eq!(line.text(), "ab   e\u{301}日本");
        assert_eq!(line.columns(), 10);
        let cols: Vec<u16> = line.cells().map(|cell| cell.col).collect();
        assert_eq!(cols, vec![0, 1, 2, 3, 4, 5, 6, 8]);
    }

    #[test]
    fn first_update_resets_and_carries_every_row() {
        let next = frame(&["one", "two"]);
        let update = Frame::diff(None, &next, 1);
        assert!(update.reset);
        assert_eq!(update.rows.len(), 2);

        let mut mirror = Frame::default();
        mirror.apply(&update).unwrap();
        assert_eq!(mirror, next);
    }

    #[test]
    fn unchanged_frame_produces_an_empty_update() {
        let current = frame(&["one", "two"]);
        let update = Frame::diff(Some(&current), &current, 2);
        assert!(!update.reset);
        assert_eq!(update.scroll, 0);
        assert_eq!(update.rows, Vec::new());
    }

    #[test]
    fn scrolling_output_sends_only_the_new_rows() {
        let previous = frame(&["l1", "l2", "l3", "l4", "l5", "l6"]);
        let next = frame(&["l3", "l4", "l5", "l6", "l7", "l8"]);
        let update = Frame::diff(Some(&previous), &next, 3);
        assert_eq!(update.scroll, 2);
        let changed: Vec<u16> = update.rows.iter().map(|(row, _)| *row).collect();
        assert_eq!(changed, vec![4, 5]);

        let mut mirror = previous;
        mirror.apply(&update).unwrap();
        assert_eq!(mirror, next);
    }

    #[test]
    fn scrolling_back_is_detected_as_a_downward_shift() {
        let previous = frame(&["l3", "l4", "l5", "l6"]);
        let next = frame(&["l2", "l3", "l4", "l5"]);
        let update = Frame::diff(Some(&previous), &next, 4);
        assert_eq!(update.scroll, -1);
        assert_eq!(update.rows.len(), 1);
    }

    #[test]
    fn resize_forces_a_reset() {
        let previous = frame(&["one", "two"]);
        let next = frame(&["one", "two", "three"]);
        assert!(Frame::diff(Some(&previous), &next, 5).reset);
    }

    #[test]
    fn palette_overrides_are_added_and_removed() {
        let mut previous = frame(&["x"]);
        previous.palette.insert(1, Rgb::new(1, 2, 3));
        let mut next = frame(&["x"]);
        next.palette.insert(PALETTE_BACKGROUND, Rgb::new(9, 9, 9));

        let update = Frame::diff(Some(&previous), &next, 6);
        assert_eq!(
            update.palette,
            vec![(PALETTE_BACKGROUND, Some(Rgb::new(9, 9, 9))), (1, None)]
        );
        let mut mirror = previous;
        mirror.apply(&update).unwrap();
        assert_eq!(mirror, next);
    }

    #[test]
    fn apply_rejects_rows_outside_the_grid() {
        let mut mirror = frame(&["one"]);
        let update = FrameUpdate {
            size: mirror.size,
            rows: vec![(4, Line::default())],
            ..FrameUpdate::default()
        };
        assert_eq!(
            mirror.apply(&update),
            Err(FrameError::RowOutOfRange { row: 4, rows: 1 })
        );
        assert_eq!(mirror, frame(&["one"]));
    }

    fn arb_line() -> impl Strategy<Value = Line> {
        // A small alphabet makes equal rows, and therefore scroll detection,
        // likely.
        prop::sample::select(vec!["", "a", "b", "ab", "prompt$ ", "x y z"]).prop_map(line)
    }

    fn arb_frame(rows: usize) -> impl Strategy<Value = Frame> {
        (
            prop::collection::vec(arb_line(), rows),
            0u16..20,
            any::<bool>(),
            prop::collection::btree_map(0u16..4, any::<(u8, u8, u8)>(), 0..3),
        )
            .prop_map(move |(lines, col, alt, palette)| Frame {
                lines,
                cursor: Cursor {
                    col,
                    ..Cursor::default()
                },
                modes: if alt {
                    Modes::ALT_SCREEN
                } else {
                    Modes::empty()
                },
                palette: palette
                    .into_iter()
                    .map(|(index, (r, g, b))| (index, Rgb::new(r, g, b)))
                    .collect(),
                ..Frame::blank(Size::new(20, u16::try_from(rows).unwrap()))
            })
    }

    proptest! {
        /// The contract everything else relies on: applying a diff to the old
        /// frame reproduces the new frame exactly, whatever the two frames are.
        #[test]
        fn apply_inverts_diff(
            (previous, next) in (1usize..12).prop_flat_map(|rows| (arb_frame(rows), arb_frame(rows))),
        ) {
            let update = Frame::diff(Some(&previous), &next, 7);
            let mut mirror = previous;
            mirror.apply(&update).unwrap();
            prop_assert_eq!(mirror, next);
        }

        #[test]
        fn apply_inverts_diff_across_sizes(previous in arb_frame(5), next in arb_frame(8)) {
            let update = Frame::diff(Some(&previous), &next, 8);
            let mut mirror = previous;
            mirror.apply(&update).unwrap();
            prop_assert_eq!(mirror, next);
        }

        #[test]
        fn updates_survive_the_wire(previous in arb_frame(6), next in arb_frame(6)) {
            let update = Frame::diff(Some(&previous), &next, 9);
            let bytes = cbor::to_vec(&update).unwrap();
            let read = |bytes: &[u8]| cbor::from_slice::<FrameUpdate>(bytes).unwrap();
            prop_assert_eq!(read(&bytes), Some(update.clone()));
            // A newer server may say more. What it says in ways this build
            // does not know must never cost the pane its picture.
            for newer in cbor::future::with_new_fields(&bytes) {
                prop_assert_eq!(read(&newer), Some(update.clone()));
            }
            for newer in cbor::future::with_new_variants(&bytes) {
                prop_assert!(read(&newer).is_some());
            }
        }
    }
}
