//! Commands for a person at the host: see what the server holds, and stop it.
//!
//! They talk to the server as any client does, and never start one.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use rttx_proto::codec::{self, Incoming, Outgoing};
use rttx_proto::message::{ClientMessage, PaneInfo, PaneStatus, Request, Response, ServerMessage};
use rttx_proto::{Hello, PROTOCOL_VERSION};
use uuid::Uuid;

use crate::paths::Paths;

/// How long the server gets to answer.
const PATIENCE: Duration = Duration::from_secs(10);

/// Prints the server's panes.
pub(crate) fn list(paths: &Paths) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let Some(mut server) = Server::find(paths)? else {
        return writeln!(out, "The server is not running.");
    };
    let Response::Panes(panes) = server.ask(Request::ListPanes)? else {
        return Err(io::Error::other("unexpected answer"));
    };
    if panes.is_empty() {
        return writeln!(out, "No panes.");
    }
    for pane in &panes {
        writeln!(out, "{}", describe(pane))?;
    }
    Ok(())
}

/// Stops the server. Panes are saved to be restored by the next start, or
/// closed for good.
pub(crate) fn stop(paths: &Paths, close_panes: bool) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let Some(mut server) = Server::find(paths)? else {
        return writeln!(out, "The server is not running.");
    };
    server.ask(Request::Shutdown {
        kill_panes: close_panes,
    })?;
    // The server closes the connection once it is done.
    while server.read()?.is_some() {}
    writeln!(out, "The server has stopped.")
}

/// One line about a pane.
fn describe(pane: &PaneInfo) -> String {
    let status = match &pane.status {
        Some(PaneStatus::Running { pid }) => format!("running, pid {pid}"),
        Some(PaneStatus::Exited {
            code: Some(code), ..
        }) => format!("exited with code {code}"),
        Some(PaneStatus::Exited {
            signal: Some(signal),
            ..
        }) => format!("ended by signal {signal}"),
        Some(PaneStatus::Exited { .. }) => "exited".to_owned(),
        Some(PaneStatus::Failed(reason)) => format!("failed: {reason}"),
        // The control command and the server are one executable, but the
        // server may have been replaced since this one was installed.
        None => "in a state this version does not know".to_owned(),
    };
    let holder = pane
        .holder
        .as_ref()
        .map_or_else(|| "free".to_owned(), |holder| holder.name.clone());
    let what = pane
        .name
        .as_deref()
        .or(pane.command.as_deref())
        .unwrap_or(pane.title.as_str());
    let cwd = pane.cwd.as_deref().unwrap_or_default();
    format!("{}  {status}  [{holder}]  {cwd}  {what}", pane.id)
        .trim_end()
        .to_owned()
}

/// A connection to the running server.
struct Server {
    stream: UnixStream,
    requests: u32,
}

impl Server {
    /// Connects and introduces itself, if a server is running.
    fn find(paths: &Paths) -> io::Result<Option<Self>> {
        let Ok(stream) = UnixStream::connect(paths.socket()) else {
            return Ok(None);
        };
        stream.set_read_timeout(Some(PATIENCE))?;
        let mut server = Self {
            stream,
            requests: 0,
        };
        server.send(Outgoing::Hello(&Hello {
            protocol: PROTOCOL_VERSION,
            build: env!("CARGO_PKG_VERSION").to_owned(),
            name: "rttx-server".to_owned(),
            id: Uuid::now_v7(),
        }))?;
        match server.read()? {
            Some(Incoming::Hello(hello)) if hello.protocol == PROTOCOL_VERSION => Ok(Some(server)),
            Some(Incoming::Hello(hello)) => Err(io::Error::other(format!(
                "the running server is version {} and speaks another protocol",
                hello.build
            ))),
            _ => Err(io::Error::other("the server did not introduce itself")),
        }
    }

    fn send(&mut self, message: Outgoing<'_, ClientMessage>) -> io::Result<()> {
        let bytes = codec::encode(message).map_err(io::Error::other)?;
        self.stream.write_all(&bytes)
    }

    /// The next message, or `None` once the server has closed the connection.
    fn read(&mut self) -> io::Result<Option<Incoming<ServerMessage>>> {
        let mut header = [0; codec::HEADER_LEN];
        match self.stream.read_exact(&mut header) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(error) => return Err(error),
        }
        let mut body = vec![0; codec::body_len(header).map_err(io::Error::other)?];
        self.stream.read_exact(&mut body)?;
        codec::decode(&body).map(Some).map_err(io::Error::other)
    }

    /// Sends a request and waits for its answer, skipping what else arrives.
    fn ask(&mut self, request: Request) -> io::Result<Response> {
        self.requests += 1;
        let id = self.requests;
        self.send(Outgoing::Message(&ClientMessage::request(id, request)))?;
        loop {
            match self.read()? {
                Some(Incoming::Message(ServerMessage::Response {
                    id: answered,
                    result,
                })) if answered == id => {
                    return result.map_err(io::Error::other);
                }
                Some(_) => {}
                None => return Err(io::Error::other("the server closed the connection")),
            }
        }
    }
}
