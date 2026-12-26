//! A client's link to a real server.

#![allow(
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers shared by tests"
)]

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use pretty_assertions::assert_eq;
use rttx_client::{Identity, Link, LinkError, LinkEvent, State, Target};
use rttx_proto::input::Input;
use rttx_proto::message::{Event, PaneInfo, PaneStatus, Request, Response};
use rttx_proto::screen::{Frame, Palette, Size};
use rustix::process::Signal;
use support::{PATIENCE, Sandbox, kill, spec};
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

fn server() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rttx-server"))
}

fn surroundings(sandbox: &Sandbox) -> Vec<String> {
    let home = sandbox.home().display();
    vec![
        "env".to_owned(),
        "-u".to_owned(),
        "XDG_DATA_HOME".to_owned(),
        format!("RTTX_HOME={home}"),
        format!("HOME={home}"),
        "SHELL=/bin/bash".to_owned(),
    ]
}

/// The sandbox's server as one on this computer.
fn local(sandbox: &Sandbox) -> Target {
    Target::here(surroundings(sandbox))
}

/// The sandbox as another host: what stands in for `ssh` runs the command
/// it is given in a shell, as `ssh` would there.
fn remote(sandbox: &Sandbox) -> Target {
    let ssh = ["sh", "-c", r#"exec sh -c "$1""#, "ssh"].map(str::to_owned);
    Target::elsewhere(surroundings(sandbox).into_iter().chain(ssh))
}

fn open(target: Target) -> (Link, Reports) {
    let identity = Identity {
        name: "laptop".to_owned(),
        id: Uuid::now_v7(),
    };
    let (link, events) = Link::open(target, server(), identity);
    (link, Reports(events))
}

/// What a link reported, in order.
struct Reports(UnboundedReceiver<LinkEvent>);

impl Reports {
    async fn next(&mut self) -> LinkEvent {
        tokio::time::timeout(PATIENCE, self.0.recv())
            .await
            .expect("the link reports in time")
            .expect("the link is running")
    }

    /// The next change of state; events of the server before it are dropped.
    async fn state(&mut self) -> State {
        loop {
            if let LinkEvent::State(state) = self.next().await {
                return state;
            }
        }
    }

    /// Waits for the link to be connected and returns the states on the way.
    async fn online(&mut self) -> Vec<State> {
        let mut states = Vec::new();
        loop {
            let state = self.state().await;
            let done = matches!(state, State::Online(_));
            states.push(state);
            if done {
                return states;
            }
        }
    }

    /// Follows a pane's frames until its screen shows `text`, confirming
    /// each as a client does.
    async fn screen_with(&mut self, link: &Link, pane: &PaneInfo, text: &str) -> Frame {
        let mut screen = Frame::blank(pane.size);
        loop {
            if let LinkEvent::Server(Event::Frame { pane: id, update }) = self.next().await {
                assert_eq!(id, pane.id);
                screen.apply(&update).unwrap();
                link.acknowledge(id, update.seq);
                if screen.text().join("\n").contains(text) {
                    return screen;
                }
            }
        }
    }
}

async fn create(link: &Link) -> PaneInfo {
    let Ok(Response::Pane(pane)) = link.request(Request::CreatePane(spec(None))).await else {
        panic!("no pane was created");
    };
    let attach = Request::Attach {
        pane: pane.id,
        size: Some(Size::new(80, 24)),
        palette: Palette::default(),
        takeover: false,
    };
    assert!(link.request(attach).await.is_ok());
    pane
}

async fn worker(link: &Link) -> u32 {
    match link.request(Request::ServerInfo).await {
        Ok(Response::Server(info)) => info.pid,
        other => panic!("unexpected {other:?}"),
    }
}

fn names(states: &[State]) -> Vec<&'static str> {
    states
        .iter()
        .map(|state| match state {
            State::Connecting => "connecting",
            State::Installing => "installing",
            State::Updating => "updating",
            State::Online(_) => "online",
            State::Offline { .. } => "offline",
        })
        .collect()
}

#[tokio::test]
async fn requests_input_and_frames_travel_over_a_link() {
    let sandbox = Sandbox::new();
    let (link, mut reports) = open(local(&sandbox));
    assert_eq!(names(&reports.online().await), ["connecting", "online"]);

    let pane = create(&link).await;
    link.input(
        pane.id,
        Input::Text("echo over-the-$((20 + 3))-link\r".to_owned()),
    );
    reports.screen_with(&link, &pane, "over-the-23-link").await;

    let refused = link
        .request(Request::ClosePane {
            pane: rttx_proto::PaneId::new(),
        })
        .await;
    assert_eq!(
        refused,
        Err(LinkError::Server(rttx_proto::message::Error::NoSuchPane))
    );
}

#[tokio::test]
async fn a_lost_connection_is_made_again_and_the_panes_are_still_there() {
    let sandbox = Sandbox::new();
    let (link, mut reports) = open(local(&sandbox));
    let Some(State::Online(before)) = reports.online().await.pop() else {
        unreachable!()
    };
    let pane = create(&link).await;
    link.input(pane.id, Input::Text("echo before-the-loss\r".to_owned()));
    reports.screen_with(&link, &pane, "before-the-loss\n").await;

    kill(worker(&link).await, Signal::KILL);
    let State::Offline { retry, .. } = reports.state().await else {
        panic!("the loss was not reported");
    };
    assert_eq!(retry, Some(Duration::from_millis(500)));
    // Nothing is kept for later: the caller learns at once.
    assert_eq!(
        link.request(Request::ListPanes).await,
        Err(LinkError::Offline)
    );

    let Some(State::Online(after)) = reports.online().await.pop() else {
        unreachable!()
    };
    assert_ne!(before.id, after.id, "the server says that it started anew");
    let Ok(Response::Panes(panes)) = link.request(Request::ListPanes).await else {
        panic!("no answer");
    };
    assert_eq!(panes.len(), 1);
    assert_eq!(
        panes[0].status, pane.status,
        "the same program is still running"
    );
    assert_eq!(panes[0].holder, None, "attaching again is up to the client");
}

#[tokio::test]
async fn a_host_without_the_server_gets_it_installed_once() {
    let sandbox = Sandbox::new();
    let (link, mut reports) = open(remote(&sandbox));
    assert_eq!(
        names(&reports.online().await),
        ["connecting", "installing", "online"]
    );

    let versions = sandbox.home().join(".local/share/rttx/server");
    let installed: Vec<PathBuf> = std::fs::read_dir(&versions)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(installed.len(), 1);
    assert_eq!(
        std::fs::read(installed[0].join("rttx-server"))
            .unwrap()
            .len(),
        std::fs::read(server()).unwrap().len()
    );

    // The server over there is the installed one.
    let pane = create(&link).await;
    let Some(PaneStatus::Running { pid }) = pane.status else {
        panic!("not running")
    };
    assert!(Path::new(&format!("/proc/{pid}")).exists());

    let (_second, mut reports) = open(remote(&sandbox));
    assert_eq!(names(&reports.online().await), ["connecting", "online"]);
}

#[tokio::test]
async fn dropping_the_link_frees_its_panes() {
    let sandbox = Sandbox::new();
    let (link, mut reports) = open(local(&sandbox));
    reports.online().await;
    let pane = create(&link).await;

    let (observer, mut observed) = open(local(&sandbox));
    observed.online().await;
    drop((link, reports));
    loop {
        if let LinkEvent::Server(Event::PaneChanged(info)) = observed.next().await
            && info.id == pane.id
            && info.holder.is_none()
        {
            break;
        }
    }
    drop(observer);
}

#[tokio::test]
async fn without_a_server_to_run_the_link_waits_to_be_told_to_try_again() {
    let identity = Identity {
        name: "laptop".to_owned(),
        id: Uuid::now_v7(),
    };
    let (link, events) = Link::open(Target::local(), "/no/such/rttx-server".into(), identity);
    let mut reports = Reports(events);

    assert_eq!(reports.state().await, State::Connecting);
    let State::Offline {
        reason,
        retry: None,
    } = reports.state().await
    else {
        panic!("expected to stay offline");
    };
    assert!(reason.contains("/no/such/rttx-server"), "{reason}");

    link.retry();
    assert_eq!(reports.state().await, State::Connecting);
    assert!(matches!(
        reports.state().await,
        State::Offline { retry: None, .. }
    ));
}
