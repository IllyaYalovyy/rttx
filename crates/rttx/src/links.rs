//! Finding the link under the pointer.

use rttx_proto::screen::Line;

/// What a link may start with.
const SCHEMES: [&str; 5] = ["https://", "http://", "file://", "ftp://", "mailto:"];
/// Characters that end a link when they come last: they belong to the
/// sentence around it far more often than to the link.
const TRAILING: [char; 9] = ['.', ',', ';', ':', '!', '?', '\'', '"', ')'];

/// The link at a column of a row: the target of a hyperlink the program
/// declared, or an address written out in the text.
pub(crate) fn link_at(line: &Line, column: u16) -> Option<String> {
    let cell = line.cells().find(|cell| {
        (cell.col..cell.col.saturating_add(u16::from(cell.width))).contains(&column)
    })?;
    if let Some(target) = line.link(cell.style) {
        return Some(target.to_owned());
    }
    // One character per column, so that columns index the text.
    let text: Vec<char> = line
        .cells()
        .flat_map(|cell| {
            let ch = cell.text.chars().next().unwrap_or(' ');
            std::iter::repeat_n(ch, usize::from(cell.width))
        })
        .collect();
    written_out(&text, usize::from(column))
}

fn written_out(text: &[char], column: usize) -> Option<String> {
    let ends_word =
        |ch: &char| ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '`' | '│' | '|');
    if text.get(column).is_none_or(ends_word) {
        return None;
    }
    let start = text[..column]
        .iter()
        .rposition(ends_word)
        .map_or(0, |index| index + 1);
    let end = text[column..]
        .iter()
        .position(ends_word)
        .map_or(text.len(), |index| column + index);
    let word: String = text[start..end].iter().collect();

    // The address may be wrapped in brackets or follow other text closely.
    let from = SCHEMES
        .iter()
        .filter_map(|scheme| word.find(scheme))
        .min()?;
    let mut link = &word[from..];
    while let Some(shorter) = link.strip_suffix(TRAILING) {
        // A closing bracket stays when the link has the opening one.
        if link.ends_with(')') && link.matches('(').count() >= link.matches(')').count() {
            break;
        }
        link = shorter;
    }
    let pointed_at = column >= start + word[..from].chars().count()
        && column < start + word[..from].chars().count() + link.chars().count();
    let has_more_than_a_scheme = SCHEMES.iter().all(|scheme| link != *scheme);
    (pointed_at && has_more_than_a_scheme).then(|| link.to_owned())
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use rttx_proto::screen::{Run, Style};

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

    fn at(text: &str, pointed: &str) -> Option<String> {
        let column = text
            .find(pointed)
            .map(|index| text[..index].chars().count())
            .unwrap();
        link_at(&line(text), u16::try_from(column).unwrap())
    }

    #[test]
    fn an_address_in_the_text_is_a_link_wherever_it_is_pointed_at() {
        let text = "see https://example.com/a?b=1#c for more";
        assert_eq!(
            at(text, "https").as_deref(),
            Some("https://example.com/a?b=1#c")
        );
        assert_eq!(
            at(text, "b=1").as_deref(),
            Some("https://example.com/a?b=1#c")
        );
        assert_eq!(at(text, "see"), None);
        assert_eq!(at(text, " for"), None);
    }

    #[test]
    fn punctuation_around_an_address_is_not_part_of_it() {
        assert_eq!(
            at("(https://example.com/x).", "example").as_deref(),
            Some("https://example.com/x")
        );
        assert_eq!(
            at("at http://a.io/b, then", "a.io").as_deref(),
            Some("http://a.io/b")
        );
        assert_eq!(
            at("https://en.wikipedia.org/wiki/Rust_(language) ok", "wiki/").as_deref(),
            Some("https://en.wikipedia.org/wiki/Rust_(language)")
        );
        assert_eq!(
            at("\"https://example.com\"", "example").as_deref(),
            Some("https://example.com")
        );
    }

    #[test]
    fn text_before_the_address_in_the_same_word_is_not_a_link() {
        let text = "url=https://example.com";
        assert_eq!(at(text, "example").as_deref(), Some("https://example.com"));
        assert_eq!(at(text, "url"), None);
    }

    #[test]
    fn a_scheme_alone_or_an_ordinary_word_is_no_link() {
        assert_eq!(at("https:// nothing", "https"), None);
        assert_eq!(at("just words", "words"), None);
        assert_eq!(link_at(&line("short"), 40), None);
    }

    #[test]
    fn a_declared_hyperlink_wins_over_what_the_text_says() {
        let linked = Style {
            link: Some(0),
            ..Style::default()
        };
        let row = Line {
            runs: vec![
                Run {
                    width: 1,
                    cells: 5,
                    text: "docs ".to_owned(),
                    ..Run::default()
                },
                Run {
                    style: linked,
                    width: 1,
                    cells: 4,
                    text: "here".to_owned(),
                },
            ],
            links: vec!["https://example.com/docs".to_owned()],
            wrapped: false,
        };
        assert_eq!(
            link_at(&row, 6).as_deref(),
            Some("https://example.com/docs")
        );
        assert_eq!(link_at(&row, 1), None);
    }

    #[test]
    fn columns_count_wide_characters_twice() {
        let row = Line {
            runs: vec![
                Run {
                    width: 2,
                    cells: 2,
                    text: "日本".to_owned(),
                    ..Run::default()
                },
                Run {
                    width: 1,
                    cells: 20,
                    text: " https://example.com".to_owned(),
                    ..Run::default()
                },
            ],
            ..Line::default()
        };
        assert_eq!(link_at(&row, 5).as_deref(), Some("https://example.com"));
        assert_eq!(link_at(&row, 3), None);
    }
}
