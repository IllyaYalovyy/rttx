//! Builds of different ages have to read each other's messages.
//!
//! Every kind of message is here with the bytes a build wrote for it. Those
//! bytes are never changed: a build that could not read them any more
//! would not work with the servers and clients that are out there. A
//! message that is new gets a new entry.
//!
//! To get the bytes of a new entry, leave them empty and run the test: it
//! prints what this build writes.

#![expect(clippy::too_many_lines, reason = "the lists of samples are long")]
#![allow(clippy::unwrap_used, reason = "helpers shared by tests")]

use minicbor::{Decode, Encode};
use pretty_assertions::assert_eq;
use rttx_proto::cbor::{self, future};
use rttx_proto::input::{
    CellSide, Input, Key, KeyEvent, KeyKind, KeyLocation, Mods, MouseButton, MouseEvent, MouseKind,
    NamedKey, Scroll, SelectionCommand, WheelEvent,
};
use rttx_proto::message::{
    ClientInfo, ClientMessage, DetachReason, Error, Event, PaneInfo, PaneSpec, PaneStatus, Request,
    RerunRule, Response, SearchQuery, ServerConfig, ServerInfo, ServerMessage, StopReason,
};
use rttx_proto::screen::{
    Attrs, Color, Cursor, CursorShape, FrameUpdate, Line, Modes, Palette, Rgb, Run, Size, Span,
    Style,
};
use rttx_proto::{ClientId, PaneId};
use uuid::Uuid;

fn pane() -> PaneId {
    PaneId::from_uuid(Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0001))
}

fn client() -> ClientInfo {
    ClientInfo {
        id: ClientId::from_uuid(Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_00c1)),
        name: "desk".to_owned(),
    }
}

fn info() -> PaneInfo {
    PaneInfo {
        id: pane(),
        name: Some("build".to_owned()),
        title: "make".to_owned(),
        cwd: Some("/srv/ci".to_owned()),
        command: Some("make -j8".to_owned()),
        status: Some(PaneStatus::Running { pid: 4242 }),
        size: Size {
            cols: 120,
            rows: 40,
            cell_width: 9,
            cell_height: 18,
        },
        holder: Some(client()),
        created_ms: 1_800_000_000_000,
        attention: true,
        busy: true,
    }
}

fn update() -> FrameUpdate {
    let red = Style {
        fg: Color::Indexed(1),
        bg: Color::Rgb(Rgb::new(10, 20, 30)),
        attrs: Attrs::BOLD | Attrs::UNDERCURL,
        underline: Some(Color::Indexed(4)),
        link: Some(0),
    };
    FrameUpdate {
        seq: 7,
        reset: true,
        size: Size::new(80, 24),
        scroll: -2,
        rows: vec![
            (
                0,
                Line {
                    runs: vec![
                        Run {
                            style: Style::default(),
                            width: 1,
                            cells: 5,
                            text: "hello".to_owned(),
                        },
                        Run {
                            style: red,
                            width: 2,
                            cells: 1,
                            text: "世".to_owned(),
                        },
                        Run {
                            style: Style::default(),
                            width: 1,
                            cells: 3,
                            text: String::new(),
                        },
                    ],
                    links: vec!["https://example.org".to_owned()],
                    wrapped: true,
                },
            ),
            (23, Line::default()),
        ],
        cursor: Cursor {
            col: 3,
            row: 23,
            shape: CursorShape::Beam,
            blinking: true,
        },
        modes: Modes::ALT_SCREEN | Modes::BRACKETED_PASTE,
        history: 1000,
        offset: 12,
        selection: vec![Span {
            row: 1,
            start: 2,
            end: 9,
        }],
        matches: vec![
            Span {
                row: 0,
                start: 0,
                end: 5,
            },
            Span {
                row: 4,
                start: 70,
                end: 80,
            },
        ],
        palette: vec![(1, Some(Rgb::new(200, 0, 0))), (257, None)],
    }
}

fn request(id: u32, request: Request) -> ClientMessage {
    ClientMessage::request(id, request)
}

fn input(input: Input) -> ClientMessage {
    ClientMessage::Input {
        pane: pane(),
        input,
    }
}

fn answer(result: Result<Response, Error>) -> ServerMessage {
    ServerMessage::Response { id: 9, result }
}

/// What a client sends, with the bytes of the build that sent it first.
fn from_clients() -> Vec<(&'static str, ClientMessage)> {
    let key = KeyEvent {
        key: Key::Named(NamedKey::F(5)),
        text: None,
        mods: Mods::CTRL | Mods::SHIFT,
        kind: KeyKind::Repeat,
        location: KeyLocation::Numpad,
    };
    let mouse = |kind| MouseEvent {
        kind,
        col: 10,
        row: 3,
        side: CellSide::Right,
        mods: Mods::ALT,
    };
    vec![
        ("8200a20001018200a0", request(1, Request::ListPanes)),
        (
            "8200a20002018201a100a600642f73727601826468746f70622d640281826454 \
             45524d65787465726d03a20018500118180463746f7005500190000000007000 \
             8000000000000001",
            request(
                2,
                Request::CreatePane(PaneSpec {
                    cwd: Some("/srv".to_owned()),
                    command: Some(vec!["htop".to_owned(), "-d".to_owned()]),
                    env: vec![("TERM".to_owned(), "xterm".to_owned())],
                    size: Size::new(80, 24),
                    name: Some("top".to_owned()),
                    like: Some(pane()),
                }),
            ),
        ),
        (
            "8200a20003018201a100a0",
            request(3, Request::CreatePane(PaneSpec::default())),
        ),
        (
            "8200a20004018202a1005001900000000070008000000000000001",
            request(4, Request::ClosePane { pane: pane() }),
        ),
        (
            "8200a20005018203a400500190000000007000800000000000000101a2001884 \
             01182b02a4008318d818d818d80183181818181818028318d818d818d8039083 \
             1818181818188318ac1842184283189018a918598318f418bf187583186a189f \
             18b58318aa1875189f83187518b518aa8318d818d818d883186b186b186b8318 \
             c5185518558318aa18c418748318fe18ca188883188218b818c88318c2188c18 \
             b883189318d318c38318f818f818f803f5",
            request(
                5,
                Request::Attach {
                    pane: pane(),
                    size: Some(Size::new(132, 43)),
                    palette: Palette::default(),
                    takeover: true,
                },
            ),
        ),
        (
            "8200a20006018203a300500190000000007000800000000000000102a4008318 \
             d818d818d80183181818181818028318d818d818d80390831818181818188318 \
             ac1842184283189018a918598318f418bf187583186a189f18b58318aa187518 \
             9f83187518b518aa8318d818d818d883186b186b186b8318c5185518558318aa \
             18c418748318fe18ca188883188218b818c88318c2188c18b883189318d318c3 \
             8318f818f818f803f4",
            request(
                6,
                Request::Attach {
                    pane: pane(),
                    size: None,
                    palette: Palette::default(),
                    takeover: false,
                },
            ),
        ),
        (
            "8200a20007018204a1005001900000000070008000000000000001",
            request(7, Request::Detach { pane: pane() }),
        ),
        (
            "8200a20008018205a200500190000000007000800000000000000101646c6f67 \
             73",
            request(
                8,
                Request::RenamePane {
                    pane: pane(),
                    name: Some("logs".to_owned()),
                },
            ),
        ),
        (
            "8200a20009018205a1005001900000000070008000000000000001",
            request(
                9,
                Request::RenamePane {
                    pane: pane(),
                    name: None,
                },
            ),
        ),
        (
            "8200a2000a018206a1005001900000000070008000000000000001",
            request(10, Request::RespawnPane { pane: pane() }),
        ),
        (
            "8200a2000b018207a1005001900000000070008000000000000001",
            request(11, Request::CopySelection { pane: pane() }),
        ),
        (
            "8200a2000c018208a200500190000000007000800000000000000101a4006865 \
             7272286f72293f01f502f503f5",
            request(
                12,
                Request::Search {
                    pane: pane(),
                    query: Some(SearchQuery {
                        pattern: "err(or)?".to_owned(),
                        regex: true,
                        case_sensitive: true,
                        backwards: true,
                    }),
                },
            ),
        ),
        (
            "8200a2000d018208a1005001900000000070008000000000000001",
            request(
                13,
                Request::Search {
                    pane: pane(),
                    query: None,
                },
            ),
        ),
        ("8200a2000e018209a0", request(14, Request::ServerInfo)),
        ("8200a2000f01820aa0", request(15, Request::GetConfig)),
        (
            "8200a2001001820ba100a2001913880181a2006e5e636c6175646528202e2a29 \
             3f240171636c61756465202d2d636f6e74696e7565",
            request(
                16,
                Request::SetConfig(ServerConfig {
                    scrollback_lines: Some(5000),
                    rerun_rules: Some(vec![RerunRule {
                        pattern: "^claude( .*)?$".to_owned(),
                        command: "claude --continue".to_owned(),
                    }]),
                }),
            ),
        ),
        (
            "8200a2001101820ba100a0",
            request(17, Request::SetConfig(ServerConfig::default())),
        ),
        (
            "8200a2001201820ca100f5",
            request(18, Request::Shutdown { kill_panes: true }),
        ),
        (
            "8200a2001301820ca100f4",
            request(19, Request::Shutdown { kill_panes: false }),
        ),
        (
            "8201a2005001900000000070008000000000000001018200a100a2008200a100 \
             1878016178",
            input(Input::Key(KeyEvent::char('x'))),
        ),
        (
            "8201a2005001900000000070008000000000000001018200a100a4008201a100 \
             820ea100050205038201a0048203a0",
            input(Input::Key(key)),
        ),
        (
            "8201a2005001900000000070008000000000000001018200a100a3008201a100 \
             8215a0038202a0048201a0",
            input(Input::Key(KeyEvent {
                kind: KeyKind::Release,
                location: KeyLocation::Left,
                ..KeyEvent::press(Key::Named(NamedKey::Shift), Mods::empty())
            })),
        ),
        (
            "8201a2005001900000000070008000000000000001018201a100676c73202d6c \
             610d",
            input(Input::Text("ls -la\r".to_owned())),
        ),
        (
            "8201a2005001900000000070008000000000000001018202a1006974776f0a6c \
             696e6573",
            input(Input::Paste("two\nlines".to_owned())),
        ),
        (
            "8201a2005001900000000070008000000000000001018203a100a5008200a200 \
             8200a00102010a0203038201a00402",
            input(Input::Mouse(mouse(MouseKind::Press {
                button: MouseButton::Left,
                clicks: 2,
            }))),
        ),
        (
            "8201a2005001900000000070008000000000000001018203a100a5008201a100 \
             8201a0010a0203038201a00402",
            input(Input::Mouse(mouse(MouseKind::Release(MouseButton::Middle)))),
        ),
        (
            "8201a2005001900000000070008000000000000001018203a100a5008202a100 \
             8202a0010a0203038201a00402",
            input(Input::Mouse(mouse(MouseKind::Move(Some(
                MouseButton::Right,
            ))))),
        ),
        (
            "8201a2005001900000000070008000000000000001018203a100a5008202a001 \
             0a0203038201a00402",
            input(Input::Mouse(mouse(MouseKind::Move(None)))),
        ),
        (
            "8201a2005001900000000070008000000000000001018204a100a40022010102 \
             020304",
            input(Input::Wheel(WheelEvent {
                lines: -3,
                col: 1,
                row: 2,
                mods: Mods::CTRL,
            })),
        ),
        (
            "8201a2005001900000000070008000000000000001018205a100f5",
            input(Input::Focus(true)),
        ),
        (
            "8201a2005001900000000070008000000000000001018206a100a20018640118 \
             1e",
            input(Input::Resize(Size::new(100, 30))),
        ),
        (
            "8201a2005001900000000070008000000000000001018207a1008200a10024",
            input(Input::Scroll(Scroll::Lines(-5))),
        ),
        (
            "8201a2005001900000000070008000000000000001018207a1008201a0",
            input(Input::Scroll(Scroll::PageUp)),
        ),
        (
            "8201a2005001900000000070008000000000000001018207a1008202a0",
            input(Input::Scroll(Scroll::PageDown)),
        ),
        (
            "8201a2005001900000000070008000000000000001018207a1008203a0",
            input(Input::Scroll(Scroll::Top)),
        ),
        (
            "8201a2005001900000000070008000000000000001018207a1008204a0",
            input(Input::Scroll(Scroll::Bottom)),
        ),
        (
            "8201a2005001900000000070008000000000000001018207a1008205a100184d",
            input(Input::Scroll(Scroll::To(77))),
        ),
        (
            "8201a2005001900000000070008000000000000001018208a1008200a0",
            input(Input::Selection(SelectionCommand::All)),
        ),
        (
            "8201a2005001900000000070008000000000000001018208a1008201a0",
            input(Input::Selection(SelectionCommand::Clear)),
        ),
        (
            "8202a2005001900000000070008000000000000001011a0001e240",
            ClientMessage::FrameAck {
                pane: pane(),
                seq: 123_456,
            },
        ),
    ]
}

/// What a server sends, with the bytes of the build that sent it first.
fn from_servers() -> Vec<(&'static str, ServerMessage)> {
    let exited = PaneInfo {
        status: Some(PaneStatus::Exited {
            code: Some(2),
            signal: None,
        }),
        ..info()
    };
    let killed = PaneInfo {
        status: Some(PaneStatus::Exited {
            code: None,
            signal: Some(9),
        }),
        ..info()
    };
    let failed = PaneInfo {
        status: Some(PaneStatus::Failed("no such program".to_owned())),
        ..info()
    };
    let bare = PaneInfo {
        id: pane(),
        name: None,
        title: String::new(),
        cwd: None,
        command: None,
        status: Some(PaneStatus::Running { pid: 1 }),
        size: Size::new(80, 24),
        holder: None,
        created_ms: 0,
        attention: false,
        busy: false,
    };
    vec![
        ("8200a2000901a1008200a0", answer(Ok(Response::Done))),
        (
            "8200a2000901a1008201a100ab00500190000000007000800000000000000101 \
             656275696c6402646d616b6503672f7372762f636904686d616b65202d6a3805 \
             8200a10019109206a40018780118280209031207a20050019000000000700080 \
             000000000000c101646465736b081b000001a3185c500009f50af5",
            answer(Ok(Response::Pane(info()))),
        ),
        (
            "8200a2000901a1008202a10082a3005001900000000070008000000000000001 \
             058200a1000106a2001850011818ab0050019000000000700080000000000000 \
             0101656275696c6402646d616b6503672f7372762f636904686d616b65202d6a \
             38058201a1000206a40018780118280209031207a20050019000000000700080 \
             000000000000c101646465736b081b000001a3185c500009f50af5",
            answer(Ok(Response::Panes(vec![bare.clone(), exited]))),
        ),
        (
            "8200a2000901a1008202a10080",
            answer(Ok(Response::Panes(Vec::new()))),
        ),
        (
            "8200a2000901a1008203a10066636f70696564",
            answer(Ok(Response::Text(Some("copied".to_owned())))),
        ),
        ("8200a2000901a1008203a0", answer(Ok(Response::Text(None)))),
        (
            "8200a2000901a1008204a100f5",
            answer(Ok(Response::Found(true))),
        ),
        (
            "8200a2000901a1008205a100a50065322e302e3001656275696c6402184d031b \
             000001a3185c500004781a2f686f6d652f63692f2e6c6f63616c2f7374617465 \
             2f72747478",
            answer(Ok(Response::Server(ServerInfo {
                build: "2.0.0".to_owned(),
                hostname: "build".to_owned(),
                pid: 77,
                started_ms: 1_800_000_000_000,
                state_dir: "/home/ci/.local/state/rttx".to_owned(),
            }))),
        ),
        (
            "8200a2000901a1008206a100a200194e200180",
            answer(Ok(Response::Config(ServerConfig {
                scrollback_lines: Some(20_000),
                rerun_rules: Some(Vec::new()),
            }))),
        ),
        ("8200a2000901a1018200a0", answer(Err(Error::NoSuchPane))),
        (
            "8200a2000901a1018201a100a20050019000000000700080000000000000c101 \
             646465736b",
            answer(Err(Error::Held(client()))),
        ),
        ("8200a2000901a1018202a0", answer(Err(Error::NotAttached))),
        (
            "8200a2000901a1018203a100696e6f7420666f756e64",
            answer(Err(Error::Spawn("not found".to_owned()))),
        ),
        (
            "8200a2000901a1018204a1006d7374696c6c2072756e6e696e67",
            answer(Err(Error::Invalid("still running".to_owned()))),
        ),
        (
            "8200a2000901a1018205a100696469736b2066756c6c",
            answer(Err(Error::Internal("disk full".to_owned()))),
        ),
        ("8200a2000901a1018206a0", answer(Err(Error::Unsupported))),
        (
            "8201a1008200a100a3005001900000000070008000000000000001058200a100 \
             0106a2001850011818",
            ServerMessage::Event(Event::PaneAdded(bare)),
        ),
        (
            "8201a1008201a100ab0050019000000000700080000000000000010165627569 \
             6c6402646d616b6503672f7372762f636904686d616b65202d6a38058201a101 \
             0906a40018780118280209031207a20050019000000000700080000000000000 \
             c101646465736b081b000001a3185c500009f50af5",
            ServerMessage::Event(Event::PaneChanged(killed)),
        ),
        (
            "8201a1008201a100ab0050019000000000700080000000000000010165627569 \
             6c6402646d616b6503672f7372762f636904686d616b65202d6a38058202a100 \
             6f6e6f20737563682070726f6772616d06a40018780118280209031207a20050 \
             019000000000700080000000000000c101646465736b081b000001a3185c5000 \
             09f50af5",
            ServerMessage::Event(Event::PaneChanged(failed)),
        ),
        (
            "8201a1008202a1005001900000000070008000000000000001",
            ServerMessage::Event(Event::PaneRemoved(pane())),
        ),
        (
            "8201a1008203a200500190000000007000800000000000000101ac000701f502 \
             a2001850011818032104828200a30083a301010205036568656c6c6fa400a500 \
             8201a10001018202a100830a14181e02190101038201a1000404000102020103 \
             63e4b896a20101020301817368747470733a2f2f6578616d706c652e6f726702 \
             f58217a005a400030117028202a003f50611071903e8080c0981830102090a82 \
             830000058304184618500b8282018318c8000082190101f6",
            ServerMessage::Event(Event::Frame {
                pane: pane(),
                update: update(),
            }),
        ),
        (
            "8201a1008203a200500190000000007000800000000000000101a2000802a200 \
             1850011818",
            ServerMessage::Event(Event::Frame {
                pane: pane(),
                update: FrameUpdate {
                    seq: 8,
                    size: Size::new(80, 24),
                    ..FrameUpdate::default()
                },
            }),
        ),
        (
            "8201a1008204a2005001900000000070008000000000000001018200a100a200 \
             50019000000000700080000000000000c101646465736b",
            ServerMessage::Event(Event::Detached {
                pane: pane(),
                reason: Some(DetachReason::TakenOver(client())),
            }),
        ),
        (
            "8201a1008204a2005001900000000070008000000000000001018201a0",
            ServerMessage::Event(Event::Detached {
                pane: pane(),
                reason: Some(DetachReason::Closed),
            }),
        ),
        (
            "8201a1008205a20050019000000000700080000000000000010170746f207468 \
             6520636c6970626f617264",
            ServerMessage::Event(Event::Clipboard {
                pane: pane(),
                text: "to the clipboard".to_owned(),
            }),
        ),
        (
            "8201a1008206a1005001900000000070008000000000000001",
            ServerMessage::Event(Event::Bell(pane())),
        ),
        (
            "8201a1008207a300500190000000007000800000000000000101654275696c64 \
             0264646f6e65",
            ServerMessage::Event(Event::Notification {
                pane: pane(),
                title: "Build".to_owned(),
                body: "done".to_owned(),
            }),
        ),
        (
            "8201a1008208a1008200a0",
            ServerMessage::Event(Event::Stopping(Some(StopReason::Upgrade))),
        ),
        (
            "8201a1008208a1008201a0",
            ServerMessage::Event(Event::Stopping(Some(StopReason::Shutdown))),
        ),
    ]
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

fn unhex(text: &str) -> Vec<u8> {
    let digits: Vec<_> = text.chars().filter(|c| !c.is_whitespace()).collect();
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(&pair.iter().collect::<String>(), 16).unwrap())
        .collect()
}

/// Holds a list of samples to the rules.
fn check<T>(samples: &[(&'static str, T)])
where
    T: Encode<()> + for<'b> Decode<'b, ()> + PartialEq + std::fmt::Debug + Clone,
{
    let mut missing = Vec::new();
    for (index, (kept, sample)) in samples.iter().enumerate() {
        let now = cbor::to_vec(sample).unwrap();
        assert_eq!(
            cbor::from_slice::<T>(&now).unwrap().as_ref(),
            Some(sample),
            "what this build writes"
        );
        if kept.is_empty() {
            missing.push(format!("{index}: {}\n   {sample:?}", hex(&now)));
            continue;
        }
        assert_eq!(
            cbor::from_slice::<T>(&unhex(kept)).unwrap().as_ref(),
            Some(sample),
            "what an older build wrote, entry {index}"
        );
        for newer in future::with_new_fields(&now) {
            assert_eq!(
                cbor::from_slice::<T>(&newer).unwrap().as_ref(),
                Some(sample),
                "with a field of a newer build, entry {index}"
            );
        }
        for newer in future::with_new_variants(&now) {
            let read = cbor::from_slice::<T>(&newer);
            assert!(
                read.is_ok(),
                "with a variant of a newer build, entry {index}: {read:?}"
            );
        }
    }
    assert!(
        missing.is_empty(),
        "entries without bytes; this build writes:\n{}",
        missing.join("\n")
    );
}

#[test]
fn messages_of_clients_are_read_whatever_the_age_of_the_build_that_wrote_them() {
    check(&from_clients());
}

#[test]
fn messages_of_servers_are_read_whatever_the_age_of_the_build_that_wrote_them() {
    check(&from_servers());
}

#[test]
fn a_request_of_a_newer_client_keeps_its_number_so_that_it_can_be_refused() {
    let bytes = cbor::to_vec(&request(41, Request::ServerInfo)).unwrap();
    let read: Vec<_> = future::with_new_variants(&bytes)
        .iter()
        .map(|bytes| cbor::from_slice::<ClientMessage>(bytes).unwrap())
        .collect();
    assert_eq!(
        read,
        [
            // The message itself is of a kind that is new.
            None,
            // The request is.
            Some(ClientMessage::Request {
                id: 41,
                request: None
            }),
        ]
    );
}

#[test]
fn an_error_of_a_newer_server_is_an_error() {
    let bytes = cbor::to_vec(&answer(Err(Error::NotAttached))).unwrap();
    let read: Vec<_> = future::with_new_variants(&bytes)
        .iter()
        .map(|bytes| cbor::from_slice::<ServerMessage>(bytes).unwrap())
        .collect();
    assert_eq!(read, [None, Some(answer(Err(Error::Unknown)))]);
}

#[test]
fn what_a_newer_server_says_about_a_pane_in_new_ways_does_not_hide_the_pane() {
    let bytes = cbor::to_vec(&info()).unwrap();
    let read: Vec<_> = future::with_new_variants(&bytes)
        .iter()
        .map(|bytes| cbor::from_slice::<PaneInfo>(bytes).unwrap())
        .collect();
    assert_eq!(
        read,
        [Some(PaneInfo {
            status: None,
            ..info()
        })]
    );
}

#[test]
fn a_key_of_a_newer_client_is_not_taken_for_another_key() {
    let bytes = cbor::to_vec(&input(Input::Key(KeyEvent::press(
        Key::Named(NamedKey::Enter),
        Mods::empty(),
    ))))
    .unwrap();
    let read: Vec<_> = future::with_new_variants(&bytes)
        .iter()
        .map(|bytes| cbor::from_slice::<ClientMessage>(bytes).unwrap())
        .collect();
    // The message, the input, the key and its name.
    assert_eq!(read, vec![None; 4]);
}

#[test]
fn flags_of_a_newer_build_are_dropped() {
    // All sixteen bits of the attributes, and a set of modes that needs
    // more than the eight bits this build has.
    let style = cbor::from_slice::<Style>(&[0xa1, 0x02, 0x19, 0xff, 0xff]).unwrap();
    assert_eq!(style.map(|style| style.attrs), Some(Attrs::all()));
    let update =
        cbor::from_slice::<FrameUpdate>(&unhex("a3 0001 02a2 0002 0101 06 190311")).unwrap();
    assert_eq!(
        update.map(|update| update.modes),
        Some(Modes::ALT_SCREEN | Modes::BRACKETED_PASTE)
    );
}
