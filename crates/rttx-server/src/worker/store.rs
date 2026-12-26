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

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rttx_proto::ids::PaneId;
use rttx_proto::message::PaneStatus;
use rttx_proto::screen::Size;
use rttx_term::Checkpoint;
use serde::{Deserialize, Serialize};

/// Version of the checkpoint file. A checkpoint written by a server with
/// another version is ignored: the pane keeps running with an empty
/// scrollback. Change it whenever [`Checkpoint`] changes shape.
const CHECKPOINT_FORMAT: u32 = 1;

const TAG_OUTPUT: u8 = 0;
const TAG_RESIZE: u8 = 1;

/// How a pane's program is started.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Launch {
    /// Program and arguments; the user's shell when absent.
    pub(crate) command: Option<Vec<String>>,
    /// Variables added to the server's environment.
    pub(crate) env: Vec<(String, String)>,
    /// Directory to start in.
    pub(crate) cwd: Option<String>,
}

/// What a pane is and what it was doing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Meta {
    pub(crate) id: PaneId,
    pub(crate) name: Option<String>,
    pub(crate) launch: Launch,
    pub(crate) created_ms: u64,
    pub(crate) size: Size,
    pub(crate) status: PaneStatus,
    /// Title the program set.
    pub(crate) title: Option<String>,
    /// Directory the shell reported last.
    pub(crate) cwd: Option<String>,
    /// Command line the shell is running, if it said so.
    pub(crate) running: Option<String>,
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
        let saved =
            fs::read(dir.join("checkpoint.bin")).ok().and_then(
                |bytes| match postcard::from_bytes::<(u32, u64, Checkpoint)>(&bytes) {
                    Ok((CHECKPOINT_FORMAT, generation, checkpoint)) => {
                        Some((generation, checkpoint))
                    }
                    _ => None,
                },
            );
        let (generation, checkpoint, records) = if let Some((generation, checkpoint)) = saved {
            let log = fs::read(log_path(dir, generation)).unwrap_or_default();
            (generation, Some(checkpoint), parse(&log))
        } else if dir.join("checkpoint.bin").exists() {
            // Unreadable, or written by another version. The log that
            // follows it is of no use without it: start over.
            for entry in fs::read_dir(dir)?.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name == "checkpoint.bin" || name.starts_with("output.") {
                    fs::remove_file(entry.path())?;
                }
            }
            (0, None, Vec::new())
        } else {
            (
                0,
                None,
                parse(&fs::read(log_path(dir, 0)).unwrap_or_default()),
            )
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
        let payload = postcard::to_stdvec(&size).map_err(io::Error::other)?;
        self.append(TAG_RESIZE, &payload)
    }

    /// Bytes logged since the last checkpoint.
    pub(crate) const fn log_len(&self) -> u64 {
        self.log_len
    }

    /// Replaces the checkpoint and starts a new log.
    pub(crate) fn checkpoint(&mut self, checkpoint: &Checkpoint) -> io::Result<()> {
        let generation = self.generation + 1;
        let bytes = postcard::to_stdvec(&(CHECKPOINT_FORMAT, generation, checkpoint))
            .map_err(io::Error::other)?;
        let log = open_log(&self.dir, generation)?;
        replace(&self.dir.join("checkpoint.bin"), &bytes, true)?;
        let _ = fs::remove_file(log_path(&self.dir, self.generation));
        self.generation = generation;
        self.log = log;
        self.log_len = 0;
        Ok(())
    }

    /// Appends a line to the list of commands run in the pane.
    pub(crate) fn command(&self, line: &str, at_ms: u64) -> io::Result<()> {
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(self.dir.join("commands.log"))?;
        writeln!(file, "{at_ms}\t{}", line.replace('\n', "\\n"))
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

/// Splits a log into records, stopping at a record cut short by a crash.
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
                if let Ok(size) = postcard::from_bytes(payload) {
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

    #[test]
    fn a_checkpoint_of_another_version_is_ignored_together_with_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::create(dir.path(), &meta()).unwrap();
        let mut emulator = Emulator::new(Size::new(20, 5), Options::default());
        let _ = emulator.advance(b"old");
        store.checkpoint(&emulator.checkpoint().0).unwrap();
        store.output(b" news").unwrap();
        drop(store);
        let foreign =
            postcard::to_stdvec(&(CHECKPOINT_FORMAT + 1, 1_u64, "something else")).unwrap();
        fs::write(dir.path().join("checkpoint.bin"), foreign).unwrap();

        let loaded = Store::load(dir.path()).unwrap();
        assert!(loaded.checkpoint.is_none());
        assert_eq!(loaded.records, vec![]);
        // What is logged from now on is not mistaken for the old log.
        let mut store = loaded.store;
        store.output(b"fresh").unwrap();
        drop(store);
        assert_eq!(rebuilt(&Store::load(dir.path()).unwrap())[0], "fresh");
    }

    #[test]
    fn removing_a_pane_deletes_its_directory() {
        let dir = tempfile::tempdir().unwrap();
        let pane = dir.path().join("pane");
        Store::create(&pane, &meta()).unwrap().remove().unwrap();
        assert!(!pane.exists());
    }
}
