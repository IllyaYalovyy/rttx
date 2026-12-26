//! Where the client's files live and how they are read and written.
//!
//! Preferences, hosts and the library are TOML documents meant to be edited
//! by hand; the session is a JSON document written by the program. Every save
//! replaces the file atomically, so a crash never leaves a half-written file.
//!
//! # How the files grow
//!
//! A file is read by builds older and newer than the one that wrote it: the
//! program is updated, a configuration is shared between computers, an
//! update is taken back. No file carries a version, and none is ever
//! converted. Instead:
//!
//! - What a file lacks is filled in: every field but the one that names a
//!   record has a default.
//! - What a file holds that this build does not know is kept and written
//!   back where it was: each table has an [`Unknown`] for it.
//! - A choice among named values may get more names. One that this build
//!   does not know is kept as the text it is, and treated as the default.
//! - A field added after the first build is left out of the file while it
//!   has its default: a build writes for the values an earlier build knew
//!   the very text that build wrote.
//! - The name and the meaning of a field never change. What replaces a
//!   field gets a new name.
//! - A file that cannot be read is not written over: see [`set_aside`].
//!
//! The tests of each document keep a file as an earlier build wrote it,
//! which must be read for ever, and a file as a later build might write
//! it, of which nothing may be lost when it is saved again.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// What a table of a TOML document holds that this build does not know. A
/// newer build wrote it, or the user did. It is written back as it was read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Unknown(toml::Table);

// Tables compare as their text does; only a number that is not one, which
// a document cannot hold, would differ from itself.
impl Eq for Unknown {}

impl Unknown {
    /// Whether everything in the table was understood.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// What an object of a JSON document holds that this build does not know.
/// It is written back as it was read.
pub type UnknownJson = serde_json::Map<String, serde_json::Value>;

/// Why a file could not be loaded or saved.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The file or its directory could not be read or written.
    #[error("cannot access {}: {source}", path.display())]
    Io {
        /// The file concerned.
        path: PathBuf,
        /// The underlying failure.
        #[source]
        source: io::Error,
    },
    /// The file was read but its contents are not a valid document.
    #[error("cannot parse {}: {message}", path.display())]
    Parse {
        /// The file concerned.
        path: PathBuf,
        /// What is wrong, including the position when it is known.
        message: String,
    },
}

/// Reads a TOML document.
///
/// A missing or blank file yields `T::default()`.
///
/// # Errors
///
/// Returns [`StoreError::Io`] when the file exists but cannot be read and
/// [`StoreError::Parse`] when it is not valid TOML for `T`.
pub fn load_toml<T: DeserializeOwned + Default>(path: &Path) -> Result<T, StoreError> {
    match read(path)? {
        Some(text) => toml::from_str(&text).map_err(|error| parse_error(path, &error)),
        None => Ok(T::default()),
    }
}

/// Writes a TOML document atomically, creating parent directories.
///
/// # Errors
///
/// Returns [`StoreError::Io`] when the value cannot be expressed in TOML or
/// the file cannot be written.
pub fn save_toml<T: Serialize>(path: &Path, value: &T) -> Result<(), StoreError> {
    let text = toml::to_string_pretty(value).map_err(|error| unwritable(path, error))?;
    write_atomic(path, text.as_bytes())
}

/// Reads a JSON document.
///
/// A missing or blank file yields `T::default()`.
///
/// # Errors
///
/// Returns [`StoreError::Io`] when the file exists but cannot be read and
/// [`StoreError::Parse`] when it is not valid JSON for `T`.
pub fn load_json<T: DeserializeOwned + Default>(path: &Path) -> Result<T, StoreError> {
    match read(path)? {
        Some(text) => serde_json::from_str(&text).map_err(|error| parse_error(path, &error)),
        None => Ok(T::default()),
    }
}

/// Writes a JSON document atomically, creating parent directories.
///
/// # Errors
///
/// Returns [`StoreError::Io`] when the value cannot be expressed in JSON or
/// the file cannot be written.
pub fn save_json<T: Serialize>(path: &Path, value: &T) -> Result<(), StoreError> {
    let mut text = serde_json::to_string_pretty(value).map_err(|error| unwritable(path, error))?;
    text.push('\n');
    write_atomic(path, text.as_bytes())
}

/// Moves a file that could not be read out of the way, so that what is
/// saved next does not replace it, and returns where it is now.
///
/// It may be the work of a newer build, or hold a mistake that is easily
/// mended: it is never deleted, and it never takes the place of a file set
/// aside before it.
///
/// # Errors
///
/// Returns [`StoreError::Io`] when the file cannot be moved.
pub fn set_aside(path: &Path) -> Result<PathBuf, StoreError> {
    let io_error = |source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut number = 0_u32;
    loop {
        number += 1;
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".unreadable-{number}"));
        let aside = PathBuf::from(name);
        // A hard link fails where something is: nothing is replaced, even
        // when two programs set a file aside at once.
        match fs::hard_link(path, &aside) {
            Ok(()) => {
                fs::remove_file(path).map_err(io_error)?;
                return Ok(aside);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error(error)),
        }
    }
}

/// Replaces the file at `path` with `contents` in one step.
///
/// The bytes go to a temporary file next to the target, are flushed to disk
/// and then renamed over the target, so readers see either the old or the new
/// contents. Parent directories are created as needed.
///
/// # Errors
///
/// Returns [`StoreError::Io`] when a directory or the file cannot be written.
pub fn write_atomic(path: &Path, contents: &[u8]) -> Result<(), StoreError> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    let io_error = |source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    };
    let Some(file_name) = path.file_name() else {
        return Err(io_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path does not name a file",
        )));
    };
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(directory).map_err(io_error)?;

    let mut temporary_name = OsString::from(".");
    temporary_name.push(file_name);
    temporary_name.push(format!(
        ".{}-{}.tmp",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    let temporary = directory.join(temporary_name);

    let written = write_and_sync(&temporary, contents).and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        // Best effort: the original error is the one worth reporting.
        let _ = fs::remove_file(&temporary);
    }
    written.map_err(io_error)
}

fn write_and_sync(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(contents)?;
    file.flush()?;
    file.sync_all()
}

/// Reads a file, treating a missing or blank one as absent.
fn read(path: &Path) -> Result<Option<String>, StoreError> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(None),
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(StoreError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn parse_error(path: &Path, error: &dyn std::fmt::Display) -> StoreError {
    StoreError::Parse {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

fn unwritable(path: &Path, error: impl std::error::Error + Send + Sync + 'static) -> StoreError {
    StoreError::Io {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidData, error),
    }
}

/// Directories the client keeps its files in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    /// Files the user may edit: preferences, hosts, library, colour schemes.
    pub config: PathBuf,
    /// Files the program writes for itself, such as the open tabs.
    pub state: PathBuf,
    /// Sockets and other files that need not survive a reboot.
    pub runtime: PathBuf,
}

impl Paths {
    /// Derives the directories from environment variables.
    ///
    /// `get` looks up a variable, so callers pass `|name| std::env::var(name).ok()`
    /// and tests pass a closure over a map. Empty values count as unset.
    ///
    /// * `RTTX_HOME`, when set, holds everything: `config/`, `state/` and
    ///   `run/` below it. Tests and development runs use it.
    /// * Otherwise the XDG base directories apply, each with an `rttx`
    ///   subdirectory: `XDG_CONFIG_HOME` (default `$HOME/.config`),
    ///   `XDG_STATE_HOME` (default `$HOME/.local/state`) and
    ///   `XDG_RUNTIME_DIR`. As the XDG specification requires, relative
    ///   values are ignored.
    /// * Without `XDG_RUNTIME_DIR` the runtime directory is `/tmp/rttx-<uid>`;
    ///   without `HOME` the other two become `config/` and `state/` below
    ///   that directory.
    pub fn from_env(get: impl Fn(&str) -> Option<String>, uid: u32) -> Self {
        let variable = |name: &str| {
            get(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        if let Some(home) = variable("RTTX_HOME") {
            return Self {
                config: home.join("config"),
                state: home.join("state"),
                runtime: home.join("run"),
            };
        }

        let absolute = |name: &str| variable(name).filter(|path| path.is_absolute());
        let fallback = PathBuf::from(format!("/tmp/rttx-{uid}"));
        let home = variable("HOME");
        let xdg = |name: &str, below_home: &str, below_fallback: &str| {
            absolute(name)
                .or_else(|| home.as_ref().map(|home| home.join(below_home)))
                .map_or_else(|| fallback.join(below_fallback), |base| base.join("rttx"))
        };
        Self {
            config: xdg("XDG_CONFIG_HOME", ".config", "config"),
            state: xdg("XDG_STATE_HOME", ".local/state", "state"),
            runtime: absolute("XDG_RUNTIME_DIR")
                .map_or_else(|| fallback.clone(), |base| base.join("rttx")),
        }
    }

    /// The preferences document, `settings.toml`.
    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.toml")
    }

    /// The list of hosts, `hosts.toml`.
    pub fn hosts_file(&self) -> PathBuf {
        self.config.join("hosts.toml")
    }

    /// The places and commands, `library.toml`.
    pub fn library_file(&self) -> PathBuf {
        self.config.join("library.toml")
    }

    /// The open tabs and their layouts, `session.json` in the state directory.
    pub fn session_file(&self) -> PathBuf {
        self.state.join("session.json")
    }

    /// The directory of user colour schemes, one TOML file each.
    pub fn schemes_dir(&self) -> PathBuf {
        self.config.join("schemes")
    }
}

/// Helpers for the tests of the documents.
#[cfg(test)]
pub(crate) mod testing {
    use serde_json::Value;

    /// What of `written` is not in `saved`, as the paths to it. `saved` may
    /// hold more: what a build fills in.
    pub(crate) fn lost(written: &Value, saved: &Value) -> Vec<String> {
        let mut paths = Vec::new();
        compare(written, saved, "", &mut paths);
        paths
    }

    fn compare(written: &Value, saved: &Value, path: &str, lost: &mut Vec<String>) {
        match (written, saved) {
            (Value::Object(written), Value::Object(saved)) => {
                for (key, value) in written {
                    let path = format!("{path}/{key}");
                    match saved.get(key) {
                        Some(kept) => compare(value, kept, &path, lost),
                        None => lost.push(path),
                    }
                }
            }
            (Value::Array(written), Value::Array(saved)) if written.len() == saved.len() => {
                for (index, (value, kept)) in written.iter().zip(saved).enumerate() {
                    compare(value, kept, &format!("{path}/{index}"), lost);
                }
            }
            _ if written == saved => {}
            _ => lost.push(path.to_owned()),
        }
    }

    /// A TOML document as a tree that [`lost`] compares.
    pub(crate) fn toml_tree(text: &str) -> Value {
        let table: toml::Table = toml::from_str(text).unwrap();
        serde_json::to_value(table).unwrap()
    }

    /// Checks that a document a later build might write is read by this
    /// one, and that nothing of it is lost when this one saves it again.
    pub(crate) fn assert_toml_is_kept<T>(newer: &str) -> T
    where
        T: serde::de::DeserializeOwned + serde::Serialize + PartialEq + std::fmt::Debug,
    {
        let read: T = toml::from_str(newer).unwrap();
        let saved = toml::to_string_pretty(&read).unwrap();
        assert_eq!(
            lost(&toml_tree(newer), &toml_tree(&saved)),
            [""; 0],
            "{saved}"
        );
        // And what was saved reads as the same.
        assert_eq!(toml::from_str::<T>(&saved).unwrap(), read);
        read
    }

    #[test]
    fn what_is_lost_is_found() {
        let written = toml_tree("a = 1\nb = [{ c = 2, d = 3 }]\n[e]\nf = \"x\"");
        let more = toml_tree("a = 1\nz = 0\nb = [{ c = 2, d = 3, y = 0 }]\n[e]\nf = \"x\"\ng = 1");
        assert_eq!(lost(&written, &more), [""; 0]);
        let less = toml_tree("a = 2\nb = [{ c = 2 }]\n[e]");
        assert_eq!(lost(&written, &less), ["/a", "/b/0/d", "/e/f"]);
        let shorter = toml_tree("a = 1\nb = []\n[e]\nf = \"x\"");
        assert_eq!(lost(&written, &shorter), ["/b"]);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use pretty_assertions::assert_eq;
    use serde::Deserialize;

    use super::*;

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Document {
        name: String,
        count: u32,
    }

    fn sample() -> Document {
        Document {
            name: "sample".to_owned(),
            count: 3,
        }
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn a_missing_file_loads_as_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let toml: Document = load_toml(&dir.path().join("absent.toml")).unwrap();
        let json: Document = load_json(&dir.path().join("absent.json")).unwrap();
        assert_eq!(toml, Document::default());
        assert_eq!(json, Document::default());
    }

    #[test]
    fn a_blank_file_loads_as_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blank.json");
        fs::write(&path, " \n").unwrap();
        let json: Document = load_json(&path).unwrap();
        assert_eq!(json, Document::default());
    }

    #[test]
    fn toml_round_trips_through_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.toml");
        save_toml(&path, &sample()).unwrap();
        assert_eq!(load_toml::<Document>(&path).unwrap(), sample());
    }

    #[test]
    fn json_round_trips_through_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.json");
        save_json(&path, &sample()).unwrap();
        assert_eq!(load_json::<Document>(&path).unwrap(), sample());
        assert!(fs::read_to_string(&path).unwrap().ends_with("}\n"));
    }

    #[test]
    fn saving_creates_missing_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/c/doc.toml");
        save_toml(&path, &sample()).unwrap();
        assert!(path.is_file());
    }

    #[test]
    fn saving_replaces_the_file_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.json");
        save_json(&path, &Document::default()).unwrap();
        save_json(&path, &sample()).unwrap();

        assert_eq!(load_json::<Document>(&path).unwrap(), sample());
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![OsString::from("doc.json")]);
    }

    #[test]
    fn a_malformed_file_reports_its_path_and_the_problem() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.toml");
        fs::write(&path, "name = \n").unwrap();

        let error = load_toml::<Document>(&path).unwrap_err();
        assert!(matches!(error, StoreError::Parse { .. }));
        assert!(error.to_string().contains("broken.toml"));
    }

    #[test]
    fn malformed_json_is_a_parse_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.json");
        fs::write(&path, "{\"name\": 1}").unwrap();
        let error = load_json::<Document>(&path).unwrap_err();
        assert!(matches!(error, StoreError::Parse { .. }));
    }

    #[test]
    fn a_file_set_aside_is_kept_and_takes_the_place_of_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.json");
        for (contents, aside) in [
            ("first", "doc.json.unreadable-1"),
            ("second", "doc.json.unreadable-2"),
        ] {
            fs::write(&path, contents).unwrap();
            assert_eq!(set_aside(&path).unwrap(), dir.path().join(aside));
            assert!(!path.exists());
        }
        let kept = |name| fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(kept("doc.json.unreadable-1"), "first");
        assert_eq!(kept("doc.json.unreadable-2"), "second");
        assert!(matches!(set_aside(&path), Err(StoreError::Io { .. })));
    }

    #[test]
    fn an_unreadable_path_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let error = load_toml::<Document>(dir.path()).unwrap_err();
        assert!(matches!(error, StoreError::Io { .. }));
    }

    #[test]
    fn saving_below_a_regular_file_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, "x").unwrap();
        let error = save_toml(&file.join("doc.toml"), &sample()).unwrap_err();
        assert!(matches!(error, StoreError::Io { .. }));
    }

    #[test]
    fn xdg_variables_decide_the_directories() {
        let paths = Paths::from_env(
            env(&[
                ("HOME", "/home/u"),
                ("XDG_CONFIG_HOME", "/cfg"),
                ("XDG_STATE_HOME", "/st"),
                ("XDG_RUNTIME_DIR", "/run/user/7"),
            ]),
            7,
        );
        assert_eq!(
            paths,
            Paths {
                config: PathBuf::from("/cfg/rttx"),
                state: PathBuf::from("/st/rttx"),
                runtime: PathBuf::from("/run/user/7/rttx"),
            }
        );
    }

    #[test]
    fn home_supplies_the_xdg_defaults() {
        let paths = Paths::from_env(env(&[("HOME", "/home/u")]), 1000);
        assert_eq!(
            paths,
            Paths {
                config: PathBuf::from("/home/u/.config/rttx"),
                state: PathBuf::from("/home/u/.local/state/rttx"),
                runtime: PathBuf::from("/tmp/rttx-1000"),
            }
        );
    }

    #[test]
    fn empty_and_relative_xdg_values_are_ignored() {
        let paths = Paths::from_env(
            env(&[
                ("HOME", "/home/u"),
                ("XDG_CONFIG_HOME", ""),
                ("XDG_STATE_HOME", "relative/state"),
                ("XDG_RUNTIME_DIR", "run"),
            ]),
            5,
        );
        assert_eq!(paths.config, PathBuf::from("/home/u/.config/rttx"));
        assert_eq!(paths.state, PathBuf::from("/home/u/.local/state/rttx"));
        assert_eq!(paths.runtime, PathBuf::from("/tmp/rttx-5"));
    }

    #[test]
    fn without_home_everything_lives_in_the_fallback_directory() {
        let paths = Paths::from_env(env(&[]), 42);
        assert_eq!(
            paths,
            Paths {
                config: PathBuf::from("/tmp/rttx-42/config"),
                state: PathBuf::from("/tmp/rttx-42/state"),
                runtime: PathBuf::from("/tmp/rttx-42"),
            }
        );
    }

    #[test]
    fn rttx_home_overrides_every_other_variable() {
        let paths = Paths::from_env(
            env(&[
                ("RTTX_HOME", "/dev/rttx"),
                ("HOME", "/home/u"),
                ("XDG_CONFIG_HOME", "/cfg"),
                ("XDG_RUNTIME_DIR", "/run/user/7"),
            ]),
            7,
        );
        assert_eq!(
            paths,
            Paths {
                config: PathBuf::from("/dev/rttx/config"),
                state: PathBuf::from("/dev/rttx/state"),
                runtime: PathBuf::from("/dev/rttx/run"),
            }
        );
    }

    #[test]
    fn files_are_placed_in_their_directories() {
        let paths = Paths::from_env(env(&[("RTTX_HOME", "/r")]), 0);
        assert_eq!(
            paths.settings_file(),
            PathBuf::from("/r/config/settings.toml")
        );
        assert_eq!(paths.hosts_file(), PathBuf::from("/r/config/hosts.toml"));
        assert_eq!(
            paths.library_file(),
            PathBuf::from("/r/config/library.toml")
        );
        assert_eq!(paths.session_file(), PathBuf::from("/r/state/session.json"));
        assert_eq!(paths.schemes_dir(), PathBuf::from("/r/config/schemes"));
    }
}
