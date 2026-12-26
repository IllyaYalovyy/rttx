//! What the desktop around the window has to offer.

use std::path::{Path, PathBuf};

/// The icon theme the toolkit draws the icons of its own widgets from.
const OWN: &str = "Cosmic";
/// Themes that have those icons too, in the order they are tried where
/// the toolkit's own is not installed.
const SUBSTITUTES: [&str; 4] = ["Adwaita", "breeze", "Yaru", "Papirus"];

/// The directories icon themes are installed in, the user's first.
pub(crate) fn icon_directories(variable: impl Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let home = variable("HOME").map(PathBuf::from);
    let user_data = variable("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
    let system_data =
        variable("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
    let mut directories: Vec<PathBuf> = user_data
        .into_iter()
        .map(|data| data.join("icons"))
        .chain(home.map(|home| home.join(".icons")))
        .collect();
    directories.extend(
        system_data
            .split(':')
            .filter(|directory| !directory.is_empty())
            .map(|directory| Path::new(directory).join("icons")),
    );
    directories
}

/// The icon theme to use in place of the toolkit's own, where that one is
/// not installed and another one that will do is.
pub(crate) fn icon_theme(
    directories: &[PathBuf],
    exists: impl Fn(&Path) -> bool,
) -> Option<&'static str> {
    let installed = |theme: &str| {
        directories
            .iter()
            .any(|directory| exists(&directory.join(theme).join("index.theme")))
    };
    if installed(OWN) {
        return None;
    }
    SUBSTITUTES.into_iter().find(|theme| installed(theme))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn icon_themes_are_looked_for_where_the_desktop_keeps_them() {
        let variable = |name: &str| match name {
            "HOME" => Some("/home/me".to_owned()),
            "XDG_DATA_DIRS" => Some("/opt/share::/usr/share".to_owned()),
            _ => None,
        };
        assert_eq!(
            icon_directories(variable),
            [
                "/home/me/.local/share/icons",
                "/home/me/.icons",
                "/opt/share/icons",
                "/usr/share/icons",
            ]
            .map(PathBuf::from)
        );
        assert_eq!(
            icon_directories(|_| None),
            ["/usr/local/share/icons", "/usr/share/icons"].map(PathBuf::from)
        );
    }

    #[test]
    fn another_icon_theme_stands_in_where_the_toolkits_own_is_missing() {
        let directories = [PathBuf::from("/usr/share/icons")];
        let with = |themes: &'static [&'static str]| {
            move |path: &Path| {
                themes.iter().any(|theme| {
                    path == Path::new("/usr/share/icons")
                        .join(theme)
                        .join("index.theme")
                })
            }
        };
        assert_eq!(icon_theme(&directories, with(&["Cosmic", "Adwaita"])), None);
        assert_eq!(
            icon_theme(&directories, with(&["breeze", "Adwaita"])),
            Some("Adwaita")
        );
        assert_eq!(icon_theme(&directories, with(&["Yaru"])), Some("Yaru"));
        assert_eq!(icon_theme(&directories, with(&["hicolor"])), None);
    }
}
