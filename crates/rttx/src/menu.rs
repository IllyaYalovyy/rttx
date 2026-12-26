//! The menus: what can be done with the pane or the tab the pointer is on.

use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Length};
use cosmic::widget::{self, text};
use cosmic::{Element, theme};
use rttx_model::keymap::Action;
use rttx_model::layout::PaneRef;
use rttx_model::session::TabId;

use crate::app::{App, Message, can_open};
use crate::workspace::Menu;

/// How wide a menu is.
const WIDTH: f32 = 280.0;
/// How high an entry is: low enough for all of a pane's menu to fit a
/// small window.
pub(crate) const ENTRY: f32 = 30.0;
/// The room above the first entry and under the last.
pub(crate) const EDGE: f32 = 6.0;
/// How much room a line between groups takes.
pub(crate) const LINE: f32 = 9.0;

/// A line between groups of entries.
fn line<'a>() -> Element<'a, Message> {
    widget::container(widget::divider::horizontal::light())
        .padding([(LINE - 1.0) / 2.0, 8.0])
        .into()
}

/// One entry: what it does, the shortcut for it and, unless it cannot be
/// chosen now, the message that does it.
fn entry(label: &str, keys: Option<String>, message: Option<Message>) -> Element<'_, Message> {
    let label = text::body(label)
        .width(Length::Fill)
        .wrapping(Wrapping::None);
    let mut row = widget::row::with_capacity(2)
        .spacing(12)
        .align_y(Alignment::Center)
        .push(label);
    if let Some(keys) = keys {
        row = row.push(text::caption(keys).wrapping(Wrapping::None));
    }
    let button = widget::button::custom(row)
        .height(Length::Fixed(ENTRY))
        .width(Length::Fill)
        .padding([0, 14])
        .class(theme::Button::MenuItem);
    match message {
        Some(message) => button.on_press(Message::Chosen(Box::new(message))),
        None => button,
    }
    .into()
}

/// The entries in a box of their own, which is never higher than
/// `room`: in a window too low for all of them they scroll.
fn boxed(entries: Vec<Element<'_, Message>>, room: f32) -> Element<'_, Message> {
    let entries = widget::column::with_children(entries).align_x(Alignment::Start);
    widget::container(widget::scrollable(entries))
        .padding([EDGE, 0.0])
        .width(Length::Fixed(WIDTH))
        .max_height(room)
        .class(theme::Container::Dropdown)
        .into()
}

impl App {
    /// The shortcut bound to an action, as the user would press it.
    fn keys(&self, action: Action) -> Option<String> {
        self.workspace
            .keymap()
            .bindings()
            .into_iter()
            .find(|(_, bound)| *bound == action)
            .map(|(chord, _)| chord.to_string())
    }

    /// What an open menu offers, in a box no higher than `room` where the
    /// menu has to stay clear of something, and no higher than the window.
    pub(crate) fn menu_view(&self, menu: &Menu, room: Option<f32>) -> Element<'_, Message> {
        let room = room
            .map_or_else(|| self.menu_room(), |room| room.min(self.menu_room()))
            .max(4.0 * ENTRY);
        match menu {
            Menu::Pane { pane, link, .. } => self.pane_menu(pane, link.as_deref(), room),
            Menu::Tab(tab) => self.tab_menu(*tab, room),
        }
    }

    fn pane_menu(&self, pane: &PaneRef, link: Option<&str>, room: f32) -> Element<'_, Message> {
        let act = |action: Action| Some(Message::PaneAct(pane.clone(), action));
        let on = |label, action: Action| entry(label, self.keys(action), act(action));
        let tab = self.workspace.session.tab_of(pane);
        let several = tab.is_some_and(|tab| tab.layout.len() > 1);
        let zoomed = tab.is_some_and(|tab| tab.zoomed);
        let broadcast = tab.is_some_and(|tab| tab.broadcast);

        let copy = self.workspace.has_selection(pane).then_some(Action::Copy);
        let mut entries = vec![
            entry("Copy", self.keys(Action::Copy), copy.and_then(act)),
            on("Paste", Action::Paste),
            on("Select all", Action::SelectAll),
        ];
        if let Some(link) = link {
            entries.push(line());
            if can_open(link) {
                entries.push(entry(
                    "Open the link",
                    Some("Ctrl+click".to_owned()),
                    Some(Message::OpenLink(link.to_owned())),
                ));
            }
            entries.push(entry(
                "Copy the link",
                None,
                Some(Message::CopyText(link.to_owned())),
            ));
        }
        entries.push(line());
        entries.push(on("Find…", Action::Search));
        entries.push(on("Split right", Action::SplitRight));
        entries.push(on("Split down", Action::SplitDown));
        if several {
            let zoom = if zoomed {
                "Show all panes"
            } else {
                "Fill the tab with this pane"
            };
            entries.push(on(zoom, Action::ZoomPane));
            entries.push(on("Turn the split", Action::RotateSplit));
        }
        entries.push(line());
        entries.push(on("Rename the pane…", Action::RenamePane));
        if several {
            let typing = if broadcast {
                "Stop typing into all panes"
            } else {
                "Type into all panes"
            };
            entries.push(on(typing, Action::ToggleBroadcast));
        }
        entries.push(entry(
            "Save the directory as a place",
            None,
            Some(Message::SavePlaceOf(pane.clone())),
        ));
        entries.push(line());
        entries.push(entry(
            "Detach (it keeps running)",
            None,
            Some(Message::Hide(pane.clone())),
        ));
        entries.push(entry(
            "Close the pane",
            self.keys(Action::ClosePane),
            Some(Message::Close(vec![pane.clone()])),
        ));
        boxed(entries, room)
    }

    fn tab_menu(&self, tab: TabId, room: f32) -> Element<'_, Message> {
        let tabs = &self.workspace.session.tabs;
        let index = tabs.iter().position(|other| other.id == tab);
        let first = index == Some(0);
        let last = index.is_some_and(|index| index + 1 == tabs.len());
        let entries = vec![
            entry(
                "Rename the tab…",
                self.keys(Action::RenameTab),
                Some(Message::RenameTab(tab)),
            ),
            entry(
                "Move up",
                self.keys(Action::MoveTabUp),
                (!first).then_some(Message::MoveTab(tab, false)),
            ),
            entry(
                "Move down",
                self.keys(Action::MoveTabDown),
                (!last).then_some(Message::MoveTab(tab, true)),
            ),
            line(),
            entry(
                "Detach (its panes keep running)",
                None,
                Some(Message::HideTab(tab)),
            ),
            line(),
            entry(
                "Close the tab",
                self.keys(Action::CloseTab),
                Some(Message::CloseTab(tab)),
            ),
            entry(
                "Close the other tabs",
                None,
                (tabs.len() > 1).then_some(Message::CloseOtherTabs(tab)),
            ),
        ];
        boxed(entries, room)
    }

    /// How high a menu may be: the window, less its header and a margin.
    fn menu_room(&self) -> f32 {
        (self.window.height - 64.0).max(4.0 * ENTRY)
    }
}
