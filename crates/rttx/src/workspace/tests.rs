//! The workspace, told what happens and asked what it wants done.

use pretty_assertions::assert_eq;
use rttx_client::{LinkError, LinkEvent, State};
use rttx_model::colors::nightfall;
use rttx_model::hosts::{HostKey, HostKind, Hosts};
use rttx_model::keymap::Action;
use rttx_model::layout::{Axis, PaneRef, Rect};
use rttx_model::library::{Command, Library, Parameter, Place};
use rttx_model::session::{Session, Visible};
use rttx_model::settings::Settings;
use rttx_proto::ids::{ClientId, PaneId};
use rttx_proto::input::{
    CellSide, Input, Key, KeyEvent, Mods, MouseButton, MouseEvent, MouseKind, NamedKey,
};
use rttx_proto::message::{
    ClientInfo, DetachReason, Error, Event, Hello, PaneInfo, PaneStatus, Request, RerunRule,
    Response,
};
use rttx_proto::screen::{Frame, FrameUpdate, Line, Modes, Run, Size, Span};
use uuid::Uuid;

use super::*;

pub(crate) fn local() -> HostKey {
    HostKey::local()
}

/// A workspace with nothing saved, as on the very first start.
fn fresh() -> Workspace {
    let mut workspace = Workspace::new(
        Settings::default(),
        Hosts::default(),
        Library::default(),
        Session::default(),
        nightfall(),
    );
    workspace.set_geometry(Rect::new(0.0, 0.0, 1600.0, 900.0), (8.0, 16.0));
    workspace
}

pub(crate) fn info(id: PaneId) -> PaneInfo {
    PaneInfo {
        id,
        name: None,
        title: "bash".to_owned(),
        cwd: Some("/home/me".to_owned()),
        command: None,
        status: PaneStatus::Running { pid: 100 },
        size: Size::new(80, 24),
        holder: None,
        created_ms: 0,
        attention: false,
        busy: false,
    }
}

pub(crate) fn hello() -> Hello {
    Hello {
        magic: rttx_proto::MAGIC,
        protocol: rttx_proto::PROTOCOL_VERSION,
        build: "2.0.0".to_owned(),
        name: "host".to_owned(),
        id: Uuid::now_v7(),
    }
}

/// The host's link comes up and the host lists `panes`.
pub(crate) fn connect(workspace: &mut Workspace, host: &HostKey, panes: &[PaneId]) {
    workspace.link_event(host, LinkEvent::State(State::Online(hello())));
    let listed = panes.iter().map(|id| info(*id)).collect();
    workspace.answer(host, Purpose::List, Ok(Response::Panes(listed)));
}

/// The requests among the effects, with their hosts.
fn requests(effects: &[Effect]) -> Vec<(HostKey, Request)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Request { host, request, .. } => Some((host.clone(), request.clone())),
            _ => None,
        })
        .collect()
}

/// The input sent to panes among the effects.
fn inputs(effects: &[Effect]) -> Vec<(PaneRef, Input)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Input { pane, input } => Some((pane.clone(), input.clone())),
            _ => None,
        })
        .collect()
}

/// Answers the pending requests to create and attach panes the way a
/// server would, and returns the panes that were created.
pub(crate) fn serve(workspace: &mut Workspace) -> Vec<PaneRef> {
    let mut created = Vec::new();
    loop {
        let effects = workspace.take_effects();
        let mut answered = false;
        for effect in effects {
            let Effect::Request {
                host,
                request,
                purpose,
            } = effect
            else {
                continue;
            };
            match request {
                Request::CreatePane(_) => {
                    let pane = info(PaneId::new());
                    created.push(PaneRef::new(host.clone(), pane.id));
                    workspace.answer(&host, purpose, Ok(Response::Pane(pane)));
                    answered = true;
                }
                Request::Attach { pane, .. } => {
                    workspace.answer(&host, purpose, Ok(Response::Pane(info(pane))));
                    answered = true;
                }
                _ => {}
            }
        }
        if !answered {
            return created;
        }
    }
}

/// A workspace with the local host connected and one pane in one tab.
fn with_one_pane() -> (Workspace, PaneRef) {
    let mut workspace = fresh();
    connect(&mut workspace, &local(), &[]);
    let pane = serve(&mut workspace).pop().unwrap();
    (workspace, pane)
}

/// Adds a pane next to the focused one.
fn split(workspace: &mut Workspace) -> PaneRef {
    workspace.act(Action::SplitRight);
    serve(workspace).pop().unwrap()
}

fn chord(mods: Mods, key: Key) -> KeyEvent {
    KeyEvent::press(key, mods)
}

fn frame_with(text: &str, seq: u64) -> FrameUpdate {
    let mut frame = Frame::blank(Size::new(80, 24));
    frame.lines[0] = Line {
        runs: vec![Run {
            width: 1,
            cells: u16::try_from(text.chars().count()).unwrap(),
            text: text.to_owned(),
            ..Run::default()
        }],
        ..Line::default()
    };
    let mut update = Frame::diff(None, &frame, seq);
    update.reset = seq == 1;
    update
}

fn show_frame(workspace: &mut Workspace, pane: &PaneRef, text: &str, seq: u64) {
    let event = Event::Frame {
        pane: pane.pane,
        update: frame_with(text, seq),
    };
    workspace.link_event(&pane.host, LinkEvent::Server(event));
}

#[test]
fn the_first_start_opens_the_default_host_and_then_a_first_tab() {
    let mut workspace = fresh();
    assert_eq!(workspace.take_effects(), [Effect::Open(local())]);
    assert_eq!(workspace.session.tabs, Vec::new());

    workspace.link_event(&local(), LinkEvent::State(State::Online(hello())));
    let asked = requests(&workspace.take_effects());
    assert!(
        matches!(asked[0].1, Request::SetConfig(_)),
        "the host gets this client's settings"
    );
    assert_eq!(asked[1].1, Request::ListPanes);

    workspace.answer(&local(), Purpose::List, Ok(Response::Panes(Vec::new())));
    let pane = serve(&mut workspace).pop().unwrap();
    assert_eq!(workspace.session.tabs.len(), 1);
    assert_eq!(workspace.focused(), Some(&pane));
    assert_eq!(
        workspace.pane(&pane).unwrap().attachment,
        Attachment::Attached
    );

    // Only once: an emptied window stays empty until the user asks.
    workspace.link_event(&local(), LinkEvent::Server(Event::PaneRemoved(pane.pane)));
    assert_eq!(workspace.session.tabs, Vec::new());
    connect(&mut workspace, &local(), &[]);
    assert_eq!(serve(&mut workspace), Vec::new());
}

#[test]
fn panes_of_the_last_session_are_attached_and_ended_ones_are_dropped() {
    let (mut first, kept) = with_one_pane();
    let ended = split(&mut first);

    let mut workspace = Workspace::new(
        Settings::default(),
        Hosts::default(),
        Library::default(),
        first.session.clone(),
        nightfall(),
    );
    assert_eq!(workspace.take_effects(), [Effect::Open(local())]);
    assert_eq!(
        workspace.pane(&kept).unwrap().attachment,
        Attachment::Waiting
    );

    connect(&mut workspace, &local(), &[kept.pane]);
    let asked = requests(&workspace.take_effects());
    assert!(
        matches!(asked.last(), Some((_, Request::Attach { pane, takeover: false, .. })) if *pane == kept.pane)
    );
    assert!(workspace.pane(&ended).is_none());
    assert_eq!(workspace.session.panes(), [kept]);
}

#[test]
fn a_pane_someone_else_holds_is_left_alone_until_the_user_takes_it() {
    let (mut workspace, pane) = with_one_pane();
    let other = ClientInfo {
        id: ClientId::new(),
        name: "work".to_owned(),
    };
    workspace.link_event(&local(), LinkEvent::State(State::Online(hello())));
    workspace.answer(
        &local(),
        Purpose::List,
        Ok(Response::Panes(vec![info(pane.pane)])),
    );
    workspace.take_effects();
    let refusal = Err(LinkError::Server(Error::Held(other.clone())));
    workspace.answer(&local(), Purpose::Attach(pane.pane), refusal);
    assert_eq!(
        workspace.pane(&pane).unwrap().attachment,
        Attachment::Held(other.clone())
    );

    // Typing does nothing to a pane that is not ours.
    workspace.key(KeyEvent::char('x'));
    assert_eq!(inputs(&workspace.take_effects()), []);

    workspace.take_over(&pane);
    let asked = requests(&workspace.take_effects());
    assert!(matches!(asked[0].1, Request::Attach { takeover: true, .. }));

    // And the other way round.
    serve(&mut workspace);
    let taken = Event::Detached {
        pane: pane.pane,
        reason: DetachReason::TakenOver(other.clone()),
    };
    workspace.link_event(&local(), LinkEvent::Server(taken));
    assert_eq!(
        workspace.pane(&pane).unwrap().attachment,
        Attachment::TakenOver(other)
    );
}

#[test]
fn a_split_starts_where_the_focused_pane_is_and_takes_the_focus() {
    let (mut workspace, first) = with_one_pane();
    workspace.act(Action::SplitRight);
    let asked = requests(&workspace.take_effects());
    let [(host, Request::CreatePane(spec))] = asked.as_slice() else {
        panic!("expected one pane to be asked for: {asked:?}");
    };
    assert_eq!(host, &local());
    assert_eq!(
        spec.like,
        Some(first.pane),
        "the new shell starts in the same directory"
    );

    let second = split(&mut workspace);
    let tab = workspace.session.active().unwrap();
    assert_eq!(tab.layout.len(), 2);
    assert_eq!(tab.focused, Some(second));
}

#[test]
fn one_tab_shows_panes_of_several_hosts() {
    let (mut workspace, here) = with_one_pane();
    let kind = HostKind::Ssh {
        destination: "me@server".to_owned(),
        port: None,
        identity_file: None,
        jump: None,
    };
    let server = workspace.add_host("Server", kind);
    assert!(
        workspace
            .take_effects()
            .contains(&Effect::Open(server.clone()))
    );

    // Not before the host is there.
    workspace.split(Axis::Vertical, Some(&server));
    assert_eq!(requests(&workspace.take_effects()), Vec::new());
    assert!(workspace.notice.take().unwrap().contains("Server"));

    connect(&mut workspace, &server, &[]);
    workspace.take_effects();
    workspace.split(Axis::Vertical, Some(&server));
    let there = serve(&mut workspace).pop().unwrap();
    assert_eq!(there.host, server);
    assert_eq!(workspace.session.tabs.len(), 1);
    assert_eq!(
        workspace.session.active().unwrap().layout.panes(),
        [here, there]
    );

    // A new tab follows the focused pane's host.
    workspace.act(Action::NewTab);
    assert_eq!(requests(&workspace.take_effects())[0].0, server);
}

#[test]
fn frames_are_confirmed_only_for_panes_in_sight() {
    let (mut workspace, behind) = with_one_pane();
    workspace.act(Action::NewTab);
    let front = serve(&mut workspace).pop().unwrap();

    show_frame(&mut workspace, &front, "in front", 1);
    assert_eq!(
        workspace.take_effects(),
        [Effect::Acknowledge {
            pane: front,
            seq: 1
        }]
    );

    show_frame(&mut workspace, &behind, "behind", 1);
    assert_eq!(workspace.take_effects(), []);
    assert_eq!(workspace.pane(&behind).unwrap().frame.text()[0], "behind");

    // Coming into sight confirms it, and the server sends what came after.
    workspace.act(Action::PreviousTab);
    assert!(workspace.take_effects().contains(&Effect::Acknowledge {
        pane: behind,
        seq: 1
    }));
}

#[test]
fn a_frame_that_does_not_fit_makes_the_pane_start_afresh() {
    let (mut workspace, pane) = with_one_pane();
    let mut update = frame_with("x", 1);
    update.rows.push((99, Line::default()));
    workspace.link_event(
        &local(),
        LinkEvent::Server(Event::Frame {
            pane: pane.pane,
            update,
        }),
    );
    let asked = requests(&workspace.take_effects());
    assert!(
        matches!(asked.as_slice(), [(_, Request::Attach { .. })]),
        "{asked:?}"
    );
}

#[test]
fn a_lost_link_keeps_the_screens_and_attaches_again_when_it_is_back() {
    let (mut workspace, pane) = with_one_pane();
    show_frame(&mut workspace, &pane, "still here", 1);

    let offline = State::Offline {
        reason: "gone".to_owned(),
        retry: None,
    };
    workspace.link_event(&local(), LinkEvent::State(offline));
    let shown = workspace.pane(&pane).unwrap();
    assert_eq!(shown.attachment, Attachment::Waiting);
    assert_eq!(shown.frame.text()[0], "still here");
    workspace.key(KeyEvent::char('x'));
    assert_eq!(inputs(&workspace.take_effects()), []);

    connect(&mut workspace, &local(), &[pane.pane]);
    serve(&mut workspace);
    assert_eq!(
        workspace.pane(&pane).unwrap().attachment,
        Attachment::Attached
    );
}

#[test]
fn keys_are_shortcuts_first_and_input_for_the_focused_pane_otherwise() {
    let (mut workspace, first) = with_one_pane();
    let second = split(&mut workspace);

    workspace.key(KeyEvent::char('l'));
    assert_eq!(
        inputs(&workspace.take_effects()),
        [(second.clone(), Input::Key(KeyEvent::char('l')))]
    );

    workspace.key(chord(Mods::ALT, Key::Named(NamedKey::ArrowLeft)));
    assert_eq!(workspace.focused(), Some(&first));
    let effects = workspace.take_effects();
    assert_eq!(
        inputs(&effects),
        [
            (second.clone(), Input::Focus(false)),
            (first, Input::Focus(true))
        ],
        "programs that asked are told about the focus, and the shortcut is not typed"
    );

    // With broadcasting on, typing reaches every pane of the tab.
    workspace.act(Action::ToggleBroadcast);
    workspace.take_effects();
    workspace.key(KeyEvent::char('x'));
    let typed = inputs(&workspace.take_effects());
    assert_eq!(typed.len(), 2);
    assert!(typed.iter().any(|(pane, _)| pane == &second));
}

#[test]
fn nothing_is_typed_into_a_pane_behind_a_dialog_or_the_tools() {
    let (mut workspace, _) = with_one_pane();
    workspace.act(Action::ToggleTools);
    assert_eq!(workspace.tools, Some(Tools::Library));
    workspace.key(KeyEvent::char('x'));
    workspace.text("y".to_owned());
    assert_eq!(inputs(&workspace.take_effects()), []);

    // Shortcuts still work there.
    workspace.key(chord(Mods::CTRL | Mods::SHIFT, Key::Char('l')));
    assert_eq!(workspace.tools, None);
    workspace.key(KeyEvent::char('x'));
    assert_eq!(inputs(&workspace.take_effects()).len(), 1);
}

#[test]
fn keys_that_no_widget_took_serve_what_is_in_front() {
    let (mut workspace, pane) = with_one_pane();
    workspace.link_event(
        &local(),
        LinkEvent::Server(Event::PaneChanged(PaneInfo {
            command: Some("make".to_owned()),
            ..info(pane.pane)
        })),
    );
    let press = |key| KeyEvent::press(Key::Named(key), Mods::empty());

    // With nothing in front, a stray key is typed like any other.
    workspace.take_effects();
    assert_eq!(workspace.stray_key(press(NamedKey::Tab)), Stray::Done);
    assert_eq!(inputs(&workspace.take_effects()).len(), 1);

    // In the tools, Tab moves between fields and Escape closes them.
    workspace.toggle_tools(Tools::Hosts);
    assert_eq!(workspace.stray_key(press(NamedKey::Tab)), Stray::FocusNext);
    let back = KeyEvent::press(Key::Named(NamedKey::Tab), Mods::SHIFT);
    assert_eq!(workspace.stray_key(back), Stray::FocusPrevious);
    assert_eq!(workspace.stray_key(press(NamedKey::Escape)), Stray::Done);
    assert_eq!(workspace.tools, None);
    assert_eq!(inputs(&workspace.take_effects()), Vec::new());

    // Enter says yes to a question, Escape says no.
    workspace.close(vec![pane.clone()]);
    assert!(matches!(
        workspace.dialog,
        Some(Dialog::ConfirmClose { .. })
    ));
    workspace.stray_key(press(NamedKey::Escape));
    assert_eq!(workspace.dialog, None);
    assert_eq!(requests(&workspace.take_effects()), Vec::new());

    workspace.close(vec![pane.clone()]);
    workspace.stray_key(press(NamedKey::Enter));
    assert_eq!(workspace.dialog, None);
    assert_eq!(
        requests(&workspace.take_effects()),
        [(local(), Request::ClosePane { pane: pane.pane })]
    );
}

#[test]
fn the_leader_key_and_a_shortcut_run_a_saved_command() {
    let (mut workspace, pane) = with_one_pane();
    let mut status = Command::new("Status", "git status");
    status.shortcut = Some("g s".to_owned());
    workspace.put_command(status);
    workspace.take_effects();

    workspace.key(chord(Mods::CTRL, Key::Char(';')));
    workspace.key(KeyEvent::char('g'));
    assert_eq!(workspace.leader_typed(), Some("g"));
    assert_eq!(
        inputs(&workspace.take_effects()),
        [],
        "the sequence is not typed into the pane"
    );
    workspace.key(KeyEvent::char('s'));
    assert_eq!(workspace.leader_typed(), None);
    assert_eq!(
        inputs(&workspace.take_effects()),
        [(pane.clone(), Input::Text("git status\r".to_owned()))]
    );

    // A key that starts no shortcut ends the sequence and is dropped.
    workspace.key(chord(Mods::CTRL, Key::Char(';')));
    workspace.key(KeyEvent::char('z'));
    workspace.key(KeyEvent::char('a'));
    assert_eq!(
        inputs(&workspace.take_effects()),
        [(pane, Input::Key(KeyEvent::char('a')))]
    );
}

#[test]
fn a_command_with_placeholders_asks_for_their_values() {
    let (mut workspace, pane) = with_one_pane();
    let mut deploy = Command::new("Deploy", "deploy {{target}} --tag {{tag}}");
    deploy.parameters = vec![Parameter {
        default: Some("latest".to_owned()),
        ..Parameter::bare("tag")
    }];
    let id = deploy.id;
    workspace.put_command(deploy);
    workspace.take_effects();

    workspace.run_command(id);
    let Some(Dialog::Parameters { values, .. }) = &workspace.dialog else {
        panic!("expected to be asked: {:?}", workspace.dialog);
    };
    assert_eq!(values.get("target").map(String::as_str), Some(""));
    assert_eq!(inputs(&workspace.take_effects()), []);

    workspace.edit_dialog("target", "staging".to_owned());
    workspace.confirm();
    assert_eq!(workspace.dialog, None);
    let sent = inputs(&workspace.take_effects());
    let [(to, Input::Text(text))] = sent.as_slice() else {
        panic!("expected the command to be typed: {sent:?}");
    };
    assert_eq!(to, &pane);
    assert!(text.starts_with("deploy staging --tag "), "{text}");
}

#[test]
fn a_place_changes_the_directory_and_the_current_one_can_be_saved() {
    let (mut workspace, pane) = with_one_pane();
    workspace.save_place();
    assert_eq!(workspace.library.places.len(), 1);
    assert_eq!(workspace.library.places[0].name, "me");
    workspace.save_place();
    assert_eq!(
        workspace.library.places.len(),
        1,
        "the same directory is saved once"
    );
    assert!(
        workspace
            .take_effects()
            .contains(&Effect::Save(Stored::Library))
    );

    let place = Place::new("Logs", "/var/log/my app");
    let id = place.id;
    workspace.library.places.push(place);
    workspace.take_effects();
    workspace.go_to(id);
    assert_eq!(
        inputs(&workspace.take_effects()),
        [(pane, Input::Text("cd -- '/var/log/my app'\r".to_owned()))]
    );
}

#[test]
fn a_paste_that_a_shell_would_run_line_by_line_is_confirmed_first() {
    let (mut workspace, pane) = with_one_pane();
    workspace.act(Action::Paste);
    assert_eq!(
        workspace.take_effects(),
        [Effect::Paste {
            pane: pane.clone(),
            primary: false
        }]
    );

    workspace.paste(&pane, "one line".to_owned());
    assert_eq!(
        inputs(&workspace.take_effects()),
        [(pane.clone(), Input::Paste("one line".to_owned()))]
    );

    workspace.paste(&pane, "rm -rf a\nrm -rf b\n".to_owned());
    assert!(matches!(
        workspace.dialog,
        Some(Dialog::ConfirmPaste { .. })
    ));
    workspace.dismiss();
    workspace.confirm();
    assert_eq!(
        inputs(&workspace.take_effects()),
        [],
        "declined: nothing is pasted"
    );

    workspace.paste(&pane, "rm -rf a\nrm -rf b\n".to_owned());
    workspace.confirm();
    assert_eq!(inputs(&workspace.take_effects()).len(), 1);

    // A program that tells pasted text from typed text gets it directly.
    let mut update = frame_with("vim", 1);
    update.modes = Modes::BRACKETED_PASTE;
    workspace.link_event(
        &local(),
        LinkEvent::Server(Event::Frame {
            pane: pane.pane,
            update,
        }),
    );
    workspace.take_effects();
    workspace.paste(&pane, "two\nlines".to_owned());
    assert_eq!(workspace.dialog, None);
    assert_eq!(inputs(&workspace.take_effects()).len(), 1);
}

#[test]
fn closing_a_pane_asks_when_a_command_is_running_in_it() {
    let (mut workspace, first) = with_one_pane();
    let second = split(&mut workspace);

    // Idle: closed at once. The pane goes when the server says it is gone.
    workspace.act(Action::ClosePane);
    assert_eq!(
        requests(&workspace.take_effects()),
        [(local(), Request::ClosePane { pane: second.pane })]
    );
    assert_eq!(workspace.session.active().unwrap().layout.len(), 2);
    workspace.link_event(&local(), LinkEvent::Server(Event::PaneRemoved(second.pane)));
    assert_eq!(workspace.session.panes(), std::slice::from_ref(&first));
    assert_eq!(workspace.focused(), Some(&first));

    let busy = PaneInfo {
        command: Some("make".to_owned()),
        ..info(first.pane)
    };
    workspace.link_event(&local(), LinkEvent::Server(Event::PaneChanged(busy)));
    workspace.act(Action::CloseTab);
    assert_eq!(
        workspace.dialog,
        Some(Dialog::ConfirmClose {
            panes: vec![first.clone()],
            running: vec!["make".to_owned()]
        })
    );
    assert_eq!(requests(&workspace.take_effects()), []);
    workspace.confirm();
    assert_eq!(
        requests(&workspace.take_effects()),
        [(local(), Request::ClosePane { pane: first.pane })]
    );

    workspace.link_event(&local(), LinkEvent::Server(Event::PaneRemoved(first.pane)));
    assert!(
        workspace.session.tabs.is_empty(),
        "a tab goes with its last pane"
    );
}

#[test]
fn a_hidden_pane_keeps_running_and_can_be_shown_again() {
    let (mut workspace, first) = with_one_pane();
    let second = split(&mut workspace);

    workspace.hide(&second);
    assert_eq!(
        requests(&workspace.take_effects()),
        [(local(), Request::Detach { pane: second.pane })]
    );
    assert_eq!(workspace.session.panes(), [first]);
    let unshown: Vec<PaneId> = workspace
        .unshown(&local())
        .iter()
        .map(|info| info.id)
        .collect();
    assert_eq!(unshown, [second.pane]);

    workspace.show(&second, &Placement::NewTab);
    assert_eq!(workspace.session.tabs.len(), 2);
    assert_eq!(workspace.focused(), Some(&second));
    assert!(matches!(
        requests(&workspace.take_effects()).as_slice(),
        [(
            _,
            Request::Attach {
                takeover: false,
                ..
            }
        )]
    ));
    assert_eq!(workspace.unshown(&local()), Vec::<&PaneInfo>::new());
}

#[test]
fn the_server_learns_a_panes_size_once_it_is_known_and_when_it_changes() {
    let (mut workspace, pane) = with_one_pane();
    workspace.resized(&pane, Size::new(120, 40));
    workspace.resized(&pane, Size::new(120, 40));
    assert_eq!(
        inputs(&workspace.take_effects()),
        [(pane.clone(), Input::Resize(Size::new(120, 40)))]
    );

    // A pane that is not attached yet gets its size with the attachment.
    let offline = State::Offline {
        reason: "gone".to_owned(),
        retry: None,
    };
    workspace.link_event(&local(), LinkEvent::State(offline));
    workspace.resized(&pane, Size::new(100, 30));
    assert_eq!(inputs(&workspace.take_effects()), []);
    connect(&mut workspace, &local(), &[pane.pane]);
    let asked = requests(&workspace.take_effects());
    assert!(
        matches!(asked.last(), Some((_, Request::Attach { size, .. })) if *size == Some(Size::new(100, 30)))
    );
}

#[test]
fn a_pane_the_window_has_not_placed_yet_is_attached_at_the_size_it_has() {
    // A window that starts again knows its tabs, not yet how large it
    // shows their panes: the server must not be told a guess.
    let (workspace, pane) = with_one_pane();
    let mut restarted = Workspace::new(
        Settings::default(),
        Hosts::default(),
        Library::default(),
        workspace.session,
        nightfall(),
    );
    connect(&mut restarted, &local(), &[pane.pane]);
    let asked = requests(&restarted.take_effects());
    let sizes: Vec<_> = asked
        .iter()
        .filter_map(|(_, request)| match request {
            Request::Attach { size, .. } => Some(*size),
            _ => None,
        })
        .collect();
    assert_eq!(sizes, [None]);
    restarted.answer(
        &local(),
        Purpose::Attach(pane.pane),
        Ok(Response::Pane(info(pane.pane))),
    );

    // Once the window has laid the pane out, the server learns its size.
    restarted.resized(&pane, Size::new(132, 43));
    assert_eq!(
        inputs(&restarted.take_effects()),
        [(pane.clone(), Input::Resize(Size::new(132, 43)))]
    );
}

#[test]
fn the_list_of_tabs_says_where_each_tab_is_and_what_goes_on_in_it() {
    let (mut workspace, first) = with_one_pane();
    workspace.set_user(Some("/home/me".to_owned()), Some("me".to_owned()));
    workspace.act(Action::NewTab);
    let second = serve(&mut workspace).pop().unwrap();
    workspace.take_effects();
    let changed = |workspace: &mut Workspace, pane: &PaneRef, change: fn(&mut PaneInfo)| {
        let mut changed = info(pane.pane);
        change(&mut changed);
        workspace.link_event(&local(), LinkEvent::Server(Event::PaneChanged(changed)));
    };
    changed(&mut workspace, &first, |info| {
        info.cwd = Some("/home/me/src/rttx".to_owned());
    });
    changed(&mut workspace, &second, |info| info.cwd = None);

    let rows = workspace.tab_summaries();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (rows[0].place.as_str(), rows[0].active, rows[0].remote),
        ("~/src/rttx", false, false)
    );
    assert_eq!((rows[1].place.as_str(), rows[1].active), ("", true));
    assert_eq!(rows[0].health, Health::Connected);
    assert_eq!(rows[0].activity, Activity::Quiet);

    // A program in the tab behind writes: it is at work.
    changed(&mut workspace, &first, |info| info.busy = true);
    show_frame(&mut workspace, &first, "building", 2);
    assert_eq!(workspace.tab_summaries()[0].activity, Activity::Working);
    // It stops: what it wrote is still to be read.
    changed(&mut workspace, &first, |info| info.busy = false);
    assert_eq!(workspace.tab_summaries()[0].activity, Activity::Unread);
    // A bell is more pressing than both.
    workspace.link_event(&local(), LinkEvent::Server(Event::Bell(first.pane)));
    assert_eq!(workspace.tab_summaries()[0].activity, Activity::Alert);

    // Looking at the tab settles it.
    workspace.act(Action::PreviousTab);
    let rows = workspace.tab_summaries();
    assert_eq!((rows[0].activity, rows[0].active), (Activity::Quiet, true));

    // What is written in the tab in front is read as it comes.
    show_frame(&mut workspace, &first, "more", 3);
    assert_eq!(workspace.tab_summaries()[0].activity, Activity::Quiet);

    // A host that is gone shows on its tabs.
    let gone = State::Offline {
        reason: "gone".to_owned(),
        retry: Some(std::time::Duration::from_secs(5)),
    };
    workspace.link_event(&local(), LinkEvent::State(gone));
    assert_eq!(workspace.tab_summaries()[0].health, Health::Away);
}

#[test]
fn hiding_the_list_of_tabs_and_the_size_of_the_window_are_remembered() {
    let (mut workspace, _) = with_one_pane();
    workspace.take_effects();
    workspace.act(Action::ToggleTabs);
    assert!(workspace.session.tabs_hidden);
    assert_eq!(workspace.take_effects(), [Effect::Save(Stored::Session)]);

    workspace.window_resized(1280, 800);
    workspace.window_resized(1280, 800);
    assert_eq!(workspace.session.window, Some((1280, 800)));
    assert_eq!(workspace.take_effects(), [Effect::Save(Stored::Session)]);
}

#[test]
fn copying_cleans_the_text_and_a_finished_selection_can_copy_itself() {
    let (mut workspace, pane) = with_one_pane();
    workspace.act(Action::Copy);
    let effects = workspace.take_effects();
    let [Effect::Request { purpose, .. }] = effects.as_slice() else {
        panic!("expected a request: {effects:?}");
    };
    let text = Ok(Response::Text(Some("ls   \nnext".to_owned())));
    workspace.answer(&local(), purpose.clone(), text);
    assert_eq!(
        workspace.take_effects(),
        [Effect::Copy {
            text: "ls\nnext".to_owned(),
            primary: false
        }]
    );

    workspace.change_settings(|settings| settings.copy_on_select = true);
    let mut update = frame_with("selected", 1);
    update.selection = vec![Span {
        row: 0,
        start: 0,
        end: 4,
    }];
    workspace.link_event(
        &local(),
        LinkEvent::Server(Event::Frame {
            pane: pane.pane,
            update,
        }),
    );
    workspace.take_effects();
    let release = MouseEvent {
        kind: MouseKind::Release(MouseButton::Left),
        col: 4,
        row: 0,
        side: CellSide::Left,
        mods: Mods::empty(),
    };
    workspace.mouse(&pane, release);
    let effects = workspace.take_effects();
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::Request {
            request: Request::CopySelection { .. },
            purpose: Purpose::Copy { primary: true },
            ..
        }
    )));
}

#[test]
fn searching_goes_to_the_focused_pane_and_ends_with_the_bar() {
    let (mut workspace, pane) = with_one_pane();
    workspace.act(Action::Search);
    workspace.edit_search(|search| search.pattern = "needle".to_owned());
    workspace.find(false);
    let asked = requests(&workspace.take_effects());
    let [
        (
            _,
            Request::Search {
                query: Some(query), ..
            },
        ),
    ] = asked.as_slice()
    else {
        panic!("expected a search: {asked:?}");
    };
    assert_eq!((query.pattern.as_str(), query.backwards), ("needle", false));

    workspace.answer(
        &local(),
        Purpose::Search(pane.pane),
        Ok(Response::Found(false)),
    );
    assert_eq!(workspace.search.as_ref().unwrap().found, Some(false));

    assert!(workspace.dismiss());
    assert_eq!(workspace.search, None);
    assert_eq!(
        requests(&workspace.take_effects()),
        [(
            local(),
            Request::Search {
                pane: pane.pane,
                query: None
            }
        )]
    );
}

#[test]
fn a_tab_too_small_for_its_panes_shows_the_focused_one_alone() {
    let (mut workspace, first) = with_one_pane();
    let second = split(&mut workspace);
    assert!(matches!(workspace.visible(), Some(Visible::Tiled(panes)) if panes.len() == 2));

    // 60 columns are not enough for two panes of at least 40.
    workspace.set_geometry(Rect::new(0.0, 0.0, 480.0, 600.0), (8.0, 16.0));
    assert_eq!(
        workspace.visible(),
        Some(Visible::Single {
            pane: second,
            index: 1,
            total: 2
        })
    );

    // Sideways focus keys walk through the hidden panes.
    workspace.act(Action::FocusRight);
    assert_eq!(workspace.focused(), Some(&first));
    assert_eq!(
        workspace.visible(),
        Some(Visible::Single {
            pane: first,
            index: 0,
            total: 2
        })
    );
}

#[test]
fn resizing_stops_where_a_pane_would_become_too_small_to_show() {
    let (mut workspace, _first) = with_one_pane();
    split(&mut workspace);
    // 1600 pixels of 8 pixel cells: 200 columns, and panes of at least 40.
    workspace.take_effects();

    workspace.set_ratio(&[], 0.25);
    assert!(
        workspace
            .take_effects()
            .contains(&Effect::Save(Stored::Session))
    );
    let widths = |workspace: &Workspace| match workspace.visible() {
        Some(Visible::Tiled(panes)) => panes
            .iter()
            .map(|(_, place)| place.width)
            .collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert_eq!(widths(&workspace), vec![400.0, 1200.0]);

    // 10% would be 20 columns.
    workspace.set_ratio(&[], 0.1);
    assert_eq!(widths(&workspace), vec![400.0, 1200.0]);
    assert_eq!(workspace.take_effects(), Vec::new());

    // The keys for resizing stop there as well.
    for _ in 0..20 {
        workspace.act(Action::ResizeLeft);
    }
    let narrowest = widths(&workspace)[0];
    assert!((320.0..400.0).contains(&narrowest), "{narrowest}");
}

#[test]
fn removing_a_host_stops_showing_its_panes_and_drops_its_link() {
    let (mut workspace, here) = with_one_pane();
    let kind = HostKind::Ssh {
        destination: "server".to_owned(),
        port: None,
        identity_file: None,
        jump: None,
    };
    let server = workspace.add_host("Server", kind);
    connect(&mut workspace, &server, &[]);
    workspace.split(Axis::Horizontal, Some(&server));
    serve(&mut workspace);

    workspace.remove_host(&server);
    assert_eq!(workspace.session.panes(), [here]);
    let effects = workspace.take_effects();
    assert!(effects.contains(&Effect::Close(server.clone())));
    assert!(effects.contains(&Effect::Save(Stored::Hosts)));
    assert!(workspace.link(&server).is_none());
}

#[test]
fn changed_rules_reach_the_connected_hosts() {
    let (mut workspace, _) = with_one_pane();
    let rule = RerunRule {
        pattern: "^htop$".to_owned(),
        command: "htop".to_owned(),
    };
    workspace.change_settings(|settings| settings.rerun_rules.push(rule.clone()));
    let asked = requests(&workspace.take_effects());
    let [(_, Request::SetConfig(config))] = asked.as_slice() else {
        panic!("expected the settings to be sent: {asked:?}");
    };
    assert!(config.rerun_rules.contains(&rule));

    // Other changes stay here.
    workspace.change_settings(|settings| settings.audible_bell = true);
    assert_eq!(requests(&workspace.take_effects()), []);
}

#[test]
fn the_font_size_stays_within_bounds() {
    let (mut workspace, _) = with_one_pane();
    workspace.take_effects();
    workspace.act(Action::FontLarger);
    let larger = Settings::default().font_size + 1.0;
    assert!((workspace.settings.font_size - larger).abs() < f32::EPSILON);
    assert!(workspace.take_effects().contains(&Effect::Restyle));

    for _ in 0..100 {
        workspace.act(Action::FontSmaller);
    }
    assert!((workspace.settings.font_size - 6.0).abs() < f32::EPSILON);
    workspace.take_effects();
    workspace.act(Action::FontSmaller);
    assert_eq!(workspace.take_effects(), [], "nothing changes at the bound");
}

#[test]
fn notifications_are_for_panes_the_user_is_not_looking_at() {
    let (mut workspace, first) = with_one_pane();
    let second = split(&mut workspace);
    let about = |pane: &PaneRef| Event::Notification {
        pane: pane.pane,
        title: "Done".to_owned(),
        body: "make".to_owned(),
    };
    workspace.link_event(&local(), LinkEvent::Server(about(&second)));
    assert_eq!(workspace.take_effects(), []);
    workspace.link_event(&local(), LinkEvent::Server(about(&first)));
    assert_eq!(
        workspace.take_effects(),
        [Effect::Notify {
            title: "Done".to_owned(),
            body: "make".to_owned()
        }]
    );
}
