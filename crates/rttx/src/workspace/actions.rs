//! What the user asks for: shortcuts, tabs, dialogs, the library, the lists.

use std::collections::BTreeMap;

use rttx_model::hosts::{HostKey, HostKind};
use rttx_model::keymap::{Action, LeaderMatcher, LeaderState};
use rttx_model::layout::{Axis, Direction, Layout};
use rttx_model::library::{Command, Place, RunMode};
use rttx_model::session::{TabId, Visible};
use rttx_model::settings::Settings;
use rttx_proto::input::{Input, Key, KeyEvent, KeyKind, NamedKey, Scroll, SelectionCommand};
use rttx_proto::message::Request;
use uuid::Uuid;

use super::{Dialog, Effect, Menu, Placement, Purpose, SearchBar, Stored, Tools, Workspace};

/// How far a resize shortcut moves a divider, as a part of its split.
const RESIZE_STEP: f32 = 0.05;
/// The font sizes that can be chosen.
const FONT_SIZES: std::ops::RangeInclusive<f32> = 6.0..=48.0;

impl Workspace {
    /// Carries out a shortcut's action.
    #[expect(
        clippy::too_many_lines,
        reason = "one line per action reads best as one list"
    )]
    pub(crate) fn act(&mut self, action: Action) {
        let focused = self.focused().cloned();
        match action {
            Action::NewTab => {
                let host = self.host_for_new_pane();
                self.create(&host, Placement::NewTab);
            }
            Action::SplitRight => self.split(Axis::Horizontal, None),
            Action::SplitDown => self.split(Axis::Vertical, None),
            Action::CloseTab => {
                if let Some(tab) = self.session.active().map(|tab| tab.id) {
                    self.close_tab(tab);
                }
            }
            Action::ClosePane => self.close(focused.into_iter().collect()),
            Action::NextTab => {
                self.session.next_tab();
                self.tab_changed();
            }
            Action::PreviousTab => {
                self.session.previous_tab();
                self.tab_changed();
            }
            Action::Tab(number) => {
                self.session
                    .activate_index(usize::from(number.saturating_sub(1)));
                self.tab_changed();
            }
            Action::MoveTabUp | Action::MoveTabDown => {
                if let Some(tab) = self.session.active().map(|tab| tab.id) {
                    self.move_tab(tab, action == Action::MoveTabDown);
                }
            }
            Action::RenameTab => {
                if let Some(tab) = self.session.active() {
                    self.dialog = Some(Dialog::RenameTab {
                        tab: tab.id,
                        name: tab.name.clone(),
                    });
                }
            }
            Action::RenamePane => {
                if let Some(pane) = focused {
                    let name = self.info(&pane).and_then(|info| info.name.clone());
                    self.dialog = Some(Dialog::RenamePane {
                        pane,
                        name: name.unwrap_or_default(),
                    });
                }
            }
            Action::ZoomPane => {
                if let Some(tab) = self.session.active_mut()
                    && tab.layout.len() > 1
                {
                    tab.zoomed = !tab.zoomed;
                    self.save(Stored::Session);
                }
            }
            Action::RotateSplit => {
                if let (Some(tab), Some(pane)) = (self.session.active_mut(), focused)
                    && tab.layout.rotate(&pane)
                {
                    self.save(Stored::Session);
                }
            }
            Action::FocusLeft => self.focus_towards(Direction::Left),
            Action::FocusRight => self.focus_towards(Direction::Right),
            Action::FocusUp => self.focus_towards(Direction::Up),
            Action::FocusDown => self.focus_towards(Direction::Down),
            Action::FocusNext => self.focus_in_order(true),
            Action::FocusPrevious => self.focus_in_order(false),
            Action::ResizeLeft => self.resize_towards(Direction::Left),
            Action::ResizeRight => self.resize_towards(Direction::Right),
            Action::ResizeUp => self.resize_towards(Direction::Up),
            Action::ResizeDown => self.resize_towards(Direction::Down),
            Action::Copy => {
                if let Some(pane) = focused {
                    self.copy(&pane);
                }
            }
            Action::Paste | Action::PasteSelection => {
                if let Some(pane) = focused {
                    let primary = action == Action::PasteSelection;
                    self.effects.push(Effect::Paste { pane, primary });
                }
            }
            Action::SelectAll => self.send_to_focused(Input::Selection(SelectionCommand::All)),
            Action::Search => {
                if self.search.is_some() {
                    self.close_search();
                } else if focused.is_some() {
                    self.tools = None;
                    self.search = Some(SearchBar::default());
                }
            }
            Action::ScrollPageUp => self.send_to_focused(Input::Scroll(Scroll::PageUp)),
            Action::ScrollPageDown => self.send_to_focused(Input::Scroll(Scroll::PageDown)),
            Action::ScrollTop => self.send_to_focused(Input::Scroll(Scroll::Top)),
            Action::ScrollBottom => self.send_to_focused(Input::Scroll(Scroll::Bottom)),
            Action::FontLarger => self.set_font_size(self.settings.font_size + 1.0),
            Action::FontSmaller => self.set_font_size(self.settings.font_size - 1.0),
            Action::FontReset => self.set_font_size(Settings::default().font_size),
            Action::ToggleTabs => self.toggle_tabs(),
            Action::ToggleTools => self.toggle_tools(Tools::Library),
            Action::ConnectHost | Action::AttachExisting => self.toggle_tools(Tools::Hosts),
            Action::Preferences => self.toggle_tools(Tools::Settings),
            Action::ToggleBroadcast => {
                if let Some(tab) = self.session.active_mut() {
                    tab.broadcast = !tab.broadcast;
                    self.save(Stored::Session);
                }
            }
            Action::ToggleFullscreen => self.effects.push(Effect::ToggleFullscreen),
            Action::Leader => self.leader = Some(LeaderMatcher::new(&self.library.commands)),
            Action::NewWindow => self.fail("rttx has one window for now."),
            Action::Quit => self.effects.push(Effect::Quit),
        }
    }

    /// Opens a page of the tools, or closes the tools when it is open.
    pub(crate) fn toggle_tools(&mut self, page: Tools) {
        self.tools = if self.tools == Some(page) {
            None
        } else {
            Some(page)
        };
        if self.tools.is_some() {
            self.close_search();
        }
    }

    /// Takes a key that belongs to a leader sequence. Returns whether it did.
    pub(super) fn leader_key(&mut self, event: &KeyEvent) -> bool {
        let Some(leader) = &mut self.leader else {
            return false;
        };
        if event.kind == KeyKind::Release {
            return true;
        }
        match event.key {
            Key::Char(ch) => match leader.push(ch) {
                LeaderState::Pending => {}
                LeaderState::Matched(command) => {
                    self.leader = None;
                    self.run_command(command);
                }
                LeaderState::NoMatch => self.leader = None,
            },
            // Modifiers on their own are part of typing a character.
            Key::Named(NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super) => {}
            Key::Named(_) => self.leader = None,
        }
        true
    }

    /// The host a new pane goes to when none was named: that of the focused
    /// pane, or else the default one.
    fn host_for_new_pane(&self) -> HostKey {
        self.focused().map_or_else(
            || self.settings.default_host.clone(),
            |pane| pane.host.clone(),
        )
    }

    /// The place next to the focused pane, or a new tab where there is none.
    fn beside_focused(&self, axis: Axis) -> Placement {
        self.session
            .active()
            .map_or(Placement::NewTab, |tab| Placement::Split {
                tab: tab.id,
                axis,
                beside: tab.focused.clone(),
            })
    }

    /// Opens a pane next to the focused one, on `host` or on the same host.
    pub(crate) fn split(&mut self, axis: Axis, host: Option<&HostKey>) {
        let host = host.cloned().unwrap_or_else(|| self.host_for_new_pane());
        let placement = self.beside_focused(axis);
        self.create(&host, placement);
    }

    /// Opens a tab with a pane on `host`.
    pub(crate) fn new_tab(&mut self, host: &HostKey) {
        self.create(host, Placement::NewTab);
    }

    /// Brings a tab to the front.
    pub(crate) fn activate(&mut self, tab: TabId) {
        self.session.activate(tab);
        self.tab_changed();
    }

    fn tab_changed(&mut self) {
        self.close_search();
        self.save(Stored::Session);
        self.shown_changed();
    }

    /// Closes a tab with its panes.
    fn send_to_focused(&mut self, input: Input) {
        if let Some(pane) = self.focused().cloned() {
            self.send(&pane, input);
        }
    }

    fn focus_towards(&mut self, direction: Direction) {
        let (Some(tab), Some(from)) = (self.session.active(), self.focused()) else {
            return;
        };
        // With one pane on display there are no sides: go through them in
        // order instead.
        if matches!(self.visible(), Some(Visible::Single { .. })) {
            self.focus_in_order(matches!(direction, Direction::Right | Direction::Down));
        } else if let Some(pane) = tab.layout.neighbor(from, direction, self.area) {
            self.focus(&pane);
        }
    }

    /// Gives the keyboard to the next or the previous pane of the tab.
    pub(crate) fn focus_in_order(&mut self, forward: bool) {
        let (Some(tab), Some(from)) = (self.session.active(), self.focused()) else {
            return;
        };
        let pane = if forward {
            tab.layout.next(from)
        } else {
            tab.layout.previous(from)
        };
        if let Some(pane) = pane {
            self.focus(&pane);
        }
    }

    fn resize_towards(&mut self, direction: Direction) {
        if let Some(pane) = self.focused().cloned() {
            self.reshape(|layout| layout.resize(&pane, direction, RESIZE_STEP));
        }
    }

    /// Moves the divider at `path` of the active tab's layout.
    pub(crate) fn set_ratio(&mut self, path: &[bool], ratio: f32) {
        self.reshape(|layout| layout.set_ratio(path, ratio));
    }

    /// Changes how the active tab's panes share its room. A change that
    /// would leave a pane too small to be shown next to the others is not
    /// made: resizing must not end with the tab showing one pane at a time.
    fn reshape(&mut self, change: impl FnOnce(&mut Layout) -> bool) {
        let area = self.area;
        let min_width = f32::from(self.settings.min_pane_columns) * self.cell.0;
        let min_height = f32::from(self.settings.min_pane_rows) * self.cell.1;
        let Some(tab) = self.session.active_mut() else {
            return;
        };
        let before = tab.layout.clone();
        if !change(&mut tab.layout) {
            return;
        }
        if before.fits(area, min_width, min_height) && !tab.layout.fits(area, min_width, min_height)
        {
            tab.layout = before;
        } else if tab.layout != before {
            self.save(Stored::Session);
        }
    }

    fn set_font_size(&mut self, size: f32) {
        let size = size.clamp(*FONT_SIZES.start(), *FONT_SIZES.end());
        if (size - self.settings.font_size).abs() > f32::EPSILON {
            self.settings.font_size = size;
            self.save(Stored::Settings);
            self.effects.push(Effect::Restyle);
        }
    }

    // Dialogs.

    /// Answers the dialog in front with yes.
    pub(crate) fn confirm(&mut self) {
        match self.dialog.take() {
            Some(Dialog::ConfirmClose { panes, .. }) => self.close_now(&panes),
            Some(Dialog::ConfirmPaste { pane, text, .. }) => self.send(&pane, Input::Paste(text)),
            Some(Dialog::RenameTab { tab, name }) => {
                self.session.rename_tab(tab, &name);
                self.save(Stored::Session);
            }
            Some(Dialog::RenamePane { pane, name }) => {
                let name = Some(name.trim().to_owned()).filter(|name| !name.is_empty());
                let request = Request::RenamePane {
                    pane: pane.pane,
                    name,
                };
                self.request(&pane.host, request, Purpose::Tell);
            }
            Some(Dialog::Parameters { command, values }) => self.send_command(command, &values),
            None => {}
        }
    }

    /// Dismisses whatever is in front: a leader sequence, the dialog, the
    /// search bar, the tools. Returns whether there was something.
    pub(crate) fn dismiss(&mut self) -> bool {
        if self.menu.take().is_some()
            || self.leader.take().is_some()
            || self.dialog.take().is_some()
        {
            return true;
        }
        if self.search.is_some() {
            self.close_search();
            return true;
        }
        self.tools.take().is_some()
    }

    /// Opens a menu, or closes it if it is the open one.
    pub(crate) fn toggle_menu(&mut self, menu: Menu) {
        self.menu = if self.menu.as_ref() == Some(&menu) {
            None
        } else {
            Some(menu)
        };
    }

    /// Puts text on the clipboard.
    pub(crate) fn copy_text(&mut self, text: String) {
        self.effects.push(Effect::Copy {
            text,
            primary: false,
        });
    }

    /// Changes the text being edited in the dialog in front.
    pub(crate) fn edit_dialog(&mut self, field: &str, text: String) {
        match &mut self.dialog {
            Some(Dialog::RenameTab { name, .. } | Dialog::RenamePane { name, .. }) => *name = text,
            Some(Dialog::Parameters { values, .. }) => {
                values.insert(field.to_owned(), text);
            }
            _ => {}
        }
    }

    // The library.

    /// Runs a saved command in the focused pane, asking for the values of
    /// its placeholders first when it has some.
    pub(crate) fn run_command(&mut self, command: Uuid) {
        let Some(found) = self
            .library
            .commands
            .iter()
            .find(|saved| saved.id == command)
        else {
            return;
        };
        let missing = found.missing_parameters();
        if missing.is_empty() {
            self.send_command(command, &BTreeMap::new());
        } else {
            let values = missing
                .into_iter()
                .map(|parameter| (parameter.name, parameter.default.unwrap_or_default()))
                .collect();
            self.dialog = Some(Dialog::Parameters { command, values });
        }
    }

    fn send_command(&mut self, command: Uuid, values: &BTreeMap<String, String>) {
        let Some(found) = self
            .library
            .commands
            .iter()
            .find(|saved| saved.id == command)
        else {
            return;
        };
        match found.text_to_send(values) {
            Ok(text) if found.run_mode == RunMode::RunInNewPane => {
                self.tools = None;
                let host = self.host_for_new_pane();
                let placement = self.beside_focused(Axis::Horizontal);
                self.create_and_type(&host, placement, Some(text));
            }
            Ok(text) => {
                self.tools = None;
                self.type_into_tab(&Input::Text(text));
            }
            Err(error) => self.fail(error.to_string()),
        }
    }

    /// Changes the directory of the focused pane's shell to a saved place.
    pub(crate) fn go_to(&mut self, place: Uuid) {
        if let Some(place) = self.library.places.iter().find(|saved| saved.id == place) {
            let text = place.cd_command();
            self.tools = None;
            self.send_to_focused(Input::Text(text));
        }
    }

    /// Saves the focused pane's directory as a place.
    pub(crate) fn save_place(&mut self) {
        let Some(directory) = self.focused().and_then(|pane| self.info(pane)?.cwd.clone()) else {
            self.fail("The pane has not said which directory it is in.");
            return;
        };
        if self
            .library
            .places
            .iter()
            .any(|place| place.path == directory)
        {
            return;
        }
        let name = directory
            .rsplit('/')
            .find(|part| !part.is_empty())
            .unwrap_or("/")
            .to_owned();
        self.library.places.push(Place::new(name, directory));
        self.save(Stored::Library);
    }

    /// Adds a command, or replaces the one with the same identifier.
    pub(crate) fn put_command(&mut self, command: Command) {
        match self
            .library
            .commands
            .iter_mut()
            .find(|saved| saved.id == command.id)
        {
            Some(saved) => *saved = command,
            None => self.library.commands.push(command),
        }
        self.save(Stored::Library);
    }

    /// Removes a place or a command.
    pub(crate) fn remove_from_library(&mut self, id: Uuid) {
        self.library.places.retain(|place| place.id != id);
        self.library.commands.retain(|command| command.id != id);
        self.save(Stored::Library);
    }

    // The host list.

    /// Adds a host and connects to it.
    pub(crate) fn add_host(&mut self, name: &str, kind: HostKind) -> HostKey {
        let key = self.hosts.add(name, kind);
        self.save(Stored::Hosts);
        self.open(&key);
        key
    }

    /// Removes a host from the list. Its panes keep running there; the tabs
    /// stop showing them.
    pub(crate) fn remove_host(&mut self, host: &HostKey) {
        if self.hosts.remove(host).is_none() {
            return;
        }
        for pane in self.session.panes_of_host(host) {
            self.forget(&pane);
        }
        if self.links.remove(host).is_some() {
            self.effects.push(Effect::Close(host.clone()));
        }
        if &self.settings.default_host == host {
            self.settings.default_host = HostKey::local();
            self.save(Stored::Settings);
        }
        self.save(Stored::Hosts);
    }

    // Preferences.

    /// Changes preferences and puts the change into effect.
    pub(crate) fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        change(&mut self.settings);
        self.settings.normalize();
        if self.settings == before {
            return;
        }
        let (keymap, problems) = self.settings.keymap();
        self.keymap = keymap;
        if let Some(problem) = problems.first() {
            self.fail(problem.to_string());
        }
        if self.settings.scrollback_lines != before.scrollback_lines
            || self.settings.rerun_rules != before.rerun_rules
        {
            self.configure_hosts();
        }
        self.save(Stored::Settings);
        self.effects.push(Effect::Restyle);
    }
}
