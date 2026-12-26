//! Reading what the client keeps on disk, and what to do about a file that
//! cannot be read.
//!
//! Such a file is never written over. One the user writes by hand
//! (preferences, hosts, the library) stays where it is until it is mended,
//! and what is changed meanwhile is not saved. The session, which only the
//! program writes and which it has to go on writing, is moved out of the
//! way and kept. Either the file is the work of a newer version or holds a
//! mistake that is easily mended; in both cases it is worth more than the
//! defaults that would replace it.

use rttx_model::hosts::Hosts;
use rttx_model::library::Library;
use rttx_model::session::Session;
use rttx_model::settings::Settings;
use rttx_model::store::{self, Paths, StoreError};

use crate::workspace::Stored;

/// What was on disk.
pub(crate) struct Read {
    pub(crate) settings: Settings,
    pub(crate) hosts: Hosts,
    pub(crate) library: Library,
    pub(crate) session: Session,
    /// What the user has to be told, the most important first.
    pub(crate) notices: Vec<String>,
    /// The parts whose files could not be read and are left as they are:
    /// they are not saved.
    pub(crate) kept: Vec<Stored>,
}

/// Reads everything, with defaults in place of what cannot be read.
pub(crate) fn read(paths: &Paths) -> Read {
    let mut notices = Vec::new();
    let mut kept = Vec::new();
    let mut by_hand = |stored, what: &str, error: StoreError| {
        notices.push(format!(
            "{error}. Until the file is mended, changes to {what} are not saved."
        ));
        kept.push(stored);
    };
    let settings = Settings::load(&paths.settings_file()).unwrap_or_else(|error| {
        by_hand(Stored::Settings, "the preferences", error);
        Settings::default()
    });
    let hosts = Hosts::load(&paths.hosts_file()).unwrap_or_else(|error| {
        by_hand(Stored::Hosts, "the hosts", error);
        Hosts::default()
    });
    let library = Library::load(&paths.library_file()).unwrap_or_else(|error| {
        by_hand(Stored::Library, "places and commands", error);
        Library::default()
    });

    let file = paths.session_file();
    let session = Session::load(&file).unwrap_or_else(|error| {
        if let Ok(aside) = store::set_aside(&file) {
            notices.push(format!(
                "{error}. The tabs start anew; the file is kept as {}.",
                aside.display()
            ));
        } else {
            notices.push(format!("{error}. The tabs start anew and are not saved."));
            kept.push(Stored::Session);
        }
        Session::default()
    });
    match session.unreadable_tabs.len() {
        0 => {}
        1 => notices.push(
            "A tab arranged by a newer version of rttx is not shown here. It is kept.".to_owned(),
        ),
        tabs => notices.push(format!(
            "{tabs} tabs arranged by a newer version of rttx are not shown here. They are kept."
        )),
    }
    Read {
        settings,
        hosts,
        library,
        session,
        notices,
        kept,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use pretty_assertions::assert_eq;

    use super::*;

    fn paths(dir: &tempfile::TempDir) -> Paths {
        let paths = Paths {
            config: dir.path().join("config"),
            state: dir.path().join("state"),
            runtime: dir.path().join("run"),
        };
        fs::create_dir_all(&paths.config).unwrap();
        fs::create_dir_all(&paths.state).unwrap();
        paths
    }

    #[test]
    fn without_files_everything_is_new_and_saved() {
        let dir = tempfile::tempdir().unwrap();
        let read = read(&paths(&dir));
        assert_eq!(read.settings, Settings::default());
        assert_eq!(read.hosts, Hosts::default());
        assert_eq!(read.library, Library::default());
        assert_eq!(read.session, Session::default());
        assert_eq!(read.notices, [""; 0]);
        assert_eq!(read.kept, []);
    }

    #[test]
    fn a_file_written_by_hand_that_cannot_be_read_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        fs::write(paths.settings_file(), "font_size = \n").unwrap();
        fs::write(paths.hosts_file(), "[[hosts]]\nkey = \"Bad Key\"\n").unwrap();
        fs::write(paths.library_file(), "places = 5\n").unwrap();

        let read = read(&paths);
        assert_eq!(read.settings, Settings::default());
        assert_eq!(read.hosts, Hosts::default());
        assert_eq!(read.library, Library::default());
        assert_eq!(
            read.kept,
            [Stored::Settings, Stored::Hosts, Stored::Library]
        );
        assert_eq!(read.notices.len(), 3);
        assert!(
            read.notices[0].contains("settings.toml")
                && read.notices[0].ends_with("changes to the preferences are not saved."),
            "{}",
            read.notices[0]
        );
        // The files are as they were.
        assert_eq!(
            fs::read_to_string(paths.settings_file()).unwrap(),
            "font_size = \n"
        );
        assert_eq!(fs::read_dir(&paths.config).unwrap().count(), 3);
    }

    #[test]
    fn a_session_that_cannot_be_read_is_set_aside_and_a_new_one_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        fs::write(paths.session_file(), "{\"tabs\": 5}").unwrap();

        let read = read(&paths);
        assert_eq!(read.session, Session::default());
        assert_eq!(read.kept, []);
        let aside = paths.state.join("session.json.unreadable-1");
        assert_eq!(fs::read_to_string(&aside).unwrap(), "{\"tabs\": 5}");
        assert!(!paths.session_file().exists());
        assert!(
            read.notices[0].contains(&aside.display().to_string()),
            "{}",
            read.notices[0]
        );
    }

    #[test]
    fn tabs_of_a_newer_version_are_kept_and_told_of() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let written = r#"{
            "tabs": [
                {"id": "01900000-0000-7000-9000-000000000001", "name": "shown",
                 "layout": {"root": null}},
                {"id": "01900000-0000-7000-9000-000000000002", "name": "stacked",
                 "layout": {"root": {"stack": []}}}
            ],
            "active": "01900000-0000-7000-9000-000000000001"
        }"#;
        fs::write(paths.session_file(), written).unwrap();

        let read = read(&paths);
        assert_eq!(read.kept, []);
        assert_eq!(read.session.tabs.len(), 1);
        assert_eq!(read.session.tabs[0].name, "shown");
        assert_eq!(read.session.active, Some(read.session.tabs[0].id));
        assert_eq!(read.session.unreadable_tabs.len(), 1);
        assert_eq!(
            read.notices,
            ["A tab arranged by a newer version of rttx is not shown here. It is kept."]
        );
    }
}
