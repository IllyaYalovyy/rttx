//! Terminal colours for the current COSMIC appearance.

use cosmic::cosmic_theme::{Theme, palette::Srgba};
use rttx_model::colors::{self, FOLLOW_COSMIC, Scheme, contrast};
use rttx_model::settings::Settings;
use rttx_proto::screen::{Palette, Rgb};

use crate::paint::mix;

fn rgb(color: Srgba) -> Rgb {
    let c = color.into_format::<u8, u8>();
    Rgb::new(c.red, c.green, c.blue)
}

/// Move a colour towards a known readable endpoint only as far as needed.
fn readable(color: Rgb, background: Rgb, endpoint: Rgb, minimum: f32) -> Rgb {
    (0..20_u8)
        .map(|step| mix(endpoint, color, f32::from(step) / 20.0))
        .find(|candidate| contrast(*candidate, background) >= minimum)
        .unwrap_or(endpoint)
}

pub(crate) fn resolve(settings: &Settings, theme: &Theme) -> Scheme {
    let (name, fallback) = if theme.is_dark {
        (
            &settings.color_scheme_dark,
            colors::nightfall as fn() -> Scheme,
        )
    } else {
        (
            &settings.color_scheme_light,
            colors::daybreak as fn() -> Scheme,
        )
    };
    if !name.trim().eq_ignore_ascii_case(FOLLOW_COSMIC) {
        return colors::find(name).unwrap_or_else(fallback);
    }

    let background = rgb(theme.bg_color());
    let black = Rgb::new(0, 0, 0);
    let white = Rgb::new(255, 255, 255);
    let endpoint = if contrast(black, background) > contrast(white, background) {
        black
    } else {
        white
    };
    let foreground = readable(rgb(theme.on_bg_color()), background, endpoint, 7.0);
    let ink = |color| readable(color, background, foreground, 4.5);
    let cursor = ink(rgb(theme.accent_color()));
    let highlight = |color| readable(mix(color, background, 0.32), foreground, background, 4.5);
    let p = &theme.palette;
    let green = rgb(p.accent_green);
    let blue = rgb(p.ext_blue);
    let hues = [
        rgb(p.accent_red),
        green,
        rgb(p.ext_yellow),
        blue,
        rgb(p.ext_purple),
        mix(green, blue, 0.5),
    ];
    // Keep ANSI black and white in luminance order even on light backgrounds.
    let neutral = |amount| ink(mix(foreground, background, amount));
    let greys = if theme.is_dark {
        [neutral(0.42), neutral(0.85), neutral(0.63), endpoint]
    } else {
        [endpoint, neutral(0.7), neutral(0.88), neutral(0.5)]
    };
    let mut ansi = [background; 16];
    [ansi[0], ansi[7], ansi[8], ansi[15]] = greys;
    for (i, hue) in hues.into_iter().enumerate() {
        let normal = ink(hue);
        ansi[i + 1] = normal;
        ansi[i + 9] = mix(foreground, normal, 0.32);
    }

    Scheme {
        name: FOLLOW_COSMIC.to_owned(),
        dark: theme.is_dark,
        palette: Palette {
            background,
            foreground,
            cursor,
            ansi,
        },
        selection: highlight(cursor),
        search_match: highlight(ink(rgb(theme.warning_color()))),
        dim_factor: colors::DEFAULT_DIM_FACTOR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosmic_colours_follow_both_appearances() {
        for theme in [
            cosmic::Theme::dark(),
            cosmic::Theme::light(),
            cosmic::Theme::dark_hc(),
            cosmic::Theme::light_hc(),
        ] {
            let scheme = resolve(&Settings::default(), theme.cosmic());
            let p = scheme.palette;
            assert_eq!(scheme.dark, theme.cosmic().is_dark);
            assert_eq!(p.background, rgb(theme.cosmic().bg_color()));
            assert!(contrast(p.background, p.foreground) >= 7.0);
            assert!(contrast(p.background, p.cursor) >= 4.5);
            for color in p.ansi {
                assert!(contrast(p.background, color) >= 4.5, "{scheme:?}");
            }
            assert_eq!(
                p.ansi
                    .into_iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                16,
                "{scheme:?}"
            );
            for highlight in [scheme.selection, scheme.search_match] {
                assert_ne!(highlight, p.background);
                assert!(contrast(p.foreground, highlight) >= 4.5);
            }
        }
    }

    #[test]
    fn accent_changes_update_only_the_desktop_scheme() {
        let dark = cosmic::Theme::dark();
        let original = dark.cosmic();
        let changed = original.with_accent(Srgba::new(1.0, 0.55, 0.75, 1.0));
        let mut settings = Settings::default();
        let before = resolve(&settings, original);
        let after = resolve(&settings, &changed);
        assert_ne!(before.palette.cursor, after.palette.cursor);
        assert_ne!(before.selection, after.selection);
        settings.color_scheme_dark = "Retro Green".to_owned();
        assert_eq!(resolve(&settings, original), resolve(&settings, &changed));
        assert_eq!(resolve(&settings, original).name, "Retro Green");
    }
}
