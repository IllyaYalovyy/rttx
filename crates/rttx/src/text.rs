//! Shaped text for panes.
//!
//! A row of a pane becomes one piece of shaped text wherever the font puts
//! every character exactly on its cell, which is nearly always. Where a
//! glyph is wider or narrower than its cell (a character missing from the
//! font, drawn with another one), the row is cut there, so that whatever
//! that glyph does it cannot push the cells after it out of place.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError};

use cosmic::iced::advanced::graphics::text::cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, Style, Weight, Wrap,
};
use cosmic::iced::advanced::graphics::text::font_system;
use rttx_proto::screen::{CursorShape, Frame, Line, Rgb};

use crate::paint::{Colors, Paint, paint};

/// How much taller a row is than the font's size.
const LINE_HEIGHT: f32 = 1.25;
/// How far from its cell a glyph may start, in pixels, and still be in place.
const TOLERANCE: f32 = 0.5;

/// The font of the panes, and the size of the cell it gives.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Typeface {
    family: String,
    size: f32,
    /// Width of a cell in pixels.
    pub(crate) cell_width: f32,
    /// Height of a cell in pixels.
    pub(crate) cell_height: f32,
}

impl Typeface {
    /// Measures the font. `monospace` as the family means the system's
    /// default fixed-width font.
    pub(crate) fn new(family: &str, size: f32) -> Self {
        let mut typeface = Self {
            family: family.to_owned(),
            size,
            cell_width: (size * 0.6).ceil(),
            cell_height: (size * LINE_HEIGHT).ceil(),
        };
        with_fonts(|fonts| {
            let mut buffer = Buffer::new(fonts, typeface.metrics());
            buffer.set_wrap(Wrap::None);
            let attrs = Attrs::new().family(typeface.family());
            buffer.set_text("M", &attrs, Shaping::Advanced, None);
            buffer.shape_until_scroll(fonts, true);
            let advance = buffer
                .layout_runs()
                .next()
                .and_then(|run| run.glyphs.first().map(|glyph| glyph.w));
            if let Some(advance) = advance.filter(|advance| *advance >= 1.0) {
                typeface.cell_width = advance;
            }
        });
        typeface
    }

    fn metrics(&self) -> Metrics {
        Metrics::new(self.size, self.cell_height)
    }

    fn family(&self) -> Family<'_> {
        if self.family.eq_ignore_ascii_case("monospace") {
            Family::Monospace
        } else {
            Family::Name(&self.family)
        }
    }
}

/// Runs `work` with the font system the renderer uses.
fn with_fonts<T>(work: impl FnOnce(&mut FontSystem) -> T) -> T {
    let mut fonts = font_system()
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    work(fonts.raw())
}

/// A stretch of a row that is drawn as one piece of text.
#[derive(Debug)]
pub(crate) struct Segment {
    /// The column it starts at.
    pub(crate) column: u16,
    /// The text, shaped.
    pub(crate) buffer: Arc<Buffer>,
}

/// The text of one row.
pub(crate) type Row = Vec<Segment>;

/// One cell's worth of text.
struct Piece<'a> {
    column: u16,
    text: &'a str,
    paint: Paint,
}

/// Everything shaped text depends on besides the rows themselves.
#[derive(Debug, PartialEq)]
struct Look {
    typeface: Typeface,
    changed: Vec<(u16, Rgb)>,
    palette: rttx_proto::screen::Palette,
    dim_factor: f32,
}

/// The shaped text of a pane, kept up with its frames.
#[derive(Debug, Default)]
pub(crate) struct Shaped {
    rows: Vec<Arc<Row>>,
    /// The character under a block cursor, in the colour that shows on it.
    cursor: Option<Segment>,
    /// Rows by their content: most rows of a frame were in the one before,
    /// if elsewhere.
    known: HashMap<Line, Arc<Row>>,
    /// The frame `rows` were shaped for.
    revision: Option<u64>,
    /// What `known` was shaped with.
    look: Option<Look>,
}

impl Shaped {
    /// The rows from top to bottom.
    pub(crate) fn rows(&self) -> &[Arc<Row>] {
        &self.rows
    }

    /// The text to draw on top of a block cursor.
    pub(crate) const fn cursor(&self) -> Option<&Segment> {
        self.cursor.as_ref()
    }

    /// Brings the text up to date with a frame. `revision` tells frames
    /// apart: nothing is done for one that was seen before.
    pub(crate) fn update(
        &mut self,
        frame: &Frame,
        revision: u64,
        colors: &Colors<'_>,
        typeface: &Typeface,
    ) {
        let look = Look {
            typeface: typeface.clone(),
            changed: colors
                .changed
                .iter()
                .map(|(index, color)| (*index, *color))
                .collect(),
            palette: colors.scheme.palette,
            dim_factor: colors.scheme.dim_factor,
        };
        if self.look.as_ref() != Some(&look) {
            self.known.clear();
            self.look = Some(look);
        } else if self.revision == Some(revision) {
            return;
        }
        self.revision = Some(revision);

        with_fonts(|fonts| {
            let mut known = HashMap::with_capacity(frame.lines.len());
            self.rows.clear();
            for line in &frame.lines {
                let row = known
                    .get(line)
                    .or_else(|| self.known.get(line))
                    .cloned()
                    .unwrap_or_else(|| Arc::new(shape_row(line, colors, typeface, fonts)));
                known.insert(line.clone(), Arc::clone(&row));
                self.rows.push(row);
            }
            self.known = known;
            self.cursor = cursor_text(frame, colors, typeface, fonts);
        });
    }
}

/// The cells of a row that have something to draw.
fn pieces<'a>(line: &'a Line, colors: &Colors<'_>) -> Vec<Piece<'a>> {
    let mut pieces: Vec<Piece<'a>> = line
        .cells()
        .map(|cell| {
            let paint = paint(cell.style, colors);
            let text = if cell.text.is_empty() || paint.hidden {
                " "
            } else {
                cell.text
            };
            Piece {
                column: cell.col,
                text,
                paint,
            }
        })
        .collect();
    while pieces.last().is_some_and(|piece| piece.text == " ") {
        pieces.pop();
    }
    pieces
}

fn shape_row(line: &Line, colors: &Colors<'_>, typeface: &Typeface, fonts: &mut FontSystem) -> Row {
    let pieces = pieces(line, colors);
    let mut row = Vec::new();
    let mut rest = pieces.as_slice();
    while let Some(first) = rest.first() {
        let buffer = shape(rest, typeface, fonts);
        // The glyph before the first one out of place is the one that is
        // not as wide as its cell. It gets a piece to itself.
        let Some(culprit) = first_out_of_place(&buffer, rest, typeface).map(|index| index - 1)
        else {
            row.push(Segment {
                column: first.column,
                buffer: Arc::new(buffer),
            });
            break;
        };
        let (before, from_culprit) = rest.split_at(culprit);
        if let Some(first) = before.first() {
            let buffer = shape(before, typeface, fonts);
            row.push(Segment {
                column: first.column,
                buffer: Arc::new(buffer),
            });
        }
        let (alone, after) = from_culprit.split_at(1);
        let buffer = shape(alone, typeface, fonts);
        row.push(Segment {
            column: alone[0].column,
            buffer: Arc::new(buffer),
        });
        rest = after;
    }
    row
}

/// Shapes consecutive cells as one piece of text.
fn shape(pieces: &[Piece<'_>], typeface: &Typeface, fonts: &mut FontSystem) -> Buffer {
    let default = Attrs::new().family(typeface.family());
    let spans = pieces.iter().map(|piece| {
        let Rgb { r, g, b } = piece.paint.foreground;
        let mut attrs = default.clone().color(Color::rgb(r, g, b));
        if piece.paint.bold {
            attrs = attrs.weight(Weight::BOLD);
        }
        if piece.paint.italic {
            attrs = attrs.style(Style::Italic);
        }
        (piece.text, attrs)
    });
    let mut buffer = Buffer::new(fonts, typeface.metrics());
    buffer.set_wrap(Wrap::None);
    buffer.set_monospace_width(Some(typeface.cell_width));
    buffer.set_size(None, Some(typeface.cell_height));
    buffer.set_rich_text(spans, &default, Shaping::Advanced, None);
    buffer.shape_until_scroll(fonts, true);
    buffer
}

/// The first cell whose text does not start where the cell does, if any.
/// Never the first cell of all.
fn first_out_of_place(buffer: &Buffer, pieces: &[Piece<'_>], typeface: &Typeface) -> Option<usize> {
    let first_column = pieces.first()?.column;
    let mut starts = Vec::with_capacity(pieces.len());
    let mut offset = 0;
    for piece in pieces {
        starts.push(offset);
        offset += piece.text.len();
    }
    // Where the text of each cell begins: its leftmost glyph.
    let mut left = vec![f32::INFINITY; pieces.len()];
    for run in buffer.layout_runs() {
        for glyph in run.glyphs {
            let index = starts
                .partition_point(|start| *start <= glyph.start)
                .saturating_sub(1);
            if let Some(left) = left.get_mut(index) {
                *left = left.min(glyph.x);
            }
        }
    }
    pieces
        .iter()
        .zip(left)
        .skip(1)
        .position(|(piece, left)| {
            let expected = f32::from(piece.column - first_column) * typeface.cell_width;
            // A cell without a glyph of its own is part of a ligature.
            left.is_finite() && (left - expected).abs() > TOLERANCE
        })
        .map(|index| index + 1)
}

/// The character under a block cursor, in the pane's background colour.
fn cursor_text(
    frame: &Frame,
    colors: &Colors<'_>,
    typeface: &Typeface,
    fonts: &mut FontSystem,
) -> Option<Segment> {
    if frame.cursor.shape != CursorShape::Block || frame.offset != 0 {
        return None;
    }
    let line = frame.lines.get(usize::from(frame.cursor.row))?;
    let cell = line
        .cells()
        .find(|cell| (cell.col..cell.col + u16::from(cell.width)).contains(&frame.cursor.col))?;
    if cell.text.is_empty() {
        return None;
    }
    let mut paint = paint(cell.style, colors);
    paint.foreground = colors.background();
    let piece = Piece {
        column: cell.col,
        text: cell.text,
        paint,
    };
    let buffer = shape(std::slice::from_ref(&piece), typeface, fonts);
    Some(Segment {
        column: piece.column,
        buffer: Arc::new(buffer),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use pretty_assertions::assert_eq;
    use rttx_model::colors::nightfall;
    use rttx_proto::screen::{Cursor, Run, Size};

    use super::*;

    fn line(text: &str) -> Line {
        let cells = u16::try_from(text.chars().count()).unwrap();
        Line {
            runs: vec![Run {
                width: 1,
                cells,
                text: text.to_owned(),
                ..Run::default()
            }],
            ..Line::default()
        }
    }

    fn shaped(frame: &Frame) -> Shaped {
        let scheme = nightfall();
        let changed = BTreeMap::new();
        let colors = Colors {
            scheme: &scheme,
            changed: &changed,
        };
        let mut shaped = Shaped::default();
        shaped.update(frame, 1, &colors, &Typeface::new("monospace", 14.0));
        shaped
    }

    #[test]
    fn the_cell_is_measured_from_the_font() {
        let typeface = Typeface::new("monospace", 14.0);
        assert!(
            typeface.cell_width >= 5.0 && typeface.cell_width <= 14.0,
            "{typeface:?}"
        );
        assert!((typeface.cell_height - 18.0).abs() < f32::EPSILON);
        let larger = Typeface::new("monospace", 28.0);
        assert!(larger.cell_width > typeface.cell_width);
    }

    #[test]
    fn a_plain_row_is_one_piece_of_text_and_a_blank_one_none() {
        let mut frame = Frame::blank(Size::new(20, 3));
        frame.lines[0] = line("ls -la /tmp");
        let shaped = shaped(&frame);
        assert_eq!(shaped.rows().len(), 3);
        assert_eq!(shaped.rows()[0].len(), 1);
        assert_eq!(shaped.rows()[0][0].column, 0);
        assert!(shaped.rows()[1].is_empty());
    }

    #[test]
    fn every_glyph_of_a_piece_starts_on_its_cell() {
        // Letters, wide characters, an accent on its own and symbols that
        // fonts for code tend not to have.
        let mut frame = Frame::blank(Size::new(40, 1));
        frame.lines[0] = Line {
            runs: vec![
                Run {
                    width: 1,
                    cells: 3,
                    text: "ab ".to_owned(),
                    ..Run::default()
                },
                Run {
                    width: 2,
                    cells: 2,
                    text: "日本".to_owned(),
                    ..Run::default()
                },
                Run {
                    width: 1,
                    cells: 1,
                    text: "e\u{301}".to_owned(),
                    ..Run::default()
                },
                Run {
                    width: 1,
                    cells: 4,
                    text: "→⚙x─".to_owned(),
                    ..Run::default()
                },
            ],
            ..Line::default()
        };
        let typeface = Typeface::new("monospace", 14.0);
        let shaped = shaped(&frame);
        let scheme = nightfall();
        let changed = BTreeMap::new();
        let colors = Colors {
            scheme: &scheme,
            changed: &changed,
        };
        let pieces = pieces(&frame.lines[0], &colors);

        let row = &shaped.rows()[0];
        assert!(!row.is_empty());
        for (index, segment) in row.iter().enumerate() {
            let end = row.get(index + 1).map_or(u16::MAX, |next| next.column);
            let covered: Vec<&Piece<'_>> = pieces
                .iter()
                .filter(|piece| piece.column >= segment.column && piece.column < end)
                .collect();
            let owned: Vec<Piece<'_>> = covered
                .iter()
                .map(|piece| Piece {
                    column: piece.column,
                    text: piece.text,
                    paint: piece.paint,
                })
                .collect();
            if owned.len() > 1 {
                assert_eq!(first_out_of_place(&segment.buffer, &owned, &typeface), None);
            }
        }
    }

    #[test]
    fn rows_that_stay_are_not_shaped_again() {
        let mut frame = Frame::blank(Size::new(20, 3));
        frame.lines[0] = line("one");
        frame.lines[1] = line("two");
        let scheme = nightfall();
        let changed = BTreeMap::new();
        let colors = Colors {
            scheme: &scheme,
            changed: &changed,
        };
        let typeface = Typeface::new("monospace", 14.0);
        let mut shaped = Shaped::default();
        shaped.update(&frame, 1, &colors, &typeface);
        let before = Arc::clone(&shaped.rows()[1]);

        // The screen scrolls by one row.
        frame.lines = vec![line("two"), line("three"), Line::default()];
        shaped.update(&frame, 2, &colors, &typeface);
        assert!(Arc::ptr_eq(&before, &shaped.rows()[0]));

        // The desktop can change ANSI colours without changing the scheme name.
        let mut updated = scheme.clone();
        updated.palette.ansi.swap(1, 2);
        let recoloured = Colors {
            scheme: &updated,
            ..colors
        };
        shaped.update(&frame, 2, &recoloured, &typeface);
        assert!(!Arc::ptr_eq(&before, &shaped.rows()[0]));
        let before = Arc::clone(&shaped.rows()[0]);

        // Another font shapes everything anew.
        shaped.update(&frame, 2, &recoloured, &Typeface::new("monospace", 20.0));
        assert!(!Arc::ptr_eq(&before, &shaped.rows()[0]));
    }

    #[test]
    fn a_block_cursor_on_a_character_gets_that_character_to_draw_over_it() {
        let mut frame = Frame::blank(Size::new(20, 2));
        frame.lines[0] = line("abc");
        frame.cursor = Cursor {
            col: 1,
            row: 0,
            ..Cursor::default()
        };
        assert_eq!(
            shaped(&frame).cursor().map(|segment| segment.column),
            Some(1)
        );

        frame.cursor.col = 10;
        assert!(shaped(&frame).cursor().is_none(), "nothing under it");
        frame.cursor = Cursor {
            col: 1,
            row: 0,
            shape: CursorShape::Beam,
            blinking: false,
        };
        assert!(shaped(&frame).cursor().is_none(), "a beam covers nothing");
    }
}
