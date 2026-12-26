//! A server in a sandbox and a client to talk to it, for tests.
//!
//! Every test gets its own server with its own directories, started the way
//! a real client starts one: by running `rttx-server attach`. Nothing waits
//! forever: a server that does not answer fails the test.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test support"
)]

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use rttx_proto::codec::{self, Incoming, Outgoing};
use rttx_proto::ids::PaneId;
use rttx_proto::input::{Input, Key, KeyEvent, Mods};
use rttx_proto::message::{
    ClientMessage, Error, Event, PaneInfo, PaneSpec, Request, Response, ServerMessage,
};
use rttx_proto::screen::{Frame, Palette, Size};
use rttx_proto::{Hello, PROTOCOL_VERSION};
use uuid::Uuid;

/// How long anything may take before the test fails.
pub(crate) const PATIENCE: Duration = Duration::from_secs(20);

/// A server with directories of its own. Stopped, with its programs, when
/// dropped.
pub(crate) struct Sandbox {
    home: tempfile::TempDir,
    shell: String,
}

impl Sandbox {
    pub(crate) fn new() -> Self {
        Self::with_shell("/bin/bash")
    }

    /// A sandbox whose panes run this shell.
    pub(crate) fn with_shell(shell: &str) -> Self {
        Self {
            home: tempfile::tempdir().unwrap(),
            shell: shell.to_owned(),
        }
    }

    pub(crate) fn home(&self) -> &Path {
        self.home.path()
    }

    /// Directory of a pane's saved state.
    pub(crate) fn pane_dir(&self, pane: PaneId) -> PathBuf {
        self.home().join("state/panes").join(pane.to_string())
    }

    fn attach(&self) -> Child {
        Command::new(env!("CARGO_BIN_EXE_rttx-server"))
            .arg("attach")
            .env("RTTX_HOME", self.home())
            .env("HOME", self.home())
            .env("SHELL", &self.shell)
            .env_remove("PROMPT_COMMAND")
            // What a shell reads and keeps is in the sandbox's home.
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("ZDOTDIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap()
    }

    /// Connects a client, starting the server if it is not running.
    pub(crate) fn connect(&self, name: &str) -> Client {
        self.connect_as(name, Uuid::now_v7())
    }

    /// Connects a client with a given identity, as when it reconnects.
    pub(crate) fn connect_as(&self, name: &str, id: Uuid) -> Client {
        let mut client = Client::start(self.attach(), id);
        let server = client.introduce(&Hello {
            protocol: PROTOCOL_VERSION,
            build: "test".to_owned(),
            name: name.to_owned(),
            id,
        });
        client.server = Some(server);
        client
    }

    /// Runs one of the server's commands for people and returns what it printed.
    pub(crate) fn command(&self, arguments: &[&str]) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_rttx-server"))
            .args(arguments)
            .env("RTTX_HOME", self.home())
            .output()
            .unwrap();
        assert!(output.status.success(), "{arguments:?} failed: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Runs `attach` without introducing a client, to speak the protocol by hand.
    pub(crate) fn raw(&self) -> Client {
        Client::start(self.attach(), Uuid::now_v7())
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // Only if a server is there: connecting would start one.
        if self.home().join("run/server.sock").exists() {
            let mut client = self.connect("cleanup");
            let _ = client.request(Request::Shutdown { kill_panes: true });
            client.wait_closed();
        }
    }
}

/// A client connection, with a copy of every attached pane's screen.
pub(crate) struct Client {
    pub(crate) id: Uuid,
    /// The server's introduction.
    pub(crate) server: Option<Hello>,
    child: Child,
    stdin: Option<ChildStdin>,
    incoming: Receiver<Incoming<ServerMessage>>,
    /// Events received while waiting for something else.
    events: VecDeque<Event>,
    screens: HashMap<PaneId, Frame>,
    next_request: u32,
    /// Confirm frames as they arrive. Turn off to play a slow client.
    pub(crate) acknowledge: bool,
    /// Frames received per pane.
    pub(crate) frames: HashMap<PaneId, u64>,
}

impl Client {
    fn start(mut child: Child, id: Uuid) -> Self {
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().unwrap();
        let (sender, incoming) = mpsc::channel();
        std::thread::spawn(move || {
            loop {
                let mut header = [0; codec::HEADER_LEN];
                if stdout.read_exact(&mut header).is_err() {
                    break;
                }
                let mut body = vec![0; codec::body_len(header).expect("a frame of a sane length")];
                if stdout.read_exact(&mut body).is_err() {
                    break;
                }
                let message = codec::decode(&body).expect("a well-formed message");
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            id,
            server: None,
            child,
            stdin,
            incoming,
            events: VecDeque::new(),
            screens: HashMap::new(),
            next_request: 0,
            acknowledge: true,
            frames: HashMap::new(),
        }
    }

    pub(crate) fn send(&mut self, message: &ClientMessage) {
        self.write(&codec::encode(Outgoing::Message(message)).unwrap());
    }

    /// Introduces the client and returns the server's introduction.
    pub(crate) fn introduce(&mut self, hello: &Hello) -> Hello {
        self.write(&codec::encode(Outgoing::<ClientMessage>::Hello(hello)).unwrap());
        self.read_hello()
    }

    /// The server's introduction, which must be what comes next.
    pub(crate) fn read_hello(&self) -> Hello {
        match self.next_incoming() {
            Some(Incoming::Hello(hello)) => hello,
            other => panic!("expected the server's hello, got {other:?}"),
        }
    }

    /// Asks the server to make way for the version of this client.
    pub(crate) fn replace(&mut self) {
        self.write(&codec::encode(Outgoing::<ClientMessage>::Replace).unwrap());
    }

    /// Sends the body of a message as it is, as a client would that says
    /// what this build of the protocol cannot.
    pub(crate) fn send_body(&mut self, body: &[u8]) {
        let mut bytes = u32::try_from(body.len()).unwrap().to_le_bytes().to_vec();
        bytes.extend(body);
        self.write(&bytes);
    }

    fn write(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().expect("the connection is open");
        stdin
            .write_all(bytes)
            .and_then(|()| stdin.flush())
            .expect("the server takes messages");
    }

    /// What the server sends next, or `None` once the connection is closed.
    fn next_incoming(&self) -> Option<Incoming<ServerMessage>> {
        match self.incoming.recv_timeout(PATIENCE) {
            Ok(message) => Some(message),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => panic!("the server did not answer in time"),
        }
    }

    /// The next message, or `None` once the connection is closed.
    pub(crate) fn next_message(&self) -> Option<ServerMessage> {
        match self.next_incoming()? {
            Incoming::Message(message) => Some(message),
            other => panic!("expected a message, got {other:?}"),
        }
    }

    /// Takes in an event: frames update the screens, the rest is queued.
    fn take(&mut self, event: Event) {
        if let Event::Frame { pane, update } = &event {
            let screen = self
                .screens
                .entry(*pane)
                .or_insert_with(|| Frame::blank(update.size));
            screen.apply(update).expect("a frame that applies");
            *self.frames.entry(*pane).or_default() += 1;
            if self.acknowledge {
                self.send(&ClientMessage::FrameAck {
                    pane: *pane,
                    seq: update.seq,
                });
            }
        }
        self.events.push_back(event);
    }

    pub(crate) fn request(&mut self, request: Request) -> Result<Response, Error> {
        self.next_request += 1;
        let id = self.next_request;
        self.send(&ClientMessage::request(id, request));
        loop {
            match self.next_message() {
                Some(ServerMessage::Response {
                    id: answered,
                    result,
                }) if answered == id => {
                    return result;
                }
                Some(ServerMessage::Event(event)) => self.take(event),
                Some(ServerMessage::Response { id, .. }) => {
                    panic!("an answer to {id}, not {}", self.next_request)
                }
                None => panic!("the server closed the connection"),
            }
        }
    }

    /// Waits for an event the function accepts and returns what it made of it.
    pub(crate) fn wait_for<T>(
        &mut self,
        what: &str,
        mut accept: impl FnMut(&Event) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + PATIENCE;
        let mut seen = 0;
        loop {
            while seen < self.events.len() {
                if let Some(found) = accept(&self.events[seen]) {
                    self.events.remove(seen);
                    return found;
                }
                seen += 1;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.incoming.recv_timeout(left) {
                Ok(Incoming::Message(ServerMessage::Event(event))) => self.take(event),
                Ok(other) => panic!("unexpected {other:?}"),
                Err(error) => {
                    panic!(
                        "gave up waiting for {what} ({error}); screens: {:#?}",
                        self.texts()
                    )
                }
            }
        }
    }

    /// Waits until a pane's screen satisfies the condition.
    pub(crate) fn wait_screen(
        &mut self,
        pane: PaneId,
        what: &str,
        done: impl Fn(&str) -> bool,
    ) -> String {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let text = self.text(pane);
            if done(&text) {
                return text;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.incoming.recv_timeout(left) {
                Ok(Incoming::Message(ServerMessage::Event(event))) => self.take(event),
                Ok(other) => panic!("unexpected {other:?}"),
                Err(error) => {
                    panic!("gave up waiting for {what} ({error}); the screen shows:\n{text}")
                }
            }
        }
    }

    /// Takes in whatever arrives during a pause.
    pub(crate) fn idle(&mut self, pause: Duration) {
        let deadline = Instant::now() + pause;
        while let Ok(Incoming::Message(ServerMessage::Event(event))) = self
            .incoming
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            self.take(event);
        }
    }

    /// Waits for the server to close the connection.
    pub(crate) fn wait_closed(&mut self) {
        while self.next_message().is_some() {}
        let _ = self.child.wait();
    }

    /// The pane's screen as this client has it.
    pub(crate) fn screen(&self, pane: PaneId) -> Option<&Frame> {
        self.screens.get(&pane)
    }

    pub(crate) fn text(&self, pane: PaneId) -> String {
        self.screens
            .get(&pane)
            .map(|frame| frame.text().join("\n"))
            .unwrap_or_default()
    }

    fn texts(&self) -> Vec<String> {
        self.screens.keys().map(|pane| self.text(*pane)).collect()
    }

    // Shorthands.

    pub(crate) fn create(&mut self, spec: PaneSpec) -> PaneInfo {
        match self.request(Request::CreatePane(spec)) {
            Ok(Response::Pane(info)) => info,
            other => panic!("could not create a pane: {other:?}"),
        }
    }

    /// Creates a pane running the shell and attaches to it.
    pub(crate) fn shell(&mut self) -> PaneInfo {
        let info = self.create(spec(None));
        self.attach(info.id, false).unwrap();
        info
    }

    pub(crate) fn attach(&mut self, pane: PaneId, takeover: bool) -> Result<PaneInfo, Error> {
        self.attach_sized(pane, Some(Size::new(80, 24)), takeover)
    }

    /// Attaches as a client that shows the pane at `size`, or that does
    /// not know yet how large it will show it.
    pub(crate) fn attach_sized(
        &mut self,
        pane: PaneId,
        size: Option<Size>,
        takeover: bool,
    ) -> Result<PaneInfo, Error> {
        self.screens.remove(&pane);
        let request = Request::Attach {
            pane,
            size,
            palette: Palette::default(),
            takeover,
        };
        match self.request(request)? {
            Response::Pane(info) => Ok(info),
            other => panic!("unexpected {other:?}"),
        }
    }

    pub(crate) fn panes(&mut self) -> Vec<PaneInfo> {
        match self.request(Request::ListPanes) {
            Ok(Response::Panes(panes)) => panes,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Types text into a pane, as a paste would.
    pub(crate) fn type_text(&mut self, pane: PaneId, text: &str) {
        self.send(&ClientMessage::Input {
            pane,
            input: Input::Text(text.to_owned()),
        });
    }

    pub(crate) fn press(&mut self, pane: PaneId, key: char, mods: Mods) {
        let event = KeyEvent::press(Key::Char(key), mods);
        self.send(&ClientMessage::Input {
            pane,
            input: Input::Key(event),
        });
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Closing our side ends `attach`.
        self.stdin = None;
        let _ = self.child.wait();
    }
}

/// A pane running `command`, or the shell.
pub(crate) fn spec(command: Option<&[&str]>) -> PaneSpec {
    PaneSpec {
        cwd: None,
        command: command.map(|argv| argv.iter().map(|arg| (*arg).to_owned()).collect()),
        env: vec![("PS1".to_owned(), "$ ".to_owned())],
        size: Size::new(80, 24),
        name: None,
        like: None,
    }
}

/// Whether a process exists.
pub(crate) fn alive(pid: u32) -> bool {
    // A process that ended but was not collected yet still has an entry.
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !stat
            .rsplit(')')
            .next()
            .unwrap_or_default()
            .trim_start()
            .starts_with('Z')
    })
}

/// Waits for a condition that the server reaches on its own.
pub(crate) fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "gave up waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The process that started `pid`.
pub(crate) fn parent(pid: u32) -> u32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    stat.rsplit(')')
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

pub(crate) fn kill(pid: u32, signal: rustix::process::Signal) {
    let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    rustix::process::kill_process(pid, signal).unwrap();
}
