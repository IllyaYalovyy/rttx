//! The application: the workspace, shown with libcosmic and connected to
//! its hosts, the clipboard and the files it keeps.

use std::collections::HashMap;
use std::path::PathBuf;

use cosmic::app::{Core, Task};
use cosmic::iced::futures::{StreamExt, stream};
use cosmic::iced::{self, Event, Size, Subscription, clipboard, event, keyboard, mouse, window};
use cosmic::widget;
use cosmic::{Application, ApplicationExt, Element};
use rttx_client::{Identity, Link, LinkError, LinkEvent, State, Target};
use rttx_model::colors::{self, Scheme};
use rttx_model::hosts::{HostKey, HostKind, ssh_args};
use rttx_model::keymap::Action;
use rttx_model::layout::{Axis, PaneRef, Rect};
use rttx_model::library::Command;
use rttx_model::session::{TabId, Visible};
use rttx_model::settings::{Settings, ThemeChoice};
use rttx_model::store::{Paths, Unknown};
use rttx_proto::input::{KeyEvent, KeyKind};
use rttx_proto::message::Response;
use uuid::Uuid;

use crate::keys;
use crate::terminal::Happened;
use crate::text::{Shaped, Typeface};
use crate::workspace::{Effect, Menu, Placement, Purpose, Stored, Stray, Tools, Workspace};

/// Schemes of links that are handed to the desktop to open.
/// The size of a window that was never used before.
pub(crate) const DEFAULT_WINDOW: Size = Size::new(1100.0, 720.0);
const OPENED: [&str; 4] = ["https://", "http://", "ftp://", "mailto:"];

/// Whether a link is of a kind that is handed to the desktop to open.
pub(crate) fn can_open(link: &str) -> bool {
    OPENED.iter().any(|scheme| link.starts_with(scheme))
}

/// What the application starts with.
pub(crate) struct Flags {
    /// The state, from what was on disk.
    pub(crate) workspace: Workspace,
    /// Where the state is kept.
    pub(crate) paths: Paths,
    /// The parts of the state whose files could not be read. They are left
    /// as they are: these parts are not saved.
    pub(crate) kept: Vec<Stored>,
    /// Who this client is to servers.
    pub(crate) identity: Identity,
    /// The server executable, when there is one.
    pub(crate) server: Option<PathBuf>,
    /// The runtime the links to hosts run on.
    pub(crate) runtime: tokio::runtime::Handle,
}

/// The fields of the forms in the tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Field {
    /// What to look for in the library.
    Filter,
    /// Name of a host to add.
    HostName,
    /// Where `ssh` finds it.
    HostDestination,
    /// Its port, when not the usual.
    HostPort,
    /// The key file to use for it.
    HostIdentity,
    /// The host to go through.
    HostJump,
    /// Title of a command to add.
    CommandTitle,
    /// What the command types.
    CommandBody,
    /// The font of the panes.
    FontFamily,
    /// Lines of scrollback.
    Scrollback,
}

/// A change of preferences made in the tools.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Change {
    /// Font size, in points.
    FontSize(f32),
    /// Light, dark or as the desktop.
    Theme(ThemeChoice),
    /// Colours when dark.
    SchemeDark(String),
    /// Colours when light.
    SchemeLight(String),
    /// Selecting copies.
    CopyOnSelect(bool),
    /// Copied lines lose trailing blanks.
    TrimOnCopy(bool),
    /// Programs may set the clipboard.
    ProgramsSetClipboard(bool),
    /// Ctrl+C and Ctrl+V copy and paste.
    SmartClipboard(bool),
    /// Risky pastes ask first.
    PasteGuard(bool),
    /// Closing a busy pane asks first.
    ConfirmClose(bool),
    /// The bell asks for attention.
    Bell(bool),
    /// Narrowest pane before a tab shows one at a time.
    MinColumns(u16),
    /// Lowest pane before a tab shows one at a time.
    MinRows(u16),
    /// Where new tabs open.
    DefaultHost(HostKey),
}

/// Everything that can happen to the application.
#[derive(Clone, Debug)]
pub(crate) enum Message {
    /// A host's link reported something.
    Link(HostKey, u64, LinkEvent),
    /// A request was answered.
    Answered(HostKey, Purpose, Result<Response, LinkError>),
    /// The user did something over a pane.
    Pane(PaneRef, Happened),
    /// A key that no widget took.
    Key(KeyEvent),
    /// The room for panes changed.
    Area(Size),
    /// A line between panes was dragged.
    Ratio(Vec<bool>, f32),
    /// The clipboard's text arrived, to be pasted.
    Pasted(PaneRef, Option<String>),
    /// A shortcut's action, chosen with the pointer.
    Act(Action),
    /// A tab's row was pressed: show the tab, which goes with the pointer
    /// while the button is held.
    PickUpTab(TabId),
    /// The pointer came to the row at this place of the list of tabs.
    OverTab(usize),
    /// The left button was let go of, or the pointer left the window.
    Released,
    /// Close a tab with its panes.
    CloseTab(TabId),
    /// The window has a new size.
    Window(Size),
    /// Give a pane the keyboard.
    Focus(PaneRef),
    /// Take a pane from the client that has it.
    TakeOver(PaneRef),
    /// Start a pane's program again.
    Respawn(PaneRef),
    /// Close panes.
    Close(Vec<PaneRef>),
    /// Stop showing a pane; it keeps running.
    Hide(PaneRef),
    /// Show a pane that no tab has.
    Show(PaneRef, Placement),
    /// Show the next or previous pane of a tab that shows one at a time.
    Step(bool),
    /// Connect to a host now.
    Connect(HostKey),
    /// A new pane on a host, in a new tab.
    NewTab(HostKey),
    /// A new pane on a host, next to the focused one.
    Split(HostKey, Axis),
    /// A shortcut's action for a pane, chosen with the pointer.
    PaneAct(PaneRef, Action),
    /// Open a menu, or close it if it is the open one.
    Menu(Menu),
    /// Close the open menu.
    CloseMenu,
    /// An entry of the open menu was chosen.
    Chosen(Box<Self>),
    /// Open a link.
    OpenLink(String),
    /// Put text on the clipboard.
    CopyText(String),
    /// Save a pane's directory as a place.
    SavePlaceOf(PaneRef),
    /// Ask for a tab's new name.
    RenameTab(TabId),
    /// Move a tab down the list, or up.
    MoveTab(TabId, bool),
    /// Take a tab out of the list; its panes keep running.
    HideTab(TabId),
    /// Close every tab but this one.
    CloseOtherTabs(TabId),
    /// Paste what the dialog asks about, as one line.
    PasteOneLine,
    /// Show the further fields for a new host, or hide them.
    HostOptions(bool),
    /// Open a page of the tools.
    Tools(Tools),
    /// Say yes to the dialog.
    Confirm,
    /// Close whatever is in front.
    Dismiss,
    /// Text was edited in the dialog.
    EditDialog(String, String),
    /// The search pattern was edited.
    SearchPattern(String),
    /// Read the pattern as a regular expression, or not.
    SearchRegex(bool),
    /// Tell upper from lower case, or not.
    SearchCase(bool),
    /// Find the next match, or the previous one.
    Find(bool),
    /// A field of a form was edited.
    Form(Field, String),
    /// A preference was changed.
    Change(Change),
    /// Run a saved command.
    Run(Uuid),
    /// Go to a saved place.
    GoTo(Uuid),
    /// Save the focused pane's directory as a place.
    SavePlace,
    /// Remove a place or a command.
    Forget(Uuid),
    /// Add the command in the form.
    AddCommand,
    /// Add the host in the form.
    AddHost,
    /// Remove a host from the list.
    RemoveHost(HostKey),
    /// Stop showing the notice.
    DismissNotice,
    /// The desktop changed between light and dark.
    Appearance,
}

/// What is typed into the forms of the tools.
#[derive(Debug, Default)]
pub(crate) struct Forms {
    /// What to look for in the library.
    pub(crate) filter: String,
    /// Name of a host to add.
    pub(crate) host_name: String,
    /// Where `ssh` finds it.
    pub(crate) host_destination: String,
    /// Its port.
    pub(crate) host_port: String,
    /// Its key file.
    pub(crate) host_identity: String,
    /// The host to go through.
    pub(crate) host_jump: String,
    /// Whether the fields beyond the destination are shown.
    pub(crate) host_options: bool,
    /// Title of a command to add.
    pub(crate) command_title: String,
    /// What it types.
    pub(crate) command_body: String,
    /// Lines of scrollback, as typed.
    pub(crate) scrollback: String,
}

/// The application.
pub(crate) struct App {
    core: Core,
    pub(crate) workspace: Workspace,
    paths: Paths,
    /// The parts of the state that are not saved (see [`Flags::kept`]).
    kept: Vec<Stored>,
    identity: Identity,
    server: Option<PathBuf>,
    runtime: tokio::runtime::Handle,
    /// The links to hosts, each with a number that tells its events from
    /// those of an earlier link to the same host.
    links: HashMap<HostKey, (u64, Link)>,
    opened: u64,
    pub(crate) typeface: Typeface,
    pub(crate) shaped: HashMap<PaneRef, Shaped>,
    /// Stands in for the text of a pane that has none yet.
    pub(crate) blank: Shaped,
    pub(crate) forms: Forms,
    pub(crate) schemes: Vec<String>,
    /// The size of the window.
    pub(crate) window: Size,
    fullscreen: bool,
    title: String,
}

/// The colours for the preferences and the desktop's appearance.
fn scheme_for(settings: &Settings, system_is_dark: bool) -> Scheme {
    let dark = match settings.theme {
        ThemeChoice::System | ThemeChoice::Other(_) => system_is_dark,
        ThemeChoice::Light => false,
        ThemeChoice::Dark => true,
    };
    let (name, fallback) = if dark {
        (
            &settings.color_scheme_dark,
            colors::nightfall as fn() -> Scheme,
        )
    } else {
        (
            &settings.color_scheme_light,
            colors::daybreak as fn() -> Scheme,
        )
    };
    colors::find(name).unwrap_or_else(fallback)
}

fn typeface_for(settings: &Settings) -> Typeface {
    // Points to pixels at the reference density; the toolkit scales from
    // there for the screen.
    Typeface::new(&settings.font_family, settings.font_size * 4.0 / 3.0)
}

impl App {
    /// The application as it is before anything happened. Nothing is
    /// started: [`App::settle`] does what the state asks for.
    pub(crate) fn new(mut core: Core, flags: Flags) -> Self {
        // Every key belongs to the panes unless something else has it.
        core.set_keyboard_nav(false);
        // Panes go to the edges of the window.
        core.window.content_container = false;
        let window = flags
            .workspace
            .session
            .window
            .map_or(DEFAULT_WINDOW, |(width, height)| {
                #[expect(clippy::cast_precision_loss, reason = "window sizes are small")]
                Size::new(width as f32, height as f32)
            });
        let typeface = typeface_for(&flags.workspace.settings);
        let scrollback = flags.workspace.settings.scrollback_lines.to_string();
        Self {
            core,
            workspace: flags.workspace,
            paths: flags.paths,
            kept: flags.kept,
            identity: flags.identity,
            server: flags.server,
            runtime: flags.runtime,
            links: HashMap::new(),
            opened: 0,
            typeface,
            shaped: HashMap::new(),
            blank: Shaped::default(),
            forms: Forms {
                scrollback,
                ..Forms::default()
            },
            schemes: colors::builtin()
                .into_iter()
                .map(|scheme| scheme.name)
                .collect(),
            window,
            fullscreen: false,
            title: String::new(),
        }
    }

    /// Takes in the size of the window.
    fn resized(&mut self, size: Size) {
        self.window = size;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "window sizes are small and positive"
        )]
        self.workspace
            .window_resized(size.width.round() as u32, size.height.round() as u32);
    }
}

impl Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = Flags;
    type Message = Message;

    const APP_ID: &'static str = "io.github.IllyaYalovyy.rttx";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, flags: Flags) -> (Self, Task<Message>) {
        let mut app = Self::new(core, flags);
        let appearance = app.restyle();
        let settled = app.settle();
        let icon = app.show_icon();
        (app, Task::batch([appearance, settled, icon]))
    }

    fn header_start(&self) -> Vec<Element<'_, Message>> {
        Self::header_start_buttons()
    }

    fn header_end(&self) -> Vec<Element<'_, Message>> {
        Self::header_buttons()
    }

    fn view(&self) -> Element<'_, Message> {
        self.main()
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        self.workspace
            .dialog
            .as_ref()
            .map(|dialog| self.dialog_view(dialog))
    }

    fn on_escape(&mut self) -> Task<Message> {
        self.update(Message::Dismiss)
    }

    fn system_theme_mode_update(
        &mut self,
        _keys: &[&'static str],
        _new_theme: &cosmic::cosmic_theme::ThemeMode,
    ) -> Task<Message> {
        self.update(Message::Appearance)
    }

    fn subscription(&self) -> Subscription<Message> {
        event::listen_with(|event, status, _window| match (event, status) {
            (
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key,
                    physical_key,
                    location,
                    modifiers,
                    text,
                    repeat,
                    ..
                }),
                event::Status::Ignored,
            ) => {
                let kind = if repeat {
                    KeyKind::Repeat
                } else {
                    KeyKind::Press
                };
                keys::translate(
                    &key,
                    physical_key,
                    location,
                    modifiers,
                    text.as_deref(),
                    kind,
                )
                .map(Message::Key)
            }
            (
                Event::Window(window::Event::Resized(size) | window::Event::Opened { size, .. }),
                _,
            ) => Some(Message::Window(size)),
            // Wherever the button is let go of, what was carried is put
            // down; so it is when the pointer leaves the window.
            (
                Event::Mouse(
                    mouse::Event::ButtonReleased(mouse::Button::Left) | mouse::Event::CursorLeft,
                ),
                _,
            ) => Some(Message::Released),
            _ => None,
        })
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let hosts_open = self.workspace.tools == Some(Tools::Hosts);
        let searching = self.workspace.search.is_some();
        let asking = self.workspace.dialog.is_some();
        let mut tasks = Vec::new();
        self.handle(message, &mut tasks);
        tasks.push(self.settle());

        // Whatever opened gets the keyboard.
        if !searching && self.workspace.search.is_some() {
            tasks.push(widget::text_input::focus(crate::view::search_id()));
        }
        if !hosts_open && self.workspace.tools == Some(Tools::Hosts) {
            tasks.push(widget::text_input::focus(crate::drawer::host_id()));
        }
        if !asking && self.workspace.dialog.is_some() {
            tasks.push(widget::text_input::focus(crate::view::dialog_id()));
        }
        Task::batch(tasks)
    }
}

impl App {
    /// Gives the window the application's icon.
    fn show_icon(&self) -> Task<Message> {
        let icon = crate::icons::application()
            .and_then(|(rgba, side)| window::icon::from_rgba(rgba, side, side).ok());
        match (self.core.main_window_id(), icon) {
            (Some(window), Some(icon)) => window::set_icon(window, icon),
            _ => Task::none(),
        }
    }

    /// Changes the state as a message says. What that asks of the world
    /// outside is left with the workspace, for [`App::settle`].
    #[expect(
        clippy::too_many_lines,
        reason = "one line per message reads best as one list"
    )]
    pub(crate) fn handle(&mut self, message: Message, tasks: &mut Vec<Task<Message>>) {
        // `RTTX_LOG=rttx=trace` shows what the window is told, one line
        // each; what servers send would drown the rest.
        if !matches!(message, Message::Link(..)) {
            tracing::trace!(?message, "told");
        }
        match message {
            Message::Link(host, number, event) => {
                if self
                    .links
                    .get(&host)
                    .is_some_and(|(current, _)| *current == number)
                {
                    self.workspace.link_event(&host, event);
                }
            }
            Message::Answered(host, purpose, result) => {
                self.workspace.answer(&host, purpose, result);
            }
            Message::Pane(pane, happened) => match happened {
                Happened::Key(event) => self.workspace.key(event),
                Happened::Mouse(event) => self.workspace.mouse(&pane, event),
                Happened::Wheel(event) => self.workspace.wheel(&pane, event),
                Happened::Resized(size) => self.workspace.resized(&pane, size),
                Happened::Text(text) => self.workspace.text(text),
                Happened::Link(link) => self.open_link(&link),
                Happened::Menu { at, link } => {
                    self.workspace.focus(&pane);
                    self.workspace.menu = Some(Menu::Pane {
                        pane,
                        at: Some(at),
                        link,
                    });
                }
                Happened::Dismiss => self.workspace.menu = None,
            },
            Message::Key(event) => tasks.push(self.loose_key(event)),
            Message::Area(size) => {
                let area = Rect::new(0.0, 0.0, size.width, size.height);
                self.workspace
                    .set_geometry(area, (self.typeface.cell_width, self.typeface.cell_height));
            }
            Message::Ratio(path, ratio) => self.workspace.set_ratio(&path, ratio),
            Message::Pasted(pane, text) => self.workspace.paste(&pane, text.unwrap_or_default()),
            Message::Act(action) => self.workspace.act(action),
            Message::PickUpTab(tab) => self.workspace.pick_up_tab(tab),
            Message::OverTab(index) => self.workspace.carry_tab_to(index),
            Message::Released => self.workspace.put_tab_down(),
            Message::CloseTab(tab) => self.workspace.close_tab(tab),
            Message::Window(size) => self.resized(size),
            Message::Focus(pane) => self.workspace.focus(&pane),
            Message::TakeOver(pane) => self.workspace.take_over(&pane),
            Message::Respawn(pane) => self.workspace.respawn(&pane),
            Message::Close(panes) => self.workspace.close(panes),
            Message::Hide(pane) => self.workspace.hide(&pane),
            Message::Show(pane, placement) => self.workspace.show(&pane, &placement),
            Message::Step(forward) => self.workspace.focus_in_order(forward),
            Message::Connect(host) => self.workspace.connect(&host),
            Message::NewTab(host) => self.workspace.new_tab(&host),
            Message::Split(host, axis) => self.workspace.split(axis, Some(&host)),
            Message::PaneAct(pane, action) => {
                self.workspace.focus(&pane);
                self.workspace.act(action);
            }
            Message::Menu(menu) => self.workspace.toggle_menu(menu),
            Message::CloseMenu => self.workspace.menu = None,
            Message::Chosen(chosen) => {
                self.workspace.menu = None;
                self.handle(*chosen, tasks);
            }
            Message::OpenLink(link) => self.open_link(&link),
            Message::CopyText(text) => self.workspace.copy_text(text),
            Message::SavePlaceOf(pane) => {
                self.workspace.focus(&pane);
                self.workspace.save_place();
            }
            Message::RenameTab(tab) => {
                self.workspace.activate(tab);
                self.workspace.act(Action::RenameTab);
            }
            Message::MoveTab(tab, down) => self.workspace.move_tab(tab, down),
            Message::HideTab(tab) => self.workspace.hide_tab(tab),
            Message::CloseOtherTabs(tab) => self.workspace.close_other_tabs(tab),
            Message::PasteOneLine => self.workspace.paste_as_one_line(),
            Message::HostOptions(shown) => self.forms.host_options = shown,
            Message::Tools(page) => {
                if self.workspace.tools != Some(page) {
                    self.workspace.tools = None;
                    self.workspace.toggle_tools(page);
                }
            }
            Message::Confirm => self.workspace.confirm(),
            Message::Dismiss => {
                self.workspace.dismiss();
            }
            Message::EditDialog(field, text) => self.workspace.edit_dialog(&field, text),
            Message::SearchPattern(pattern) => {
                self.workspace
                    .edit_search(|search| search.pattern = pattern);
            }
            Message::SearchRegex(regex) => {
                self.workspace.edit_search(|search| search.regex = regex);
            }
            Message::SearchCase(case) => {
                self.workspace
                    .edit_search(|search| search.case_sensitive = case);
            }
            Message::Find(backwards) => self.workspace.find(backwards),
            Message::Form(field, text) => self.edit_form(field, text),
            Message::Change(change) => self
                .workspace
                .change_settings(|settings| apply(change, settings)),
            Message::Run(command) => self.workspace.run_command(command),
            Message::GoTo(place) => self.workspace.go_to(place),
            Message::SavePlace => self.workspace.save_place(),
            Message::Forget(id) => self.workspace.remove_from_library(id),
            Message::AddCommand => self.add_command(),
            Message::AddHost => self.add_host(),
            Message::RemoveHost(host) => self.workspace.remove_host(&host),
            Message::DismissNotice => self.workspace.notice = None,
            Message::Appearance => tasks.push(self.restyle()),
        }
    }
}

/// Puts a change of preferences into them.
fn apply(change: Change, settings: &mut Settings) {
    match change {
        Change::FontSize(size) => settings.font_size = size,
        Change::Theme(theme) => settings.theme = theme,
        Change::SchemeDark(name) => settings.color_scheme_dark = name,
        Change::SchemeLight(name) => settings.color_scheme_light = name,
        Change::CopyOnSelect(on) => settings.copy_on_select = on,
        Change::SmartClipboard(on) => settings.smart_clipboard = on,
        Change::TrimOnCopy(on) => settings.trim_trailing_whitespace_on_copy = on,
        Change::ProgramsSetClipboard(on) => settings.osc52_clipboard_write = on,
        Change::PasteGuard(on) => settings.paste_guard.enabled = on,
        Change::ConfirmClose(on) => settings.confirm_close_running = on,
        Change::Bell(on) => settings.audible_bell = on,
        Change::MinColumns(columns) => settings.min_pane_columns = columns,
        Change::MinRows(rows) => settings.min_pane_rows = rows,
        Change::DefaultHost(host) => settings.default_host = host,
    }
}

impl App {
    /// A key that no widget took: one for the application itself, or for
    /// the panes of a tab that has none on screen.
    fn loose_key(&mut self, event: KeyEvent) -> Task<Message> {
        match self.workspace.stray_key(event) {
            Stray::Done => Task::none(),
            Stray::FocusNext => iced::widget::operation::focus_next(),
            Stray::FocusPrevious => iced::widget::operation::focus_previous(),
        }
    }

    /// Opens a link the user chose, if it is of a kind that is safe to
    /// hand to the desktop.
    fn open_link(&mut self, link: &str) {
        if !can_open(link) {
            self.workspace.notice = Some(format!("Not opened: {link}"));
            return;
        }
        let opened = std::process::Command::new("xdg-open")
            .arg(link)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match opened {
            // Reaped in the background, so that it does not linger.
            Ok(mut child) => {
                self.runtime.spawn_blocking(move || child.wait());
            }
            Err(error) => self.workspace.notice = Some(format!("Cannot open {link}: {error}")),
        }
    }

    fn edit_form(&mut self, field: Field, text: String) {
        match field {
            Field::Filter => self.forms.filter = text,
            Field::HostName => self.forms.host_name = text,
            Field::HostDestination => self.forms.host_destination = text,
            Field::HostPort => self.forms.host_port = text,
            Field::HostIdentity => self.forms.host_identity = text,
            Field::HostJump => self.forms.host_jump = text,
            Field::CommandTitle => self.forms.command_title = text,
            Field::CommandBody => self.forms.command_body = text,
            Field::FontFamily => {
                self.workspace
                    .change_settings(|settings| settings.font_family = text);
            }
            Field::Scrollback => {
                if let Ok(lines) = text.trim().parse::<u32>() {
                    self.workspace
                        .change_settings(|settings| settings.scrollback_lines = lines);
                }
                self.forms.scrollback = text;
            }
        }
    }

    fn add_command(&mut self) {
        let title = self.forms.command_title.trim();
        let body = self.forms.command_body.trim();
        if body.is_empty() {
            return;
        }
        let title = if title.is_empty() { body } else { title };
        self.workspace.put_command(Command::new(title, body));
        self.forms.command_title.clear();
        self.forms.command_body.clear();
    }

    fn add_host(&mut self) {
        let destination = self.forms.host_destination.trim().to_owned();
        if destination.is_empty() {
            return;
        }
        let port = match self.forms.host_port.trim() {
            "" => None,
            port => {
                let Ok(number) = port.parse::<u16>() else {
                    self.workspace.notice = Some(format!("{port} is not a port number."));
                    return;
                };
                Some(number)
            }
        };
        let filled = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let kind = HostKind::Ssh {
            destination: destination.clone(),
            port,
            identity_file: filled(&self.forms.host_identity).map(PathBuf::from),
            jump: filled(&self.forms.host_jump),
            unknown: Unknown::default(),
        };
        // A host is listed once: asked for again, it is the one meant.
        let listed = self.workspace.hosts.hosts.iter().find(|host| {
            matches!(
                (&host.kind, &kind),
                (
                    HostKind::Ssh { destination: listed, port: listed_port, .. },
                    HostKind::Ssh { destination: asked, port: asked_port, .. },
                ) if listed == asked && listed_port == asked_port
            )
        });
        let host = if let Some(host) = listed {
            host.key.clone()
        } else {
            let name = filled(&self.forms.host_name).unwrap_or(destination);
            self.workspace.add_host(&name, kind)
        };
        // Whoever adds a host wants to work there.
        self.workspace.new_tab_when_connected(&host);
        let scrollback = std::mem::take(&mut self.forms.scrollback);
        let filter = std::mem::take(&mut self.forms.filter);
        self.forms = Forms {
            filter,
            scrollback,
            ..Forms::default()
        };
    }

    /// Does what the workspace asks for, and brings what is shown up to
    /// date with it.
    pub(crate) fn settle(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        loop {
            let effects = self.workspace.take_effects();
            if effects.is_empty() {
                break;
            }
            for effect in effects {
                tasks.push(self.carry_out(effect));
            }
        }
        self.reshape();

        let title = self
            .workspace
            .focused()
            .and_then(|pane| self.workspace.info(pane))
            .map(|info| info.name.clone().unwrap_or_else(|| info.title.clone()))
            .filter(|title| !title.is_empty())
            .map_or_else(|| "rttx".to_owned(), |title| format!("{title} — rttx"));
        if title != self.title {
            self.title.clone_from(&title);
            if let Some(window) = self.core.main_window_id() {
                tasks.push(self.set_window_title(title, window));
            }
        }
        Task::batch(tasks)
    }

    /// Shapes the text of the panes on screen that changed.
    fn reshape(&mut self) {
        let shown: Vec<PaneRef> = match self.workspace.visible() {
            Some(Visible::Tiled(panes)) => panes.into_iter().map(|(pane, _)| pane).collect(),
            Some(Visible::Single { pane, .. }) => vec![pane],
            None => Vec::new(),
        };
        let scheme = self.workspace.scheme();
        for pane in shown {
            if let Some(known) = self.workspace.pane(&pane) {
                let colors = crate::paint::Colors {
                    scheme,
                    changed: &known.frame.palette,
                };
                let shaped = self.shaped.entry(pane).or_default();
                shaped.update(&known.frame, known.revision, &colors, &self.typeface);
            }
        }
        self.shaped
            .retain(|pane, _| self.workspace.pane(pane).is_some());
    }

    /// Puts the font and the colours of the preferences into effect.
    fn restyle(&mut self) -> Task<Message> {
        self.typeface = typeface_for(&self.workspace.settings);
        let area = self.workspace.area();
        self.workspace
            .set_geometry(area, (self.typeface.cell_width, self.typeface.cell_height));
        let scheme = scheme_for(&self.workspace.settings, self.core.system_is_dark());
        self.workspace.set_scheme(scheme);
        self.forms.scrollback = self.workspace.settings.scrollback_lines.to_string();
        let theme = match self.workspace.settings.theme {
            ThemeChoice::System | ThemeChoice::Other(_) => cosmic::theme::system_preference(),
            ThemeChoice::Light => cosmic::theme::system_light(),
            ThemeChoice::Dark => cosmic::theme::system_dark(),
        };
        cosmic::command::set_theme(theme)
    }

    fn carry_out(&mut self, effect: Effect) -> Task<Message> {
        match effect {
            Effect::Open(host) => return self.open(host),
            Effect::Close(host) => {
                self.links.remove(&host);
            }
            Effect::Retry(host) => match self.links.get(&host) {
                Some((_, link)) => link.retry(),
                None => return self.open(host),
            },
            Effect::Request {
                host,
                request,
                purpose,
            } => {
                let answer = self.links.get(&host).map(|(_, link)| link.request(request));
                return cosmic::task::future(async move {
                    let result = match answer {
                        Some(answer) => answer.await,
                        None => Err(LinkError::Offline),
                    };
                    Message::Answered(host, purpose, result)
                });
            }
            Effect::Input { pane, input } => {
                if let Some((_, link)) = self.links.get(&pane.host) {
                    link.input(pane.pane, input);
                }
            }
            Effect::Acknowledge { pane, seq } => {
                if let Some((_, link)) = self.links.get(&pane.host) {
                    link.acknowledge(pane.pane, seq);
                }
            }
            Effect::Copy {
                text,
                primary: false,
            } => return clipboard::write(text),
            Effect::Copy {
                text,
                primary: true,
            } => return clipboard::write_primary(text),
            Effect::Paste { pane, primary } => {
                let read = if primary {
                    clipboard::read_primary()
                } else {
                    clipboard::read()
                };
                return read
                    .map(move |text| cosmic::Action::App(Message::Pasted(pane.clone(), text)));
            }
            Effect::Notify { title, body } => self.notify(title, body),
            Effect::Bell => {
                if let Some(window) = self.core.main_window_id() {
                    let attention = Some(window::UserAttention::Informational);
                    return window::request_user_attention(window, attention);
                }
            }
            Effect::Save(stored) => self.save(stored),
            Effect::Restyle => return self.restyle(),
            Effect::ToggleFullscreen => {
                if let Some(window) = self.core.main_window_id() {
                    self.fullscreen = !self.fullscreen;
                    let mode = if self.fullscreen {
                        window::Mode::Fullscreen
                    } else {
                        window::Mode::Windowed
                    };
                    return window::set_mode(window, mode);
                }
            }
            Effect::Quit => return iced::exit(),
        }
        Task::none()
    }

    /// Starts a link to a host and listens to it.
    fn open(&mut self, key: HostKey) -> Task<Message> {
        let offline = |reason: String| {
            LinkEvent::State(State::Offline {
                reason,
                retry: None,
            })
        };
        let target = match self.workspace.hosts.get(&key) {
            None => return Task::none(),
            Some(host) if host.kind == HostKind::Local => Ok(Target::local()),
            Some(host) => ssh_args(host, &self.paths.runtime).map(Target::ssh),
        };
        let target = match target {
            Ok(target) => target,
            Err(error) => {
                self.workspace.link_event(&key, offline(error.to_string()));
                return Task::none();
            }
        };
        let Some(server) = self.server.clone() else {
            let reason = "rttx-server is not installed next to rttx or on the PATH.".to_owned();
            self.workspace.link_event(&key, offline(reason));
            return Task::none();
        };

        self.opened += 1;
        let number = self.opened;
        let (link, events) = {
            let _runtime = self.runtime.enter();
            Link::open(target, server, self.identity.clone())
        };
        self.links.insert(key.clone(), (number, link));
        let events = stream::unfold(events, |mut events| async move {
            events.recv().await.map(|event| (event, events))
        });
        cosmic::task::stream(events.map(move |event| Message::Link(key.clone(), number, event)))
    }

    fn notify(&self, title: String, body: String) {
        // Sent from the links' runtime: the desktop may take its time.
        self.runtime.spawn_blocking(move || {
            let shown = notify_rust::Notification::new()
                .appname("rttx")
                .icon(Self::APP_ID)
                .summary(&title)
                .body(&body)
                .show();
            if let Err(error) = shown {
                tracing::warn!(%error, "could not show a notification");
            }
        });
    }

    fn save(&mut self, stored: Stored) {
        if self.kept.contains(&stored) {
            return;
        }
        let saved = match stored {
            Stored::Session => self.workspace.session.save(&self.paths.session_file()),
            Stored::Settings => self.workspace.settings.save(&self.paths.settings_file()),
            Stored::Hosts => self.workspace.hosts.save(&self.paths.hosts_file()),
            Stored::Library => self.workspace.library.save(&self.paths.library_file()),
        };
        if let Err(error) = saved {
            self.workspace.notice = Some(format!("Could not save: {error}"));
        }
    }
}
