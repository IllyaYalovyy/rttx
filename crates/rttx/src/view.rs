//! What the window shows: tabs, panes, the search bar and dialogs.

use cosmic::iced::{Alignment, Background, Border, Color, Length, Point};
use cosmic::widget::tooltip::Position;
use cosmic::widget::{self, button, container, text, text_input};
use cosmic::{Apply, Element, theme};
use rttx_client::State;
use rttx_model::clipboard::PasteRisk;
use rttx_model::keymap::Action;
use rttx_model::layout::{PaneRef, Rect};
use rttx_model::session::Visible;
use rttx_proto::message::{PaneInfo, PaneStatus};
use rttx_proto::screen::Rgb;

use crate::app::{App, Message};
use crate::icons::Icon;
use crate::paint::Colors;
use crate::terminal::Terminal;
use crate::tiles::Tiles;
use crate::workspace::{Attachment, Dialog, Menu, Pane, SearchBar};

/// How much of a text to paste is shown when asking about it.
const PASTE_PREVIEW_LENGTH: usize = 400;
/// How wide a pane is, in pixels, from where its header has room for the
/// buttons that split and zoom.
const ROOMY_HEADER: f32 = 380.0;
/// How high the bar at the top of the window is.
pub(crate) const TOP_BAR: f32 = 48.0;
/// How high the header of a pane is.
const PANE_HEADER: f32 = 34.0;
/// What a menu keeps clear of the edge of the window.
pub(crate) const MENU_MARGIN: f32 = 8.0;

/// Identifier of the search bar's input.
pub(crate) fn search_id() -> widget::Id {
    widget::Id::new("search")
}

/// Identifier of the first input of a dialog.
pub(crate) fn dialog_id() -> widget::Id {
    widget::Id::new("dialog")
}

/// How much of the accent colour is in the header of the focused pane.
const FOCUS_TINT: f32 = 0.3;

const fn color(rgb: Rgb) -> Color {
    Color::from_rgb8(rgb.r, rgb.g, rgb.b)
}

/// A button with a few words that show under it while the pointer is on
/// it. Under, because most buttons are at the top of the window or of a
/// pane, where there is no room above.
pub(crate) fn hint<'a>(
    button: impl Into<Element<'a, Message>>,
    words: &'a str,
) -> Element<'a, Message> {
    widget::tooltip(button, text::caption(words), Position::Bottom).into()
}

/// A field to type what to look for into.
pub(crate) fn search_input<'a>(
    placeholder: &'a str,
    value: &'a str,
) -> widget::TextInput<'a, Message> {
    let mark = widget::icon(Icon::Search.handle()).size(16);
    text_input(placeholder, value).leading_icon(container(mark).padding([0, 4]).into())
}

/// The same for buttons at the bottom of the window: the words show
/// above.
pub(crate) fn hint_above<'a>(
    button: impl Into<Element<'a, Message>>,
    words: &'a str,
) -> Element<'a, Message> {
    widget::tooltip(button, text::caption(words), Position::Top).into()
}

/// `text` cut to `length` characters, with a mark where it was cut.
fn shortened(text: &str, length: usize) -> String {
    if text.chars().count() <= length {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(length.saturating_sub(1)).collect();
    short.push('…');
    short
}

/// What a pane is called: the name the user gave it, or what its program
/// says, or the program itself.
pub(crate) fn pane_title(info: &PaneInfo) -> String {
    info.name
        .clone()
        .or_else(|| Some(info.title.clone()).filter(|title| !title.is_empty()))
        .or_else(|| info.command.clone())
        .unwrap_or_else(|| "shell".to_owned())
}

/// How a link's state reads to the user.
pub(crate) fn state_text(state: &State, host: &str) -> String {
    match state {
        State::Connecting => format!("Connecting to {host}…"),
        State::Installing => format!("Installing the rttx server on {host}…"),
        State::Updating => format!("Updating the rttx server on {host}…"),
        State::Online(_) => format!("Connected to {host}."),
        State::Offline {
            reason,
            retry: Some(_),
        } => {
            format!("{host} is not connected: {reason} Trying again shortly.")
        }
        State::Offline {
            reason,
            retry: None,
        } => format!("{host} is not connected: {reason}"),
    }
}

impl App {
    /// The buttons at the start of the header: the list of tabs and a new
    /// tab.
    pub(crate) fn header_start_buttons<'a>() -> Vec<Element<'a, Message>> {
        let tabs = hint(
            button::icon(Icon::Sidebar.handle()).on_press(Message::Act(Action::ToggleTabs)),
            "Show or hide the tabs",
        );
        let new_tab = hint(
            button::icon(Icon::Add.handle()).on_press(Message::Act(Action::NewTab)),
            "New tab",
        );
        let hosts = hint(
            button::icon(Icon::Server.handle()).on_press(Message::Act(Action::ConnectHost)),
            "Connect to another computer",
        );
        vec![tabs, new_tab, hosts]
    }

    /// The buttons at the end of the header.
    pub(crate) fn header_buttons<'a>() -> Vec<Element<'a, Message>> {
        vec![hint(
            button::icon(Icon::Menu.handle()).on_press(Message::Act(Action::ToggleTools)),
            "Library, hosts and preferences",
        )]
    }

    /// The window's content.
    pub(crate) fn main(&self) -> Element<'_, Message> {
        // The window itself has no background: without one here the
        // desktop would show wherever no pane is.
        let background = color(self.workspace.scheme().palette.background);
        let content = container(self.content())
            .width(Length::Fill)
            .height(Length::Fill)
            .class(theme::Container::custom(move |_| container::Style {
                background: Some(Background::Color(background)),
                ..container::Style::default()
            }));
        let window: Element<'_, Message> = match self.sidebar() {
            Some(sidebar) => widget::row::with_capacity(2)
                .push(sidebar)
                .push(content)
                .into(),
            None => content.into(),
        };
        let Some(page) = self.workspace.tools else {
            return window;
        };
        let tools = container(self.tools(page))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End);
        cosmic::iced::widget::stack([window, tools.into()]).into()
    }

    /// The panes, with the bars that go under them.
    fn content(&self) -> Element<'_, Message> {
        let mut content = widget::column::with_capacity(4).push(self.panes());
        if let Some(search) = &self.workspace.search {
            content = content.push(Self::search_bar(search));
        }
        if let Some(typed) = self.workspace.leader_typed() {
            content = content.push(bar(text::body(format!("Command: {typed}")).into()));
        }
        if let Some(notice) = &self.workspace.notice {
            let close = button::icon(Icon::Close.handle()).on_press(Message::DismissNotice);
            let line = widget::row::with_capacity(2)
                .push(text::body(notice.as_str()).width(Length::Fill))
                .push(close)
                .align_y(Alignment::Center);
            content = content.push(bar(line.into()));
        }
        content.into()
    }

    /// The panes of the active tab, where its layout puts them.
    fn panes(&self) -> Element<'_, Message> {
        let (Some(tab), Some(visible)) =
            (self.workspace.session.active(), self.workspace.visible())
        else {
            return self.no_tabs();
        };
        let area = self.workspace.area();
        let line = color(self.workspace.scheme().palette.foreground).scale_alpha(0.25);
        let mut tiles = Tiles::new(area, line, Message::Area, Message::Ratio);
        match visible {
            Visible::Tiled(panes) => {
                for (pane, place) in panes {
                    let shown = self.pane(&pane, None, place);
                    tiles = tiles.push(pane, place, shown);
                }
                tiles = tiles.dividers(tab.layout.dividers(area));
            }
            Visible::Single { pane, index, total } => {
                let shown = self.pane(&pane, Some((index, total)), area);
                tiles = tiles.push(pane, area, shown);
            }
        }
        tiles.into()
    }

    /// What is shown while there is no tab.
    fn no_tabs(&self) -> Element<'_, Message> {
        let host = &self.workspace.settings.default_host;
        let name = self
            .workspace
            .hosts
            .get(host)
            .map_or("this computer", rttx_model::hosts::Host::title);
        let state = self
            .workspace
            .link(host)
            .map(|link| state_text(&link.state, name));
        let mut content = widget::column::with_capacity(3)
            .spacing(theme::spacing().space_s)
            .align_x(Alignment::Center);
        if let Some(state) = state {
            content = content.push(text::body(state));
        }
        content = content
            .push(button::suggested("New tab").on_press(Message::Act(Action::NewTab)))
            .push(
                button::standard("Connect to another computer")
                    .on_press(Message::Act(Action::ConnectHost)),
            );
        container(content).center(Length::Fill).into()
    }

    /// One pane with its header, in its place among the panes.
    fn pane(
        &self,
        pane: &PaneRef,
        position: Option<(usize, usize)>,
        place: Rect,
    ) -> Element<'_, Message> {
        let focused = self.workspace.focused() == Some(pane);
        let header = self.pane_header(pane, focused, position, place);
        let body: Element<'_, Message> = match self.workspace.pane(pane) {
            Some(shown) => self.pane_body(pane, shown, focused),
            None => widget::Space::new()
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        };
        widget::column::with_capacity(2)
            .push(header)
            .push(body)
            .into()
    }

    fn pane_header(
        &self,
        pane: &PaneRef,
        focused: bool,
        position: Option<(usize, usize)>,
        place: Rect,
    ) -> Element<'_, Message> {
        let info = self.workspace.info(pane);
        let host = self
            .workspace
            .hosts
            .get(&pane.host)
            .map_or("?", rttx_model::hosts::Host::title);
        let title = info.map_or_else(String::new, pane_title);
        let accent = if focused {
            theme::Text::Accent
        } else {
            theme::Text::Default
        };

        let spacing = theme::spacing().space_xs;
        let mut header = widget::row::with_capacity(8)
            .spacing(spacing)
            .align_y(Alignment::Center);
        header = header.push(text::caption_heading(host).class(accent));
        header = header.push(
            text::caption(title)
                .width(Length::Fill)
                .wrapping(cosmic::iced::widget::text::Wrapping::None),
        );
        for control in self.pane_controls(pane, position, place) {
            header = header.push(control);
        }

        let background = self.workspace.scheme().palette.background;
        let foreground = self.workspace.scheme().palette.foreground;
        let plain = color(crate::paint::mix(background, foreground, 0.9));
        let header =
            container(header)
                .padding([1, 6])
                .width(Length::Fill)
                .class(theme::Container::custom(move |theme| {
                    // The header of the pane that has the keyboard is tinted
                    // with the colour the desktop marks things with.
                    let shade = if focused {
                        let accent = Color::from(theme.cosmic().accent_color());
                        let blend = |plain: f32, accent: f32| {
                            plain.mul_add(1.0 - FOCUS_TINT, accent * FOCUS_TINT)
                        };
                        Color::from_rgb(
                            blend(plain.r, accent.r),
                            blend(plain.g, accent.g),
                            blend(plain.b, accent.b),
                        )
                    } else {
                        plain
                    };
                    container::Style {
                        background: Some(Background::Color(shade)),
                        ..container::Style::default()
                    }
                }));
        widget::mouse_area(header)
            .on_press(Message::Focus(pane.clone()))
            .into()
    }

    /// What the header of a pane has after its name: marks, and buttons
    /// for what is done to a pane most often.
    fn pane_controls(
        &self,
        pane: &PaneRef,
        position: Option<(usize, usize)>,
        place: Rect,
    ) -> Vec<Element<'_, Message>> {
        let mut controls: Vec<Element<'_, Message>> = Vec::with_capacity(8);
        let small = |icon: Icon, message: Message| {
            button::icon(icon.handle()).extra_small().on_press(message)
        };
        let act = |action: Action| Message::PaneAct(pane.clone(), action);
        let tab = self.workspace.session.tab_of(pane);
        if tab.is_some_and(|tab| tab.broadcast) {
            // In the colour of what matters: it changes what typing does.
            let mark = widget::icon(Icon::Broadcast.handle())
                .size(16)
                .class(theme::Svg::custom(|theme| {
                    cosmic::iced::widget::svg::Style {
                        color: Some(theme.cosmic().accent_color().into()),
                    }
                }));
            let all = button::custom(mark)
                .padding(4)
                .class(theme::Button::Icon)
                .on_press(act(Action::ToggleBroadcast));
            controls.push(hint(
                all,
                "What is typed goes to all panes of the tab; press to stop",
            ));
        }
        if self.workspace.info(pane).is_some_and(|info| info.attention) {
            controls.push(text::caption("•").class(theme::Text::Accent).into());
        }
        if let Some((index, total)) = position {
            let previous = button::icon(Icon::Previous.handle())
                .extra_small()
                .on_press(Message::Step(false));
            let next = button::icon(Icon::Next.handle())
                .extra_small()
                .on_press(Message::Step(true));
            controls.push(previous.into());
            controls.push(text::caption(format!("{} of {total}", index + 1)).into());
            controls.push(next.into());
        }
        // A narrow pane keeps its name readable: what the buttons do is
        // in the menu as well.
        let roomy = place.width >= ROOMY_HEADER;
        if roomy {
            let split_right = small(Icon::SplitRight, act(Action::SplitRight));
            let split_down = small(Icon::SplitDown, act(Action::SplitDown));
            controls.push(hint(split_right, "New pane to the right, on the same host"));
            controls.push(hint(split_down, "New pane below, on the same host"));
        }
        if tab.is_some_and(|tab| tab.zoomed) {
            let restore = small(Icon::Restore, act(Action::ZoomPane));
            controls.push(hint(restore, "Show all panes of the tab again"));
        } else if roomy && position.is_none() && tab.is_some_and(|tab| tab.layout.len() > 1) {
            let zoom = small(Icon::Zoom, act(Action::ZoomPane));
            controls.push(hint(zoom, "Let this pane fill the tab"));
        }
        let menu = Menu::Pane {
            pane: pane.clone(),
            at: None,
            link: None,
        };
        let open = self.workspace.menu.as_ref() == Some(&menu);
        let more = small(Icon::More, Message::Menu(menu.clone()));
        let more: Element<'_, Message> = if open {
            // Towards where the room is, and no higher than that room: the
            // menu does not come to lie on its own button, where the
            // pointer is.
            let above = TOP_BAR + place.y;
            let below = self.workspace.area().height - place.y - PANE_HEADER;
            let (side, room) = if above > below {
                (widget::popover::Position::Top, above)
            } else {
                (widget::popover::Position::Bottom, below)
            };
            widget::popover(more)
                .popup(self.menu_view(&menu, Some(room - MENU_MARGIN)))
                .position(side)
                .on_close(Message::CloseMenu)
                .into()
        } else {
            hint(more, "More to do with the pane")
        };
        let close = small(Icon::Close, Message::Close(vec![pane.clone()]));
        controls.push(more);
        controls.push(hint(close, "Close the pane and end its program"));
        controls
    }

    fn pane_body<'a>(
        &'a self,
        pane: &PaneRef,
        shown: &'a Pane,
        focused: bool,
    ) -> Element<'a, Message> {
        let host = self
            .workspace
            .hosts
            .get(&pane.host)
            .map_or("?", rttx_model::hosts::Host::title);
        let message: Element<'a, Message> = match &shown.attachment {
            Attachment::Attached | Attachment::Attaching => {
                return self.terminal(pane, shown, focused);
            }
            Attachment::Waiting => {
                let state = self.workspace.link(&pane.host).map(|link| &link.state);
                let line = state.map_or_else(
                    || format!("Waiting for {host}…"),
                    |state| state_text(state, host),
                );
                let mut content = widget::column::with_capacity(2)
                    .spacing(theme::spacing().space_s)
                    .align_x(Alignment::Center)
                    .push(text::body(line));
                if matches!(state, Some(State::Offline { .. })) {
                    content = content.push(
                        button::standard("Connect now")
                            .on_press(Message::Connect(pane.host.clone())),
                    );
                }
                content.into()
            }
            Attachment::Held(holder) | Attachment::TakenOver(holder) => {
                let line = if matches!(shown.attachment, Attachment::Held(_)) {
                    format!("This pane is in use on {}.", holder.name)
                } else {
                    format!("{} took this pane over.", holder.name)
                };
                widget::column::with_capacity(2)
                    .spacing(theme::spacing().space_s)
                    .align_x(Alignment::Center)
                    .push(text::body(line))
                    .push(
                        button::suggested("Use it here").on_press(Message::TakeOver(pane.clone())),
                    )
                    .into()
            }
        };
        let background = self.workspace.scheme().palette.background;
        let foreground = self.workspace.scheme().palette.foreground;
        let body = container(message)
            .center(Length::Fill)
            .class(theme::Container::custom(move |_| container::Style {
                background: Some(Background::Color(color(background))),
                text_color: Some(color(foreground)),
                ..container::Style::default()
            }));
        widget::mouse_area(body)
            .on_press(Message::Focus(pane.clone()))
            .into()
    }

    fn terminal<'a>(
        &'a self,
        pane: &PaneRef,
        shown: &'a Pane,
        focused: bool,
    ) -> Element<'a, Message> {
        let colors = Colors {
            scheme: self.workspace.scheme(),
            changed: &shown.frame.palette,
        };
        let shaped = self.shaped.get(pane).unwrap_or(&self.blank);
        let target = pane.clone();
        let terminal = Terminal::new(
            &shown.frame,
            shaped,
            &self.typeface,
            colors,
            move |happened| Message::Pane(target.clone(), happened),
        )
        .focused(focused)
        .keyboard(focused && self.workspace.terminal_has_keyboard())
        .inert(self.workspace.menu.is_some());
        // The menu opens where the pointer asked for it.
        let terminal: Element<'a, Message> = match &self.workspace.menu {
            Some(
                menu @ Menu::Pane {
                    pane: of,
                    at: Some((x, y)),
                    ..
                },
            ) if of == pane => widget::popover(terminal)
                .popup(self.menu_view(menu, None))
                .position(widget::popover::Position::Point(Point::new(*x, *y)))
                .on_close(Message::CloseMenu)
                .into(),
            _ => terminal.into(),
        };

        let ended = match self
            .workspace
            .info(pane)
            .and_then(|info| info.status.as_ref())
        {
            Some(PaneStatus::Exited {
                code: Some(code), ..
            }) => format!("The program ended with code {code}."),
            Some(PaneStatus::Exited {
                signal: Some(signal),
                ..
            }) => {
                format!("The program was ended by signal {signal}.")
            }
            Some(PaneStatus::Exited { .. }) => "The program ended.".to_owned(),
            Some(PaneStatus::Failed(reason)) => {
                format!("The program could not be started: {reason}")
            }
            // A state a newer server knows and this build does not is not
            // one in which the program has ended.
            Some(PaneStatus::Running { .. }) | None => return terminal,
        };
        let line = widget::row::with_capacity(3)
            .spacing(theme::spacing().space_xs)
            .align_y(Alignment::Center)
            .push(text::body(ended).width(Length::Fill))
            .push(button::standard("Run again").on_press(Message::Respawn(pane.clone())))
            .push(button::standard("Close").on_press(Message::Close(vec![pane.clone()])));
        widget::column::with_capacity(2)
            .push(terminal)
            .push(bar(line.into()))
            .into()
    }

    fn search_bar(search: &SearchBar) -> Element<'_, Message> {
        let input = search_input("Find in the pane", search.pattern.as_str())
            .id(search_id())
            .on_input(Message::SearchPattern)
            .on_submit(|_| Message::Find(true))
            .width(Length::Fill);
        let mut line = widget::row::with_capacity(8)
            .spacing(theme::spacing().space_xs)
            .align_y(Alignment::Center)
            .push(input);
        if search.found == Some(false) {
            line = line.push(text::caption("Not found"));
        }
        line = line
            .push(
                widget::checkbox(search.regex)
                    .label("Regex")
                    .on_toggle(Message::SearchRegex),
            )
            .push(
                widget::checkbox(search.case_sensitive)
                    .label("Match case")
                    .on_toggle(Message::SearchCase),
            )
            .push(hint_above(
                button::icon(Icon::Up.handle()).on_press(Message::Find(true)),
                "Earlier match",
            ))
            .push(hint_above(
                button::icon(Icon::Down.handle()).on_press(Message::Find(false)),
                "Later match",
            ))
            .push(button::icon(Icon::Close.handle()).on_press(Message::Act(Action::Search)));
        bar(line.into())
    }

    /// The dialog in front of everything.
    pub(crate) fn dialog_view<'a>(&'a self, dialog: &'a Dialog) -> Element<'a, Message> {
        let cancel = button::standard("Cancel").on_press(Message::Dismiss);
        let input = |label: String, field: String, value: &'a str, first: bool| {
            let mut input = text_input(label, value)
                .on_input(move |text| Message::EditDialog(field.clone(), text))
                .on_submit(|_| Message::Confirm);
            if first {
                input = input.id(dialog_id());
            }
            input
        };
        match dialog {
            Dialog::ConfirmClose { panes, running } => {
                let title = if panes.len() == 1 {
                    "Close the pane?".to_owned()
                } else {
                    format!("Close {} panes?", panes.len())
                };
                widget::dialog()
                    .title(title)
                    .body(format!("This ends what is running: {}", running.join(", ")))
                    .primary_action(button::destructive("Close").on_press(Message::Confirm))
                    .secondary_action(cancel)
                    .into()
            }
            Dialog::ConfirmPaste {
                text: pasted, risk, ..
            } => {
                let why = match risk {
                    PasteRisk::ControlCharacters => {
                        "The text contains control characters, which a program may take as commands."
                            .to_owned()
                    }
                    PasteRisk::Multiline { lines } => {
                        format!("The text has {lines} lines, and a shell would run each as it arrives.")
                    }
                    PasteRisk::Large { bytes } => format!("The text is {bytes} bytes long."),
                };
                let preview = text::monotext(shortened(pasted, PASTE_PREVIEW_LENGTH));
                let mut dialog = widget::dialog()
                    .title("Paste this text?")
                    .body(why)
                    .control(widget::scrollable(preview).height(Length::Shrink))
                    .primary_action(button::suggested("Paste").on_press(Message::Confirm))
                    .secondary_action(cancel);
                if matches!(risk, PasteRisk::Multiline { .. }) {
                    let one_line =
                        button::standard("Paste as one line").on_press(Message::PasteOneLine);
                    dialog = dialog.tertiary_action(one_line);
                }
                dialog.into()
            }
            Dialog::RenameTab { name, .. } | Dialog::RenamePane { name, .. } => {
                let title = if matches!(dialog, Dialog::RenameTab { .. }) {
                    "Name of the tab"
                } else {
                    "Name of the pane"
                };
                widget::dialog()
                    .title(title)
                    .control(input("Name".to_owned(), "name".to_owned(), name, true))
                    .primary_action(button::suggested("Rename").on_press(Message::Confirm))
                    .secondary_action(cancel)
                    .into()
            }
            Dialog::Parameters { command, values } => {
                let title = self
                    .workspace
                    .library
                    .commands
                    .iter()
                    .find(|saved| saved.id == *command)
                    .map_or("Command", |saved| saved.title.as_str());
                let fields = values.iter().enumerate().map(
                    |(index, (name, value))| -> Element<'_, Message> {
                        widget::column::with_capacity(2)
                            .push(text::caption(name.as_str()))
                            .push(input(name.clone(), name.clone(), value, index == 0))
                            .into()
                    },
                );
                let fields =
                    widget::column::with_children(fields).spacing(theme::spacing().space_xs);
                widget::dialog()
                    .title(title)
                    .control(fields)
                    .primary_action(button::suggested("Run").on_press(Message::Confirm))
                    .secondary_action(cancel)
                    .into()
            }
        }
    }
}

/// A line of controls under the panes.
fn bar(content: Element<'_, Message>) -> Element<'_, Message> {
    container(content)
        .padding([2, 8])
        .width(Length::Fill)
        .class(theme::Container::custom(|theme| {
            let cosmic = theme.cosmic();
            container::Style {
                background: Some(Background::Color(cosmic.bg_component_color().into())),
                text_color: Some(cosmic.on_bg_color().into()),
                border: Border::default(),
                ..container::Style::default()
            }
        }))
        .apply(Element::from)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn long_names_are_cut_with_a_mark() {
        assert_eq!(shortened("build", 18), "build");
        assert_eq!(shortened("a-very-long-tab-name-indeed", 10), "a-very-lo…");
        assert_eq!(shortened("日本語のタブ", 4), "日本語…");
    }

    #[test]
    fn states_of_a_link_read_as_sentences() {
        assert_eq!(
            state_text(&State::Connecting, "build box"),
            "Connecting to build box…"
        );
        let offline = State::Offline {
            reason: "ssh: no route to host.".to_owned(),
            retry: None,
        };
        assert_eq!(
            state_text(&offline, "build box"),
            "build box is not connected: ssh: no route to host."
        );
    }
}
