//! The tabs of a client window and what each of them shows.
//!
//! Servers know nothing about tabs: which panes are grouped into which tab,
//! how they are arranged and which one has the focus is client state, saved
//! as the JSON document `session.json` and restored on the next start.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize, Serializer};
use uuid::Uuid;

use crate::hosts::HostKey;
use crate::layout::{Axis, Layout, PaneRef, Rect};
use crate::store::{self, StoreError, UnknownJson};

/// Position that [`Session::activate_index`] treats as "the last tab".
pub const LAST_TAB_INDEX: usize = 8;

/// Identifies a tab for as long as it exists, across restarts.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TabId(Uuid);

impl TabId {
    /// Mints a fresh, time-ordered identifier.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }

    /// Wraps an existing UUID.
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// The underlying UUID.
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl Default for TabId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for TabId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.as_hyphenated().fmt(f)
    }
}

impl fmt::Debug for TabId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TabId({})", self.0.as_hyphenated())
    }
}

impl FromStr for TabId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

/// What a tab displays in a given area.
#[derive(Clone, Debug, PartialEq)]
pub enum Visible {
    /// Every pane at once, each in its rectangle.
    Tiled(Vec<(PaneRef, Rect)>),
    /// One pane filling the area, the others hidden behind it.
    Single {
        /// The pane on display: the focused one.
        pane: PaneRef,
        /// Its position among the tab's panes in reading order, from 0.
        index: usize,
        /// Number of panes in the tab.
        total: usize,
    },
}

/// One tab: a named arrangement of panes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    /// Identifier of the tab.
    pub id: TabId,
    /// Name shown on the tab.
    pub name: String,
    /// How the panes share the tab's area.
    pub layout: Layout,
    /// The pane that receives keyboard input.
    #[serde(default)]
    pub focused: Option<PaneRef>,
    /// The focused pane temporarily fills the whole tab.
    #[serde(default)]
    pub zoomed: bool,
    /// Typing goes to every pane of the tab, not only the focused one.
    #[serde(default)]
    pub broadcast: bool,
    /// What the file says about the tab that this build does not know.
    #[serde(flatten)]
    pub unknown: UnknownJson,
}

impl Tab {
    /// An empty tab with a fresh identifier.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: TabId::new(),
            name: name.into(),
            layout: Layout::new(),
            focused: None,
            zoomed: false,
            broadcast: false,
            unknown: UnknownJson::new(),
        }
    }

    /// Gives the keyboard focus to `pane`.
    ///
    /// Returns `false`, leaving the focus alone, when the tab does not show
    /// the pane.
    pub fn focus(&mut self, pane: &PaneRef) -> bool {
        let shown = self.layout.contains(pane);
        if shown {
            self.focused = Some(pane.clone());
        }
        shown
    }

    /// Splits the focused pane along `axis` and focuses `new`, which is
    /// placed to the right of or below it.
    ///
    /// An empty tab simply shows `new`. Without a focused pane the last pane
    /// in reading order is split. Returns `false` when `new` is already in
    /// the tab.
    pub fn split_focused(&mut self, axis: Axis, new: PaneRef) -> bool {
        self.split_beside(None, axis, new)
    }

    /// Splits `beside` along `axis` and focuses `new`, which is placed to
    /// the right of or below it.
    ///
    /// Where `beside` is not given, or has left the tab since, the focused
    /// pane is split, as [`Tab::split_focused`] does it. Returns `false`
    /// when `new` is already in the tab.
    pub fn split_beside(&mut self, beside: Option<&PaneRef>, axis: Axis, new: PaneRef) -> bool {
        let target = beside
            .filter(|beside| self.layout.contains(beside))
            .cloned()
            .or_else(|| {
                self.focused
                    .clone()
                    .filter(|focused| self.layout.contains(focused))
            })
            .or_else(|| self.layout.panes().pop())
            .unwrap_or_else(|| new.clone());
        let split = self.layout.split(&target, axis, new.clone(), false);
        if split {
            self.focused = Some(new);
        }
        split
    }

    /// Removes `pane` from the tab.
    ///
    /// If it had the focus, the focus goes to the pane that followed it in
    /// reading order, or else to the one before it. The zoom ends when
    /// fewer than two panes remain. Returns `false` when the tab does not
    /// show the pane.
    pub fn remove_pane(&mut self, pane: &PaneRef) -> bool {
        let panes = self.layout.panes();
        let Some(index) = panes.iter().position(|shown| shown == pane) else {
            return false;
        };
        self.layout.close(pane);
        if self.focused.as_ref() == Some(pane) {
            let previous = index.checked_sub(1).and_then(|before| panes.get(before));
            self.focused = panes.get(index + 1).or(previous).cloned();
        }
        if self.layout.len() < 2 {
            self.zoomed = false;
        }
        true
    }

    /// What to draw when the tab has `area` to fill.
    ///
    /// The panes are tiled unless the tab is zoomed or some pane would be
    /// smaller than `min_width` by `min_height`; then only the focused pane
    /// (the first one if none has the focus) is shown, which is how a tab
    /// with many panes stays usable on a small screen.
    pub fn visible_panes(&self, area: Rect, min_width: f32, min_height: f32) -> Visible {
        let panes = self.layout.panes();
        let stacked = self.zoomed || !self.layout.fits(area, min_width, min_height);
        if stacked && let Some(first) = panes.first() {
            let index = self
                .focused
                .as_ref()
                .and_then(|focused| panes.iter().position(|pane| pane == focused))
                .unwrap_or(0);
            return Visible::Single {
                pane: panes.get(index).unwrap_or(first).clone(),
                index,
                total: panes.len(),
            };
        }
        Visible::Tiled(self.layout.rects(area))
    }

    /// Makes the tab consistent after loading: the layout is normalized, the
    /// focus is on a pane the tab shows (the first one if it was elsewhere)
    /// and a tab with fewer than two panes is not zoomed.
    pub fn repair(&mut self) {
        self.layout.normalize();
        let focus_is_valid = self
            .focused
            .as_ref()
            .is_some_and(|focused| self.layout.contains(focused));
        if !focus_is_valid {
            self.focused = self.layout.panes().into_iter().next();
        }
        if self.layout.len() < 2 {
            self.zoomed = false;
        }
    }
}

/// The tabs of a window and which one is in front.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(from = "Read")]
pub struct Session {
    /// The tabs in display order.
    pub tabs: Vec<Tab>,
    /// The tab in front; `None` only when there are no tabs.
    pub active: Option<TabId>,
    /// The list of tabs is not shown.
    pub tabs_hidden: bool,
    /// Width and height of the window when it was last used, so that it
    /// opens as it was and panes are not resized for nothing.
    pub window: Option<(u32, u32)>,
    /// Tabs this build cannot show, as the file describes them: a newer
    /// build arranged them in a way this one does not know. They are kept
    /// and written back after the others.
    pub unreadable_tabs: Vec<serde_json::Value>,
    /// What the file holds besides that this build does not know.
    pub unknown: UnknownJson,
}

/// The session as its file holds it.
#[derive(Deserialize)]
struct Read {
    #[serde(default)]
    tabs: Vec<serde_json::Value>,
    #[serde(default)]
    active: Option<TabId>,
    #[serde(default)]
    tabs_hidden: bool,
    #[serde(default)]
    window: Option<(u32, u32)>,
    #[serde(flatten)]
    unknown: UnknownJson,
}

impl From<Read> for Session {
    fn from(read: Read) -> Self {
        let mut tabs = Vec::new();
        let mut unreadable_tabs = Vec::new();
        for value in read.tabs {
            match Tab::deserialize(&value) {
                Ok(tab) => tabs.push(tab),
                Err(_) => unreadable_tabs.push(value),
            }
        }
        Self {
            tabs,
            active: read.active,
            tabs_hidden: read.tabs_hidden,
            window: read.window,
            unreadable_tabs,
            unknown: read.unknown,
        }
    }
}

/// The session as it is written.
#[derive(Serialize)]
struct Written<'a> {
    tabs: Vec<Slot<'a>>,
    active: Option<TabId>,
    tabs_hidden: bool,
    window: Option<(u32, u32)>,
    #[serde(flatten)]
    unknown: &'a UnknownJson,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Slot<'a> {
    Tab(&'a Tab),
    Unreadable(&'a serde_json::Value),
}

impl Serialize for Session {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let tabs = self.tabs.iter().map(Slot::Tab);
        let unreadable = self.unreadable_tabs.iter().map(Slot::Unreadable);
        Written {
            tabs: tabs.chain(unreadable).collect(),
            active: self.active,
            tabs_hidden: self.tabs_hidden,
            window: self.window,
            unknown: &self.unknown,
        }
        .serialize(serializer)
    }
}

impl Session {
    /// Loads `session.json`; a missing file yields a session without tabs.
    ///
    /// The result is passed through [`Session::repair`].
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be read or parsed.
    pub fn load(path: &Path) -> Result<Self, StoreError> {
        let mut session: Self = store::load_json(path)?;
        session.repair();
        Ok(session)
    }

    /// Saves the session as `session.json`.
    ///
    /// # Errors
    ///
    /// Returns a [`StoreError`] when the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), StoreError> {
        store::save_json(path, self)
    }

    /// Makes the session consistent after loading: every tab is repaired
    /// (see [`Tab::repair`]), tab identifiers are unique, a pane appears in
    /// one tab only (the first that shows it) and the active tab exists.
    pub fn repair(&mut self) {
        let mut tab_ids = HashSet::new();
        let mut panes = HashSet::new();
        for tab in &mut self.tabs {
            if !tab_ids.insert(tab.id) {
                tab.id = TabId::new();
                tab_ids.insert(tab.id);
            }
            tab.repair();
            for pane in tab.layout.panes() {
                if !panes.insert(pane.clone()) {
                    tab.remove_pane(&pane);
                }
            }
        }
        let active_exists = self.active.is_some_and(|id| self.tab(id).is_some());
        if !active_exists {
            self.active = self.tabs.first().map(|tab| tab.id);
        }
    }

    /// Appends an empty tab, brings it to the front and returns its
    /// identifier.
    ///
    /// Without a name, or with a blank one, the tab is called `Tab N` with
    /// the smallest number no other tab uses.
    pub fn add_tab(&mut self, name: Option<String>) -> TabId {
        let name = name
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.default_name(None));
        let tab = Tab::new(name);
        let id = tab.id;
        self.tabs.push(tab);
        self.active = Some(id);
        id
    }

    /// Removes a tab and returns it, so the caller can deal with its panes.
    ///
    /// When the tab was in front, the one after it comes to the front, or
    /// else the one before it.
    pub fn close_tab(&mut self, id: TabId) -> Option<Tab> {
        let index = self.index_of(id)?;
        let tab = self.tabs.remove(index);
        if self.active == Some(id) {
            let neighbour = self.tabs.get(index).or_else(|| self.tabs.last());
            self.active = neighbour.map(|tab| tab.id);
        }
        Some(tab)
    }

    /// Moves a tab to position `to_index`, counted after its removal;
    /// positions past the end mean the end.
    ///
    /// Returns `false` when there is no such tab.
    pub fn move_tab(&mut self, id: TabId, to_index: usize) -> bool {
        let Some(index) = self.index_of(id) else {
            return false;
        };
        let tab = self.tabs.remove(index);
        self.tabs.insert(to_index.min(self.tabs.len()), tab);
        true
    }

    /// Renames a tab; a blank name restores a default `Tab N` name.
    ///
    /// Returns `false` when there is no such tab.
    pub fn rename_tab(&mut self, id: TabId, name: &str) -> bool {
        let name = match name.trim() {
            "" => self.default_name(Some(id)),
            name => name.to_owned(),
        };
        match self.tab_mut(id) {
            Some(tab) => {
                tab.name = name;
                true
            }
            None => false,
        }
    }

    /// Brings a tab to the front.
    ///
    /// Returns `false` when there is no such tab.
    pub fn activate(&mut self, id: TabId) -> bool {
        let exists = self.tab(id).is_some();
        if exists {
            self.active = Some(id);
        }
        exists
    }

    /// Brings the tab at `index` (from 0) to the front, as the shortcuts for
    /// "tab 1" to "tab 9" do. Index 8 ([`LAST_TAB_INDEX`]) always means the
    /// last tab.
    ///
    /// Returns `false` when there is no tab at that position.
    pub fn activate_index(&mut self, index: usize) -> bool {
        let tab = if index == LAST_TAB_INDEX {
            self.tabs.last()
        } else {
            self.tabs.get(index)
        };
        let id = tab.map(|tab| tab.id);
        if id.is_some() {
            self.active = id;
        }
        id.is_some()
    }

    /// Brings the tab after the active one to the front, wrapping from the
    /// last to the first, and returns it.
    pub fn next_tab(&mut self) -> Option<TabId> {
        let next = match self.active_index() {
            Some(index) => (index + 1) % self.tabs.len(),
            None => 0,
        };
        self.active = self.tabs.get(next).map(|tab| tab.id);
        self.active
    }

    /// Brings the tab before the active one to the front, wrapping from the
    /// first to the last, and returns it.
    pub fn previous_tab(&mut self) -> Option<TabId> {
        let previous = match self.active_index() {
            Some(0) | None => self.tabs.len().checked_sub(1),
            Some(index) => Some(index - 1),
        };
        self.active = previous
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.id);
        self.active
    }

    /// The tab in front.
    pub fn active(&self) -> Option<&Tab> {
        self.tab(self.active?)
    }

    /// The tab in front, for editing.
    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tab_mut(self.active?)
    }

    /// The tab with this identifier.
    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    /// The tab with this identifier, for editing.
    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    /// The tab that shows `pane`.
    pub fn tab_of(&self, pane: &PaneRef) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.layout.contains(pane))
    }

    /// The tab that shows `pane`, for editing.
    pub fn tab_of_mut(&mut self, pane: &PaneRef) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.layout.contains(pane))
    }

    /// Removes a pane that was closed on its server from the tab showing it
    /// (see [`Tab::remove_pane`]) and returns that tab's identifier.
    ///
    /// The tab stays even when it becomes empty; closing it is up to the
    /// caller.
    pub fn remove_pane(&mut self, pane: &PaneRef) -> Option<TabId> {
        let tab = self.tab_of_mut(pane)?;
        tab.remove_pane(pane);
        Some(tab.id)
    }

    /// Every pane of every tab, tab by tab in reading order.
    pub fn panes(&self) -> Vec<PaneRef> {
        self.tabs
            .iter()
            .flat_map(|tab| tab.layout.panes())
            .collect()
    }

    /// The panes that live on `host`, in the order of [`Session::panes`].
    pub fn panes_of_host(&self, host: &HostKey) -> Vec<PaneRef> {
        let mut panes = self.panes();
        panes.retain(|pane| &pane.host == host);
        panes
    }

    fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn active_index(&self) -> Option<usize> {
        self.index_of(self.active?)
    }

    /// `Tab N` for the smallest `N` that no tab other than `except` uses.
    fn default_name(&self, except: Option<TabId>) -> String {
        let mut number = 1_usize;
        loop {
            let name = format!("Tab {number}");
            let taken = self
                .tabs
                .iter()
                .any(|tab| Some(tab.id) != except && tab.name == name);
            if !taken {
                return name;
            }
            number += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use rttx_proto::ids::PaneId;

    use super::*;
    use crate::layout::testing::{pane, remote_pane};

    const AREA: Rect = Rect::new(0.0, 0.0, 800.0, 600.0);

    /// A tab showing panes `1 | 2 | 3` with the focus on the last.
    fn tab_with_three() -> Tab {
        let mut tab = Tab::new("work");
        for number in 1..=3 {
            assert!(tab.split_focused(Axis::Horizontal, pane(number)));
        }
        tab
    }

    /// A session with `count` default-named tabs; the last is active.
    fn session_with(count: usize) -> (Session, Vec<TabId>) {
        let mut session = Session::default();
        let ids = (0..count).map(|_| session.add_tab(None)).collect();
        (session, ids)
    }

    fn names(session: &Session) -> Vec<&str> {
        session.tabs.iter().map(|tab| tab.name.as_str()).collect()
    }

    #[test]
    fn tab_ids_round_trip_through_text() {
        let id = TabId::new();
        assert_eq!(id.to_string().parse::<TabId>().unwrap(), id);
        assert_eq!(serde_json::to_string(&id).unwrap(), format!("\"{id}\""));
        assert_eq!(format!("{id:?}"), format!("TabId({id})"));
    }

    #[test]
    fn a_new_tab_becomes_active_and_gets_the_next_default_name() {
        let (session, ids) = session_with(3);
        assert_eq!(names(&session), ["Tab 1", "Tab 2", "Tab 3"]);
        assert_eq!(session.active, Some(ids[2]));
        assert_eq!(session.active().unwrap().id, ids[2]);
    }

    #[test]
    fn default_names_reuse_the_smallest_free_number() {
        let (mut session, ids) = session_with(3);
        session.close_tab(ids[1]);
        session.add_tab(None);
        assert_eq!(names(&session), ["Tab 1", "Tab 3", "Tab 2"]);
    }

    #[test]
    fn a_given_name_is_used_unless_it_is_blank() {
        let mut session = Session::default();
        session.add_tab(Some("  logs ".to_owned()));
        session.add_tab(Some("   ".to_owned()));
        assert_eq!(names(&session), ["logs", "Tab 1"]);
    }

    #[test]
    fn closing_the_active_tab_activates_the_next_one() {
        let (mut session, ids) = session_with(3);
        assert!(session.activate(ids[1]));
        let closed = session.close_tab(ids[1]).unwrap();
        assert_eq!(closed.id, ids[1]);
        assert_eq!(session.active, Some(ids[2]));
    }

    #[test]
    fn closing_the_last_active_tab_activates_the_previous_one() {
        let (mut session, ids) = session_with(3);
        session.close_tab(ids[2]);
        assert_eq!(session.active, Some(ids[1]));
    }

    #[test]
    fn closing_a_background_tab_keeps_the_active_one() {
        let (mut session, ids) = session_with(3);
        session.close_tab(ids[0]);
        assert_eq!(session.active, Some(ids[2]));
    }

    #[test]
    fn closing_the_only_tab_leaves_nothing_active() {
        let (mut session, ids) = session_with(1);
        assert!(session.close_tab(ids[0]).is_some());
        assert_eq!(session.active, None);
        assert!(session.active().is_none());
        assert!(session.close_tab(ids[0]).is_none());
    }

    #[test]
    fn tabs_can_be_moved() {
        let (mut session, ids) = session_with(3);
        assert!(session.move_tab(ids[0], 2));
        assert_eq!(names(&session), ["Tab 2", "Tab 3", "Tab 1"]);
        assert!(session.move_tab(ids[1], 0));
        assert_eq!(names(&session), ["Tab 2", "Tab 3", "Tab 1"]);
        assert!(session.move_tab(ids[2], 99));
        assert_eq!(names(&session), ["Tab 2", "Tab 1", "Tab 3"]);
        assert!(!session.move_tab(TabId::new(), 0));
    }

    #[test]
    fn renaming_trims_and_a_blank_name_restores_a_default() {
        let (mut session, ids) = session_with(2);
        assert!(session.rename_tab(ids[0], " build "));
        assert_eq!(names(&session), ["build", "Tab 2"]);
        assert!(session.rename_tab(ids[0], ""));
        assert_eq!(names(&session), ["Tab 1", "Tab 2"]);
        assert!(session.rename_tab(ids[1], " "));
        assert_eq!(names(&session), ["Tab 1", "Tab 2"]);
        assert!(!session.rename_tab(TabId::new(), "x"));
    }

    #[test]
    fn activating_an_unknown_tab_changes_nothing() {
        let (mut session, ids) = session_with(2);
        assert!(!session.activate(TabId::new()));
        assert_eq!(session.active, Some(ids[1]));
    }

    #[test]
    fn tabs_are_activated_by_position_and_the_ninth_means_the_last() {
        let (mut session, ids) = session_with(3);
        assert!(session.activate_index(0));
        assert_eq!(session.active, Some(ids[0]));
        assert!(session.activate_index(LAST_TAB_INDEX));
        assert_eq!(session.active, Some(ids[2]));
        assert!(!session.activate_index(5));
        assert_eq!(session.active, Some(ids[2]));
        assert!(!Session::default().activate_index(LAST_TAB_INDEX));
    }

    #[test]
    fn next_and_previous_tab_wrap_around() {
        let (mut session, ids) = session_with(3);
        assert_eq!(session.next_tab(), Some(ids[0]));
        assert_eq!(session.next_tab(), Some(ids[1]));
        assert_eq!(session.previous_tab(), Some(ids[0]));
        assert_eq!(session.previous_tab(), Some(ids[2]));
        assert_eq!(session.active, Some(ids[2]));
    }

    #[test]
    fn cycling_tabs_in_an_empty_session_does_nothing() {
        let mut session = Session::default();
        assert_eq!(session.next_tab(), None);
        assert_eq!(session.previous_tab(), None);
    }

    #[test]
    fn a_split_goes_next_to_the_pane_it_was_asked_for() {
        let mut tab = Tab::new("t");
        assert!(tab.split_focused(Axis::Horizontal, pane(1)));
        assert!(tab.split_focused(Axis::Horizontal, pane(2)));
        assert!(tab.split_focused(Axis::Horizontal, pane(3)));
        assert_eq!(tab.focused, Some(pane(3)));

        // Not next to the pane that has the keyboard by now.
        assert!(tab.split_beside(Some(&pane(1)), Axis::Vertical, pane(4)));
        assert_eq!(tab.layout.panes(), [pane(1), pane(4), pane(2), pane(3)]);
        assert_eq!(tab.focused, Some(pane(4)));

        // A pane that is gone by then: next to the focused one.
        assert!(tab.split_beside(Some(&pane(9)), Axis::Vertical, pane(5)));
        assert_eq!(
            tab.layout.panes(),
            [pane(1), pane(4), pane(5), pane(2), pane(3)]
        );
    }

    #[test]
    fn splitting_the_focused_pane_focuses_the_new_one() {
        let mut tab = Tab::new("t");
        assert!(tab.split_focused(Axis::Horizontal, pane(1)));
        assert_eq!(tab.focused, Some(pane(1)));
        assert!(tab.split_focused(Axis::Vertical, pane(2)));
        assert_eq!(tab.focused, Some(pane(2)));
        assert_eq!(tab.layout.panes(), vec![pane(1), pane(2)]);

        assert!(tab.focus(&pane(1)));
        assert!(tab.split_focused(Axis::Horizontal, pane(3)));
        assert_eq!(tab.layout.panes(), vec![pane(1), pane(3), pane(2)]);
    }

    #[test]
    fn splitting_without_a_focus_splits_the_last_pane() {
        let mut tab = tab_with_three();
        tab.focused = None;
        assert!(tab.split_focused(Axis::Vertical, pane(4)));
        assert_eq!(tab.layout.panes(), vec![pane(1), pane(2), pane(3), pane(4)]);
        assert_eq!(tab.focused, Some(pane(4)));
    }

    #[test]
    fn a_pane_already_in_the_tab_is_not_added_again() {
        let mut tab = tab_with_three();
        assert!(!tab.split_focused(Axis::Vertical, pane(1)));
        assert_eq!(tab.focused, Some(pane(3)));
        assert_eq!(tab.layout.len(), 3);
    }

    #[test]
    fn focus_only_moves_to_panes_of_the_tab() {
        let mut tab = tab_with_three();
        assert!(tab.focus(&pane(1)));
        assert!(!tab.focus(&pane(9)));
        assert_eq!(tab.focused, Some(pane(1)));
    }

    #[test]
    fn removing_the_focused_pane_focuses_the_next_one() {
        let mut tab = tab_with_three();
        assert!(tab.focus(&pane(2)));
        assert!(tab.remove_pane(&pane(2)));
        assert_eq!(tab.focused, Some(pane(3)));
    }

    #[test]
    fn removing_the_last_focused_pane_focuses_the_previous_one() {
        let mut tab = tab_with_three();
        assert!(tab.remove_pane(&pane(3)));
        assert_eq!(tab.focused, Some(pane(2)));
    }

    #[test]
    fn removing_another_pane_keeps_the_focus() {
        let mut tab = tab_with_three();
        assert!(tab.remove_pane(&pane(1)));
        assert_eq!(tab.focused, Some(pane(3)));
        assert!(!tab.remove_pane(&pane(1)));
    }

    #[test]
    fn removing_the_only_pane_clears_the_focus() {
        let mut tab = Tab::new("t");
        assert!(tab.split_focused(Axis::Horizontal, pane(1)));
        assert!(tab.remove_pane(&pane(1)));
        assert_eq!(tab.focused, None);
        assert!(tab.layout.is_empty());
    }

    #[test]
    fn the_zoom_ends_when_fewer_than_two_panes_remain() {
        let mut tab = tab_with_three();
        tab.zoomed = true;
        assert!(tab.remove_pane(&pane(1)));
        assert!(tab.zoomed);
        assert!(tab.remove_pane(&pane(2)));
        assert!(!tab.zoomed);
    }

    #[test]
    fn a_roomy_tab_tiles_its_panes() {
        let tab = tab_with_three();
        assert_eq!(
            tab.visible_panes(AREA, 100.0, 100.0),
            Visible::Tiled(tab.layout.rects(AREA))
        );
    }

    #[test]
    fn a_zoomed_tab_shows_only_the_focused_pane() {
        let mut tab = tab_with_three();
        assert!(tab.focus(&pane(2)));
        tab.zoomed = true;
        assert_eq!(
            tab.visible_panes(AREA, 100.0, 100.0),
            Visible::Single {
                pane: pane(2),
                index: 1,
                total: 3,
            }
        );
    }

    #[test]
    fn a_cramped_tab_shows_one_pane_at_a_time() {
        let mut tab = tab_with_three();
        assert_eq!(
            tab.visible_panes(AREA, 300.0, 100.0),
            Visible::Single {
                pane: pane(3),
                index: 2,
                total: 3,
            }
        );

        tab.focused = None;
        assert_eq!(
            tab.visible_panes(AREA, 300.0, 100.0),
            Visible::Single {
                pane: pane(1),
                index: 0,
                total: 3,
            }
        );
    }

    #[test]
    fn an_empty_tab_shows_nothing() {
        let mut tab = Tab::new("t");
        tab.zoomed = true;
        assert_eq!(
            tab.visible_panes(AREA, 100.0, 100.0),
            Visible::Tiled(vec![])
        );
    }

    #[test]
    fn a_pane_closed_on_the_server_leaves_its_tab() {
        let (mut session, ids) = session_with(2);
        session.tabs[0] = Tab {
            id: ids[0],
            ..tab_with_three()
        };
        assert!(session.tabs[1].split_focused(Axis::Horizontal, pane(7)));

        assert_eq!(session.tab_of(&pane(2)).unwrap().id, ids[0]);
        assert_eq!(session.remove_pane(&pane(3)), Some(ids[0]));
        assert_eq!(session.tabs[0].layout.panes(), vec![pane(1), pane(2)]);
        assert_eq!(session.tabs[0].focused, Some(pane(2)));
        assert_eq!(session.tabs[1].layout.panes(), vec![pane(7)]);

        assert_eq!(session.remove_pane(&pane(3)), None);
        assert!(session.tab_of(&pane(3)).is_none());
    }

    #[test]
    fn a_tab_emptied_by_its_last_pane_stays_open() {
        let (mut session, ids) = session_with(1);
        assert!(session.tabs[0].split_focused(Axis::Horizontal, pane(1)));
        assert_eq!(session.remove_pane(&pane(1)), Some(ids[0]));
        assert_eq!(session.tabs.len(), 1);
        assert!(session.tabs[0].layout.is_empty());
    }

    #[test]
    fn panes_are_listed_across_tabs_and_by_host() {
        let (mut session, _) = session_with(2);
        assert!(session.tabs[0].split_focused(Axis::Horizontal, pane(1)));
        assert!(session.tabs[0].split_focused(Axis::Horizontal, remote_pane(1)));
        assert!(session.tabs[1].split_focused(Axis::Horizontal, remote_pane(2)));
        assert!(session.tabs[1].split_focused(Axis::Horizontal, pane(2)));

        assert_eq!(
            session.panes(),
            vec![pane(1), remote_pane(1), remote_pane(2), pane(2)]
        );
        assert_eq!(
            session.panes_of_host(&HostKey::local()),
            vec![pane(1), pane(2)]
        );
        assert_eq!(
            session.panes_of_host(&"remote".parse().unwrap()),
            vec![remote_pane(1), remote_pane(2)]
        );
        assert_eq!(session.panes_of_host(&"other".parse().unwrap()), vec![]);
    }

    #[test]
    fn a_session_round_trips_through_its_file() {
        let (mut session, ids) = session_with(2);
        session.tabs[0] = Tab {
            id: ids[0],
            zoomed: true,
            broadcast: true,
            ..tab_with_three()
        };
        assert!(session.activate(ids[0]));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/session.json");
        session.save(&path).unwrap();
        assert_eq!(Session::load(&path).unwrap(), session);
    }

    /// `session.json` as the first build wrote it. This text is never
    /// changed: every later build has to read it as this one does.
    const KEPT: &str = r#"{
  "tabs": [
    {
      "id": "01900000-0000-7000-9000-000000000001",
      "name": "work",
      "layout": {
        "root": {
          "split": {
            "axis": "horizontal",
            "ratio": 0.5,
            "first": {
              "pane": {
                "host": "local",
                "pane": "01900000-0000-7000-8000-000000000001"
              }
            },
            "second": {
              "split": {
                "axis": "vertical",
                "ratio": 0.5,
                "first": {
                  "pane": {
                    "host": "local",
                    "pane": "01900000-0000-7000-8000-000000000002"
                  }
                },
                "second": {
                  "pane": {
                    "host": "build-box",
                    "pane": "01900000-0000-7000-8000-000000000003"
                  }
                }
              }
            }
          }
        }
      },
      "focused": {
        "host": "local",
        "pane": "01900000-0000-7000-8000-000000000002"
      },
      "zoomed": true,
      "broadcast": true
    },
    {
      "id": "01900000-0000-7000-9000-000000000002",
      "name": "Tab 2",
      "layout": {
        "root": null
      },
      "focused": null,
      "zoomed": false,
      "broadcast": false
    }
  ],
  "active": "01900000-0000-7000-9000-000000000001",
  "tabs_hidden": true,
  "window": [
    1280,
    800
  ]
}"#;

    fn kept() -> Session {
        let pane = |number: u128| PaneRef {
            host: if number == 3 {
                "build-box".parse().unwrap()
            } else {
                HostKey::local()
            },
            pane: PaneId::from_uuid(Uuid::from_u128(
                0x0190_0000_0000_7000_8000_0000_0000_0000 + number,
            )),
        };
        let tab_id = |number: u128| {
            TabId(Uuid::from_u128(
                0x0190_0000_0000_7000_9000_0000_0000_0000 + number,
            ))
        };
        let mut work = Tab {
            id: tab_id(1),
            zoomed: true,
            broadcast: true,
            ..Tab::new("work")
        };
        assert!(work.split_focused(Axis::Horizontal, pane(1)));
        assert!(work.split_focused(Axis::Horizontal, pane(2)));
        assert!(work.split_focused(Axis::Vertical, pane(3)));
        assert!(work.focus(&pane(2)));
        let empty = Tab {
            id: tab_id(2),
            ..Tab::new("Tab 2")
        };
        Session {
            tabs: vec![work, empty],
            active: Some(tab_id(1)),
            tabs_hidden: true,
            window: Some((1280, 800)),
            ..Session::default()
        }
    }

    #[test]
    fn a_session_of_an_older_build_is_read() {
        let written = serde_json::to_string_pretty(&kept()).unwrap();
        assert_eq!(written, KEPT, "this build writes:\n{written}");
        let mut read: Session = serde_json::from_str(KEPT).unwrap();
        assert_eq!(read, kept());
        read.repair();
        assert_eq!(read, kept(), "there is nothing to repair in it");
    }

    #[test]
    fn nothing_of_a_session_of_a_newer_build_is_lost_when_it_is_saved() {
        let mut newer: serde_json::Value = serde_json::from_str(KEPT).unwrap();
        newer["windows"] = serde_json::json!([{"monitor": "DP-1"}]);
        newer["tabs"][0]["colour"] = serde_json::json!("red");
        newer["tabs"][0]["pinned"] = serde_json::json!({"at": 1});
        // A tab arranged in a way this build does not know.
        let stack = serde_json::json!({
            "id": "01900000-0000-7000-9000-000000000003",
            "name": "stacked",
            "layout": {"root": {"stack": {"panes": [], "front": 0}}},
        });
        let tabs = newer["tabs"].as_array_mut().unwrap();
        tabs.insert(1, stack.clone());

        let mut session: Session = serde_json::from_value(newer.clone()).unwrap();
        session.repair();
        assert_eq!(session.unreadable_tabs, vec![stack]);
        assert_eq!(session.tabs.len(), 2);
        assert_eq!(session.active, kept().active);

        // It is used, and saved again.
        let active = session.active.unwrap();
        let added = session.add_tab(None);
        assert!(session.close_tab(added).is_some());
        assert!(session.activate(active));
        let saved = serde_json::to_value(&session).unwrap();
        // The tab that could not be shown comes after those that can.
        let tabs = newer["tabs"].as_array_mut().unwrap();
        let unreadable = tabs.remove(1);
        tabs.push(unreadable);
        assert_eq!(store::testing::lost(&newer, &saved), [""; 0]);
        assert_eq!(serde_json::from_value::<Session>(saved).unwrap(), session);

        // What this build knows is as it was.
        session.unknown.clear();
        session.unreadable_tabs.clear();
        session.tabs[0].unknown.clear();
        assert_eq!(session, kept());
    }

    #[test]
    fn a_missing_session_file_loads_an_empty_session() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::load(&dir.path().join("session.json")).unwrap();
        assert_eq!(session, Session::default());
    }

    #[test]
    fn loading_repairs_a_focus_and_an_active_tab_that_point_at_nothing() {
        let (mut session, _) = session_with(2);
        session.tabs[0] = tab_with_three();
        session.tabs[0].focused = Some(pane(9));
        session.tabs[1].focused = Some(pane(9));
        session.tabs[1].zoomed = true;
        session.active = Some(TabId::new());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        session.save(&path).unwrap();
        let loaded = Session::load(&path).unwrap();

        assert_eq!(loaded.tabs[0].focused, Some(pane(1)));
        assert_eq!(loaded.tabs[1].focused, None);
        assert!(!loaded.tabs[1].zoomed);
        assert_eq!(loaded.active, Some(loaded.tabs[0].id));
    }

    #[test]
    fn repairing_gives_a_focus_to_a_tab_that_lost_it() {
        let mut tab = tab_with_three();
        tab.focused = None;
        tab.repair();
        assert_eq!(tab.focused, Some(pane(1)));
    }

    #[test]
    fn repairing_keeps_a_pane_only_in_the_first_tab_that_shows_it() {
        let (mut session, _) = session_with(2);
        session.tabs[0] = tab_with_three();
        assert!(session.tabs[1].split_focused(Axis::Horizontal, pane(2)));
        assert!(session.tabs[1].split_focused(Axis::Horizontal, pane(8)));
        assert!(session.tabs[1].focus(&pane(2)));

        session.repair();
        assert_eq!(session.tabs[0].layout.len(), 3);
        assert_eq!(session.tabs[1].layout.panes(), vec![pane(8)]);
        assert_eq!(session.tabs[1].focused, Some(pane(8)));
    }

    #[test]
    fn repairing_gives_duplicate_tab_ids_a_new_identifier() {
        let (mut session, ids) = session_with(2);
        session.tabs[1].id = ids[0];
        session.active = Some(ids[0]);

        session.repair();
        assert_ne!(session.tabs[1].id, ids[0]);
        assert_eq!(session.active, Some(ids[0]));
    }

    #[test]
    fn repairing_an_empty_session_leaves_nothing_active() {
        let mut session = Session {
            active: Some(TabId::new()),
            ..Session::default()
        };
        session.repair();
        assert_eq!(session.active, None);
    }

    #[test]
    fn a_broken_session_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(&path, "{\"tabs\": 5}").unwrap();
        assert!(matches!(
            Session::load(&path),
            Err(StoreError::Parse { .. })
        ));
    }
}
