//! A pane's durable state.
//!
//! Each pane has a directory with three things in it:
//!
//! - `meta.json`: what the pane is and what it was doing;
//! - `checkpoint.bin`: the terminal's complete state at some moment;
//! - `output.<n>.log`: everything the program wrote, and every resize, since
//!   checkpoint number `n`.
//!
//! Replaying the log on top of the checkpoint rebuilds the terminal as it was
//! when the server stopped, however it stopped. A new checkpoint starts a new
//! log; the number ties the two together so that a crash between writing one
//! and the other cannot pair a checkpoint with the wrong log.
//!
//! These files outlive the build that wrote them: the server that replaces
//! it reads them, and that is what keeps a pane's screen over an update.
//! So each can grow without the others' readers minding:
//!
//! - `meta.json` is read with what is missing filled in, and what is in it
//!   that this build does not know is written back as it was;
//! - `checkpoint.bin` is written by the rules of [`rttx_proto::cbor`];
//! - the log is a row of records, each with its kind and its length, and a
//!   record of a kind this build does not know is passed over.
//!
//! What cannot be read at all is moved to `unreadable` in the pane's
//! directory and never deleted or written over: it may be the work of a
//! newer build, or the one piece of evidence of a fault.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use minicbor::{Decode, Encode};
use rttx_proto::cbor;
use rttx_proto::ids::PaneId;
use rttx_proto::message::PaneStatus;
use rttx_proto::screen::Size;
use rttx_term::Checkpoint;
use serde::{Deserialize, Deserializer, Serialize};

/// Kinds of records in the log. A number is never given to another kind.
const TAG_OUTPUT: u8 = 0;
const TAG_RESIZE: u8 = 1;

/// What a file holds that this build does not know: a newer one wrote it.
/// It is written back as it was read.
pub(crate) type Unknown = BTreeMap<String, serde_json::Value>;

/// How a pane's program is started.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Launch {
    /// Program and arguments; the user's shell when absent.
    pub(crate) command: Option<Vec<String>>,
    /// Variables added to the server's environment.
    pub(crate) env: Vec<(String, String)>,
    /// Directory to start in.
    pub(crate) cwd: Option<String>,
    #[serde(flatten)]
    pub(crate) unknown: Unknown,
}

/// What a pane is and what it was doing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Meta {
    pub(crate) id: PaneId,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) launch: Launch,
    #[serde(default)]
    pub(crate) created_ms: u64,
    pub(crate) size: Size,
    #[serde(default = "ended", deserialize_with = "status")]
    pub(crate) status: PaneStatus,
    /// Title the program set.
    #[serde(default)]
    pub(crate) title: Option<String>,
    /// Directory the shell reported last.
    #[serde(default)]
    pub(crate) cwd: Option<String>,
    /// Command line the shell is running, if it said so.
    #[serde(default)]
    pub(crate) running: Option<String>,
    #[serde(flatten)]
    pub(crate) unknown: Unknown,
}

/// The state of a pane whose state is not known: its program has ended.
const fn ended() -> PaneStatus {
    PaneStatus::Exited {
        code: None,
        signal: None,
    }
}

/// Reads a state. One that a newer build wrote and this one does not know
/// reads as ended, which is what a pane is whose program this server does
/// not hold.
fn status<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PaneStatus, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_else(|_| ended()))
}

/// A checkpoint as its file holds it.
#[derive(Encode, Decode)]
#[cbor(map)]
struct Kept<'a> {
    /// Which log follows the checkpoint.
    #[n(0)]
    generation: u64,
    #[n(1)]
    checkpoint: Cow<'a, Checkpoint>,
}

/// One entry of the output log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Record {
    Output(Vec<u8>),
    Resize(Size),
}

/// What was found in a pane's directory.
pub(crate) struct Loaded {
    pub(crate) meta: Meta,
    pub(crate) checkpoint: Option<Checkpoint>,
    /// What happened after the checkpoint.
    pub(crate) records: Vec<Record>,
    pub(crate) store: Store,
}

/// Writes a pane's state to its directory.
pub(crate) struct Store {
    dir: PathBuf,
    generation: u64,
    log: File,
    log_len: u64,
}

impl Store {
    /// Creates the directory of a new pane.
    pub(crate) fn create(dir: &Path, meta: &Meta) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let store = Self {
            dir: dir.to_owned(),
            generation: 0,
            log: open_log(dir, 0)?,
            log_len: 0,
        };
        store.save_meta(meta)?;
        Ok(store)
    }

    /// Reads a pane's directory.
    pub(crate) fn load(dir: &Path) -> io::Result<Loaded> {
        let meta = serde_json::from_slice(&fs::read(dir.join("meta.json"))?)?;
        let kept = match fs::read(dir.join("checkpoint.bin")) {
            Ok(bytes) => Some(cbor::from_slice::<Kept<'_>>(&bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let (generation, checkpoint, records) = match kept {
            Some(Ok(Some(kept))) => {
                let log = fs::read(log_path(dir, kept.generation)).unwrap_or_default();
                (
                    kept.generation,
                    Some(kept.checkpoint.into_owned()),
                    parse(&log),
                )
            }
            Some(unreadable) => {
                // Damaged, or of a kind only a newer build knows. The log
                // that follows it is of no use without it: start over, and
                // keep both for whoever can read them.
                let why = match unreadable {
                    Err(error) => error.to_string(),
                    Ok(_) => "a newer build wrote it".to_owned(),
                };
                tracing::warn!(dir = %dir.display(), why, "set an unreadable checkpoint aside");
                set_aside(dir)?;
                (0, None, Vec::new())
            }
            None => (
                0,
                None,
                parse(&fs::read(log_path(dir, 0)).unwrap_or_default()),
            ),
        };
        let log = open_log(dir, generation)?;
        let log_len = log.metadata()?.len();
        Ok(Loaded {
            meta,
            checkpoint,
            records,
            store: Self {
                dir: dir.to_owned(),
                generation,
                log,
                log_len,
            },
        })
    }

    /// Replaces `meta.json`.
    pub(crate) fn save_meta(&self, meta: &Meta) -> io::Result<()> {
        replace(
            &self.dir.join("meta.json"),
            &serde_json::to_vec_pretty(meta)?,
            false,
        )
    }

    /// Records output of the program.
    pub(crate) fn output(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.append(TAG_OUTPUT, bytes)
    }

    /// Records a resize of the terminal.
    pub(crate) fn resize(&mut self, size: Size) -> io::Result<()> {
        let payload = cbor::to_vec(&size).map_err(io::Error::other)?;
        self.append(TAG_RESIZE, &payload)
    }

    /// Bytes logged since the last checkpoint.
    pub(crate) const fn log_len(&self) -> u64 {
        self.log_len
    }

    /// Replaces the checkpoint and starts a new log.
    pub(crate) fn checkpoint(&mut self, checkpoint: &Checkpoint) -> io::Result<()> {
        let generation = self.generation + 1;
        let kept = Kept {
            generation,
            checkpoint: Cow::Borrowed(checkpoint),
        };
        let bytes = cbor::to_vec(&kept).map_err(io::Error::other)?;
        let log = open_log(&self.dir, generation)?;
        replace(&self.dir.join("checkpoint.bin"), &bytes, true)?;
        let _ = fs::remove_file(log_path(&self.dir, self.generation));
        self.generation = generation;
        self.log = log;
        self.log_len = 0;
        Ok(())
    }

    /// Appends to the list of commands run in the pane: a JSON object on a
    /// line of its own for each, so that more can be said about a command
    /// later.
    pub(crate) fn command(&self, line: &str, at_ms: u64) -> io::Result<()> {
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(self.dir.join("commands.jsonl"))?;
        writeln!(
            file,
            "{}",
            serde_json::json!({ "at_ms": at_ms, "line": line })
        )
    }

    /// Deletes the pane's directory.
    pub(crate) fn remove(self) -> io::Result<()> {
        fs::remove_dir_all(&self.dir)
    }

    fn append(&mut self, tag: u8, payload: &[u8]) -> io::Result<()> {
        let len = u32::try_from(payload.len()).map_err(io::Error::other)?;
        let mut record = Vec::with_capacity(payload.len() + 5);
        record.push(tag);
        record.extend_from_slice(&len.to_le_bytes());
        record.extend_from_slice(payload);
        self.log.write_all(&record)?;
        self.log_len += record.len() as u64;
        Ok(())
    }
}

fn log_path(dir: &Path, generation: u64) -> PathBuf {
    dir.join(format!("output.{generation}.log"))
}

fn open_log(dir: &Path, generation: u64) -> io::Result<File> {
    File::options()
        .create(true)
        .append(true)
        .open(log_path(dir, generation))
}

/// Moves a checkpoint that cannot be read, and the logs that go with it,
/// out of the way. What was set aside before makes room.
fn set_aside(dir: &Path) -> io::Result<()> {
    let aside = dir.join("unreadable");
    match fs::remove_dir_all(&aside) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::create_dir(&aside)?;
    for entry in fs::read_dir(dir)?.flatten() {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if text == "checkpoint.bin" || text.starts_with("output.") {
            fs::rename(entry.path(), aside.join(&name))?;
        }
    }
    Ok(())
}

/// Splits a log into records, stopping at a record cut short by a crash.
/// Records of a kind this build does not know are passed over.
fn parse(mut log: &[u8]) -> Vec<Record> {
    let mut records = Vec::new();
    while let Some((&tag, rest)) = log.split_first() {
        let Some((len, rest)) = rest.split_first_chunk::<4>() else {
            break;
        };
        let len = u32::from_le_bytes(*len) as usize;
        let Some((payload, rest)) = rest.split_at_checked(len) else {
            break;
        };
        match tag {
            TAG_OUTPUT => records.push(Record::Output(payload.to_vec())),
            TAG_RESIZE => {
                if let Ok(Some(size)) = cbor::from_slice(payload) {
                    records.push(Record::Resize(size));
                }
            }
            _ => {}
        }
        log = rest;
    }
    records
}

/// Replaces a file in one step, so that a reader never sees half of it.
fn replace(path: &Path, bytes: &[u8], sync: bool) -> io::Result<()> {
    let temporary = path.with_extension("tmp");
    let mut file = File::create(&temporary)?;
    file.write_all(bytes)?;
    if sync {
        file.sync_data()?;
    }
    drop(file);
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use rttx_term::{Emulator, Options};

    use super::*;

    fn meta() -> Meta {
        Meta {
            id: PaneId::new(),
            name: Some("build".to_owned()),
            launch: Launch {
                cwd: Some("/tmp".to_owned()),
                ..Launch::default()
            },
            created_ms: 1,
            size: Size::new(20, 5),
            status: PaneStatus::Running { pid: 7 },
            title: None,
            cwd: None,
            running: Some("make".to_owned()),
            unknown: Unknown::new(),
        }
    }

    /// The terminal a loaded pane would show.
    fn rebuilt(loaded: &Loaded) -> Vec<String> {
        let mut emulator = loaded.checkpoint.as_ref().map_or_else(
            || Emulator::new(loaded.meta.size, Options::default()),
            |checkpoint| Emulator::restore(checkpoint, Options::default()),
        );
        for record in &loaded.records {
            match record {
                Record::Output(bytes) => drop(emulator.advance(bytes)),
                Record::Resize(size) => drop(emulator.resize(*size)),
            }
        }
        emulator.text()
    }

    #[test]
    fn a_pane_is_rebuilt_from_its_checkpoint_and_the_log_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create(dir.path(), &meta()).unwrap();
        let mut emulator = Emulator::new(Size::new(20, 5), Options::default());

        let feed = |store: &mut Store, emulator: &mut Emulator, bytes: &[u8]| {
            store.output(bytes).unwrap();
            let _ = emulator.advance(bytes);
        };
        feed(&mut store, &mut emulator, b"before\r\n");
        store.checkpoint(&emulator.checkpoint().0).unwrap();
        assert_eq!(store.log_len(), 0);
        feed(&mut store, &mut emulator, b"after\r\n");
        store.resize(Size::new(30, 5)).unwrap();
        feed(&mut store, &mut emulator, b"resized");
        drop(store);

        let loaded = Store::load(dir.path()).unwrap();
        assert_eq!(loaded.meta.running.as_deref(), Some("make"));
        assert_eq!(loaded.records.len(), 3);
        assert_eq!(rebuilt(&loaded), vec!["before", "after", "resized", "", ""]);
    }

    #[test]
    fn a_pane_without_a_checkpoint_is_rebuilt_from_the_log_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create(dir.path(), &meta()).unwrap();
        store.output(b"only the log").unwrap();
        drop(store);
        assert_eq!(
            rebuilt(&Store::load(dir.path()).unwrap())[0],
            "only the log"
        );
    }

    #[test]
    fn a_record_cut_short_by_a_crash_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create(dir.path(), &meta()).unwrap();
        store.output(b"whole").unwrap();
        store.output(b"partial").unwrap();
        drop(store);
        let log = log_path(dir.path(), 0);
        let bytes = fs::read(&log).unwrap();
        fs::write(&log, &bytes[..bytes.len() - 3]).unwrap();

        let loaded = Store::load(dir.path()).unwrap();
        assert_eq!(loaded.records, vec![Record::Output(b"whole".to_vec())]);
    }

    #[test]
    fn appending_continues_after_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create(dir.path(), &meta()).unwrap();
        store.output(b"one ").unwrap();
        drop(store);
        let mut store = Store::load(dir.path()).unwrap().store;
        store.output(b"two").unwrap();
        drop(store);
        assert_eq!(rebuilt(&Store::load(dir.path()).unwrap())[0], "one two");
    }

    /// The directory of a pane with a checkpoint and output logged after
    /// it, and the checkpoint.
    fn checkpointed() -> (tempfile::TempDir, Checkpoint) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create(dir.path(), &meta()).unwrap();
        let mut emulator = Emulator::new(Size::new(20, 5), Options::default());
        let _ = emulator.advance(b"old");
        let checkpoint = emulator.checkpoint().0;
        store.checkpoint(&checkpoint).unwrap();
        store.output(b" news").unwrap();
        (dir, checkpoint)
    }

    #[test]
    fn a_checkpoint_that_cannot_be_read_is_set_aside_together_with_its_log() {
        let (dir, _) = checkpointed();
        let log = fs::read(log_path(dir.path(), 1)).unwrap();
        fs::write(dir.path().join("checkpoint.bin"), b"damaged").unwrap();

        let loaded = Store::load(dir.path()).unwrap();
        assert!(loaded.checkpoint.is_none());
        assert_eq!(loaded.records, vec![]);
        // Nothing was deleted.
        let aside = dir.path().join("unreadable");
        assert_eq!(fs::read(aside.join("checkpoint.bin")).unwrap(), b"damaged");
        assert_eq!(fs::read(log_path(&aside, 1)).unwrap(), log);
        // What is logged from now on is not mistaken for the old log.
        let mut store = loaded.store;
        store.output(b"fresh").unwrap();
        drop(store);
        assert_eq!(rebuilt(&Store::load(dir.path()).unwrap())[0], "fresh");

        // The next one that cannot be read takes the place of this one.
        fs::write(dir.path().join("checkpoint.bin"), b"damaged again").unwrap();
        assert!(Store::load(dir.path()).unwrap().checkpoint.is_none());
        assert_eq!(
            fs::read(aside.join("checkpoint.bin")).unwrap(),
            b"damaged again"
        );
        assert_eq!(fs::read(log_path(&aside, 0)).unwrap().len(), 5 + 5);
        assert!(!log_path(&aside, 1).exists());
    }

    #[test]
    fn a_checkpoint_with_more_in_it_than_this_build_knows_is_read() {
        let (dir, checkpoint) = checkpointed();
        let path = dir.path().join("checkpoint.bin");
        let written = fs::read(&path).unwrap();
        let newer = cbor::future::with_new_fields(&written);
        assert!(newer.len() > 5, "the file, the checkpoint and its parts");
        for bytes in newer {
            fs::write(&path, bytes).unwrap();
            let loaded = Store::load(dir.path()).unwrap();
            assert_eq!(loaded.checkpoint.as_ref(), Some(&checkpoint));
            assert_eq!(rebuilt(&loaded)[0], "old news");
            assert!(!dir.path().join("unreadable").exists());
        }
    }

    #[test]
    fn records_of_a_kind_this_build_does_not_know_are_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create(dir.path(), &meta()).unwrap();
        store.output(b"before ").unwrap();
        store
            .append(200, b"something a newer build records")
            .unwrap();
        store.resize(Size::new(30, 5)).unwrap();
        store.append(201, b"").unwrap();
        store.output(b"after").unwrap();
        drop(store);

        let loaded = Store::load(dir.path()).unwrap();
        assert_eq!(
            loaded.records,
            vec![
                Record::Output(b"before ".to_vec()),
                Record::Resize(Size::new(30, 5)),
                Record::Output(b"after".to_vec()),
            ]
        );
    }

    /// The log as the first build with this format wrote it: output, a
    /// resize, output. These bytes are never changed.
    #[test]
    fn a_log_of_an_older_build_is_read() {
        let log = [
            &[0, 3, 0, 0, 0][..],
            b"one",
            &[1, 6, 0, 0, 0, 0xa2, 0x00, 0x18, 0x1e, 0x01, 0x05],
            &[0, 3, 0, 0, 0],
            b"two",
        ]
        .concat();
        assert_eq!(
            parse(&log),
            vec![
                Record::Output(b"one".to_vec()),
                Record::Resize(Size::new(30, 5)),
                Record::Output(b"two".to_vec()),
            ]
        );
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create(dir.path(), &meta()).unwrap();
        store.output(b"one").unwrap();
        store.resize(Size::new(30, 5)).unwrap();
        store.output(b"two").unwrap();
        assert_eq!(fs::read(log_path(dir.path(), 0)).unwrap(), log);
    }

    /// `meta.json` as the first build with this format wrote it. This text
    /// is never changed.
    const META: &str = r#"{
  "id": "01900000-0000-7000-8000-000000000001",
  "name": "build",
  "launch": {
    "command": ["make", "-j8"],
    "env": [["LANG", "C"]],
    "cwd": "/srv/ci"
  },
  "created_ms": 1800000000000,
  "size": {
    "cols": 120,
    "rows": 40,
    "cell_width": 9,
    "cell_height": 18
  },
  "status": {
    "Running": {
      "pid": 4242
    }
  },
  "title": "make",
  "cwd": "/srv/ci/src",
  "running": "make -j8"
}"#;

    fn kept_meta() -> Meta {
        Meta {
            id: "01900000-0000-7000-8000-000000000001".parse().unwrap(),
            name: Some("build".to_owned()),
            launch: Launch {
                command: Some(vec!["make".to_owned(), "-j8".to_owned()]),
                env: vec![("LANG".to_owned(), "C".to_owned())],
                cwd: Some("/srv/ci".to_owned()),
                unknown: Unknown::new(),
            },
            created_ms: 1_800_000_000_000,
            size: Size {
                cols: 120,
                rows: 40,
                cell_width: 9,
                cell_height: 18,
            },
            status: PaneStatus::Running { pid: 4242 },
            title: Some("make".to_owned()),
            cwd: Some("/srv/ci/src".to_owned()),
            running: Some("make -j8".to_owned()),
            unknown: Unknown::new(),
        }
    }

    #[test]
    fn what_an_older_build_wrote_about_a_pane_is_read() {
        assert_eq!(serde_json::from_str::<Meta>(META).unwrap(), kept_meta());
        for (status, read) in [
            (
                r#"{"Exited": {"code": 2, "signal": null}}"#,
                PaneStatus::Exited {
                    code: Some(2),
                    signal: None,
                },
            ),
            (
                r#"{"Exited": {"code": null, "signal": 9}}"#,
                PaneStatus::Exited {
                    code: None,
                    signal: Some(9),
                },
            ),
            (
                r#"{"Failed": "no such program"}"#,
                PaneStatus::Failed("no such program".to_owned()),
            ),
        ] {
            let text = META.replace(
                "{\n    \"Running\": {\n      \"pid\": 4242\n    }\n  }",
                status,
            );
            assert_ne!(text, META);
            let meta: Meta = serde_json::from_str(&text).unwrap();
            assert_eq!(meta.status, read);
        }
    }

    #[test]
    fn what_is_missing_about_a_pane_is_filled_in() {
        let text =
            r#"{"id": "01900000-0000-7000-8000-000000000001", "size": {"cols": 80, "rows": 24}}"#;
        let meta: Meta = serde_json::from_str(text).unwrap();
        assert_eq!(
            meta,
            Meta {
                name: None,
                launch: Launch::default(),
                created_ms: 0,
                size: Size::new(80, 24),
                status: ended(),
                title: None,
                cwd: None,
                running: None,
                ..kept_meta()
            }
        );
    }

    #[test]
    fn what_a_newer_build_wrote_about_a_pane_is_kept_when_it_is_written_again() {
        let newer = META
            .replace(
                "\"name\": \"build\",",
                "\"name\": \"build\", \"group\": {\"of\": [1, 2]},",
            )
            .replace(
                "\"cwd\": \"/srv/ci\"\n",
                "\"cwd\": \"/srv/ci\", \"limits\": {\"cpu\": 2}\n",
            )
            .replace(
                "{\n    \"Running\": {\n      \"pid\": 4242\n    }\n  }",
                "{\"Paused\": {\"by\": \"me\"}}",
            );
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("meta.json"), &newer).unwrap();

        let mut loaded = Store::load(dir.path()).unwrap();
        // A state this build does not know is that of a pane without a
        // program.
        assert_eq!(loaded.meta.status, ended());
        assert_eq!(loaded.meta.name.as_deref(), Some("build"));
        loaded.meta.title = Some("changed".to_owned());
        loaded.store.save_meta(&loaded.meta).unwrap();

        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("meta.json")).unwrap()).unwrap();
        assert_eq!(written["title"], "changed");
        assert_eq!(written["group"], serde_json::json!({"of": [1, 2]}));
        assert_eq!(written["launch"]["limits"], serde_json::json!({"cpu": 2}));
        assert_eq!(written["launch"]["cwd"], "/srv/ci");
    }

    #[test]
    fn commands_are_listed_one_object_to_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::create(dir.path(), &meta()).unwrap();
        store.command("make -j8", 1_800_000_000_000).unwrap();
        store
            .command("echo 'two\nlines'\t\"x\"", 1_800_000_000_001)
            .unwrap();
        let text = fs::read_to_string(dir.path().join("commands.jsonl")).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            lines,
            [
                serde_json::json!({"at_ms": 1_800_000_000_000_u64, "line": "make -j8"}),
                serde_json::json!({"at_ms": 1_800_000_000_001_u64, "line": "echo 'two\nlines'\t\"x\""}),
            ]
        );
    }

    #[test]
    fn removing_a_pane_deletes_its_directory() {
        let dir = tempfile::tempdir().unwrap();
        let pane = dir.path().join("pane");
        Store::create(&pane, &meta()).unwrap().remove().unwrap();
        assert!(!pane.exists());
    }
}
