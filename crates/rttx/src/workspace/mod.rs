//! What the application knows and decides, apart from how it is shown.
//!
//! A [`Workspace`] holds the tabs, the hosts and what is known about the
//! panes on them. It is told what happens: a key was pressed, a host's link
//! reported something, a request was answered. It changes its state and
//! collects [`Effect`]s, the things for the application to do with the
//! outside world. Nothing here draws or waits, so all of it can be tested
//! by calling it.

mod actions;
mod hosts;
mod panes;
mod tabs;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use tabs::{Activity, Health, TabSummary};

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rttx_client::State;
use rttx_model::clipboard::PasteRisk;
use rttx_model::colors::Scheme;
use rttx_model::hosts::{HostKey, Hosts};
use rttx_model::keymap::{Keymap, LeaderMatcher};
use rttx_model::layout::{Axis, PaneRef, Rect};
use rttx_model::library::Library;
use rttx_model::session::{Session, TabId, Visible};
use rttx_model::settings::Settings;
use rttx_proto::ids::PaneId;
use rttx_proto::input::{Input, Key};
use rttx_proto::message::{ClientInfo, PaneInfo, Request};
use rttx_proto::screen::{Frame, Size};
use uuid::Uuid;

/// Something for the application to do.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Effect {
    /// Start a link to the host.
    Open(HostKey),
    /// Drop the link to the host.
    Close(HostKey),
    /// Reconnect to the host now.
    Retry(HostKey),
    /// Send a request and bring the answer back with its purpose.
    Request {
        /// The host to ask.
        host: HostKey,
        /// What to ask.
        request: Request,
        /// Why, for [`Workspace::answer`].
        purpose: Purpose,
    },
    /// Send input to a pane.
    Input {
        /// The pane.
        pane: PaneRef,
        /// The input.
        input: Input,
    },
    /// Confirm a frame update of a pane.
    Acknowledge {
        /// The pane.
        pane: PaneRef,
        /// The update's sequence number.
        seq: u64,
    },
    /// Put text on the clipboard, or the primary selection.
    Copy {
        /// The text.
        text: String,
        /// The primary selection instead of the clipboard.
        primary: bool,
    },
    /// Read the clipboard and hand the text to [`Workspace::paste`].
    Paste {
        /// The pane to paste into.
        pane: PaneRef,
        /// The primary selection instead of the clipboard.
        primary: bool,
    },
    /// Show a desktop notification.
    Notify {
        /// Headline.
        title: String,
        /// Text.
        body: String,
    },
    /// Sound the bell.
    Bell,
    /// Write a part of the state to disk.
    Save(Stored),
    /// The font or the colours changed: shaped text is out of date.
    Restyle,
    /// Enter or leave fullscreen.
    ToggleFullscreen,
    /// Close the application. Panes keep running on their hosts.
    Quit,
}

/// A part of the state that is kept on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Stored {
    /// Tabs and layouts.
    Session,
    /// Preferences.
    Settings,
    /// The host list.
    Hosts,
    /// Places and commands.
    Library,
}

/// Why a request was sent: what to do with its answer.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Purpose {
    /// Learn which panes the host has.
    List,
    /// Nothing to do with the answer but report a failure.
    Tell,
    /// Put the new pane where it was asked for.
    Create(Placement),
    /// Put the new pane where it was asked for and type this into it.
    CreateAndType(Placement, String),
    /// Start showing a pane.
    Attach(PaneId),
    /// Put the selection on the clipboard.
    Copy {
        /// The primary selection instead of the clipboard.
        primary: bool,
    },
    /// Report whether the search found something.
    Search(PaneId),
}

/// Where a pane goes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Placement {
    /// Into a tab of its own.
    NewTab,
    /// Next to a pane of a tab.
    Split {
        /// The tab.
        tab: TabId,
        /// Side by side, or one above the other.
        axis: Axis,
        /// The pane it goes next to: the one that had the keyboard when
        /// it was asked for, whichever has it when the host answers.
        beside: Option<PaneRef>,
    },
}

/// A menu of what can be done with the thing the pointer is on.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Menu {
    /// For a pane.
    Pane {
        /// The pane.
        pane: PaneRef,
        /// Where the pointer was, in pixels from the top left corner of
        /// the pane's screen; `None` for the menu of the pane's header.
        at: Option<(f32, f32)>,
        /// The link under the pointer.
        link: Option<String>,
    },
    /// For a tab in the list.
    Tab(TabId),
}

/// How a pane in a tab stands with its server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Attachment {
    /// The host is not connected, or has not said yet what it has.
    Waiting,
    /// Asked for; the answer is on its way.
    Attaching,
    /// Shown and controlled from here.
    Attached,
    /// Another client has it, and was not disturbed.
    Held(ClientInfo),
    /// Another client took it from here.
    TakenOver(ClientInfo),
}

/// A pane shown in some tab.
#[derive(Clone, Debug)]
pub(crate) struct Pane {
    /// Its screen, as last received.
    pub(crate) frame: Frame,
    /// Counts the changes of `frame`, for caches of what is derived from it.
    pub(crate) revision: u64,
    /// How it stands with its server.
    pub(crate) attachment: Attachment,
    /// A frame update that was shown to nobody yet: confirming it is held
    /// back so that the server does not send more for a pane out of sight.
    unconfirmed: Option<u64>,
    /// It wrote something, or rang, while its tab was not in front.
    unread: bool,
    alerted: bool,
    /// The size its place in the window gives it.
    wanted: Option<Size>,
    /// The size the server was told.
    told: Option<Size>,
    /// The user was told how to select while a program has the mouse.
    hinted: bool,
    /// What to type into it once it is attached: a command saved to run
    /// in a pane of its own.
    to_type: Option<String>,
}

/// What is known about a host.
#[derive(Clone, Debug)]
pub(crate) struct HostLink {
    /// What its link is doing.
    pub(crate) state: State,
    /// The panes it has, whether shown here or not.
    pub(crate) panes: BTreeMap<PaneId, PaneInfo>,
    /// Whether `panes` is what the host said since the link came up.
    listed: bool,
}

/// A question to the user that stands in front of everything else.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Dialog {
    /// Close panes in which commands are still running?
    ConfirmClose {
        /// The panes to close.
        panes: Vec<PaneRef>,
        /// The commands that would be ended.
        running: Vec<String>,
    },
    /// Paste text that could do harm?
    ConfirmPaste {
        /// Where to.
        pane: PaneRef,
        /// The text.
        text: String,
        /// What is wrong with it.
        risk: PasteRisk,
    },
    /// A new name for a tab.
    RenameTab {
        /// The tab.
        tab: TabId,
        /// The name as edited so far.
        name: String,
    },
    /// A new name for a pane.
    RenamePane {
        /// The pane.
        pane: PaneRef,
        /// The name as edited so far.
        name: String,
    },
    /// Values for the placeholders of a command.
    Parameters {
        /// The command.
        command: Uuid,
        /// The values as edited so far, by parameter name.
        values: BTreeMap<String, String>,
    },
}

/// What is left for the toolkit to do about a key that no widget took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stray {
    /// Nothing: the workspace dealt with the key.
    Done,
    /// Move the keyboard to the next field.
    FocusNext,
    /// Move the keyboard to the previous field.
    FocusPrevious,
}

/// The pages of the tools drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Tools {
    /// Places and commands.
    Library,
    /// Hosts and the panes on them.
    Hosts,
    /// Preferences.
    Settings,
    /// Keyboard shortcuts.
    Shortcuts,
}

/// The search bar of the focused pane.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SearchBar {
    /// What to look for.
    pub(crate) pattern: String,
    /// Read the pattern as a regular expression.
    pub(crate) regex: bool,
    /// Tell upper case from lower case.
    pub(crate) case_sensitive: bool,
    /// Whether the last search found something; `None` before the first.
    pub(crate) found: Option<bool>,
}

/// The state of the application.
pub(crate) struct Workspace {
    /// Preferences.
    pub(crate) settings: Settings,
    /// The host list.
    pub(crate) hosts: Hosts,
    /// Places and commands.
    pub(crate) library: Library,
    /// Tabs and layouts.
    pub(crate) session: Session,
    /// The dialog in front, if any.
    pub(crate) dialog: Option<Dialog>,
    /// The open page of the tools drawer, if any.
    pub(crate) tools: Option<Tools>,
    /// The search bar, when open.
    pub(crate) search: Option<SearchBar>,
    /// The latest thing that went wrong, for the user to read.
    pub(crate) notice: Option<String>,
    /// The menu that is open, if any.
    pub(crate) menu: Option<Menu>,
    /// The tab that was pressed in the list and goes with the pointer.
    pub(crate) carried_tab: Option<TabId>,
    /// Hosts on which a tab opens as soon as they are connected.
    tabs_due: BTreeSet<HostKey>,
    /// A key whose press the smart clipboard took: its release is not
    /// the program's either.
    taken_key: Option<Key>,
    keymap: Keymap,
    scheme: Scheme,
    links: BTreeMap<HostKey, HostLink>,
    panes: HashMap<PaneRef, Pane>,
    /// The leader key was pressed: what follows chooses a command.
    leader: Option<LeaderMatcher>,
    /// The space the panes of a tab share, in pixels.
    area: Rect,
    /// The size of a character cell, in pixels.
    cell: (f32, f32),
    /// The user's home directory and name here, for showing directories
    /// the short way.
    home: Option<String>,
    user: Option<String>,
    /// A first tab is still to be opened once the default host is there.
    first_tab_due: bool,
    effects: Vec<Effect>,
}

impl Workspace {
    /// The state at the start of the application, from what was on disk.
    pub(crate) fn new(
        mut settings: Settings,
        mut hosts: Hosts,
        library: Library,
        mut session: Session,
        scheme: Scheme,
    ) -> Self {
        settings.normalize();
        hosts.normalize();
        session.repair();
        // Panes of hosts that are no longer listed cannot be reached.
        for pane in session.panes() {
            if hosts.get(&pane.host).is_none() {
                session.remove_pane(&pane);
            }
        }
        session.tabs.retain(|tab| !tab.layout.is_empty());
        session.repair();
        if hosts.get(&settings.default_host).is_none() {
            settings.default_host = HostKey::local();
        }

        let (keymap, problems) = settings.keymap();
        let notice = problems.first().map(ToString::to_string);
        let mut workspace = Self {
            first_tab_due: session.tabs.is_empty(),
            home: None,
            user: None,
            settings,
            hosts,
            library,
            session,
            dialog: None,
            tools: None,
            search: None,
            notice,
            menu: None,
            tabs_due: BTreeSet::new(),
            taken_key: None,
            carried_tab: None,
            keymap,
            scheme,
            links: BTreeMap::new(),
            panes: HashMap::new(),
            leader: None,
            area: Rect::new(0.0, 0.0, 800.0, 600.0),
            cell: (8.0, 16.0),
            effects: Vec::new(),
        };
        for pane in workspace.session.panes() {
            workspace
                .panes
                .insert(pane.clone(), Pane::new(Size::new(80, 24)));
            workspace.open(&pane.host);
        }
        let default_host = workspace.settings.default_host.clone();
        workspace.open(&default_host);
        workspace
    }

    /// What there is to do since this was last called.
    pub(crate) fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    /// The keyboard shortcuts in force.
    pub(crate) const fn keymap(&self) -> &Keymap {
        &self.keymap
    }

    /// The colours in force.
    pub(crate) const fn scheme(&self) -> &Scheme {
        &self.scheme
    }

    /// Changes the colours, for every pane.
    pub(crate) fn set_scheme(&mut self, scheme: Scheme) {
        if scheme == self.scheme {
            return;
        }
        self.scheme = scheme;
        self.effects.push(Effect::Restyle);
        // The server answers programs that ask for colours, so it is told.
        let attached: Vec<PaneRef> = self
            .panes
            .iter()
            .filter(|(_, pane)| pane.attachment == Attachment::Attached)
            .map(|(pane, _)| pane.clone())
            .collect();
        for pane in attached {
            self.attach(&pane, false);
        }
    }

    /// Tells how much room the panes of a tab have and how large a cell is.
    pub(crate) fn set_geometry(&mut self, area: Rect, cell: (f32, f32)) {
        self.area = area;
        self.cell = cell;
    }

    /// Says who uses this computer and where their files are.
    pub(crate) fn set_user(&mut self, home: Option<String>, user: Option<String>) {
        self.home = home;
        self.user = user;
    }

    /// The size the window gives a pane, once it has laid it out.
    #[cfg(test)]
    pub(crate) fn wanted(&self, pane: &PaneRef) -> Option<Size> {
        self.panes.get(pane)?.wanted
    }

    /// The room the panes of a tab share.
    pub(crate) const fn area(&self) -> Rect {
        self.area
    }

    /// What the active tab shows in the room it has.
    pub(crate) fn visible(&self) -> Option<Visible> {
        let tab = self.session.active()?;
        let min_width = f32::from(self.settings.min_pane_columns) * self.cell.0;
        let min_height = f32::from(self.settings.min_pane_rows) * self.cell.1;
        Some(tab.visible_panes(self.area, min_width, min_height))
    }

    /// The pane that has the keyboard.
    pub(crate) fn focused(&self) -> Option<&PaneRef> {
        self.session.active()?.focused.as_ref()
    }

    /// Whether keys go to the focused pane, and not to a dialog, the tools
    /// or the search bar.
    pub(crate) const fn terminal_has_keyboard(&self) -> bool {
        self.dialog.is_none()
            && self.tools.is_none()
            && self.search.is_none()
            && self.menu.is_none()
    }

    /// What was typed since the leader key, while a command is being chosen.
    pub(crate) fn leader_typed(&self) -> Option<&str> {
        self.leader.as_ref().map(LeaderMatcher::typed)
    }

    /// What is known about a pane shown in a tab.
    pub(crate) fn pane(&self, pane: &PaneRef) -> Option<&Pane> {
        self.panes.get(pane)
    }

    /// What the pane's host says about it.
    pub(crate) fn info(&self, pane: &PaneRef) -> Option<&PaneInfo> {
        self.links.get(&pane.host)?.panes.get(&pane.pane)
    }

    /// What is known about a host, once a link to it was started.
    pub(crate) fn link(&self, host: &HostKey) -> Option<&HostLink> {
        self.links.get(host)
    }

    /// The panes of a host that no tab shows.
    pub(crate) fn unshown(&self, host: &HostKey) -> Vec<&PaneInfo> {
        let Some(link) = self.links.get(host) else {
            return Vec::new();
        };
        link.panes
            .values()
            .filter(|info| {
                !self
                    .panes
                    .contains_key(&PaneRef::new(host.clone(), info.id))
            })
            .collect()
    }

    fn save(&mut self, stored: Stored) {
        if !self.effects.contains(&Effect::Save(stored)) {
            self.effects.push(Effect::Save(stored));
        }
    }

    fn fail(&mut self, problem: impl Into<String>) {
        self.notice = Some(problem.into());
    }
}

impl Pane {
    fn new(size: Size) -> Self {
        Self {
            frame: Frame::blank(size),
            revision: 0,
            attachment: Attachment::Waiting,
            unconfirmed: None,
            unread: false,
            alerted: false,
            wanted: None,
            told: None,
            hinted: false,
            to_type: None,
        }
    }
}
