//! Colour schemes: the palette a pane is drawn with.
//!
//! Fixed schemes live here. The GUI resolves the desktop option using
//! the current COSMIC theme.

use rttx_proto::screen::{Palette, Rgb};
use serde::Deserialize;

/// Share of a colour's distance from the background that dim text keeps,
/// when a scheme does not say.
pub const DEFAULT_DIM_FACTOR: f32 = 0.66;

/// The six levels of each channel in the 256-colour cube.
const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// A named set of colours for drawing panes.
#[derive(Clone, Debug, PartialEq)]
pub struct Scheme {
    /// Name shown in the preferences and stored in them.
    pub name: String,
    /// Whether the background is dark; decides for which appearance the
    /// scheme is offered.
    pub dark: bool,
    /// Text, background, cursor and the sixteen ANSI colours.
    pub palette: Palette,
    /// Background of selected text.
    pub selection: Rgb,
    /// Background of search matches.
    pub search_match: Rgb,
    /// How strongly dim text keeps its colour, from 0 to 1: the colour is
    /// mixed with the background and this is the share of the colour.
    pub dim_factor: f32,
}

/// Why a scheme file was not accepted.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SchemeError {
    /// The file is not valid TOML, or a key is missing or of the wrong type.
    #[error("invalid colour scheme: {0}")]
    Document(String),
    /// The scheme has no name.
    #[error("the colour scheme needs a name")]
    EmptyName,
    /// A colour is not written as `#rrggbb`.
    #[error("{field}: {value:?} is not a colour; write it as \"#rrggbb\"")]
    Color {
        /// The key holding the colour, such as `background` or `palette[3]`.
        field: String,
        /// The text found there.
        value: String,
    },
    /// The palette does not have sixteen entries.
    #[error("palette has {0} colours; it needs exactly 16")]
    PaletteLength(usize),
}

/// A scheme file as written, before its colours are parsed.
///
/// A key this build does not know is passed over: a scheme written for a
/// later version, which may know more colours, is used by this one.
#[derive(Deserialize)]
struct SchemeFile {
    name: String,
    dark: bool,
    foreground: String,
    background: String,
    cursor: Option<String>,
    selection: String,
    search_match: String,
    palette: Vec<String>,
    dim_factor: Option<f32>,
}

impl Scheme {
    /// Reads a scheme from the text of a TOML file.
    ///
    /// The file has the keys `name`, `dark` (true or false), `foreground`,
    /// `background`, `selection`, `search_match` and `palette`, an array of
    /// the sixteen ANSI colours in their usual order. `cursor` is optional
    /// and defaults to the foreground; so is `dim_factor`, a number from 0
    /// to 1 that defaults to [`DEFAULT_DIM_FACTOR`]. Colours are strings of
    /// the form `#rrggbb`.
    ///
    /// # Errors
    ///
    /// Returns a [`SchemeError`] naming the first problem found.
    pub fn from_toml(text: &str) -> Result<Self, SchemeError> {
        let file: SchemeFile =
            toml::from_str(text).map_err(|error| SchemeError::Document(error.to_string()))?;
        let name = file.name.trim();
        if name.is_empty() {
            return Err(SchemeError::EmptyName);
        }
        let color = |field: &str, value: &str| {
            parse_color(value).ok_or_else(|| SchemeError::Color {
                field: field.to_owned(),
                value: value.to_owned(),
            })
        };

        let mut ansi = [Rgb::default(); 16];
        if file.palette.len() != ansi.len() {
            return Err(SchemeError::PaletteLength(file.palette.len()));
        }
        for (index, (slot, value)) in ansi.iter_mut().zip(&file.palette).enumerate() {
            *slot = color(&format!("palette[{index}]"), value)?;
        }
        let foreground = color("foreground", &file.foreground)?;
        let cursor = match &file.cursor {
            Some(value) => color("cursor", value)?,
            None => foreground,
        };
        let dim_factor = match file.dim_factor {
            Some(factor) if !factor.is_nan() => factor.clamp(0.0, 1.0),
            _ => DEFAULT_DIM_FACTOR,
        };
        Ok(Self {
            name: name.to_owned(),
            dark: file.dark,
            palette: Palette {
                foreground,
                background: color("background", &file.background)?,
                cursor,
                ansi,
            },
            selection: color("selection", &file.selection)?,
            search_match: color("search_match", &file.search_match)?,
            dim_factor,
        })
    }
}

/// The built-in dark scheme, "Rttx Nightfall": soft colours on a deep
/// blue-grey.
pub fn nightfall() -> Scheme {
    Scheme {
        name: "Rttx Nightfall".to_owned(),
        dark: true,
        palette: Palette {
            foreground: rgb(0xd7_dce5),
            background: rgb(0x16_1a22),
            cursor: rgb(0xe6_c36a),
            ansi: [
                rgb(0x62_6b7d),
                rgb(0xf0_717b),
                rgb(0x8f_d18a),
                rgb(0xe6_c36a),
                rgb(0x6f_a8f5),
                rgb(0xc7_92ea),
                rgb(0x5f_d0d6),
                rgb(0xc9_d0db),
                rgb(0x7d_8799),
                rgb(0xff_8f97),
                rgb(0xae_e6a6),
                rgb(0xf5_d98c),
                rgb(0x94_c0ff),
                rgb(0xdc_b0f7),
                rgb(0x8e_e6ea),
                rgb(0xf2_f5fa),
            ],
        },
        selection: rgb(0x2d_4366),
        search_match: rgb(0x6b_5210),
        dim_factor: DEFAULT_DIM_FACTOR,
    }
}

/// The built-in light scheme, "Rttx Daybreak": saturated colours on a warm
/// white.
pub fn daybreak() -> Scheme {
    Scheme {
        name: "Rttx Daybreak".to_owned(),
        dark: false,
        palette: Palette {
            foreground: rgb(0x24_292f),
            background: rgb(0xfb_faf7),
            cursor: rgb(0x1f_5fcc),
            ansi: [
                rgb(0x24_292f),
                rgb(0xc2_283a),
                rgb(0x1f_7a3a),
                rgb(0x8f_6400),
                rgb(0x1f_5fcc),
                rgb(0x8a_3fc4),
                rgb(0x0f_7482),
                rgb(0x6b_7380),
                rgb(0x57_606a),
                rgb(0xd1_242f),
                rgb(0x2a_8f47),
                rgb(0xa3_7200),
                rgb(0x3b_78e7),
                rgb(0xa2_59d9),
                rgb(0x16_899a),
                rgb(0x86_8e9a),
            ],
        },
        selection: rgb(0xcf_e0fb),
        search_match: rgb(0xff_e08a),
        dim_factor: DEFAULT_DIM_FACTOR,
    }
}

/// The preference that takes its colours from the desktop.
pub const FOLLOW_COSMIC: &str = "Follow COSMIC DE";

fn fixed(name: &str, dark: bool, base: [u32; 5], ansi: [u32; 16]) -> Scheme {
    let [background, foreground, cursor, selection, search_match] = base.map(rgb);
    Scheme {
        name: name.to_owned(),
        dark,
        palette: Palette {
            background,
            foreground,
            cursor,
            ansi: ansi.map(rgb),
        },
        selection,
        search_match,
        dim_factor: DEFAULT_DIM_FACTOR,
    }
}

/// Fixed schemes, dark first. Each base row gives background, foreground,
/// cursor, selection and search, followed by normal and bright ANSI colours.
#[rustfmt::skip]
pub fn builtin() -> Vec<Scheme> {
    vec![
        nightfall(),
        fixed("Retro Green", true,
            [0x04_1309, 0x8a_ff96, 0x45_ff65, 0x16_552d, 0x54_4c13],
            [0x4b_895c, 0xfa_8969, 0x42_dd65, 0xd5_d560, 0x62_b5c7, 0xc9_96bb, 0x4b_dcab, 0xa4_e6a8,
             0x6c_af79, 0xff_ac86, 0x78_ff82, 0xef_ff8c, 0x91_dae1, 0xef_b7db, 0x89_ffd6, 0xdd_ffdf]),
        fixed("Amber Glass", true,
            [0x1c_1005, 0xff_d186, 0xff_ad32, 0x61_3a13, 0x69_4912],
            [0x9c_7752, 0xff_7952, 0xb9_c669, 0xff_af36, 0x91_accc, 0xde_89a1, 0x81_c6ac, 0xed_c695,
             0xbc_9060, 0xff_9b72, 0xdc_e28c, 0xff_da63, 0xb9_ceef, 0xff_b1bc, 0xa7_e5ca, 0xff_f0ce]),
        fixed("Abyss", true,
            [0x02_192a, 0xc6_edff, 0x2d_e1e5, 0x07_4962, 0x58_451d],
            [0x5d_879f, 0xff_727d, 0x57_d4a0, 0xf6_c867, 0x56_9fff, 0xb2_8df9, 0x27_d2dd, 0xab_d0e7,
             0x75_9db8, 0xff_98a1, 0x88_f1bf, 0xff_e095, 0x8d_c1ff, 0xd1_acff, 0x74_f9ff, 0xec_fcff]),
        fixed("Orchid", true,
            [0x25_162f, 0xf2_defe, 0xef_8cff, 0x59_3368, 0x69_4028],
            [0x97_7c9f, 0xff_7896, 0x95_d78a, 0xf8_c882, 0x91_a5ff, 0xe8_8bea, 0x6a_d4cc, 0xd8_bfde,
             0xb0_99bb, 0xff_a2b5, 0xb6_f2b4, 0xff_e2a6, 0xbc_c8ff, 0xfd_b4ff, 0xa0_f7ec, 0xff_f4fd]),
        fixed("Ember", true,
            [0x28_1717, 0xf9_dfcc, 0xff_8660, 0x68_3628, 0x64_4e19],
            [0xa8_7a6e, 0xf8_6b60, 0xaa_ca7a, 0xff_a654, 0x7e_afe3, 0xdf_8cb7, 0x67_c7bf, 0xe6_c0ab,
             0xc0_9785, 0xff_9684, 0xcb_e99c, 0xff_cc79, 0xaa_cfff, 0xff_b4da, 0x93_e5db, 0xff_f4e4]),
        fixed("Graphite", true,
            [0x10_1112, 0xe1_e3e6, 0xff_ffff, 0x39_4350, 0x59_4c28],
            [0x79_7d81, 0xe8_8482, 0x9b_c58c, 0xe0_bd79, 0x83_a9d7, 0xc8_99cd, 0x7f_c1c4, 0xc0_c4c6,
             0x98_9da1, 0xff_a5a2, 0xb8_e4a8, 0xff_df99, 0xad_cfff, 0xea_b9ee, 0xa0_e5e7, 0xf5_f6f7]),
        daybreak(),
        fixed("Parchment", false,
            [0xf7_ebcf, 0x43_331f, 0x95_4619, 0xe6_cea3, 0xf5_cd75],
            [0x39_2918, 0x94_2b20, 0x40_6119, 0x80_5004, 0x25_4e84, 0x74_3565, 0x13_605c, 0x66_594b,
             0x51_4334, 0xb3_3b24, 0x54_7429, 0x96_5f0a, 0x39_69a3, 0x93_467b, 0x18_7470, 0x78_6856]),
        fixed("Glacier", false,
            [0xe9_f5ff, 0x15_2d49, 0x00_5daa, 0xbc_dafa, 0xfb_dca3],
            [0x14_263e, 0xac_2048, 0x00_6241, 0x80_4e00, 0x10_4ba6, 0x73_37a0, 0x00_5b76, 0x46_5d72,
             0x2d_435d, 0xc3_395c, 0x00_7755, 0x94_6108, 0x13_66c8, 0x91_4abb, 0x00_718b, 0x5d_6f84]),
        fixed("Matcha", false,
            [0xec_f3df, 0x23_3c2b, 0x28_6834, 0xc6_dfb6, 0xeb_d486],
            [0x20_3324, 0x9d_3434, 0x2b_6024, 0x76_5409, 0x31_538b, 0x76_3f73, 0x07_5c57, 0x4e_6049,
             0x39_4933, 0xb7_4a40, 0x42_7635, 0x90_6318, 0x42_6ba5, 0x91_528f, 0x16_736c, 0x61_705b]),
        fixed("Rosewater", false,
            [0xff_f0f3, 0x45_2435, 0xb0_1d61, 0xf3_c6da, 0xff_db9c],
            [0x35_1d2c, 0xa7_1939, 0x23_6343, 0x88_4608, 0x3a_4f99, 0x85_2979, 0x00_5c6a, 0x6c_4c60,
             0x54_354a, 0xc5_3251, 0x36_7955, 0xa4_5b13, 0x57_67b6, 0xa1_3d94, 0x12_7284, 0x86_6477]),
    ]
}

/// The built-in scheme with this name, ignoring letter case and
/// surrounding blanks.
pub fn find(name: &str) -> Option<Scheme> {
    builtin()
        .into_iter()
        .find(|scheme| scheme.name.eq_ignore_ascii_case(name.trim()))
}

/// The colour of entry `index` of the xterm 256-colour table.
///
/// Entries 0 to 15 are the palette's ANSI colours, 16 to 231 a 6×6×6 colour
/// cube and 232 to 255 a ramp of greys from dark to light.
pub fn resolve(index: u8, palette: &Palette) -> Rgb {
    if let Some(color) = palette.ansi.get(usize::from(index)) {
        return *color;
    }
    if index >= 232 {
        let level = 8 + 10 * (index - 232);
        return Rgb::new(level, level, level);
    }
    let cell = usize::from(index - 16);
    let level = |position: usize| CUBE_LEVELS.get(position % 6).copied().unwrap_or_default();
    Rgb::new(level(cell / 36), level(cell / 6), level(cell))
}

/// Reads a colour written as `#rrggbb`, in either letter case.
pub fn parse_color(text: &str) -> Option<Rgb> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok().map(rgb)
}

/// Writes a colour as `#rrggbb`.
pub fn format_color(color: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
}

/// The WCAG 2 contrast ratio of two colours, from 1 (equal) to 21 (black
/// on white). Body text is considered readable from 4.5 and comfortable
/// from 7.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The WCAG 2 relative luminance of a colour, from 0 (black) to 1 (white).
pub fn luminance(color: Rgb) -> f32 {
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.0;
        if value <= 0.040_45 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    [(0.2126, color.r), (0.7152, color.g), (0.0722, color.b)]
        .into_iter()
        .map(|(weight, channel)| weight * linear(channel))
        .sum()
}

/// A colour from its `0xRRGGBB` value.
const fn rgb(value: u32) -> Rgb {
    let [_, r, g, b] = value.to_be_bytes();
    Rgb::new(r, g, b)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    const SCHEME_FILE: &str = r##"
        name = "Paper"
        dark = false
        foreground = "#111111"
        background = "#FFFFFF"
        selection = "#ccddee"
        search_match = "#ffee00"
        palette = [
            "#000000", "#aa0000", "#00aa00", "#aa5500",
            "#0000aa", "#aa00aa", "#00aaaa", "#aaaaaa",
            "#555555", "#ff5555", "#55ff55", "#ffff55",
            "#5555ff", "#ff55ff", "#55ffff", "#ffffff",
        ]
    "##;

    #[test]
    fn fixed_schemes_have_distinct_names_and_palettes() {
        let schemes = builtin();
        assert_eq!(schemes.len(), 12);
        for (i, scheme) in schemes.iter().enumerate() {
            assert_eq!(find(&scheme.name).as_ref(), Some(scheme));
            for other in schemes.iter().skip(i + 1) {
                assert_ne!(scheme.palette.background, other.palette.background);
                assert_ne!(scheme.palette.ansi, other.palette.ansi);
            }
        }
    }

    #[test]
    fn a_dark_scheme_has_a_dark_background() {
        for scheme in builtin() {
            let background = luminance(scheme.palette.background);
            let foreground = luminance(scheme.palette.foreground);
            assert_eq!(background < foreground, scheme.dark, "{}", scheme.name);
        }
    }

    #[test]
    fn built_in_text_is_comfortably_readable() {
        for scheme in builtin() {
            let palette = scheme.palette;
            let ratio = contrast(palette.foreground, palette.background);
            assert!(ratio >= 7.0, "{}: text contrast {ratio}", scheme.name);
            let cursor = contrast(palette.cursor, palette.background);
            assert!(cursor >= 3.0, "{}: cursor contrast {cursor}", scheme.name);
        }
    }

    #[test]
    fn every_built_in_ansi_colour_stands_out_from_the_background() {
        for scheme in builtin() {
            // Keep the original two palettes unchanged for existing users.
            let minimum = match scheme.name.as_str() {
                "Rttx Nightfall" | "Rttx Daybreak" => 3.0,
                _ => 4.5,
            };
            for (index, color) in scheme.palette.ansi.iter().enumerate() {
                let ratio = contrast(*color, scheme.palette.background);
                assert!(
                    ratio >= minimum,
                    "{} colour {index}: contrast {ratio}",
                    scheme.name
                );
            }
        }
    }

    #[test]
    fn built_in_text_stays_readable_on_highlights() {
        for scheme in builtin() {
            for highlight in [scheme.selection, scheme.search_match] {
                let ratio = contrast(scheme.palette.foreground, highlight);
                assert!(
                    ratio >= 4.5,
                    "{}: contrast {ratio} on a highlight",
                    scheme.name
                );
                assert_ne!(highlight, scheme.palette.background);
            }
        }
    }

    #[test]
    fn built_in_ansi_colours_are_all_different() {
        for scheme in builtin() {
            let unique: std::collections::HashSet<Rgb> = scheme.palette.ansi.into_iter().collect();
            assert_eq!(unique.len(), 16, "{}", scheme.name);
        }
    }

    #[test]
    fn contrast_follows_the_wcag_definition() {
        let black = Rgb::new(0, 0, 0);
        let white = Rgb::new(255, 255, 255);
        assert!((contrast(black, white) - 21.0).abs() < 1e-3);
        assert!((contrast(white, black) - 21.0).abs() < 1e-3);
        assert!((contrast(white, white) - 1.0).abs() < 1e-6);
        // A reference pair from the WCAG techniques: #767676 on white is
        // just above 4.5.
        let grey = Rgb::new(0x76, 0x76, 0x76);
        assert!((contrast(grey, white) - 4.54).abs() < 0.01);
    }

    #[test]
    fn schemes_are_found_by_name() {
        assert_eq!(find("Rttx Nightfall"), Some(nightfall()));
        assert_eq!(find("  rttx daybreak "), Some(daybreak()));
        assert_eq!(find("Solarized"), None);
    }

    #[test]
    fn the_first_sixteen_indices_come_from_the_palette() {
        let palette = nightfall().palette;
        for index in 0..16_u8 {
            assert_eq!(resolve(index, &palette), palette.ansi[usize::from(index)]);
        }
    }

    #[test]
    fn the_colour_cube_and_grey_ramp_follow_xterm() {
        let palette = Palette::default();
        let cases = [
            (16, (0, 0, 0)),
            (17, (0, 0, 95)),
            (21, (0, 0, 255)),
            (22, (0, 95, 0)),
            (46, (0, 255, 0)),
            (52, (95, 0, 0)),
            (67, (95, 135, 175)),
            (110, (135, 175, 215)),
            (196, (255, 0, 0)),
            (208, (255, 135, 0)),
            (226, (255, 255, 0)),
            (231, (255, 255, 255)),
            (232, (8, 8, 8)),
            (233, (18, 18, 18)),
            (244, (128, 128, 128)),
            (255, (238, 238, 238)),
        ];
        for (index, (r, g, b)) in cases {
            assert_eq!(resolve(index, &palette), Rgb::new(r, g, b), "index {index}");
        }
    }

    #[test]
    fn every_index_resolves() {
        let palette = Palette::default();
        let colors: Vec<Rgb> = (0..=u8::MAX)
            .map(|index| resolve(index, &palette))
            .collect();
        assert_eq!(colors.len(), 256);
        let cube: std::collections::HashSet<&Rgb> = colors[16..232].iter().collect();
        assert_eq!(cube.len(), 216);
    }

    #[test]
    fn colours_are_parsed_from_hex_notation() {
        let cases = [
            ("#000000", Some(Rgb::new(0, 0, 0))),
            ("#ffffff", Some(Rgb::new(255, 255, 255))),
            ("#1A2b3C", Some(Rgb::new(0x1a, 0x2b, 0x3c))),
            ("1a2b3c", None),
            ("#1a2b3", None),
            ("#1a2b3c4", None),
            ("#1a2b3g", None),
            ("#+12345", None),
            ("#fff", None),
            ("", None),
            ("red", None),
            (" #000000", None),
            ("#ééé", None),
        ];
        for (text, expected) in cases {
            assert_eq!(parse_color(text), expected, "{text:?}");
        }
    }

    #[test]
    fn formatting_a_colour_is_the_inverse_of_parsing_it() {
        assert_eq!(format_color(Rgb::new(0x1a, 0x02, 0xff)), "#1a02ff");
        for scheme in builtin() {
            for color in scheme.palette.ansi {
                assert_eq!(parse_color(&format_color(color)), Some(color));
            }
        }
    }

    #[test]
    fn a_scheme_file_is_read() {
        let scheme = Scheme::from_toml(SCHEME_FILE).unwrap();
        assert_eq!(scheme.name, "Paper");
        assert!(!scheme.dark);
        assert_eq!(scheme.palette.foreground, Rgb::new(0x11, 0x11, 0x11));
        assert_eq!(scheme.palette.background, Rgb::new(0xff, 0xff, 0xff));
        assert_eq!(scheme.palette.cursor, scheme.palette.foreground);
        assert_eq!(scheme.palette.ansi[1], Rgb::new(0xaa, 0, 0));
        assert_eq!(scheme.palette.ansi[15], Rgb::new(0xff, 0xff, 0xff));
        assert_eq!(scheme.selection, Rgb::new(0xcc, 0xdd, 0xee));
        assert_eq!(scheme.search_match, Rgb::new(0xff, 0xee, 0));
        assert_eq!(scheme.dim_factor.to_bits(), DEFAULT_DIM_FACTOR.to_bits());
    }

    #[test]
    fn cursor_and_dim_factor_can_be_given() {
        let text = format!("{SCHEME_FILE}\ncursor = \"#ff0000\"\ndim_factor = 0.5\n");
        let scheme = Scheme::from_toml(&text).unwrap();
        assert_eq!(scheme.palette.cursor, Rgb::new(0xff, 0, 0));
        assert_eq!(scheme.dim_factor.to_bits(), 0.5_f32.to_bits());

        let text = format!("{SCHEME_FILE}\ndim_factor = 7\n");
        let scheme = Scheme::from_toml(&text).unwrap();
        assert_eq!(scheme.dim_factor.to_bits(), 1.0_f32.to_bits());
    }

    #[test]
    fn a_bad_colour_is_reported_with_its_key() {
        let text = SCHEME_FILE.replace("#ccddee", "blue");
        assert_eq!(
            Scheme::from_toml(&text),
            Err(SchemeError::Color {
                field: "selection".to_owned(),
                value: "blue".to_owned(),
            })
        );

        let text = SCHEME_FILE.replace("#aa5500", "#aa55");
        let error = Scheme::from_toml(&text).unwrap_err();
        assert_eq!(
            error,
            SchemeError::Color {
                field: "palette[3]".to_owned(),
                value: "#aa55".to_owned(),
            }
        );
        assert_eq!(
            error.to_string(),
            "palette[3]: \"#aa55\" is not a colour; write it as \"#rrggbb\""
        );
    }

    #[test]
    fn a_palette_of_the_wrong_length_is_reported() {
        let text = SCHEME_FILE.replace("\"#000000\", ", "");
        assert_eq!(
            Scheme::from_toml(&text),
            Err(SchemeError::PaletteLength(15))
        );
    }

    #[test]
    fn a_scheme_written_for_a_later_version_is_used() {
        let later =
            format!("{SCHEME_FILE}\nbold = \"#ffffff\"\n\n[cursor_shape]\nwhen_idle = \"bar\"\n");
        assert_eq!(
            Scheme::from_toml(&later).unwrap(),
            Scheme::from_toml(SCHEME_FILE).unwrap()
        );
    }

    #[test]
    fn missing_and_mistyped_keys_are_reported_by_name() {
        let missing = SCHEME_FILE.replace("foreground = \"#111111\"", "");
        let error = Scheme::from_toml(&missing).unwrap_err();
        assert!(matches!(error, SchemeError::Document(_)));
        assert!(error.to_string().contains("foreground"), "{error}");

        let mistyped = SCHEME_FILE.replace("dark = false", "dark = \"no\"");
        let error = Scheme::from_toml(&mistyped).unwrap_err();
        assert!(error.to_string().contains("dark"), "{error}");

        assert!(matches!(
            Scheme::from_toml("name = "),
            Err(SchemeError::Document(_))
        ));
    }

    #[test]
    fn a_scheme_needs_a_name() {
        let text = SCHEME_FILE.replace("\"Paper\"", "\"  \"");
        assert_eq!(Scheme::from_toml(&text), Err(SchemeError::EmptyName));
    }
}
