//! The whole window, drawn without a screen and compared with the pictures
//! kept in `tests/screens`: where things are, how large, and in what
//! colours. `just screens` draws the pictures anew after a change that is
//! meant to be seen.

use cosmic::app::cosmic::Cosmic;
use cosmic::iced::{Point, Size, mouse, window};
use cosmic::{Action, Theme};
use rttx_client::{Identity, LinkEvent};
use rttx_model::colors::nightfall;
use rttx_model::hosts::{HostKey, HostKind, Hosts};
use rttx_model::keymap::Action as Shortcut;
use rttx_model::layout::{Axis, PaneRef};
use rttx_model::library::Library;
use rttx_model::session::Session;
use rttx_model::settings::Settings;
use rttx_model::store::Paths;
use rttx_proto::message::{Event, PaneInfo};
use rttx_proto::screen::Frame;
use rttx_term::{Emulator, Options};
use uuid::Uuid;

use crate::app::{App, Flags, Message};
use crate::menu::{EDGE, ENTRY, LINE};
use crate::terminal::Happened;
use crate::testing::{Kept, Picture, Stage, only_test_fonts};
use crate::workspace::tests::{connect, info, serve};
use crate::workspace::{Menu, Tools, Workspace};

/// A window with made-up hosts behind it.
struct Scene {
    window: Cosmic<App>,
    id: window::Id,
    size: Size,
    pointer: mouse::Cursor,
    /// What the widgets keep between the views of the window.
    kept: Kept,
    /// Counts the frames sent to panes.
    frames: u64,
    /// The host the scenes have besides this computer.
    build: HostKey,
    _runtime: tokio::runtime::Runtime,
    _files: tempfile::TempDir,
}

impl Scene {
    /// A window of the given size on a first start: this computer and a
    /// host called `build`, both connected, and one tab.
    fn new(width: f32, height: f32) -> Self {
        only_test_fonts();
        let mut hosts = Hosts::default();
        let build = hosts.add("build", HostKind::ssh("ci@build.example"));
        let mut workspace = Workspace::new(
            Settings::default(),
            hosts,
            Library::default(),
            Session::default(),
            nightfall(),
        );
        workspace.set_user(Some("/home/me".to_owned()), Some("me".to_owned()));
        connect(&mut workspace, &HostKey::local(), &[]);
        workspace.connect(&build);
        connect(&mut workspace, &build, &[]);
        serve(&mut workspace);
        workspace.take_effects();

        let files = tempfile::tempdir().expect("a directory for the scene");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a runtime");
        let flags = Flags {
            workspace,
            paths: Paths {
                config: files.path().join("config"),
                state: files.path().join("state"),
                runtime: files.path().join("run"),
            },
            kept: Vec::new(),
            identity: Identity {
                name: "desk".to_owned(),
                id: Uuid::nil(),
            },
            server: None,
            runtime: runtime.handle().clone(),
        };
        let id = window::Id::unique();
        let mut core = cosmic::Core::default();
        core.set_main_window_id(Some(id));
        // Their icons come from the desktop, which differs between computers.
        core.window.show_close = false;
        core.window.show_maximize = false;
        core.window.show_minimize = false;
        let mut scene = Self {
            window: Cosmic::new(App::new(core, flags)),
            id,
            size: Size::new(width, height),
            pointer: mouse::Cursor::Unavailable,
            kept: Kept::default(),
            frames: 0,
            build,
            _runtime: runtime,
            _files: files,
        };
        scene.resize(width, height);
        scene
    }

    fn workspace(&mut self) -> &mut Workspace {
        &mut self.window.app.workspace
    }

    /// Gives the window a new size.
    fn resize(&mut self, width: f32, height: f32) {
        self.size = Size::new(width, height);
        let resized = cosmic::app::Action::WindowResize(self.id, width, height);
        drop(self.window.update(Action::Cosmic(resized)));
        self.tell(Message::Window(self.size));
        self.settle();
    }

    /// Something happens, as if a widget had said so.
    fn tell(&mut self, message: Message) {
        drop(self.window.update(Action::App(message)));
    }

    /// The state changes; what it then asks of servers is answered as a
    /// server would, and the window follows.
    fn change(&mut self, change: impl FnOnce(&mut Workspace)) {
        change(self.workspace());
        serve(self.workspace());
        drop(self.window.app.settle());
        self.settle();
    }

    /// A shortcut is used.
    fn act(&mut self, shortcut: Shortcut) {
        self.change(|workspace| workspace.act(shortcut));
    }

    /// Lays the window out and lets its widgets say how large they are,
    /// as happens over the first frames of a real window: the room for the
    /// panes first, then the size of each.
    fn settle(&mut self) {
        for _ in 0..3 {
            let kept = std::mem::take(&mut self.kept);
            let (said, kept) = {
                let mut stage = Stage::after(self.size, self.window.view(self.id), kept);
                (stage.take(), stage.leave())
            };
            self.kept = kept;
            for action in said {
                drop(self.window.update(action));
            }
        }
    }

    /// What the host knows about a pane changes.
    fn describe(&mut self, pane: &PaneRef, change: impl FnOnce(&mut PaneInfo)) {
        let mut described = self
            .workspace()
            .info(pane)
            .cloned()
            .unwrap_or_else(|| info(pane.pane));
        change(&mut described);
        let event = LinkEvent::Server(Event::PaneChanged(described));
        self.change(|workspace| workspace.link_event(&pane.host, event));
    }

    /// A program writes to a pane: the bytes go through a real terminal of
    /// the pane's size, and what it shows is sent as a server would.
    fn print(&mut self, pane: &PaneRef, written: &str) {
        self.settle();
        let size = self
            .workspace()
            .wanted(pane)
            .expect("a pane the window has laid out");
        let mut terminal = Emulator::new(size, Options::default());
        terminal.advance(written.replace('\n', "\r\n").as_bytes());
        self.frames += 1;
        let mut update = Frame::diff(None, &terminal.frame(), self.frames);
        update.reset = true;
        let event = Event::Frame {
            pane: pane.pane,
            update,
        };
        self.change(|workspace| workspace.link_event(&pane.host, LinkEvent::Server(event)));
    }

    /// Puts the pointer somewhere.
    fn point_at(&mut self, x: f32, y: f32) {
        self.pointer = mouse::Cursor::Available(Point::new(x, y));
    }

    /// Presses and releases a mouse button at a point of the window, and
    /// lets the window do what its widgets say to that.
    fn click(&mut self, x: f32, y: f32, button: mouse::Button) {
        self.settle();
        // One stage for both: a button says that it was pressed when it
        // is let go of.
        let kept = std::mem::take(&mut self.kept);
        let (said, kept) = {
            let mut stage = Stage::after(self.size, self.window.view(self.id), kept);
            stage.take();
            stage.point_at(x, y);
            stage.button(button, true);
            stage.button(button, false);
            (stage.take(), stage.leave())
        };
        self.kept = kept;
        self.follow(said);
        self.point_at(x, y);
    }

    /// Presses the left button at a point of the window, moves the
    /// pointer along the others with the button held, and lets go.
    fn drag(&mut self, from: (f32, f32), along: &[(f32, f32)]) {
        self.settle();
        let kept = std::mem::take(&mut self.kept);
        let (said, kept) = {
            let mut stage = Stage::after(self.size, self.window.view(self.id), kept);
            stage.take();
            stage.point_at(from.0, from.1);
            stage.button(mouse::Button::Left, true);
            for &(x, y) in along {
                stage.point_at(x, y);
            }
            stage.button(mouse::Button::Left, false);
            (stage.take(), stage.leave())
        };
        self.kept = kept;
        self.follow(said);
        // What the window hears of a button wherever it is let go of.
        self.tell(Message::Released);
        if let Some(&(x, y)) = along.last() {
            self.point_at(x, y);
        }
    }

    /// Does what widgets said. What that asks of servers is answered as
    /// a server would, where the window by itself would send it to links
    /// that a scene does not have.
    fn follow(&mut self, said: Vec<Action<Message>>) {
        for action in said {
            match action {
                Action::App(message) => {
                    self.window.app.handle(message, &mut Vec::new());
                    self.change(|_| ());
                }
                other => drop(self.window.update(other)),
            }
        }
    }

    /// What the window shows, on a screen with `scale` pixels to the point.
    fn picture(&mut self, scale: f32) -> Picture {
        self.settle();
        let mut stage = Stage::new(self.size, self.window.view(self.id));
        if let mouse::Cursor::Available(at) = self.pointer {
            stage.point_at(at.x, at.y);
        }
        stage.picture(&Theme::dark(), scale)
    }
}

/// A shell session as a terminal sees it.
const SHELL: &str = "\x1b[32mme@desk\x1b[0m:\x1b[34m~/src/rttx\x1b[0m$ just test\n\
    \x1b[1mcargo nextest run --workspace\x1b[0m\n\
    \x1b[32m    Finished\x1b[0m `test` profile in 0.31s\n\
    \x1b[32m        PASS\x1b[0m [   0.012s] rttx-proto codec::tests::round_trip\n\
    \x1b[31m        FAIL\x1b[0m [   0.150s] rttx-term emulator::tests::wide \x1b[7m cells \x1b[0m\n\
    \x1b[32mme@desk\x1b[0m:\x1b[34m~/src/rttx\x1b[0m$ ";

/// A build running on another host.
const BUILD: &str = "\x1b[32mci@build\x1b[0m:\x1b[34m/srv/ci\x1b[0m$ make -j8\n\
    cc -O2 -c src/a.c\ncc -O2 -c src/b.c\ncc -O2 -c src/c.c\n\
    \x1b[33mwarning\x1b[0m: unused variable 'n'\nld -o out/app\n";

/// A screen full of a program that draws to every edge.
fn full_screen(size: rttx_proto::screen::Size) -> String {
    use std::fmt::Write as _;
    let (columns, rows) = (usize::from(size.cols), usize::from(size.rows));
    let mut screen = String::from("\x1b[?1049h\x1b[H");
    for row in 0..rows {
        let edge = row == 0 || row + 1 == rows;
        let line = if edge {
            "#".repeat(columns)
        } else {
            format!("#{}#", " ".repeat(columns.saturating_sub(2)))
        };
        let _ = write!(screen, "\x1b[{};1H\x1b[44m{line}\x1b[0m", row + 1);
    }
    screen
}

impl Scene {
    /// A pane showing a shell in a directory.
    fn shell(&mut self, pane: &PaneRef, written: &str, cwd: &str) {
        self.describe(pane, |info| {
            info.cwd = Some(cwd.to_owned());
            info.title = "bash".to_owned();
        });
        self.print(pane, written);
    }

    /// The pane that has the keyboard.
    fn focused(&mut self) -> PaneRef {
        self.workspace().focused().cloned().expect("a focused pane")
    }

    /// A window with three tabs: one behind with output nobody has read,
    /// one behind with a program at work on another host, and in front
    /// one with a pane here next to two on the other host.
    fn busy(width: f32, height: f32) -> Self {
        let mut scene = Self::new(width, height);
        let build = scene.build.clone();
        let first = scene.focused();
        scene.change(|workspace| workspace.new_tab(&build));
        let remote = scene.focused();
        scene.change(|workspace| workspace.new_tab(&HostKey::local()));
        let local = scene.focused();
        scene.change(|workspace| workspace.split(Axis::Horizontal, Some(&build)));
        let right = scene.focused();
        scene.change(|workspace| workspace.split(Axis::Vertical, Some(&build)));
        let below = scene.focused();
        let names = ["notes", "release build", "rttx"];
        scene.change(|workspace| {
            for (tab, name) in workspace.session.tabs.iter_mut().zip(names) {
                tab.name = name.to_owned();
            }
        });
        scene.fill(&first, &remote, &local, &right, &below);
        scene
    }

    /// Fills the panes of [`Scene::busy`] at the sizes the window gives
    /// them now.
    fn fill(
        &mut self,
        first: &PaneRef,
        remote: &PaneRef,
        local: &PaneRef,
        right: &PaneRef,
        below: &PaneRef,
    ) {
        self.shell(local, SHELL, "/home/me/src/rttx");
        self.shell(right, BUILD, "/home/ci/work");
        self.describe(below, |info| {
            info.title = "htop".to_owned();
            info.cwd = Some("/home/ci".to_owned());
        });
        let size = self.workspace().wanted(below).expect("a size");
        self.print(below, &full_screen(size));

        // Behind the tab in front, the first tab gets output and the
        // program of the second keeps writing.
        self.describe(first, |info| info.cwd = Some("/home/me/notes".to_owned()));
        self.describe(remote, |info| {
            info.cwd = Some("/srv/ci".to_owned());
            info.busy = true;
        });
        let shown = self.workspace().pane(first).expect("a pane").frame.clone();
        let mut terminal = Emulator::new(shown.size, Options::default());
        terminal.advance(b"a line nobody has read yet");
        self.frames += 1;
        let written = Event::Frame {
            pane: first.pane,
            update: Frame::diff(Some(&shown), &terminal.frame(), self.frames),
        };
        self.change(|workspace| workspace.link_event(&first.host, LinkEvent::Server(written)));
    }
}

#[test]
fn an_open_pane_follows_desktop_theme_changes() {
    use cosmic::Application;

    let mut scene = Scene::new(900.0, 560.0);
    let pane = scene.focused();
    scene.shell(&pane, SHELL, "/home/me");
    for theme in [Theme::dark(), Theme::light()] {
        drop(scene.window.app.system_theme_update(&[], theme.cosmic()));
        assert_eq!(
            scene.workspace().scheme(),
            &crate::scheme::resolve(&Settings::default(), theme.cosmic())
        );
    }
}

#[test]
fn a_first_window() {
    let mut scene = Scene::new(900.0, 560.0);
    let pane = scene.focused();
    scene.shell(&pane, SHELL, "/home/me/src/rttx");
    scene.picture(1.0).expect("first-window");
}

#[test]
fn tabs_of_several_hosts_with_what_goes_on_in_them() {
    let mut scene = Scene::busy(1100.0, 640.0);
    scene.picture(1.0).expect("tabs");
}

#[test]
fn the_same_window_on_denser_screens() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let dense = scene.picture(1.5);
    // Where a program fills its pane with a colour, rows meet without a
    // seam although their edges are not on whole pixels of such a screen.
    let filled: Vec<_> = (630..900).map(|y| dense.at(1350, y)).collect();
    assert!(
        filled.iter().all(|color| *color == filled[0]),
        "the rows of a filled pane do not meet: {filled:?}"
    );
    dense.expect("tabs-dense");
    scene.picture(2.0).expect("tabs-twice");
}

#[test]
fn a_small_window_shows_one_pane_and_the_tabs_without_names() {
    let mut scene = Scene::busy(520.0, 420.0);
    scene.picture(1.0).expect("small");
    // The name of a tab shows next to its row while the pointer is on it.
    scene.point_at(30.0, 120.0);
    scene.picture(1.0).expect("small-hint");
}

#[test]
fn words_about_a_button_show_next_to_it() {
    let mut scene = Scene::busy(1100.0, 640.0);
    // The button that closes the pane at the top right.
    scene.point_at(1077.0, 65.0);
    scene.picture(1.0).expect("hint-pane");
    // The button for a new tab, in the header.
    scene.point_at(60.0, 24.0);
    scene.picture(1.0).expect("hint-header");
}

#[test]
fn the_tools_open_over_the_panes() {
    let mut scene = Scene::busy(1100.0, 640.0);
    scene.change(|workspace| workspace.toggle_tools(Tools::Hosts));
    scene.picture(1.0).expect("tools-hosts");
    // In a small window they take all of it.
    scene.resize(400.0, 520.0);
    scene.picture(1.0).expect("tools-small");
}

#[test]
fn a_question_is_asked_in_front_of_everything() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let pane = scene.focused();
    scene.describe(&pane, |info| info.command = Some("htop".to_owned()));
    scene.change(|workspace| workspace.close(vec![pane]));
    scene.picture(1.0).expect("question");
}

#[test]
fn the_search_bar_is_under_the_panes_and_the_tabs_can_be_hidden() {
    let mut scene = Scene::busy(1100.0, 640.0);
    scene.act(Shortcut::Search);
    scene.act(Shortcut::ToggleTabs);
    scene.picture(1.0).expect("search-without-tabs");
}

#[test]
fn a_window_without_tabs_is_not_see_through() {
    let mut scene = Scene::new(700.0, 420.0);
    let pane = scene.focused();
    scene.change(|workspace| {
        let gone = Event::PaneRemoved(pane.pane);
        workspace.link_event(&pane.host, LinkEvent::Server(gone));
    });
    let picture = scene.picture(1.0);
    let nothing = [255, 0, 255];
    let bare: Vec<_> = (40..400)
        .step_by(40)
        .flat_map(|y| (20..680).step_by(60).map(move |x| (x, y)))
        .filter(|(x, y)| picture.at(*x, *y) == nothing)
        .collect();
    assert_eq!(bare, Vec::new(), "the desktop shows through the window");
    picture.expect("no-tabs");
}

#[test]
fn the_right_button_opens_a_menu_where_the_pointer_is() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let pane = scene.focused();
    let asked = Happened::Menu {
        at: (150.0, 60.0),
        link: Some("https://example.org/docs".to_owned()),
    };
    scene.tell(Message::Pane(pane, asked));
    scene.picture(1.0).expect("menu-pane");
}

#[test]
fn a_menu_near_the_edge_stays_in_the_window() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let pane = scene.focused();
    let asked = Happened::Menu {
        at: (410.0, 220.0),
        link: None,
    };
    scene.tell(Message::Pane(pane, asked));
    scene.picture(1.0).expect("menu-pane-edge");
}

#[test]
fn the_header_of_a_pane_has_the_same_menu() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let pane = scene.focused();
    scene.tell(Message::Menu(Menu::Pane {
        pane,
        at: None,
        link: None,
    }));
    scene.picture(1.0).expect("menu-header");
}

#[test]
fn a_tab_has_a_menu() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let tab = scene.workspace().session.tabs[1].id;
    scene.tell(Message::Menu(Menu::Tab(tab)));
    scene.picture(1.0).expect("menu-tab");
}

#[test]
fn a_paste_of_several_lines_is_asked_about() {
    let mut scene = Scene::new(900.0, 560.0);
    let pane = scene.focused();
    scene.shell(&pane, SHELL, "/home/me/src/rttx");
    scene.tell(Message::Pasted(
        pane,
        Some("cd /srv/ci\nmake clean\nmake -j8\n".to_owned()),
    ));
    scene.picture(1.0).expect("paste");
}

#[test]
fn narrow_panes_keep_their_names_and_the_menu() {
    let mut scene = Scene::busy(900.0, 640.0);
    // Panes of thirty columns are allowed to be shown side by side.
    scene.change(|workspace| {
        workspace.change_settings(|settings| settings.min_pane_columns = 30);
    });
    scene.picture(1.0).expect("narrow-headers");
}

#[test]
fn typing_into_all_panes_shows_in_their_headers() {
    let mut scene = Scene::busy(1100.0, 640.0);
    scene.act(Shortcut::ToggleBroadcast);
    scene.picture(1.0).expect("broadcast");
}

#[test]
fn the_menu_of_a_pane_is_opened_and_used_with_the_pointer() {
    let mut scene = Scene::busy(1100.0, 640.0);
    // In the pane at the top right, which gets the keyboard with it.
    let (x, y) = (760.0, 140.0);
    scene.click(x, y, mouse::Button::Right);
    let pane = scene.focused();
    assert!(
        matches!(&scene.workspace().menu, Some(Menu::Pane { pane: of, at: Some(_), .. }) if *of == pane),
        "{:?}",
        scene.workspace().menu
    );

    // A press beside the menu closes it and is nothing to the pane.
    scene.workspace().take_effects();
    scene.click(x - 60.0, y + 40.0, mouse::Button::Left);
    assert_eq!(scene.workspace().menu, None);
    assert_eq!(scene.workspace().take_effects(), []);

    // The fourth entry, under the line that follows the first three,
    // opens the search.
    scene.click(x, y, mouse::Button::Right);
    let fourth = 3.5_f32.mul_add(ENTRY, EDGE + LINE);
    scene.click(x + 40.0, y + fourth, mouse::Button::Left);
    assert_eq!(scene.workspace().menu, None);
    assert!(scene.workspace().search.is_some(), "Find… was chosen");
}

#[test]
fn the_buttons_of_a_header_act_on_their_own_pane() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let panes = |scene: &mut Scene| scene.workspace().session.active().unwrap().layout.panes();
    let before = panes(&mut scene);
    let (left, below) = (before[0].clone(), before[2].clone());
    assert_eq!(scene.focused(), below, "the keyboard is elsewhere");

    // "Split right" in the header of the pane at the left.
    scene.click(467.0, 65.0, mouse::Button::Left);
    let after = panes(&mut scene);
    assert_eq!(after.len(), 4);
    assert_eq!(after[0], left);
    assert_eq!(after[1], scene.focused(), "the new pane is next to it");
    assert_eq!(after[1].host, left.host, "and on its host");
    assert_eq!(after[2..], before[1..]);
}

#[test]
fn the_menu_of_a_pane_low_in_the_window_opens_upwards() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let panes = scene.workspace().session.active().unwrap().layout.panes();
    let (left, low) = (panes[0].clone(), panes[2].clone());
    scene.change(|workspace| workspace.focus(&left));

    // The button for the menu in the header of the pane at the bottom
    // right, which does not have the keyboard.
    let (x, y) = (1033.0, 361.0);
    scene.click(x, y, mouse::Button::Left);
    assert!(
        matches!(&scene.workspace().menu, Some(Menu::Pane { pane, at: None, .. }) if *pane == low),
        "{:?}",
        scene.workspace().menu
    );
    assert_eq!(scene.focused(), left, "opening it moves nothing");
    scene.picture(1.0).expect("menu-header-low");

    // The button is not under the menu: pressed again, it closes it and
    // chooses nothing.
    scene.workspace().take_effects();
    scene.click(x, y, mouse::Button::Left);
    assert_eq!(scene.workspace().menu, None);
    assert_eq!(scene.workspace().search, None);
    assert_eq!(scene.workspace().dialog, None);
    assert_eq!(scene.focused(), left);
    assert_eq!(
        scene.workspace().session.active().unwrap().layout.panes(),
        panes
    );
}

#[test]
fn the_menu_of_a_tab_is_opened_and_used_with_the_pointer() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let tabs: Vec<_> = scene
        .workspace()
        .session
        .tabs
        .iter()
        .map(|tab| tab.id)
        .collect();
    // The second row of the list.
    let (x, y) = (100.0, 120.0);
    scene.click(x, y, mouse::Button::Right);
    assert_eq!(scene.workspace().menu, Some(Menu::Tab(tabs[1])));
    // "Move up" is the second entry of the menu under the row.
    scene.click(x, 1.5_f32.mul_add(ENTRY, 142.0 + EDGE), mouse::Button::Left);
    assert_eq!(scene.workspace().menu, None);
    let moved: Vec<_> = scene
        .workspace()
        .session
        .tabs
        .iter()
        .map(|tab| tab.id)
        .collect();
    assert_eq!(moved, [tabs[1], tabs[0], tabs[2]]);
}

#[test]
fn a_tab_is_dragged_to_another_place_of_the_list() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let order = |scene: &mut Scene| -> Vec<_> {
        scene
            .workspace()
            .session
            .tabs
            .iter()
            .map(|tab| tab.id)
            .collect()
    };
    let tabs = order(&mut scene);
    // The rows of the list, from the top.
    let rows = [78.0, 124.0, 170.0];

    // From the first row over the second to the third.
    scene.drag((100.0, rows[0]), &[(100.0, rows[1]), (100.0, rows[2])]);
    assert_eq!(order(&mut scene), [tabs[1], tabs[2], tabs[0]]);
    assert_eq!(scene.workspace().carried_tab, None);
    assert_eq!(
        scene.workspace().session.active().map(|tab| tab.id),
        Some(tabs[0]),
        "the tab that was pressed is the one shown"
    );

    // Let go of, it stays: the pointer over the rows moves nothing.
    scene.drag((400.0, 300.0), &[(100.0, rows[0])]);
    assert_eq!(order(&mut scene), [tabs[1], tabs[2], tabs[0]]);

    // A press without a move shows the tab and leaves it where it is.
    scene.click(100.0, rows[0], mouse::Button::Left);
    scene.tell(Message::Released);
    assert_eq!(order(&mut scene), [tabs[1], tabs[2], tabs[0]]);
    assert_eq!(
        scene.workspace().session.active().map(|tab| tab.id),
        Some(tabs[1])
    );
}

#[test]
fn the_button_of_a_row_opens_the_menu_of_its_tab() {
    let mut scene = Scene::busy(1100.0, 640.0);
    let second = scene.workspace().session.tabs[1].id;
    let shown = scene.workspace().session.active().map(|tab| tab.id);
    // The button before the one that closes, in the second row.
    scene.click(crate::sidebar::WIDTH - 46.0, 124.0, mouse::Button::Left);
    assert_eq!(scene.workspace().menu, Some(Menu::Tab(second)));
    assert_eq!(
        scene.workspace().session.active().map(|tab| tab.id),
        shown,
        "the button is no press on the row"
    );
    scene.picture(1.0).expect("menu-tab-button");
    scene.click(crate::sidebar::WIDTH - 46.0, 124.0, mouse::Button::Left);
    assert_eq!(scene.workspace().menu, None);
}

#[test]
fn a_menu_too_high_for_a_small_window_scrolls() {
    let mut scene = Scene::busy(520.0, 420.0);
    let pane = scene.focused();
    let asked = Happened::Menu {
        at: (40.0, 40.0),
        link: None,
    };
    scene.tell(Message::Pane(pane, asked));
    scene.picture(1.0).expect("menu-small");
}

#[test]
fn a_new_tab_has_the_size_of_its_place_at_once() {
    let mut scene = Scene::new(900.0, 560.0);
    let first = scene.focused();
    let room = scene.workspace().wanted(&first).expect("a size");

    // The pane of the new tab is where the pane of the first one was, and
    // as large: nothing about the place changed, only the pane in it.
    scene.act(Shortcut::NewTab);
    let second = scene.focused();
    assert_ne!(second, first);
    assert_eq!(scene.workspace().wanted(&second), Some(room));
}
