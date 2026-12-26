//! The list of tabs at the left of the window.

use cosmic::iced::widget::svg;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget::tooltip::Position;
use cosmic::widget::{self, button, container, text};
use cosmic::{Element, Theme, theme};

use crate::app::{App, Message};
use crate::icons::Icon;
use crate::view::{MENU_MARGIN, TOP_BAR, hint};
use crate::workspace::{Activity, Health, Menu, TabSummary};

/// How wide the list is.
pub(crate) const WIDTH: f32 = 232.0;
/// How wide it is in a window that has no room for names.
pub(crate) const NARROW: f32 = 58.0;
/// The window width under which the list leaves the names out.
pub(crate) const NARROW_BELOW: f32 = 760.0;
/// How tall a row is.
const ROW: f32 = 44.0;
/// How wide the mark of what goes on in a tab is.
const MARK: f32 = 3.0;

/// The colour of the mark for what goes on in a tab.
fn mark_color(activity: Activity, theme: &Theme) -> Option<Color> {
    let cosmic = theme.cosmic();
    match activity {
        Activity::Alert => Some(cosmic.warning_color().into()),
        Activity::Working => Some(cosmic.accent_color().into()),
        Activity::Unread => Some(Color::from(cosmic.accent_color()).scale_alpha(0.45)),
        Activity::Quiet => None,
    }
}

/// The colour of a tab's icon: how it stands with its hosts.
fn health_color(health: Health, theme: &Theme) -> Color {
    let cosmic = theme.cosmic();
    match health {
        Health::Connected => cosmic.accent_color().into(),
        Health::Connecting => Color::from(cosmic.on_bg_color()).scale_alpha(0.5),
        Health::Away => cosmic.warning_color().into(),
        Health::Failed => cosmic.destructive_color().into(),
    }
}

/// Text that stands back behind the names.
fn faint(theme: &Theme) -> cosmic::iced::widget::text::Style {
    cosmic::iced::widget::text::Style {
        color: Some(Color::from(theme.cosmic().on_bg_color()).scale_alpha(0.65)),
        ..Default::default()
    }
}

impl App {
    /// Whether the list leaves the names out for lack of room.
    pub(crate) fn sidebar_is_narrow(&self) -> bool {
        self.window.width < NARROW_BELOW
    }

    /// The list of tabs, unless it is hidden.
    pub(crate) fn sidebar(&self) -> Option<Element<'_, Message>> {
        if self.workspace.session.tabs_hidden {
            return None;
        }
        let narrow = self.sidebar_is_narrow();
        let rows = self
            .workspace
            .tab_summaries()
            .into_iter()
            .enumerate()
            .map(|(index, tab)| {
                let id = tab.id;
                let row = tab_row(index, tab, narrow, self.workspace.carried_tab == Some(id));
                let menu = Menu::Tab(id);
                if self.workspace.menu.as_ref() == Some(&menu) {
                    // Towards where the room is, clear of its own row.
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "a count of tabs is far below what f32 holds exactly"
                    )]
                    let above = (index as f32).mul_add(ROW + 2.0, TOP_BAR + 4.0);
                    let below = self.window.height - above - ROW;
                    let (side, room) = if above > below {
                        (widget::popover::Position::Top, above)
                    } else {
                        (widget::popover::Position::Bottom, below)
                    };
                    widget::popover(row)
                        .popup(self.menu_view(&menu, Some(room - MENU_MARGIN)))
                        .position(side)
                        .on_close(Message::CloseMenu)
                        .into()
                } else {
                    row
                }
            });
        let list = widget::column::with_children(rows).spacing(2);
        let list = widget::scrollable(list).height(Length::Fill);
        let width = if narrow { NARROW } else { WIDTH };
        let sidebar = container(list)
            .width(Length::Fixed(width))
            .height(Length::Fill)
            .padding([4, 0])
            .class(theme::Container::custom(|theme| container::Style {
                background: Some(Background::Color(theme.cosmic().bg_color().into())),
                ..container::Style::default()
            }));
        Some(sidebar.into())
    }
}

/// One tab: what goes on in it, its number, how its hosts are, its name
/// and where it is. A row is pressed to show its tab and dragged to move
/// it; what else is done to a tab is in its menu.
fn tab_row<'a>(index: usize, tab: TabSummary, narrow: bool, carried: bool) -> Element<'a, Message> {
    let TabSummary {
        id,
        name,
        remote,
        health,
        activity,
        place,
        active,
    } = tab;
    // Without room for them, the name and the place show while the
    // pointer is on the row.
    let words = if place.is_empty() {
        name.clone()
    } else {
        format!("{name}\n{place}")
    };
    let mark = container(widget::Space::new())
        .width(Length::Fixed(MARK))
        .height(Length::Fill)
        .class(theme::Container::custom(move |theme| container::Style {
            background: mark_color(activity, theme).map(Background::Color),
            border: Border::default().rounded(MARK / 2.0),
            ..container::Style::default()
        }));
    // The first nine can be reached by their number.
    let number = if index < 9 {
        (index + 1).to_string()
    } else {
        String::new()
    };
    let number = text::caption(number)
        .width(Length::Fixed(10.0))
        .class(theme::Text::Custom(faint));
    let shape = if remote { Icon::Server } else { Icon::Computer };
    let host = widget::icon(shape.handle())
        .size(16)
        .class(theme::Svg::custom(move |theme| svg::Style {
            color: Some(health_color(health, theme)),
        }));

    let mut row = widget::row::with_capacity(6)
        .spacing(if narrow { 6 } else { 8 })
        .align_y(Alignment::Center)
        .height(Length::Fixed(ROW))
        .push(mark)
        .push(number)
        .push(host);
    if !narrow {
        let mut label = widget::column::with_capacity(2).width(Length::Fill);
        label = label.push(text::body(name).wrapping(Wrapping::None));
        if !place.is_empty() {
            label = label.push(
                text::caption(place)
                    .wrapping(Wrapping::None)
                    .class(theme::Text::Custom(faint)),
            );
        }
        let more = button::icon(Icon::More.handle())
            .extra_small()
            .on_press(Message::Menu(Menu::Tab(id)));
        let close = button::icon(Icon::Close.handle())
            .extra_small()
            .on_press(Message::CloseTab(id));
        let buttons = widget::row::with_capacity(2)
            .push(hint(more, "Rename, move, detach or close the tab"))
            .push(hint(close, "Close the tab and end its programs"));
        row = row
            .push(container(label).clip(true).width(Length::Fill))
            .push(buttons);
    }
    let row = container(row)
        .padding([0, 6, 0, 2])
        .width(Length::Fill)
        .class(theme::Container::custom(move |theme| container::Style {
            background: active
                .then(|| Background::Color(theme.cosmic().bg_component_color().into())),
            border: Border::default().rounded(8.0),
            ..container::Style::default()
        }));
    let row = container(row).padding([0, 4]);
    let mut row = widget::mouse_area(row)
        .on_press(Message::PickUpTab(id))
        .on_enter(Message::OverTab(index))
        .on_double_click(Message::RenameTab(id))
        .on_right_press(Message::Menu(Menu::Tab(id)));
    if carried {
        row = row.interaction(cosmic::iced::mouse::Interaction::Grabbing);
    }
    if narrow {
        widget::tooltip(row, text::caption(words), Position::Right).into()
    } else {
        row.into()
    }
}
