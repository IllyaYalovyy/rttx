//! What hosts report, and what is asked of them.

use std::collections::BTreeMap;

use rttx_client::{LinkError, LinkEvent, State};
use rttx_model::hosts::HostKey;
use rttx_model::layout::PaneRef;
use rttx_model::settings::RerunRule;
use rttx_proto::message::{DetachReason, Error, Event, PaneSpec, Request, Response, ServerConfig};
use rttx_proto::screen::Size;

use super::{Attachment, Effect, HostLink, Pane, Placement, Purpose, Stored, Tools, Workspace};

impl Workspace {
    /// Starts a link to a host, unless there is one.
    pub(super) fn open(&mut self, host: &HostKey) {
        if self.links.contains_key(host) || self.hosts.get(host).is_none() {
            return;
        }
        let link = HostLink {
            state: State::Connecting,
            panes: BTreeMap::new(),
            listed: false,
        };
        self.links.insert(host.clone(), link);
        self.effects.push(Effect::Open(host.clone()));
    }

    /// Connects to a host on the user's wish, or reconnects at once.
    pub(crate) fn connect(&mut self, host: &HostKey) {
        if self.links.contains_key(host) {
            self.effects.push(Effect::Retry(host.clone()));
        } else {
            self.open(host);
        }
    }

    /// Whether the host is connected and has said what panes it has.
    pub(crate) fn is_ready(&self, host: &HostKey) -> bool {
        self.links
            .get(host)
            .is_some_and(|link| link.listed && matches!(link.state, State::Online(_)))
    }

    pub(super) fn request(&mut self, host: &HostKey, request: Request, purpose: Purpose) {
        self.effects.push(Effect::Request {
            host: host.clone(),
            request,
            purpose,
        });
    }

    /// The settings every server gets from this client.
    fn server_config(&self) -> ServerConfig {
        let rules = self.settings.rerun_rules.iter();
        ServerConfig {
            scrollback_lines: Some(self.settings.scrollback_lines),
            rerun_rules: Some(rules.map(RerunRule::to_wire).collect()),
        }
    }

    /// Sends the server settings to every connected host, after they changed.
    pub(super) fn configure_hosts(&mut self) {
        let online: Vec<HostKey> = self
            .links
            .iter()
            .filter(|(_, link)| matches!(link.state, State::Online(_)))
            .map(|(host, _)| host.clone())
            .collect();
        for host in online {
            let config = self.server_config();
            self.request(&host, Request::SetConfig(config), Purpose::Tell);
        }
    }

    /// Takes in what a host's link reports.
    pub(crate) fn link_event(&mut self, host: &HostKey, event: LinkEvent) {
        match event {
            LinkEvent::State(state) => self.link_state(host, state),
            LinkEvent::Server(event) => self.server_event(host, event),
        }
    }

    fn link_state(&mut self, host: &HostKey, state: State) {
        let Some(link) = self.links.get_mut(host) else {
            return;
        };
        let online = matches!(state, State::Online(_));
        // A host that gave up is not waited for: a tab asked for there
        // would come as a surprise whenever it is reached again.
        if matches!(state, State::Offline { retry: None, .. }) {
            self.tabs_due.remove(host);
        }
        link.state = state;
        link.listed = false;
        // Whatever was attached is not any more: a new connection starts
        // without panes, and a lost one has none.
        for (pane, shown) in &mut self.panes {
            if &pane.host == host {
                shown.attachment = Attachment::Waiting;
                shown.unconfirmed = None;
                shown.told = None;
            }
        }
        if online {
            let config = self.server_config();
            self.request(host, Request::SetConfig(config), Purpose::Tell);
            self.request(host, Request::ListPanes, Purpose::List);
        }
    }

    fn server_event(&mut self, host: &HostKey, event: Event) {
        match event {
            Event::PaneAdded(info) | Event::PaneChanged(info) => {
                if let Some(link) = self.links.get_mut(host) {
                    link.panes.insert(info.id, info);
                }
            }
            Event::PaneRemoved(id) => {
                if let Some(link) = self.links.get_mut(host) {
                    link.panes.remove(&id);
                }
                self.forget(&PaneRef::new(host.clone(), id));
            }
            Event::Frame { pane, update } => {
                self.frame(&PaneRef::new(host.clone(), pane), &update);
            }
            Event::Detached { pane, reason } => {
                let pane = PaneRef::new(host.clone(), pane);
                if let (Some(DetachReason::TakenOver(by)), Some(shown)) =
                    (reason, self.panes.get_mut(&pane))
                {
                    shown.attachment = Attachment::TakenOver(by);
                    shown.unconfirmed = None;
                }
            }
            Event::Clipboard { text, .. } => {
                if self.settings.osc52_clipboard_write {
                    self.effects.push(Effect::Copy {
                        text,
                        primary: false,
                    });
                }
            }
            Event::Bell(pane) => {
                self.alerted(&PaneRef::new(host.clone(), pane));
                if self.settings.audible_bell {
                    self.effects.push(Effect::Bell);
                }
            }
            Event::Notification { pane, title, body } => {
                // What the user is looking at needs no notification.
                let pane = PaneRef::new(host.clone(), pane);
                self.alerted(&pane);
                if self.focused() != Some(&pane) {
                    self.effects.push(Effect::Notify { title, body });
                }
            }
            Event::Stopping(_) => {}
        }
    }

    /// Marks a pane that asked for attention while its tab was not in
    /// front, until the tab is.
    fn alerted(&mut self, pane: &PaneRef) {
        if !self.in_sight(pane)
            && let Some(shown) = self.panes.get_mut(pane)
        {
            shown.alerted = true;
        }
    }

    /// Takes in the answer to a request.
    pub(crate) fn answer(
        &mut self,
        host: &HostKey,
        purpose: Purpose,
        result: Result<Response, LinkError>,
    ) {
        match (purpose, result) {
            (Purpose::List, Ok(Response::Panes(panes))) => self.listed(host, panes),
            (Purpose::Create(placement), Ok(Response::Pane(info))) => {
                self.created(host, info, &placement, None);
            }
            (Purpose::CreateAndType(placement, text), Ok(Response::Pane(info))) => {
                self.created(host, info, &placement, Some(text));
            }
            (Purpose::Attach(id), result) => self.attached(&PaneRef::new(host.clone(), id), result),
            (Purpose::Copy { primary }, Ok(Response::Text(Some(text)))) => {
                let trim = self.settings.trim_trailing_whitespace_on_copy;
                let text = rttx_model::clipboard::clean_copied_text(&text, trim);
                self.effects.push(Effect::Copy { text, primary });
            }
            (Purpose::Search(id), Ok(Response::Found(found))) => {
                let searched = PaneRef::new(host.clone(), id);
                if self.focused() == Some(&searched)
                    && let Some(search) = &mut self.search
                {
                    search.found = Some(found);
                }
            }
            (Purpose::Search(_), Err(LinkError::Server(Error::Invalid(problem)))) => {
                if let Some(search) = &mut self.search {
                    search.found = Some(false);
                }
                self.fail(problem);
            }
            // A link that is down says so itself.
            (_, Err(LinkError::Offline) | Ok(_)) => {}
            (_, Err(LinkError::Server(error))) => self.fail(error.to_string()),
        }
    }

    /// The host said what panes it has: attach those that tabs show.
    fn listed(&mut self, host: &HostKey, panes: Vec<rttx_proto::message::PaneInfo>) {
        let Some(link) = self.links.get_mut(host) else {
            return;
        };
        link.panes = panes.into_iter().map(|info| (info.id, info)).collect();
        link.listed = true;
        for pane in self.session.panes_of_host(host) {
            if self
                .links
                .get(host)
                .is_some_and(|link| link.panes.contains_key(&pane.pane))
            {
                self.attach(&pane, false);
            } else {
                // It ended while this client was away.
                self.forget(&pane);
            }
        }
        let first = self.first_tab_due && host == &self.settings.default_host;
        if first {
            self.first_tab_due = false;
        }
        if self.tabs_due.remove(host) || first {
            // The user asked for the host to get here: the list of hosts
            // has done its work.
            if self.tools == Some(Tools::Hosts) {
                self.tools = None;
            }
            self.create(host, Placement::NewTab);
        }
    }

    /// A host made the pane that was asked for.
    fn created(
        &mut self,
        host: &HostKey,
        info: rttx_proto::message::PaneInfo,
        placement: &Placement,
        to_type: Option<String>,
    ) {
        let pane = PaneRef::new(host.clone(), info.id);
        let size = info.size;
        if let Some(link) = self.links.get_mut(host) {
            link.panes.insert(info.id, info);
        }
        self.place(&pane, size, placement);
        if let Some(shown) = self.panes.get_mut(&pane) {
            shown.to_type = to_type;
        }
    }

    /// Opens a tab on a host as soon as it is connected, which it may be
    /// already.
    pub(crate) fn new_tab_when_connected(&mut self, host: &HostKey) {
        if self.is_ready(host) {
            self.create(host, Placement::NewTab);
        } else {
            self.tabs_due.insert(host.clone());
            self.connect(host);
        }
    }

    /// Asks a host for a new pane.
    pub(super) fn create(&mut self, host: &HostKey, placement: Placement) {
        self.create_and_type(host, placement, None);
    }

    /// Asks a host for a new pane, and has `to_type` typed into it.
    pub(super) fn create_and_type(
        &mut self,
        host: &HostKey,
        placement: Placement,
        to_type: Option<String>,
    ) {
        if !self.is_ready(host) {
            let name = self
                .hosts
                .get(host)
                .map_or_else(|| host.to_string(), |host| host.title().to_owned());
            if placement == Placement::NewTab && to_type.is_none() {
                self.fail(format!(
                    "{name} is not connected yet. The tab opens as soon as it is."
                ));
                self.new_tab_when_connected(host);
            } else {
                self.fail(format!("{name} is not connected."));
                self.connect(host);
            }
            return;
        }
        // Where a pane of the same host has the keyboard, the new one starts
        // in its directory.
        let like = self
            .focused()
            .filter(|focused| &focused.host == host)
            .map(|pane| pane.pane);
        let cwd = if like.is_some() {
            None
        } else {
            self.settings.default_directory.clone()
        };
        let spec = PaneSpec {
            cwd,
            command: None,
            env: Vec::new(),
            size: Size::new(80, 24),
            name: None,
            like,
        };
        let purpose = match to_type {
            Some(text) => Purpose::CreateAndType(placement, text),
            None => Purpose::Create(placement),
        };
        self.request(host, Request::CreatePane(spec), purpose);
    }

    /// Puts a pane of a host into a tab and starts showing it.
    pub(super) fn place(&mut self, pane: &PaneRef, size: Size, placement: &Placement) {
        if self.panes.contains_key(pane) {
            return;
        }
        let tab = match placement {
            Placement::Split { tab, .. } if self.session.tab(*tab).is_some() => *tab,
            _ => {
                let tab = self.session.add_tab(None);
                self.session.activate(tab);
                tab
            }
        };
        let (axis, beside) = match placement {
            Placement::Split { axis, beside, .. } => (*axis, beside.as_ref()),
            Placement::NewTab => (rttx_model::layout::Axis::Horizontal, None),
        };
        if let Some(tab) = self.session.tab_mut(tab) {
            tab.split_beside(beside, axis, pane.clone());
            tab.zoomed = false;
        }
        self.panes.insert(pane.clone(), Pane::new(size));
        self.attach(pane, false);
        self.save(Stored::Session);
        self.shown_changed();
    }
}
