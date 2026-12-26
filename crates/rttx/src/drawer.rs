//! The tools: the library, the hosts, the preferences and the shortcuts,
//! in a drawer that covers the panes only while it is wanted.

use cosmic::iced::{Alignment, Background, Border, Color, Length};
use cosmic::widget::{self, button, settings, text, text_input};
use cosmic::{Element, theme};
use rttx_client::State;
use rttx_model::hosts::{Host, HostKey, HostKind};
use rttx_model::layout::{Axis, PaneRef};
use rttx_model::settings::ThemeChoice;

use crate::app::{App, Change, Field, Message};
use crate::icons::Icon;
use crate::view::{hint, pane_title, search_input, state_text};
use crate::workspace::{Placement, Tools};

/// The appearances, in the order of the choice in the preferences.
const THEMES: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Dark, ThemeChoice::Light];
const THEME_NAMES: [&str; 3] = ["As the desktop", "Dark", "Light"];
const PAGES: [(Tools, &str); 4] = [
    (Tools::Library, "Library"),
    (Tools::Hosts, "Hosts"),
    (Tools::Settings, "Preferences"),
    (Tools::Shortcuts, "Shortcuts"),
];

fn field<'a>(label: &'a str, value: &'a str, field: Field) -> Element<'a, Message> {
    text_input(label, value)
        .on_input(move |text| Message::Form(field, text))
        .into()
}

fn toggle<'a>(
    title: &'a str,
    on: bool,
    change: impl Fn(bool) -> Change + 'a,
) -> Element<'a, Message> {
    settings::item(
        title,
        widget::toggler(on).on_toggle(move |on| Message::Change(change(on))),
    )
    .into()
}

/// A number with buttons to change it by `step`.
fn stepper<'a>(value: f32, step: f32, change: impl Fn(f32) -> Change) -> Element<'a, Message> {
    widget::row::with_capacity(3)
        .spacing(theme::spacing().space_xxs)
        .align_y(Alignment::Center)
        .push(button::icon(Icon::Remove.handle()).on_press(Message::Change(change(value - step))))
        .push(text::body(format!("{value}")))
        .push(button::icon(Icon::Add.handle()).on_press(Message::Change(change(value + step))))
        .into()
}

/// The field for the computer to connect to, to give it the keyboard.
pub(crate) fn host_id() -> widget::Id {
    widget::Id::new("host")
}

/// How wide the tools are where the window has the room.
const TOOLS_WIDTH: f32 = 460.0;

impl App {
    /// The tools, open on a page. They lie over the right of the window,
    /// so that opening them resizes no pane.
    pub(crate) fn tools(&self, page: Tools) -> Element<'_, Message> {
        let choice = |(other, name): &(Tools, &'static str)| -> Element<'_, Message> {
            let choice = if *other == page {
                button::suggested(*name)
            } else {
                button::text(*name)
            };
            choice.on_press(Message::Tools(*other)).into()
        };
        let spacing = theme::spacing();
        // In a window too narrow for all pages in a row, they take two.
        let in_a_row = if self.window.width < TOOLS_WIDTH {
            PAGES.len().div_ceil(2)
        } else {
            PAGES.len()
        };
        let rows = PAGES.chunks(in_a_row).map(|pages| {
            widget::row::with_children(pages.iter().map(choice))
                .spacing(spacing.space_xxs)
                .into()
        });
        let pages = widget::column::with_children(rows)
            .spacing(spacing.space_xxs)
            .width(Length::Fill);
        let close = button::icon(Icon::Close.handle()).on_press(Message::Dismiss);
        let header = widget::row::with_capacity(2)
            .push(pages)
            .push(close)
            .align_y(Alignment::Center);
        let content = match page {
            Tools::Library => self.library_page(),
            Tools::Hosts => self.hosts_page(),
            Tools::Settings => self.settings_page(),
            Tools::Shortcuts => self.shortcuts_page(),
        };
        let content =
            widget::scrollable(widget::container(content).padding([0, spacing.space_xs, 0, 0]))
                .height(Length::Fill);
        let panel = widget::column::with_capacity(2)
            .push(header)
            .push(content)
            .spacing(spacing.space_s);
        widget::container(panel)
            .padding(spacing.space_s)
            .max_width(TOOLS_WIDTH)
            .height(Length::Fill)
            .class(theme::Container::custom(|theme| {
                let cosmic = theme.cosmic();
                widget::container::Style {
                    background: Some(Background::Color(cosmic.primary_container_color().into())),
                    text_color: Some(cosmic.on_bg_color().into()),
                    border: Border::default()
                        .width(1.0)
                        .color(Color::from(cosmic.bg_divider())),
                    ..widget::container::Style::default()
                }
            }))
            .into()
    }

    /// The host whose places and commands are offered: the focused pane's.
    fn host_in_use(&self) -> Host {
        self.workspace
            .focused()
            .and_then(|pane| self.workspace.hosts.get(&pane.host))
            .cloned()
            .unwrap_or_else(Host::local)
    }

    fn library_page(&self) -> Element<'_, Message> {
        let host = self.host_in_use();
        let library = &self.workspace.library;
        let remove = |id| {
            button::icon(Icon::Delete.handle())
                .extra_small()
                .on_press(Message::Forget(id))
        };

        let mut places = settings::section().title("Places");
        for place in library.places_for(&host) {
            let go = button::text(format!("{}  {}", place.name, place.path))
                .on_press(Message::GoTo(place.id))
                .width(Length::Fill);
            places = places.add(settings::item_row(vec![go.into(), remove(place.id).into()]));
        }
        places = places.add(settings::item_row(vec![
            button::standard("Save the pane's directory")
                .on_press(Message::SavePlace)
                .into(),
        ]));

        let mut commands = settings::section().title("Commands");
        commands = commands.add(settings::item_row(vec![
            search_input("Find a command", self.forms.filter.as_str())
                .on_input(|text| Message::Form(Field::Filter, text))
                .into(),
        ]));
        for command in library.search(&self.forms.filter, &host) {
            let run = widget::column::with_capacity(2)
                .push(button::text(command.title.as_str()).on_press(Message::Run(command.id)))
                .push(text::caption(
                    command.body.lines().next().unwrap_or_default(),
                ))
                .width(Length::Fill);
            commands = commands.add(settings::item_row(vec![
                run.into(),
                remove(command.id).into(),
            ]));
        }

        let add = settings::section()
            .title("New command")
            .add(settings::item_row(vec![field(
                "Title",
                &self.forms.command_title,
                Field::CommandTitle,
            )]))
            .add(settings::item_row(vec![field(
                "What to type; {{name}} asks for a value",
                &self.forms.command_body,
                Field::CommandBody,
            )]))
            .add(settings::item_row(vec![
                button::standard("Add").on_press(Message::AddCommand).into(),
            ]));

        settings::view_column(vec![places.into(), commands.into(), add.into()]).into()
    }

    fn hosts_page(&self) -> Element<'_, Message> {
        let mut sections = vec![self.new_host_form()];
        let hosts = &self.workspace.hosts.hosts;
        sections.extend(hosts.iter().map(|host| self.host_section(host)));
        settings::view_column(sections).into()
    }

    /// What is known about a host, and what can be done with it.
    fn host_section<'a>(&'a self, host: &'a Host) -> Element<'a, Message> {
        let key = &host.key;
        let state = self.workspace.link(key).map(|link| &link.state);
        let status = state.map_or_else(
            || "Not connected.".to_owned(),
            |state| state_text(state, &host.name),
        );
        let mut about = widget::column::with_capacity(2);
        if let HostKind::Ssh { destination, .. } = &host.kind {
            about = about.push(text::body(format!("ssh {destination}")));
        }
        let mut section = settings::section()
            .title(host.name.as_str())
            .add(about.push(text::caption(status)));

        let mut actions: Vec<Element<'_, Message>> = vec![
            button::standard("New tab")
                .on_press(Message::NewTab(key.clone()))
                .into(),
            button::standard("Split right")
                .on_press(Message::Split(key.clone(), Axis::Horizontal))
                .into(),
            button::standard("Split down")
                .on_press(Message::Split(key.clone(), Axis::Vertical))
                .into(),
        ];
        if !matches!(state, Some(State::Online(_))) {
            actions.push(
                button::standard("Connect")
                    .on_press(Message::Connect(key.clone()))
                    .into(),
            );
        }
        if self.workspace.settings.default_host != *key {
            let change = Change::DefaultHost(key.clone());
            actions.push(
                button::text("Open new tabs here")
                    .on_press(Message::Change(change))
                    .into(),
            );
        }
        if *key != HostKey::local() {
            actions.push(
                button::destructive("Remove")
                    .on_press(Message::RemoveHost(key.clone()))
                    .into(),
            );
        }
        section = section.add(widget::flex_row(actions).spacing(theme::spacing().space_xxs));

        // Panes that run there and are in no tab here.
        let active = self.workspace.session.active().map(|tab| tab.id);
        for info in self.workspace.unshown(key) {
            let pane = PaneRef::new(key.clone(), info.id);
            let mut about = pane_title(info);
            if let Some(holder) = &info.holder {
                about = format!("{about} (in use on {})", holder.name);
            }
            let mut show: Vec<Element<'_, Message>> = vec![
                text::body(about).width(Length::Fill).into(),
                button::standard("Tab")
                    .on_press(Message::Show(pane.clone(), Placement::NewTab))
                    .into(),
            ];
            if let Some(tab) = active {
                let placement = Placement::Split {
                    tab,
                    axis: Axis::Horizontal,
                    beside: self.workspace.focused().cloned(),
                };
                show.push(
                    button::standard("Split")
                        .on_press(Message::Show(pane.clone(), placement))
                        .into(),
                );
            }
            show.push(hint(
                button::icon(Icon::Delete.handle()).on_press(Message::Close(vec![pane])),
                "Close the pane and end its program",
            ));
            section = section.add(settings::item_row(show));
        }
        section.into()
    }

    /// Where another computer is connected to: what `ssh` calls it is
    /// all that has to be said.
    fn new_host_form(&self) -> Element<'_, Message> {
        let forms = &self.forms;
        let destination = text_input("user@host", &forms.host_destination)
            .id(host_id())
            .on_input(|text| Message::Form(Field::HostDestination, text))
            .on_submit(|_| Message::AddHost);
        let mut section = settings::section()
            .title("Connect to another computer")
            .add(settings::item_row(vec![
                destination.into(),
                button::suggested("Connect")
                    .on_press(Message::AddHost)
                    .into(),
            ]))
            .add(settings::item_row(vec![
                text::caption(
                    "As for ssh: user@host, or a name from ~/.ssh/config. It is reached \
                     with a key or the ssh agent, never with a typed password. The first \
                     time, rttx copies its server there, into ~/.local/share/rttx. A tab \
                     opens as soon as it is connected.",
                )
                .width(Length::Fill)
                .into(),
            ]));
        if forms.host_options {
            section = section
                .add(settings::item_row(vec![field(
                    "Name to show, if not the above",
                    &forms.host_name,
                    Field::HostName,
                )]))
                .add(settings::item_row(vec![
                    field("Port", &forms.host_port, Field::HostPort),
                    field("Key file", &forms.host_identity, Field::HostIdentity),
                ]))
                .add(settings::item_row(vec![field(
                    "Through host (ProxyJump)",
                    &forms.host_jump,
                    Field::HostJump,
                )]));
        }
        let options = if forms.host_options {
            "Fewer options"
        } else {
            "Name, port, key file, jump host…"
        };
        section
            .add(settings::item_row(vec![
                button::text(options)
                    .on_press(Message::HostOptions(!forms.host_options))
                    .into(),
            ]))
            .into()
    }

    fn settings_page(&self) -> Element<'_, Message> {
        settings::view_column(vec![
            self.appearance_section(),
            self.panes_section(),
            self.clipboard_section(),
        ])
        .into()
    }

    fn appearance_section(&self) -> Element<'_, Message> {
        let current = &self.workspace.settings;
        let theme = THEMES.iter().position(|theme| *theme == current.theme);
        let scheme = |name: &str| self.schemes.iter().position(|scheme| scheme == name);
        let dark = self.schemes.clone();
        let light = self.schemes.clone();
        let chosen = |names: &[String], index: usize| names.get(index).cloned().unwrap_or_default();
        settings::section()
            .title("Appearance")
            .add(settings::item(
                "Font",
                text_input("monospace", current.font_family.as_str())
                    .on_input(|text| Message::Form(Field::FontFamily, text))
                    .width(Length::Fixed(180.0)),
            ))
            .add(settings::item(
                "Font size",
                stepper(current.font_size, 1.0, Change::FontSize),
            ))
            .add(settings::item(
                "Light or dark",
                widget::dropdown(THEME_NAMES.as_slice(), theme, |index| {
                    Message::Change(Change::Theme(THEMES[index.min(THEMES.len() - 1)].clone()))
                }),
            ))
            .add(settings::item(
                "Colours when dark",
                widget::dropdown(
                    self.schemes.as_slice(),
                    scheme(&current.color_scheme_dark),
                    move |index| Message::Change(Change::SchemeDark(chosen(&dark, index))),
                ),
            ))
            .add(settings::item(
                "Colours when light",
                widget::dropdown(
                    self.schemes.as_slice(),
                    scheme(&current.color_scheme_light),
                    move |index| Message::Change(Change::SchemeLight(chosen(&light, index))),
                ),
            ))
            .into()
    }

    fn panes_section(&self) -> Element<'_, Message> {
        let current = &self.workspace.settings;
        // Counts of cells: small whole numbers.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "see above"
        )]
        let count = |value: f32| value.clamp(1.0, 500.0) as u16;
        settings::section()
            .title("Panes")
            .add(settings::item(
                "Show one pane at a time when narrower than (columns)",
                stepper(f32::from(current.min_pane_columns), 5.0, move |value| {
                    Change::MinColumns(count(value))
                }),
            ))
            .add(settings::item(
                "Show one pane at a time when lower than (rows)",
                stepper(f32::from(current.min_pane_rows), 1.0, move |value| {
                    Change::MinRows(count(value))
                }),
            ))
            .add(settings::item(
                "Lines of scrollback in new panes",
                text_input("20000", self.forms.scrollback.as_str())
                    .on_input(|text| Message::Form(Field::Scrollback, text))
                    .width(Length::Fixed(120.0)),
            ))
            .add(toggle(
                "Ask before closing a pane with a running command",
                current.confirm_close_running,
                Change::ConfirmClose,
            ))
            .add(toggle(
                "The bell asks for attention",
                current.audible_bell,
                Change::Bell,
            ))
            .into()
    }

    fn clipboard_section(&self) -> Element<'_, Message> {
        let current = &self.workspace.settings;
        settings::section()
            .title("Clipboard")
            .add(toggle(
                "Ctrl+C copies what is selected, Ctrl+V pastes",
                current.smart_clipboard,
                Change::SmartClipboard,
            ))
            .add(toggle(
                "Selecting copies",
                current.copy_on_select,
                Change::CopyOnSelect,
            ))
            .add(toggle(
                "Drop trailing blanks when copying",
                current.trim_trailing_whitespace_on_copy,
                Change::TrimOnCopy,
            ))
            .add(toggle(
                "Programs may set the clipboard",
                current.osc52_clipboard_write,
                Change::ProgramsSetClipboard,
            ))
            .add(toggle(
                "Ask before a risky paste",
                current.paste_guard.enabled,
                Change::PasteGuard,
            ))
            .into()
    }

    fn shortcuts_page(&self) -> Element<'_, Message> {
        let mut shortcuts = settings::section().title("Shortcuts");
        for (chord, action) in self.workspace.keymap().bindings() {
            shortcuts = shortcuts.add(settings::item(
                action.description(),
                text::body(chord.to_string()),
            ));
        }
        let note = text::caption(
            "Shortcuts are changed in the [bindings] table of settings.toml, by the names of the actions.",
        );
        settings::view_column(vec![note.into(), shortcuts.into()]).into()
    }
}
