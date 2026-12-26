//! The workspace, told what happens and asked what it wants done.

use pretty_assertions::assert_eq;
use rttx_client::{LinkError, LinkEvent, State};
use rttx_model::colors::nightfall;
use rttx_model::hosts::{HostKey, HostKind, Hosts};
use rttx_model::keymap::Action;
use rttx_model::layout::{Axis, PaneRef, Rect};
use rttx_model::library::{Command, Library, Parameter, Place, RunMode};
use rttx_model::session::{Session, Visible};
use rttx_model::settings::RerunRule;
use rttx_model::settings::Settings;
use rttx_proto::Hello;
use rttx_proto::ids::{ClientId, PaneId};
use rttx_proto::input::{
    CellSide, Input, Key, KeyEvent, KeyKind, Mods, MouseButton, MouseEvent, MouseKind, NamedKey,
    SelectionCommand,
};
use rttx_proto::message::{
    ClientInfo, DetachReason, Error, Event, PaneInfo, PaneStatus, Request, Response,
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
        status: Some(PaneStatus::Running { pid: 100 }),
        size: Size::new(80, 24),
        holder: None,
        created_ms: 0,
        attention: false,
        busy: false,
    }
}

pub(crate) fn hello() -> Hello {
    Hello {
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
        reason: Some(DetachReason::TakenOver(other.clone())),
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
fn a_split_goes_next_to_the_pane_it_was_asked_for_whichever_has_the_keyboard_then() {
    let (mut workspace, first) = with_one_pane();
    let second = split(&mut workspace);

    // Asked for next to the first pane; the host is slow to answer, and
    // the keyboard is in the second by the time it does.
    workspace.focus(&first);
    workspace.act(Action::SplitDown);
    workspace.focus(&second);
    let third = serve(&mut workspace).pop().unwrap();

    let tab = workspace.session.active().unwrap();
    assert_eq!(tab.layout.panes(), [first, third.clone(), second]);
    assert_eq!(tab.focused, Some(third));
}

#[test]
fn one_tab_shows_panes_of_several_hosts() {
    let (mut workspace, here) = with_one_pane();
    let kind = HostKind::ssh("me@server");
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
    let [Effect::Request { purpose, .. }, Effect::Input { input, .. }] = effects.as_slice() else {
        panic!("expected a request and the end of the selection: {effects:?}");
    };
    assert_eq!(*input, Input::Selection(SelectionCommand::Clear));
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
    let kind = HostKind::ssh("server");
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
    let rule = RerunRule::new("^htop$", "htop");
    workspace.change_settings(|settings| settings.rerun_rules.push(rule.clone()));
    let asked = requests(&workspace.take_effects());
    let [(_, Request::SetConfig(config))] = asked.as_slice() else {
        panic!("expected the settings to be sent: {asked:?}");
    };
    assert_eq!(config.scrollback_lines, Some(20_000));
    let rules = config.rerun_rules.as_deref().unwrap();
    assert!(rules.contains(&rule.to_wire()));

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

/// Shows a frame in which the first four cells are selected, with the
/// given modes on.
fn select(workspace: &mut Workspace, pane: &PaneRef, modes: Modes, selected: bool, seq: u64) {
    let mut update = frame_with("selected", seq);
    update.modes = modes;
    if selected {
        update.selection = vec![Span {
            row: 0,
            start: 0,
            end: 4,
        }];
    }
    let event = Event::Frame {
        pane: pane.pane,
        update,
    };
    workspace.link_event(&pane.host, LinkEvent::Server(event));
    workspace.take_effects();
}

fn released(key: Key, mods: Mods) -> KeyEvent {
    KeyEvent {
        kind: KeyKind::Release,
        ..KeyEvent::press(key, mods)
    }
}

#[test]
fn with_the_smart_clipboard_ctrl_c_copies_a_selection_and_ctrl_v_pastes() {
    let (mut workspace, pane) = with_one_pane();
    let ctrl_c = chord(Mods::CTRL, Key::Char('c'));
    let ctrl_v = chord(Mods::CTRL, Key::Char('v'));
    select(&mut workspace, &pane, Modes::empty(), true, 1);

    // Unless asked for, the keys are the program's whatever is selected.
    workspace.key(ctrl_c.clone());
    workspace.key(ctrl_v.clone());
    assert_eq!(
        inputs(&workspace.take_effects()),
        [
            (pane.clone(), Input::Key(ctrl_c.clone())),
            (pane.clone(), Input::Key(ctrl_v.clone()))
        ]
    );

    workspace.change_settings(|settings| settings.smart_clipboard = true);
    workspace.take_effects();
    workspace.key(ctrl_c.clone());
    let effects = workspace.take_effects();
    assert_eq!(
        requests(&effects),
        [(local(), Request::CopySelection { pane: pane.pane })]
    );
    assert_eq!(
        inputs(&effects),
        [(pane.clone(), Input::Selection(SelectionCommand::Clear))],
        "the selection is let go of, and nothing interrupts the program"
    );
    // Neither is the key's release the program's.
    workspace.key(released(Key::Char('c'), Mods::CTRL));
    assert_eq!(workspace.take_effects(), []);

    // With nothing selected the key interrupts, as in every terminal.
    select(&mut workspace, &pane, Modes::empty(), false, 2);
    workspace.key(ctrl_c.clone());
    workspace.key(released(Key::Char('c'), Mods::CTRL));
    assert_eq!(
        inputs(&workspace.take_effects()),
        [
            (pane.clone(), Input::Key(ctrl_c)),
            (
                pane.clone(),
                Input::Key(released(Key::Char('c'), Mods::CTRL))
            )
        ]
    );

    workspace.key(ctrl_v);
    assert_eq!(
        workspace.take_effects(),
        [Effect::Paste {
            pane: pane.clone(),
            primary: false
        }]
    );

    // With more held than Ctrl the keys are what they always were.
    let both = Mods::CTRL | Mods::ALT;
    workspace.key(chord(both, Key::Char('v')));
    assert_eq!(
        inputs(&workspace.take_effects()),
        [(pane, Input::Key(chord(both, Key::Char('v'))))]
    );
}

#[test]
fn copying_nothing_says_once_how_to_select_where_a_program_has_the_mouse() {
    let (mut workspace, pane) = with_one_pane();
    select(&mut workspace, &pane, Modes::empty(), false, 1);
    workspace.act(Action::Copy);
    assert_eq!(workspace.notice, None, "a shell: nothing to explain");

    select(&mut workspace, &pane, Modes::MOUSE_REPORT, false, 2);
    workspace.act(Action::Copy);
    let hint = workspace.notice.take().expect("a hint");
    assert!(hint.contains("hold Shift while dragging"), "{hint}");
    workspace.act(Action::Copy);
    assert_eq!(workspace.notice, None, "said once for a pane");
}

#[test]
fn a_paste_of_several_lines_can_go_in_as_one() {
    let (mut workspace, pane) = with_one_pane();
    workspace.take_effects();
    workspace.paste(&pane, "make clean \n  make -j8\n".to_owned());
    assert!(matches!(
        workspace.dialog,
        Some(Dialog::ConfirmPaste { .. })
    ));
    workspace.paste_as_one_line();
    assert_eq!(workspace.dialog, None);
    assert_eq!(
        inputs(&workspace.take_effects()),
        [(pane, Input::Paste("make clean make -j8".to_owned()))]
    );

    // Another question is not answered by it.
    workspace.act(Action::RenameTab);
    workspace.paste_as_one_line();
    assert!(matches!(workspace.dialog, Some(Dialog::RenameTab { .. })));
}

#[test]
fn a_host_that_is_added_gets_a_tab_as_soon_as_it_is_connected() {
    let (mut workspace, _) = with_one_pane();
    workspace.toggle_tools(Tools::Hosts);
    let build = workspace.add_host("build", HostKind::ssh("ci@build.example"));
    workspace.new_tab_when_connected(&build);
    let effects = workspace.take_effects();
    assert!(
        effects.contains(&Effect::Open(build.clone())),
        "{effects:?}"
    );
    assert_eq!(requests(&effects), [], "nothing to ask of it yet");
    assert_eq!(workspace.session.tabs.len(), 1);

    connect(&mut workspace, &build, &[]);
    let created = serve(&mut workspace);
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].host, build);
    assert_eq!(workspace.session.tabs.len(), 2);
    assert_eq!(workspace.focused(), Some(&created[0]));
    assert_eq!(workspace.tools, None, "the list of hosts has done its work");

    // Connected again later, it gets no further tab.
    connect(&mut workspace, &build, &[created[0].pane]);
    assert_eq!(serve(&mut workspace), []);
}

#[test]
fn a_tab_asked_for_on_a_host_that_gave_up_does_not_open_later() {
    let (mut workspace, _) = with_one_pane();
    let build = workspace.add_host("build", HostKind::ssh("ci@build.example"));
    workspace.new_tab(&build);
    assert!(
        workspace.notice.take().is_some(),
        "the user is told to wait"
    );
    workspace.take_effects();

    let gave_up = State::Offline {
        reason: "Permission denied.".to_owned(),
        retry: None,
    };
    workspace.link_event(&build, LinkEvent::State(gave_up));
    connect(&mut workspace, &build, &[]);
    assert_eq!(serve(&mut workspace), []);

    // While it is only trying again, the tab is still wanted.
    workspace.new_tab(&build);
    let trying = State::Offline {
        reason: "No route to host.".to_owned(),
        retry: Some(std::time::Duration::from_secs(2)),
    };
    workspace.link_event(&build, LinkEvent::State(trying));
    connect(&mut workspace, &build, &[]);
    assert_eq!(serve(&mut workspace).len(), 1);
}

#[test]
fn a_command_saved_for_a_pane_of_its_own_is_typed_into_a_new_one() {
    let (mut workspace, first) = with_one_pane();
    let mut watch = Command::new("Watch", "tail -f log");
    watch.run_mode = RunMode::RunInNewPane;
    let id = watch.id;
    workspace.put_command(watch);
    workspace.take_effects();

    workspace.run_command(id);
    let mut typed = Vec::new();
    let mut created = Vec::new();
    // Answer as a server would, keeping what is sent to panes meanwhile.
    loop {
        let effects = workspace.take_effects();
        if effects.is_empty() {
            break;
        }
        typed.extend(inputs(&effects));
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
                }
                Request::Attach { pane, .. } => {
                    workspace.answer(&host, purpose, Ok(Response::Pane(info(pane))));
                }
                _ => {}
            }
        }
    }
    let [new] = created.as_slice() else {
        panic!("expected one new pane: {created:?}");
    };
    assert_ne!(*new, first);
    assert!(
        typed.contains(&(new.clone(), Input::Text("tail -f log\r".to_owned()))),
        "{typed:?}"
    );
    assert!(
        !typed.iter().any(|(pane, _)| *pane == first),
        "nothing is typed into the pane the command was chosen in: {typed:?}"
    );
    assert_eq!(workspace.session.tabs.len(), 1, "it is a split of the tab");
}

#[test]
fn an_open_menu_takes_the_keyboard_and_escape_closes_it_first() {
    let (mut workspace, pane) = with_one_pane();
    workspace.take_effects();
    let menu = Menu::Pane {
        pane,
        at: Some((10.0, 10.0)),
        link: None,
    };
    workspace.toggle_menu(menu.clone());
    assert!(!workspace.terminal_has_keyboard());
    workspace.stray_key(KeyEvent::char('x'));
    assert_eq!(inputs(&workspace.take_effects()), []);

    workspace.act(Action::RenamePane);
    workspace.stray_key(KeyEvent::press(Key::Named(NamedKey::Escape), Mods::empty()));
    assert_eq!(workspace.menu, None);
    assert!(workspace.dialog.is_some(), "one thing closes at a time");

    // Asked for twice, a menu closes.
    workspace.dismiss();
    workspace.toggle_menu(menu.clone());
    workspace.toggle_menu(menu);
    assert_eq!(workspace.menu, None);
}

#[test]
fn a_pressed_tab_goes_with_the_pointer_until_it_is_let_go_of() {
    let (mut workspace, _first) = with_one_pane();
    workspace.act(Action::NewTab);
    serve(&mut workspace);
    workspace.act(Action::NewTab);
    serve(&mut workspace);
    let ids: Vec<_> = workspace.session.tabs.iter().map(|tab| tab.id).collect();
    let order = |workspace: &Workspace| -> Vec<_> {
        workspace.session.tabs.iter().map(|tab| tab.id).collect()
    };

    // The pointer over the rows moves nothing by itself.
    workspace.carry_tab_to(2);
    assert_eq!(order(&workspace), ids);

    workspace.pick_up_tab(ids[0]);
    assert_eq!(workspace.session.active().map(|tab| tab.id), Some(ids[0]));
    workspace.take_effects();
    // Its own row: nothing to do, and nothing to save.
    workspace.carry_tab_to(0);
    assert_eq!(order(&workspace), ids);
    assert!(
        !workspace
            .take_effects()
            .contains(&Effect::Save(Stored::Session))
    );
    workspace.carry_tab_to(1);
    // A row says twice that the pointer came to it.
    workspace.carry_tab_to(1);
    assert_eq!(order(&workspace), [ids[1], ids[0], ids[2]]);
    workspace.carry_tab_to(2);
    assert_eq!(order(&workspace), [ids[1], ids[2], ids[0]]);
    assert!(
        workspace
            .take_effects()
            .contains(&Effect::Save(Stored::Session))
    );

    workspace.put_tab_down();
    workspace.carry_tab_to(0);
    assert_eq!(order(&workspace), [ids[1], ids[2], ids[0]]);
}

#[test]
fn tabs_can_be_moved_detached_and_closed_but_one() {
    let (mut workspace, first) = with_one_pane();
    workspace.act(Action::NewTab);
    let second = serve(&mut workspace).pop().unwrap();
    workspace.act(Action::NewTab);
    let third = serve(&mut workspace).pop().unwrap();
    let ids: Vec<_> = workspace.session.tabs.iter().map(|tab| tab.id).collect();
    let order = |workspace: &Workspace| -> Vec<_> {
        workspace.session.tabs.iter().map(|tab| tab.id).collect()
    };

    workspace.move_tab(ids[2], false);
    assert_eq!(order(&workspace), [ids[0], ids[2], ids[1]]);
    workspace.move_tab(ids[0], false);
    assert_eq!(order(&workspace), [ids[0], ids[2], ids[1]], "already first");
    workspace.move_tab(ids[0], true);
    assert_eq!(order(&workspace), [ids[2], ids[0], ids[1]]);
    workspace.move_tab(ids[1], true);
    assert_eq!(order(&workspace), [ids[2], ids[0], ids[1]], "already last");

    // The shortcuts move the tab that is shown.
    workspace.activate(ids[1]);
    workspace.act(Action::MoveTabUp);
    assert_eq!(order(&workspace), [ids[2], ids[1], ids[0]]);
    workspace.act(Action::MoveTabDown);
    assert_eq!(order(&workspace), [ids[2], ids[0], ids[1]]);
    workspace.take_effects();

    // A detached tab leaves the list; its pane is not closed.
    workspace.hide_tab(ids[1]);
    let effects = workspace.take_effects();
    assert_eq!(
        requests(&effects),
        [(local(), Request::Detach { pane: second.pane })]
    );
    assert_eq!(order(&workspace), [ids[2], ids[0]]);

    workspace.close_other_tabs(ids[2]);
    assert_eq!(
        requests(&workspace.take_effects()),
        [(local(), Request::ClosePane { pane: first.pane })]
    );
    assert!(workspace.info(&third).is_some());
}
