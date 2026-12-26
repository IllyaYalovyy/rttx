//! From the styles a server sends to the colours that are drawn.

use std::collections::BTreeMap;

use rttx_model::colors::{self, Scheme};
use rttx_proto::screen::{
    Attrs, Color, PALETTE_BACKGROUND, PALETTE_CURSOR, PALETTE_FOREGROUND, Rgb, Style,
};

/// The colours of a pane: the scheme, and what the program in the pane
/// changed about it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Colors<'a> {
    /// The colour scheme in use.
    pub(crate) scheme: &'a Scheme,
    /// Colours the program set, by palette index.
    pub(crate) changed: &'a BTreeMap<u16, Rgb>,
}

impl Colors<'_> {
    fn entry(&self, index: u16, otherwise: Rgb) -> Rgb {
        self.changed.get(&index).copied().unwrap_or(otherwise)
    }

    /// Colour of text that has none of its own.
    pub(crate) fn foreground(&self) -> Rgb {
        self.entry(PALETTE_FOREGROUND, self.scheme.palette.foreground)
    }

    /// Colour behind text that has no background of its own.
    pub(crate) fn background(&self) -> Rgb {
        self.entry(PALETTE_BACKGROUND, self.scheme.palette.background)
    }

    /// Colour of the cursor.
    pub(crate) fn cursor(&self) -> Rgb {
        self.entry(PALETTE_CURSOR, self.scheme.palette.cursor)
    }

    fn resolve(&self, color: Color, default: Rgb) -> Rgb {
        match color {
            Color::Default => default,
            Color::Indexed(index) => self.entry(
                u16::from(index),
                colors::resolve(index, &self.scheme.palette),
            ),
            Color::Rgb(rgb) => rgb,
        }
    }
}

/// The line under text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Underline {
    /// One straight line.
    Single,
    /// Two straight lines.
    Double,
    /// A wavy line.
    Curly,
    /// A line of dots.
    Dotted,
    /// A line of dashes.
    Dashed,
}

/// How the cells of a run are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Paint {
    /// Colour of the text.
    pub(crate) foreground: Rgb,
    /// Colour behind the text, when it is not the pane's background.
    pub(crate) background: Option<Rgb>,
    /// Heavier letters.
    pub(crate) bold: bool,
    /// Slanted letters.
    pub(crate) italic: bool,
    /// The line under the text and its colour.
    pub(crate) underline: Option<(Underline, Rgb)>,
    /// A line through the text.
    pub(crate) strike: bool,
    /// The text is not drawn.
    pub(crate) hidden: bool,
}

/// Works out how a style is drawn with the given colours.
pub(crate) fn paint(style: &Style, colors: &Colors<'_>) -> Paint {
    let default_background = colors.background();
    let mut foreground = colors.resolve(style.fg, colors.foreground());
    let mut background = colors.resolve(style.bg, default_background);
    if style.attrs.contains(Attrs::INVERSE) {
        std::mem::swap(&mut foreground, &mut background);
    }
    if style.attrs.contains(Attrs::DIM) {
        foreground = mix(foreground, background, colors.scheme.dim_factor);
    }
    let kind = [
        (Attrs::UNDERCURL, Underline::Curly),
        (Attrs::DOUBLE_UNDERLINE, Underline::Double),
        (Attrs::DOTTED_UNDERLINE, Underline::Dotted),
        (Attrs::DASHED_UNDERLINE, Underline::Dashed),
        (Attrs::UNDERLINE, Underline::Single),
    ]
    .into_iter()
    .find(|(attr, _)| style.attrs.contains(*attr))
    .map(|(_, kind)| kind)
    // A link is underlined even when its program does not do so.
    .or_else(|| style.link.map(|_| Underline::Dotted));
    let underline_color = style
        .underline
        .map_or(foreground, |color| colors.resolve(color, foreground));
    Paint {
        foreground,
        background: (background != default_background).then_some(background),
        bold: style.attrs.contains(Attrs::BOLD),
        italic: style.attrs.contains(Attrs::ITALIC),
        underline: kind.map(|kind| (kind, underline_color)),
        strike: style.attrs.contains(Attrs::STRIKE),
        hidden: style.attrs.contains(Attrs::HIDDEN),
    }
}

/// `color` with `share` of itself and the rest of `other`.
pub(crate) fn mix(color: Rgb, other: Rgb, share: f32) -> Rgb {
    let share = share.clamp(0.0, 1.0);
    let channel = |a: u8, b: u8| {
        let mixed = f32::from(a).mul_add(share, f32::from(b) * (1.0 - share));
        // Within 0..=255 by construction.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "see above"
        )]
        let mixed = mixed.round() as u8;
        mixed
    };
    Rgb::new(
        channel(color.r, other.r),
        channel(color.g, other.g),
        channel(color.b, other.b),
    )
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use rttx_model::colors::nightfall;

    use super::*;

    fn painted(style: &Style, changed: &BTreeMap<u16, Rgb>) -> Paint {
        let scheme = nightfall();
        paint(
            style,
            &Colors {
                scheme: &scheme,
                changed,
            },
        )
    }

    #[test]
    fn plain_text_has_the_schemes_colours_and_no_background_of_its_own() {
        let paint = painted(&Style::default(), &BTreeMap::new());
        assert_eq!(paint.foreground, nightfall().palette.foreground);
        assert_eq!(paint.background, None);
        assert!(!paint.bold && !paint.italic && !paint.strike && !paint.hidden);
        assert_eq!(paint.underline, None);
    }

    #[test]
    fn colours_come_from_the_palette_the_cube_or_the_style_itself() {
        let scheme = nightfall();
        let style = Style {
            fg: Color::Indexed(1),
            bg: Color::Rgb(Rgb::new(1, 2, 3)),
            ..Style::default()
        };
        let paint = painted(&style, &BTreeMap::new());
        assert_eq!(paint.foreground, scheme.palette.ansi[1]);
        assert_eq!(paint.background, Some(Rgb::new(1, 2, 3)));

        let cube = Style {
            fg: Color::Indexed(196),
            ..Style::default()
        };
        assert_eq!(
            painted(&cube, &BTreeMap::new()).foreground,
            Rgb::new(255, 0, 0)
        );
    }

    #[test]
    fn colours_the_program_changed_replace_the_schemes() {
        let changed = BTreeMap::from([
            (1, Rgb::new(9, 9, 9)),
            (PALETTE_FOREGROUND, Rgb::new(7, 7, 7)),
            (PALETTE_BACKGROUND, Rgb::new(5, 5, 5)),
        ]);
        let red = Style {
            fg: Color::Indexed(1),
            ..Style::default()
        };
        assert_eq!(painted(&red, &changed).foreground, Rgb::new(9, 9, 9));
        assert_eq!(
            painted(&Style::default(), &changed).foreground,
            Rgb::new(7, 7, 7)
        );

        // A background equal to the pane's is not painted over it again.
        let same = Style {
            bg: Color::Rgb(Rgb::new(5, 5, 5)),
            ..Style::default()
        };
        assert_eq!(painted(&same, &changed).background, None);
    }

    #[test]
    fn inverse_swaps_the_colours_and_paints_the_background() {
        let scheme = nightfall();
        let style = Style {
            attrs: Attrs::INVERSE,
            ..Style::default()
        };
        let paint = painted(&style, &BTreeMap::new());
        assert_eq!(paint.foreground, scheme.palette.background);
        assert_eq!(paint.background, Some(scheme.palette.foreground));
    }

    #[test]
    fn dim_text_moves_towards_the_background() {
        let style = Style {
            fg: Color::Rgb(Rgb::new(200, 100, 0)),
            bg: Color::Rgb(Rgb::new(0, 0, 0)),
            attrs: Attrs::DIM,
            ..Style::default()
        };
        let share = nightfall().dim_factor;
        assert_eq!(
            painted(&style, &BTreeMap::new()).foreground,
            mix(Rgb::new(200, 100, 0), Rgb::new(0, 0, 0), share)
        );
        assert_eq!(
            mix(Rgb::new(200, 100, 0), Rgb::new(0, 0, 0), 0.5),
            Rgb::new(100, 50, 0)
        );
    }

    #[test]
    fn the_underline_has_a_kind_and_a_colour_of_its_own_or_the_texts() {
        let curly = Style {
            fg: Color::Indexed(2),
            attrs: Attrs::UNDERCURL | Attrs::UNDERLINE,
            underline: Some(Color::Indexed(1)),
            ..Style::default()
        };
        let scheme = nightfall();
        assert_eq!(
            painted(&curly, &BTreeMap::new()).underline,
            Some((Underline::Curly, scheme.palette.ansi[1]))
        );

        let plain = Style {
            fg: Color::Indexed(2),
            attrs: Attrs::UNDERLINE,
            ..Style::default()
        };
        assert_eq!(
            painted(&plain, &BTreeMap::new()).underline,
            Some((Underline::Single, scheme.palette.ansi[2]))
        );

        let link = Style {
            link: Some(0),
            ..Style::default()
        };
        assert_eq!(
            painted(&link, &BTreeMap::new()).underline,
            Some((Underline::Dotted, scheme.palette.foreground))
        );
    }
}
