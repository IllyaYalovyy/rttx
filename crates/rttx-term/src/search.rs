//! Searching the screen and scrollback.

use std::cell::RefCell;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Boundary, Column, Direction, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::search::{RegexIter, RegexSearch};
use rttx_proto::message::SearchQuery;
use rttx_proto::screen::Span;

use crate::emulator::{Emulator, EventSink};
use crate::render;

/// How far outside the screen a match may begin or end and still be
/// highlighted. Bounds the work done per frame on very long wrapped lines.
const MAX_OVERHANG: i32 = 100;

/// The search pattern cannot be compiled.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid search pattern: {0}")]
pub struct InvalidPattern(String);

/// A search in progress.
pub(crate) struct Search {
    pattern: String,
    /// Compiled pattern. Matching fills caches inside it, also when a frame
    /// is rendered from a shared reference.
    regex: RefCell<RegexSearch>,
}

impl Search {
    fn new(query: &SearchQuery) -> Result<Self, InvalidPattern> {
        let pattern = pattern(query);
        let regex =
            RegexSearch::new(&pattern).map_err(|error| InvalidPattern(error.to_string()))?;
        Ok(Self {
            pattern,
            regex: RefCell::new(regex),
        })
    }

    /// Matches touching the visible rows, as highlight spans.
    pub(crate) fn visible(&self, term: &Term<EventSink>) -> Vec<Span> {
        let rows = term.screen_lines();
        let offset = term.grid().display_offset();
        let top = render::viewport_line(0, offset);
        let bottom = render::viewport_line(rows.saturating_sub(1), offset);

        // A match can start on a row above the screen when the line wraps.
        let mut start = term.line_search_left(Point::new(top, Column(0)));
        if start.line < top - MAX_OVERHANG {
            start = Point::new(top - MAX_OVERHANG, Column(0));
        }
        let mut end = term.line_search_right(Point::new(bottom, term.last_column()));
        if end.line > bottom + MAX_OVERHANG {
            end = Point::new(bottom + MAX_OVERHANG, term.last_column());
        }

        let mut regex = self.regex.borrow_mut();
        let mut spans: Vec<Span> = Vec::new();
        for found in RegexIter::new(start, end, Direction::Right, term, &mut regex) {
            if found.start().line > bottom {
                break;
            }
            let range = SelectionRange::new(*found.start(), *found.end(), false);
            for span in render::spans(&range, offset, rows, term.columns()) {
                // Matches that touch are drawn as one highlight.
                match spans.last_mut() {
                    Some(last) if last.row == span.row && last.end >= span.start => {
                        last.end = last.end.max(span.end);
                    }
                    _ => spans.push(span),
                }
            }
        }
        spans
    }
}

/// The regular expression for a query, with its case rule made explicit so
/// the engine does not guess it from the pattern's letters.
fn pattern(query: &SearchQuery) -> String {
    let body = if query.regex {
        query.pattern.clone()
    } else {
        escape(&query.pattern)
    };
    let case = if query.case_sensitive { "-i" } else { "i" };
    format!("(?{case}:{body})")
}

/// Escapes every character that has a meaning in a regular expression.
fn escape(literal: &str) -> String {
    let mut escaped = String::with_capacity(literal.len());
    for ch in literal.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(ch) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

impl Emulator {
    /// Finds the next occurrence of `query`, or ends the search with `None`.
    ///
    /// The search continues from the selection, or from the edge of the
    /// screen when nothing is selected, and wraps around. The occurrence found
    /// becomes the selection and is scrolled into view; every occurrence on
    /// screen is reported in [`Frame::matches`](rttx_proto::screen::Frame)
    /// until the search ends. Returns whether anything was found.
    ///
    /// # Errors
    ///
    /// The pattern is not a valid regular expression. The previous search, if
    /// any, stays in effect.
    pub fn search(&mut self, query: Option<&SearchQuery>) -> Result<bool, InvalidPattern> {
        let Some(query) = query.filter(|query| !query.pattern.is_empty()) else {
            self.search = None;
            return Ok(false);
        };
        if self
            .search
            .as_ref()
            .is_none_or(|search| search.pattern != pattern(query))
        {
            self.search = Some(Search::new(query)?);
        }
        let Some(search) = &self.search else {
            return Ok(false);
        };

        let term = &self.term;
        let selected = term
            .selection
            .as_ref()
            .and_then(|selection| selection.to_range(term));
        let offset = term.grid().display_offset();
        let (direction, origin) = if query.backwards {
            let origin = selected.map_or_else(
                || {
                    let bottom = render::viewport_line(term.screen_lines() - 1, offset);
                    Point::new(bottom, term.last_column())
                },
                |range| range.start.sub(term, Boundary::None, 1),
            );
            (Direction::Left, origin)
        } else {
            let origin = selected.map_or_else(
                || Point::new(render::viewport_line(0, offset), Column(0)),
                |range| range.end.add(term, Boundary::None, 1),
            );
            (Direction::Right, origin)
        };

        let found = term.search_next(
            &mut search.regex.borrow_mut(),
            origin,
            direction,
            Side::Left,
            None,
        );
        let Some(found) = found else { return Ok(false) };

        let mut selection = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        selection.update(*found.end(), Side::Right);
        self.term.selection = Some(selection);
        self.term.scroll_to_point(*found.start());
        Ok(true)
    }
}

impl std::fmt::Debug for Search {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Search")
            .field("pattern", &self.pattern)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_patterns_lose_their_regex_meaning() {
        assert_eq!(escape("a.b*(c)"), r"a\.b\*\(c\)");
        assert_eq!(escape("plain text"), "plain text");
    }

    #[test]
    fn case_rule_is_explicit() {
        let query = |case_sensitive, regex| SearchQuery {
            pattern: "a+".to_owned(),
            regex,
            case_sensitive,
            backwards: false,
        };
        assert_eq!(pattern(&query(false, true)), "(?i:a+)");
        assert_eq!(pattern(&query(true, false)), r"(?-i:a\+)");
    }
}
