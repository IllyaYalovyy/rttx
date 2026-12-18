//! A daemon whose state survives restarts: a private set of directories, and
//! a real daemon process started and stopped in them.

use super::{TestClient, send_input};
use std::os::unix::fs::{MetadataExt, chown};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::{Child, Command};

const NOBODY: u32 = 65534;
const TIMEOUT: Duration = Duration::from_secs(15);

/// The directories one daemon installation lives in, across restarts.
pub struct Sandbox {
    root: tempfile::TempDir,
    binary: PathBuf,
    unprivileged_uid: Option<u32>,
    /// The daemon's `$SHELL`, read when the daemon starts.
    pub shell: PathBuf,
}

impl Sandbox {
    pub fn new() -> Self {
        let root = tempfile::TempDir::new().unwrap();
        let unprivileged_uid =
            (std::fs::metadata(root.path()).unwrap().uid() == 0).then_some(NOBODY);
        let mut binary = PathBuf::from(env!("CARGO_BIN_EXE_rttx-server"));
        if unprivileged_uid.is_some() {
            // The build directory need not be reachable by `nobody`.
            let copy = root.path().join("rttx-server");
            std::fs::copy(&binary, &copy).unwrap();
            binary = copy;
        }
        let shell = PathBuf::from("/bin/sh");
        let sandbox = Self { root, binary, unprivileged_uid, shell };
        sandbox.own(sandbox.root.path());
        for name in ["home", "run", "cache", "state"] {
            sandbox.create_dir(name);
        }
        sandbox
    }

    fn own(&self, path: &Path) {
        if let Some(uid) = self.unprivileged_uid {
            chown(path, Some(uid), Some(uid)).unwrap();
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.path().canonicalize().unwrap().join(name)
    }

    pub fn create_dir(&self, name: &str) -> PathBuf {
        let dir = self.path(name);
        std::fs::create_dir(&dir).unwrap();
        self.own(&dir);
        dir
    }

    pub async fn start_daemon(&self) -> (Child, TestClient) {
        let mut command = Command::new(&self.binary);
        command
            .args(["start", "--foreground"])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("SHELL", &self.shell)
            .env("HOME", self.path("home"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("XDG_CACHE_HOME", self.path("cache"))
            .env("XDG_STATE_HOME", self.path("state"))
            .current_dir(self.path("home"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(uid) = self.unprivileged_uid {
            command.uid(uid).gid(uid);
        }
        let daemon = command.spawn().expect("spawn daemon");

        let socket = self.path("run").join("rttx-server/v1/rttx-server.sock");
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        while tokio::net::UnixStream::connect(&socket).await.is_err() {
            assert!(tokio::time::Instant::now() < deadline, "daemon never accepted connections");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut client = TestClient::connect(&socket).await;
        client.handshake().await;
        (daemon, client)
    }
}

pub async fn stop_daemon(mut daemon: Child) {
    let pid = nix::unistd::Pid::from_raw(daemon.id().expect("daemon pid") as i32);
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).expect("signal daemon");
    let status = tokio::time::timeout(TIMEOUT, daemon.wait())
        .await
        .expect("daemon did not exit")
        .expect("wait for daemon");
    assert!(status.success(), "daemon must shut down cleanly, got {status}");
}

/// Type `line` into a pane and wait until its shell has printed `expected`.
pub async fn run_in_pane(
    client: &mut TestClient,
    runtime_id: &[u8],
    pane_id: &[u8],
    line: &str,
    expected: &str,
) {
    send_input(client, runtime_id, pane_id, format!("{line}\n").as_bytes()).await;
    let mut output = Vec::new();
    let seen = tokio::time::timeout(TIMEOUT, async {
        while !String::from_utf8_lossy(&output).contains(expected) {
            if let Some(rttx_proto::v3::server_envelope::Payload::OutputDelta(delta)) =
                client.recv().await.payload
                && delta.pane_id == pane_id
            {
                output.extend(delta.data);
            }
        }
    })
    .await;
    assert!(
        seen.is_ok(),
        "pane never printed {expected:?}; got {}",
        String::from_utf8_lossy(&output)
    );
}
