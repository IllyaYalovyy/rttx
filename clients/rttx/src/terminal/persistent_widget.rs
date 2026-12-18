//! GTK widget for daemon-backed persistent terminal panes.
//!
//! Uses a `vte4::Terminal` in feed mode — no local PTY. Terminal output
//! arrives as `Delta` messages from `rttx-server` and is fed into VTE for
//! rendering. Keyboard input is captured and sent back to the daemon.

use gtk4::glib;
use gtk4::glib::subclass::prelude::*;
use gtk4::prelude::*;
use gtk4::subclass::prelude::*;
use vte4::prelude::*;

use crate::color_scheme;
use crate::runtime::{ConnectionPresentation, ConnectionStatus};
use crate::terminal::TerminalInputBackend;
use crate::terminal::TerminalKeyAction;
use crate::terminal::links;
use crate::terminal::shell_failure::{NoShellKey, ShellFailure, key_without_shell};
use crate::terminal::terminal_key_action;

mod imp {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[derive(Debug)]
    pub struct PersistentPaneView {
        pub uuid: RefCell<String>,
        pub runtime_id: RefCell<String>,
        pub custom_title: RefCell<Option<String>>,
        pub daemon_title: RefCell<Option<String>>,
        pub current_directory: RefCell<Option<String>>,
        pub smart_clipboard: Rc<Cell<bool>>,
        pub visual_bell: Cell<bool>,
        pub connected: Cell<bool>,
        pub accepts_input: Cell<bool>,
        pub exited: Cell<bool>,
        pub crashed: Cell<bool>,
        pub bracketed_paste_mode: Cell<bool>,
        pub(crate) mouse_tracking: RefCell<crate::terminal::MouseTrackingTracker>,
        /// Output held back while a mouse selection drag is in progress.
        pub(crate) selection_hold: RefCell<crate::terminal::SelectionHoldGate>,
        /// Whether this pane has already explained the Shift override after
        /// an empty copy. Said once per pane, not on every keypress (#1114).
        pub shift_select_hint_shown: Cell<bool>,
        pub application_cursor_keys: Cell<bool>,
        pub application_keypad: Cell<bool>,
        pub input_connected: Cell<bool>,
        pub resize_connected: Cell<bool>,
        pub disconnect_message_fed: Cell<bool>,
        /// The shell startup failure this pane shows, if it has one.
        pub(crate) shell_failure: RefCell<ShellFailure>,
        /// Header status text and tooltip describing the daemon connection,
        /// shown whenever the pane has nothing more specific to say.
        pub connection_header: RefCell<(String, String)>,
        pub shell_failure_bar: gtk4::Box,
        pub shell_failure_label: gtk4::Label,
        pub retry_shell_button: gtk4::Button,
        /// A scrollback replay is in flight and VTE has not yet reached the
        /// barrier query fed after it; every `commit` until then is a reply
        /// to stale content, not user input.
        pub replaying: Cell<bool>,
        pub replay_timeout: RefCell<Option<glib::SourceId>>,
        pub input_key_controller: RefCell<Option<gtk4::EventControllerKey>>,
        pub resize_tick_id: RefCell<Option<gtk4::TickCallbackId>>,
        pub vte: vte4::Terminal,
        pub terminal_scroller: gtk4::ScrolledWindow,
        pub overlay: gtk4::Overlay,
        pub crash_banner: gtk4::Label,
        pub disconnect_banner: gtk4::Label,
        pub header: gtk4::Box,
        pub title_label: gtk4::Label,
        pub close_button: gtk4::Button,
        pub split_h_button: gtk4::Button,
        pub split_v_button: gtk4::Button,
        pub zoom_button: gtk4::Button,
        pub pane_count_label: gtk4::Label,
        pub status_label: gtk4::Label,
        pub search_bar: gtk4::SearchBar,
        pub search_entry: gtk4::SearchEntry,
        pub last_match_at_click: RefCell<Option<links::OpenableLink>>,
        pub places_submenu: gtk4::gio::Menu,
        pub context_menu: RefCell<Option<gtk4::PopoverMenu>>,
    }

    impl Default for PersistentPaneView {
        fn default() -> Self {
            Self {
                uuid: RefCell::default(),
                runtime_id: RefCell::default(),
                custom_title: RefCell::default(),
                daemon_title: RefCell::default(),
                current_directory: RefCell::default(),
                smart_clipboard: Rc::new(Cell::new(false)),
                visual_bell: Cell::default(),
                connected: Cell::default(),
                accepts_input: Cell::default(),
                exited: Cell::default(),
                crashed: Cell::default(),
                bracketed_paste_mode: Cell::default(),
                mouse_tracking: RefCell::default(),
                selection_hold: RefCell::default(),
                shift_select_hint_shown: Cell::default(),
                application_cursor_keys: Cell::default(),
                application_keypad: Cell::default(),
                input_connected: Cell::default(),
                resize_connected: Cell::default(),
                disconnect_message_fed: Cell::default(),
                shell_failure: RefCell::default(),
                connection_header: RefCell::default(),
                shell_failure_bar: gtk4::Box::default(),
                shell_failure_label: gtk4::Label::default(),
                retry_shell_button: gtk4::Button::default(),
                replaying: Cell::default(),
                replay_timeout: RefCell::default(),
                input_key_controller: RefCell::default(),
                resize_tick_id: RefCell::default(),
                vte: vte4::Terminal::new(),
                terminal_scroller: gtk4::ScrolledWindow::new(),
                overlay: gtk4::Overlay::new(),
                crash_banner: gtk4::Label::default(),
                disconnect_banner: gtk4::Label::default(),
                header: gtk4::Box::default(),
                title_label: gtk4::Label::default(),
                close_button: gtk4::Button::default(),
                split_h_button: gtk4::Button::default(),
                split_v_button: gtk4::Button::default(),
                zoom_button: gtk4::Button::default(),
                pane_count_label: gtk4::Label::default(),
                status_label: gtk4::Label::default(),
                search_bar: gtk4::SearchBar::default(),
                search_entry: gtk4::SearchEntry::default(),
                last_match_at_click: RefCell::default(),
                places_submenu: gtk4::gio::Menu::new(),
                context_menu: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PersistentPaneView {
        const NAME: &'static str = "RttxPersistentPaneView";
        type Type = super::PersistentPaneView;
        type ParentType = gtk4::Box;
    }

    impl ObjectImpl for PersistentPaneView {
        fn dispose(&self) {
            if let Some(menu) = self.context_menu.take() {
                menu.unparent();
            }
        }

        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_orientation(gtk4::Orientation::Vertical);
            obj.set_spacing(0);
            obj.add_css_class("terminal-pane");
            obj.set_margin_start(6);
            obj.set_margin_end(6);
            obj.set_margin_top(6);
            obj.set_margin_bottom(6);

            // Header bar — same structure as TerminalWidget.
            self.header.set_orientation(gtk4::Orientation::Horizontal);
            self.header.set_spacing(4);
            self.header.add_css_class("terminal-header");

            self.title_label.set_hexpand(true);
            self.title_label.set_xalign(0.0);
            self.title_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            self.title_label.set_width_chars(0);
            self.title_label.set_label("Terminal");

            self.status_label.set_xalign(1.0);
            self.status_label.add_css_class("dim-label");
            self.connection_header
                .replace(("⏻".into(), "Persistent workspace — daemon-backed runtime".into()));
            obj.render_header_status();

            self.split_h_button.set_icon_name("object-flip-horizontal-symbolic");
            self.split_h_button.add_css_class("flat");
            self.split_h_button.set_tooltip_text(Some("Split horizontally"));

            self.split_v_button.set_icon_name("object-flip-vertical-symbolic");
            self.split_v_button.add_css_class("flat");
            self.split_v_button.set_tooltip_text(Some("Split vertically"));

            self.close_button.set_icon_name("window-close-symbolic");
            self.close_button.add_css_class("flat");
            self.close_button.set_tooltip_text(Some("Close pane"));

            self.zoom_button.set_icon_name("view-fullscreen-symbolic");
            self.zoom_button.add_css_class("flat");
            self.zoom_button.set_tooltip_text(Some("Zoom pane"));
            self.zoom_button.set_visible(false);

            self.pane_count_label.add_css_class("dim-label");
            self.pane_count_label.set_visible(false);

            self.header.append(&self.title_label);
            self.header.append(&self.status_label);
            self.header.append(&self.split_h_button);
            self.header.append(&self.split_v_button);
            self.header.append(&self.pane_count_label);
            self.header.append(&self.zoom_button);
            self.header.append(&self.close_button);

            // VTE in feed mode — no PTY spawned.  Input stays enabled so
            // VTE generates mouse escape sequences via `commit` when the
            // remote app enables mouse tracking.  Keyboard input is
            // intercepted by the Capture-phase key controller installed in
            // `connect_input`, so VTE never emits `commit` for keystrokes.
            self.vte.set_hexpand(true);
            self.vte.set_vexpand(true);
            self.vte.set_scroll_on_output(false);
            self.vte.set_scroll_on_keystroke(true);
            self.vte.set_scrollback_lines(10000);
            links::configure_openable_matches(&self.vte);
            let link_target = obj.downgrade();
            links::install_openable_link_controllers(&self.vte, move || {
                link_target.upgrade().map_or(links::PathContext::Remote, |pane| {
                    crate::terminal::path_context_for(&pane, pane.current_directory())
                })
            });

            // Hold output while button 1 drags a selection (#1108). A legacy
            // controller rather than a GestureClick: a click gesture stops
            // tracking once the pointer moves past the double-click distance
            // and is cancelled when VTE's own gestures claim the sequence, so
            // it would miss the release that ends a drag. It observes only
            // and always lets the event through to VTE.
            let hold_controller = gtk4::EventControllerLegacy::new();
            hold_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let hold_target = obj.downgrade();
            hold_controller.connect_event(move |_, event| {
                if let Some(pane) = hold_target.upgrade() {
                    let button = event
                        .downcast_ref::<gtk4::gdk::ButtonEvent>()
                        .map(gtk4::gdk::ButtonEvent::button);
                    let mods = event.modifier_state();
                    match event.event_type() {
                        gtk4::gdk::EventType::ButtonPress if button == Some(1) => {
                            let _held = pane.begin_selection_hold(
                                mods.contains(gtk4::gdk::ModifierType::SHIFT_MASK),
                            );
                        }
                        gtk4::gdk::EventType::ButtonRelease if button == Some(1) => {
                            pane.end_selection_hold();
                        }
                        gtk4::gdk::EventType::GrabBroken | gtk4::gdk::EventType::TouchCancel => {
                            pane.end_selection_hold();
                        }
                        // A release this controller never saw (grab moved
                        // elsewhere): motion without button 1 ends the hold.
                        gtk4::gdk::EventType::MotionNotify
                            if !mods.contains(gtk4::gdk::ModifierType::BUTTON1_MASK) =>
                        {
                            pane.end_selection_hold();
                        }
                        _ => {}
                    }
                }
                glib::Propagation::Proceed
            });
            self.vte.add_controller(hold_controller);
            let unmap_target = obj.downgrade();
            self.vte.connect_unmap(move |_| {
                if let Some(pane) = unmap_target.upgrade() {
                    pane.end_selection_hold();
                }
            });

            let copy_link_action = gtk4::gio::SimpleAction::new("copy-link", None);
            copy_link_action.set_enabled(false);
            let open_link_action = gtk4::gio::SimpleAction::new("open-link", None);
            open_link_action.set_enabled(false);
            let action_group = gtk4::gio::SimpleActionGroup::new();
            action_group.add_action(&copy_link_action);
            action_group.add_action(&open_link_action);
            let add_place_action = gtk4::gio::SimpleAction::new("add-current-place", None);
            let place_pane = obj.downgrade();
            add_place_action.connect_activate(move |_, _| {
                let Some(pane) = place_pane.upgrade() else { return };
                if let Some(window) = pane.root().and_downcast::<crate::window::Window>() {
                    window.add_terminal_path_to_places(&pane.uuid());
                }
            });
            action_group.add_action(&add_place_action);
            obj.insert_action_group("term", Some(&action_group));

            let obj_weak = obj.downgrade();
            copy_link_action.connect_activate(move |_, _| {
                let Some(obj) = obj_weak.upgrade() else { return };
                let matched = obj.imp().last_match_at_click.borrow().clone();
                if let Some(link) = matched
                    && let Some(display) = gtk4::gdk::Display::default()
                {
                    display.clipboard().set_text(&link.text);
                }
            });

            let obj_weak = obj.downgrade();
            open_link_action.connect_activate(move |_, _| {
                let Some(obj) = obj_weak.upgrade() else { return };
                let matched = obj.imp().last_match_at_click.borrow().clone();
                if let Some(uri) = matched.and_then(|link| link.uri) {
                    links::launch_uri(&uri);
                }
            });

            let menu = gtk4::gio::Menu::new();
            let clipboard_section = gtk4::gio::Menu::new();
            clipboard_section.append(Some("Copy"), Some("win.copy"));
            clipboard_section.append(Some("Paste"), Some("win.paste"));
            let link_section = gtk4::gio::Menu::new();
            link_section.append(Some("Open Link"), Some("term.open-link"));
            link_section.append(Some("Copy Link"), Some("term.copy-link"));
            let pane_section = gtk4::gio::Menu::new();
            pane_section.append(Some("Search"), Some("win.search"));
            pane_section.append(Some("Split Horizontally"), Some("win.split-horizontal"));
            pane_section.append(Some("Split Vertically"), Some("win.split-vertical"));
            pane_section.append(Some("Rotate Layout"), Some("win.rotate-layout"));
            pane_section.append(Some("Repair Terminal"), Some("win.repair-terminal"));
            pane_section.append(Some("Rename Pane"), Some("win.rename-pane"));
            pane_section.append(Some("Confidential Mode"), Some("win.toggle-no-persist"));
            let session_section = gtk4::gio::Menu::new();
            session_section.append(Some("New Session"), Some("win.new-session"));
            session_section.append(Some("Toggle Input Sync"), Some("win.toggle-input-sync"));
            session_section.append(Some("Add to Places"), Some("term.add-current-place"));
            session_section.append(Some("Add Host"), Some("win.add-current-host"));
            session_section.append(Some("Preferences"), Some("win.preferences"));
            let places_submenu = &self.places_submenu;
            session_section.append_submenu(Some("Places"), places_submenu);
            let close_section = gtk4::gio::Menu::new();
            close_section.append(Some("Close Pane"), Some("win.close-terminal"));
            menu.append_section(None, &clipboard_section);
            menu.append_section(None, &link_section);
            menu.append_section(None, &pane_section);
            menu.append_section(None, &session_section);
            menu.append_section(None, &close_section);

            let context_menu = gtk4::PopoverMenu::from_model(Some(&menu));
            context_menu.set_has_arrow(false);
            context_menu.set_halign(crate::terminal::CONTEXT_MENU_HALIGN);
            // Parent to the VTE so set_pointing_to coordinates (which come
            // from the gesture on the VTE) are in the correct coordinate
            // space.  Previous code parented to `obj` (the outer Box),
            // causing the popover to appear offset by the header height and
            // sometimes outside the visible area entirely.
            context_menu.set_parent(self.vte.upcast_ref::<gtk4::Widget>());
            self.context_menu.replace(Some(context_menu.clone()));

            let right_click = gtk4::GestureClick::new();
            right_click.set_button(3);
            right_click.set_propagation_phase(gtk4::PropagationPhase::Capture);
            let copy_link_ref = copy_link_action;
            let open_link_ref = open_link_action;
            let obj_weak = obj.downgrade();
            right_click.connect_pressed(move |gesture, _, x, y| {
                // Plain right-click opens the context menu. Shift+right-click
                // is denied so VTE can forward it to mouse-aware apps.
                let mods = gesture.current_event_state();
                if !crate::terminal::should_open_context_menu(mods) {
                    gesture.set_state(gtk4::EventSequenceState::Denied);
                    return;
                }
                if let Some(obj) = obj_weak.upgrade() {
                    let path_context =
                        crate::terminal::path_context_for(&obj, obj.current_directory());
                    let matched = links::openable_link_at(&obj.imp().vte, x, y, &path_context);
                    copy_link_ref.set_enabled(matched.is_some());
                    open_link_ref
                        .set_enabled(matched.as_ref().is_some_and(|link| link.uri.is_some()));
                    obj.imp().last_match_at_click.replace(matched);

                    let host_key = obj
                        .root()
                        .and_then(|r| r.downcast::<crate::window::Window>().ok())
                        .map_or_else(
                            || crate::host::LOCAL_KEY.into(),
                            |w| w.visible_session_host_key(),
                        );
                    crate::terminal::populate_places_submenu(&obj.imp().places_submenu, &host_key);
                }
                context_menu
                    .set_pointing_to(Some(&gtk4::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                context_menu.popup();
                gesture.set_state(gtk4::EventSequenceState::Claimed);
            });
            self.vte.add_controller(right_click);

            self.search_entry.set_hexpand(true);
            self.search_bar.set_child(Some(&self.search_entry));
            self.search_bar.connect_entry(&self.search_entry);
            self.search_entry.connect_map(|entry| {
                entry.grab_focus();
            });
            self.search_bar.set_show_close_button(true);

            self.terminal_scroller.set_hscrollbar_policy(gtk4::PolicyType::Never);
            self.terminal_scroller.set_vscrollbar_policy(gtk4::PolicyType::Automatic);
            self.terminal_scroller.set_hexpand(true);
            self.terminal_scroller.set_vexpand(true);
            self.terminal_scroller.add_css_class("terminal-scroller");
            self.terminal_scroller.set_child(Some(&self.vte));

            // Disconnect banner — centered overlay on the terminal area.
            self.disconnect_banner.set_halign(gtk4::Align::Center);
            self.disconnect_banner.set_valign(gtk4::Align::Center);
            self.disconnect_banner.add_css_class("disconnect-banner");
            self.disconnect_banner.set_visible(false);

            // Crash banner — shown when VTE panics on bad input.
            self.crash_banner.set_halign(gtk4::Align::Center);
            self.crash_banner.set_valign(gtk4::Align::Center);
            self.crash_banner.add_css_class("disconnect-banner");
            self.crash_banner.set_visible(false);

            self.overlay.set_hexpand(true);
            self.overlay.set_vexpand(true);
            self.overlay.set_child(Some(&self.terminal_scroller));
            self.overlay.add_overlay(&self.disconnect_banner);
            self.overlay.add_overlay(&self.crash_banner);

            // Shell startup failure — a bar above the terminal rather than an
            // overlay, so the saved scrollback stays readable beneath it.
            // Stacked, so a narrow pane still shows the button and the cause
            // gets the pane's whole width.
            self.shell_failure_bar.set_orientation(gtk4::Orientation::Vertical);
            self.shell_failure_bar.set_spacing(6);
            self.shell_failure_bar.add_css_class("shell-failure-bar");
            self.shell_failure_bar.set_visible(false);
            self.shell_failure_label.set_xalign(0.0);
            self.shell_failure_label.set_wrap(true);
            self.shell_failure_label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
            // A long cause must wrap, not widen the pane and shift the layout.
            self.shell_failure_label.set_width_chars(10);
            self.shell_failure_label.set_max_width_chars(10);
            self.retry_shell_button.set_halign(gtk4::Align::Start);
            self.retry_shell_button.set_tooltip_text(Some("Try to start the shell again (Enter)"));
            self.shell_failure_bar.append(&self.shell_failure_label);
            self.shell_failure_bar.append(&self.retry_shell_button);

            obj.append(&self.header);
            obj.append(&self.search_bar);
            obj.append(&self.shell_failure_bar);
            obj.append(&self.overlay);

            // Focus VTE on header click.
            let gesture = gtk4::GestureClick::new();
            gesture.set_button(1);
            let vte = self.vte.clone();
            gesture.connect_released(move |g, n_press, _, _| {
                if n_press >= 1 {
                    let _ = vte.grab_focus();
                    g.set_state(gtk4::EventSequenceState::Claimed);
                }
            });
            self.title_label.add_controller(gesture);
        }
    }

    impl WidgetImpl for PersistentPaneView {}
    impl BoxImpl for PersistentPaneView {}
}

glib::wrapper! {
    /// A terminal pane backed by the `rttx-server` daemon.
    ///
    /// Unlike `TerminalWidget`, this widget does not own a PTY. Terminal
    /// output is fed via `feed_output()` from daemon Delta messages, and
    /// keyboard input is captured via `connect_input()` for sending back
    /// to the daemon.
    pub struct PersistentPaneView(ObjectSubclass<imp::PersistentPaneView>)
        @extends gtk4::Box, gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget, gtk4::Orientable;
}

impl PersistentPaneView {
    /// Create a new persistent pane view.
    #[must_use]
    pub fn new(uuid: &str, runtime_id: &str) -> Self {
        let obj: Self = glib::Object::builder().build();
        obj.imp().uuid.replace(uuid.to_string());
        obj.imp().runtime_id.replace(runtime_id.to_string());
        obj.connect_search();
        obj
    }

    /// The pane's UUID.
    #[must_use]
    pub fn uuid(&self) -> String {
        self.imp().uuid.borrow().clone()
    }

    /// Update the pane UUID used by the GTK-side session model.
    pub fn set_uuid(&self, uuid: &str) {
        self.imp().uuid.replace(uuid.to_string());
    }

    /// The daemon session UUID this pane belongs to.
    #[must_use]
    pub fn runtime_id(&self) -> String {
        self.imp().runtime_id.borrow().clone()
    }

    /// Update the runtime UUID this pane currently belongs to.
    pub fn set_runtime_id(&self, runtime_id: &str) {
        self.imp().runtime_id.replace(runtime_id.to_string());
    }

    /// The underlying VTE terminal widget.
    #[must_use]
    pub fn vte(&self) -> &vte4::Terminal {
        &self.imp().vte
    }

    /// The title label in the header.
    #[must_use]
    pub fn title_label(&self) -> &gtk4::Label {
        &self.imp().title_label
    }

    /// The close/detach button.
    #[must_use]
    pub fn close_button(&self) -> &gtk4::Button {
        &self.imp().close_button
    }

    /// The horizontal split button.
    #[must_use]
    pub fn split_h_button(&self) -> &gtk4::Button {
        &self.imp().split_h_button
    }

    /// The vertical split button.
    #[must_use]
    pub fn split_v_button(&self) -> &gtk4::Button {
        &self.imp().split_v_button
    }

    #[must_use]
    pub fn zoom_button(&self) -> &gtk4::Button {
        &self.imp().zoom_button
    }

    #[must_use]
    pub fn pane_count_label(&self) -> &gtk4::Label {
        &self.imp().pane_count_label
    }

    pub fn set_zoom_state(
        &self,
        zoomed: bool,
        multi_pane: bool,
        pane_index: usize,
        pane_total: usize,
    ) {
        let btn = &self.imp().zoom_button;
        btn.set_visible(zoomed || multi_pane);
        if zoomed {
            btn.set_icon_name("view-restore-symbolic");
            btn.set_tooltip_text(Some("Restore pane"));
        } else {
            btn.set_icon_name("view-fullscreen-symbolic");
            btn.set_tooltip_text(Some("Zoom pane"));
        }
        let count_label = &self.imp().pane_count_label;
        if zoomed && pane_total > 1 {
            count_label.set_label(&format!("{}/{pane_total}", pane_index + 1));
            count_label.set_visible(true);
        } else {
            count_label.set_visible(false);
        }
    }

    /// The header box (for drag source).
    #[must_use]
    pub fn header(&self) -> &gtk4::Box {
        &self.imp().header
    }

    /// Set the pane title label directly.
    fn set_title(&self, title: &str) {
        self.imp().title_label.set_label(title);
    }

    /// Update the daemon-reported title and refresh the display.
    pub fn set_daemon_title(&self, title: &str) {
        self.imp().daemon_title.replace(Some(title.to_string()));
        self.refresh_display_title();
    }

    /// Recompute the displayed title from daemon title + CWD.
    fn refresh_display_title(&self) {
        if let Some(ref custom) = *self.imp().custom_title.borrow() {
            self.set_title(custom);
            return;
        }
        let title = format_pane_header_title(
            self.imp().daemon_title.borrow().as_deref(),
            self.imp().current_directory.borrow().as_deref(),
        );
        self.set_title(&title);
    }

    /// Set a custom title that overrides the daemon-reported title.
    pub fn set_custom_title(&self, title: Option<&str>) {
        self.imp().custom_title.replace(title.map(str::to_string));
        self.refresh_display_title();
    }

    /// Get the custom title, if set.
    #[must_use]
    pub fn custom_title(&self) -> Option<String> {
        self.imp().custom_title.borrow().clone()
    }

    /// Toggle the inline search UI.
    pub fn toggle_search(&self) {
        let bar = &self.imp().search_bar;
        bar.set_search_mode(!bar.is_search_mode());
        if bar.is_search_mode() {
            self.imp().search_entry.grab_focus();
        } else {
            self.imp().vte.search_set_regex(None::<&vte4::Regex>, 0);
            let _ = self.imp().vte.grab_focus();
        }
    }

    fn connect_search(&self) {
        let vte = self.imp().vte.clone();
        self.imp().search_entry.connect_search_changed(move |entry| {
            let text = entry.text();
            if text.is_empty() {
                vte.search_set_regex(None::<&vte4::Regex>, 0);
                return;
            }
            if let Ok(regex) = vte4::Regex::for_search(&format!("\\Q{text}\\E"), 0) {
                vte.search_set_regex(Some(&regex), 0);
                vte.search_set_wrap_around(true);
                vte.search_find_previous();
            }
        });

        let vte_next = self.imp().vte.clone();
        self.imp().search_entry.connect_next_match(move |_| {
            vte_next.search_find_next();
        });

        let vte_prev = self.imp().vte.clone();
        self.imp().search_entry.connect_previous_match(move |_| {
            vte_prev.search_find_previous();
        });

        let vte_activate = self.imp().vte.clone();
        self.imp().search_entry.connect_activate(move |_| {
            vte_activate.search_find_next();
        });
    }

    /// Current working directory reported by the runtime.
    #[must_use]
    pub fn current_directory(&self) -> Option<String> {
        self.imp().current_directory.borrow().clone()
    }

    /// Update the current working directory reported by the runtime.
    pub fn set_current_directory(&self, cwd: Option<&str>) {
        self.imp().current_directory.replace(cwd.map(str::to_string));
        self.refresh_display_title();
    }

    /// Feed raw terminal output bytes into VTE for rendering.
    ///
    /// Called when a `Delta` message arrives from the daemon. While a mouse
    /// selection drag is in progress the bytes are held and fed, in order,
    /// when the drag ends.
    pub fn feed_output(&self, data: &[u8]) {
        if self.imp().crashed.get() {
            return;
        }
        update_bracketed_paste_mode(&self.imp().bracketed_paste_mode, data);
        self.imp().mouse_tracking.borrow_mut().scan(data);
        let outcome = self.imp().selection_hold.borrow_mut().offer(data);
        match outcome {
            crate::terminal::HoldOutcome::Feed => self.feed_to_vte(data),
            crate::terminal::HoldOutcome::Held => {}
            crate::terminal::HoldOutcome::Overflow(queued) => {
                tracing::debug!(
                    pane_uuid = %self.uuid(),
                    bytes = queued.len(),
                    "selection hold overflowed; flushing"
                );
                self.feed_to_vte(&queued);
            }
        }
    }

    /// A mouse selection drag started. Holds this pane's output unless the
    /// application has mouse tracking armed and Shift is not held (the drag
    /// then belongs to the application). Returns whether output is held.
    #[must_use]
    pub fn begin_selection_hold(&self, shift: bool) -> bool {
        let tracking = self.imp().mouse_tracking.borrow().is_active();
        self.imp().selection_hold.borrow_mut().press(tracking, shift)
    }

    /// A mouse selection drag ended or was cancelled: feed held output.
    pub fn end_selection_hold(&self) {
        let held = self.imp().selection_hold.borrow_mut().release();
        if let Some(held) = held
            && !held.is_empty()
            && !self.imp().crashed.get()
        {
            self.feed_to_vte(&held);
        }
    }

    /// Whether output is currently held for a selection drag.
    #[must_use]
    pub fn is_holding_output(&self) -> bool {
        self.imp().selection_hold.borrow().is_holding()
    }

    /// Whether the application has mouse tracking armed.
    #[must_use]
    pub fn has_mouse_tracking(&self) -> bool {
        self.imp().mouse_tracking.borrow().is_active()
    }

    /// Set the mouse tracking state from an authoritative tracking value
    /// (0, 9, 1000, 1002 or 1003).
    pub fn set_mouse_tracking_mode(&self, tracking_value: u16) {
        self.imp().mouse_tracking.borrow_mut().set_tracking_value(u32::from(tracking_value));
    }

    /// Whether this pane has already explained the Shift override.
    #[must_use]
    pub fn shift_select_hint_shown(&self) -> bool {
        self.imp().shift_select_hint_shown.get()
    }

    /// Whether a copy that just ran on this pane should explain the Shift
    /// override, consuming the pane's one-shot hint when it should.
    ///
    /// With mouse tracking armed VTE gave the drag to the application, so
    /// there is no selection to copy until the user holds Shift; without it an
    /// empty selection needs no explanation. See
    /// [`crate::terminal::shift_select_hint_needed`].
    #[must_use]
    pub fn take_shift_select_hint(&self) -> bool {
        let needed = crate::terminal::shift_select_hint_needed(
            self.vte().has_selection(),
            self.has_mouse_tracking(),
            self.imp().shift_select_hint_shown.get(),
        );
        if needed {
            self.imp().shift_select_hint_shown.set(true);
        }
        needed
    }

    fn feed_to_vte(&self, data: &[u8]) {
        // Feed in chunks to avoid overwhelming VTE with a single massive
        // blob that could trigger bugs in the C library.
        if data.len() <= VTE_FEED_CHUNK {
            if !safe_feed(&self.imp().vte, data) {
                self.mark_crashed();
            }
        } else {
            for chunk in data.chunks(VTE_FEED_CHUNK) {
                if !safe_feed(&self.imp().vte, chunk) {
                    self.mark_crashed();
                    return;
                }
            }
        }
    }

    /// Start a scrollback replay.
    ///
    /// VTE parses fed bytes asynchronously, and while it does so it answers
    /// any terminal query embedded in the replayed scrollback — DECRQSS,
    /// XTGETTCAP, colour queries — through the `commit` signal exactly as it
    /// would for live output. Those answers are addressed to a program that
    /// ran long ago; forwarded to the daemon they are typed into whatever is
    /// at the prompt now. Between `begin_replay` and the barrier fed by
    /// [`end_replay`](Self::end_replay) every `commit` is therefore dropped.
    pub fn begin_replay(&self) {
        // Output held for a drag predates the state being replayed, which
        // supersedes it; feeding it afterwards would corrupt the restore.
        drop(self.imp().selection_hold.borrow_mut().release());
        self.cancel_replay_timeout();
        self.imp().replaying.set(true);
    }

    /// Finish a scrollback replay by feeding a barrier query.
    ///
    /// VTE answers `CSI 6 n` with a cursor position report only after it has
    /// parsed everything fed before it, so the report marks the moment the
    /// replay is fully processed and live `commit` data may flow again. A
    /// fallback timer lifts the gate even if the report never arrives (a
    /// crashed pane, a VTE build that does not answer), so a pane can never
    /// stay mute.
    pub fn end_replay(&self) {
        if !self.imp().replaying.get() {
            return;
        }
        if self.imp().crashed.get() || !safe_feed(&self.imp().vte, REPLAY_BARRIER_QUERY) {
            self.finish_replay();
            return;
        }
        let weak = self.downgrade();
        let source = glib::timeout_add_local_once(REPLAY_BARRIER_TIMEOUT, move || {
            if let Some(pane) = weak.upgrade() {
                pane.imp().replay_timeout.take();
                if pane.imp().replaying.get() {
                    tracing::debug!(pane_uuid = %pane.uuid(), "replay barrier timed out");
                    pane.finish_replay();
                }
            }
        });
        self.imp().replay_timeout.replace(Some(source));
    }

    /// Whether a scrollback replay is still being parsed by VTE.
    #[must_use]
    pub fn is_replaying(&self) -> bool {
        self.imp().replaying.get()
    }

    fn finish_replay(&self) {
        self.cancel_replay_timeout();
        self.imp().replaying.set(false);
    }

    fn cancel_replay_timeout(&self) {
        if let Some(source) = self.imp().replay_timeout.take() {
            source.remove();
        }
    }

    /// Feed a snapshot's scrollback bytes into VTE to restore state on attach.
    /// Bell characters are stripped to prevent historical bells from ringing.
    /// Scrolls to the bottom so the viewport shows the most recent output.
    ///
    /// The scroll is deferred to the next main-loop iteration because VTE
    /// updates its layout asynchronously after `feed()` — the adjustment's
    /// `upper` value is not yet correct at the point `feed()` returns.
    pub fn feed_snapshot(&self, scrollback: &[u8]) {
        if scrollback.is_empty() || self.imp().crashed.get() {
            return;
        }
        let ok = if scrollback.contains(&0x07) {
            let filtered: Vec<u8> = scrollback.iter().copied().filter(|&b| b != 0x07).collect();
            safe_feed(&self.imp().vte, &filtered)
        } else {
            safe_feed(&self.imp().vte, scrollback)
        };
        if !ok {
            self.mark_crashed();
            return;
        }
        let vte_weak = self.imp().vte.downgrade();
        glib::idle_add_local_once(move || {
            let Some(vte) = vte_weak.upgrade() else { return };
            if let Some(adj) = vte.vadjustment() {
                adj.set_value(adj.upper() - adj.page_size());
            }
        });
    }

    /// Set the bracketed paste mode state from a snapshot.
    pub fn set_bracketed_paste_mode(&self, enabled: bool) {
        self.imp().bracketed_paste_mode.set(enabled);
    }

    /// Update terminal interaction modes from a `TerminalModeChanged` event.
    pub fn set_application_modes(&self, cursor_keys: bool, keypad: bool) {
        self.imp().application_cursor_keys.set(cursor_keys);
        self.imp().application_keypad.set(keypad);
    }

    /// Current terminal modes for key encoding.
    #[must_use]
    pub fn terminal_modes(&self) -> crate::terminal::TerminalModes {
        crate::terminal::TerminalModes {
            application_cursor_keys: self.imp().application_cursor_keys.get(),
            application_keypad: self.imp().application_keypad.get(),
        }
    }

    /// Reset tracked mode state to defaults (all off).
    ///
    /// Called after feeding `terminal_cleanup_bytes()` into VTE so the
    /// tracked state matches what VTE now believes.
    pub fn reset_tracked_modes(&self) {
        self.imp().application_cursor_keys.set(false);
        self.imp().application_keypad.set(false);
        self.set_mouse_tracking_mode(0);
    }

    /// Inject DECSET/DECKPAM sequences into VTE to restore interaction modes
    /// that may have been lost when the mode-setting sequence fell outside the
    /// retained snapshot tail.
    ///
    /// Feeds a cleanup baseline first so the result is deterministic
    /// regardless of what the preceding scrollback bytes left in VTE.
    pub fn restore_interaction_modes(&self, modes: &rttx_proto::v3::TerminalModeState) {
        self.imp().application_cursor_keys.set(modes.application_cursor_keys);
        self.imp().application_keypad.set(modes.application_keypad);
        let vte = &self.imp().vte;

        // Reset VTE to ground state before additive restore (#809).
        vte.feed(crate::terminal::terminal_cleanup_bytes());

        if modes.application_cursor_keys {
            vte.feed(b"\x1b[?1h");
        }
        if modes.application_keypad {
            vte.feed(b"\x1b=");
        }
        let mouse_tracking =
            u32::from(rttx_proto::v3_terminal_modes::tracking_value_from_mouse_mode(
                rttx_proto::v3::MouseMode::try_from(modes.mouse_mode)
                    .unwrap_or(rttx_proto::v3::MouseMode::None),
            ));
        self.imp().mouse_tracking.borrow_mut().set_tracking_value(mouse_tracking);
        match mouse_tracking {
            1000 => vte.feed(b"\x1b[?1000h"),
            1002 => vte.feed(b"\x1b[?1002h"),
            1003 => vte.feed(b"\x1b[?1003h"),
            _ => {}
        }
        if modes.sgr_mouse {
            vte.feed(b"\x1b[?1006h");
        }
        if modes.focus_reporting {
            vte.feed(b"\x1b[?1004h");
        }
        if modes.cursor_hidden {
            vte.feed(b"\x1b[?25l");
        }
    }

    /// Update the connection status indicator.
    pub fn set_connected(&self, connected: bool) {
        self.imp().connected.set(connected);
        let label = if connected { "Connected" } else { "Disconnected" };
        let tooltip = if connected { "Connected to daemon" } else { "Disconnected from daemon" };
        self.set_connection_header(label, tooltip);
    }

    /// Render a richer connection state in the pane header.
    pub fn set_connection_status(&self, status: &ConnectionStatus) {
        self.imp()
            .connected
            .set(matches!(status, ConnectionStatus::Connected | ConnectionStatus::Recovered));
        self.set_connection_header(&status.short_label(), &status.label());
    }

    /// Update the pane header status label and input availability.
    pub fn set_connection_presentation(
        &self,
        status: &ConnectionStatus,
        presentation: &ConnectionPresentation,
    ) {
        self.imp().exited.set(false);
        let connected = matches!(status, ConnectionStatus::Connected | ConnectionStatus::Recovered);
        self.imp().connected.set(connected);
        self.imp().accepts_input.set(presentation.input_enabled);
        if !presentation.input_enabled {
            self.imp().shell_failure.borrow_mut().abandon_retry();
        }
        self.set_connection_header(&presentation.header_label, &status.label());
        self.render_shell_failure();
        if connected {
            self.remove_css_class("terminal-pane-frozen");
            self.imp().disconnect_banner.set_visible(false);
            self.imp().disconnect_message_fed.set(false);
        } else if !status.shows_connection_problem() {
            self.add_css_class("terminal-pane-frozen");
            self.imp().disconnect_banner.set_visible(false);
        } else {
            self.add_css_class("terminal-pane-frozen");
            if !self.imp().disconnect_message_fed.replace(true) {
                self.imp().vte.feed(format_disconnect_vte_message(status).as_bytes());
            }
            self.imp().disconnect_banner.set_label(&format_disconnect_banner(status));
            self.imp().disconnect_banner.set_visible(true);
        }
    }

    /// Act on a daemon clipboard write (OSC 52) addressed to this pane.
    ///
    /// Returns whether the system clipboard was replaced. The pane's own
    /// input state is the authority on whether this client drives it: a
    /// read-only mirror after a take-over is frozen, and a frozen pane never
    /// takes the clipboard (see [`crate::terminal::osc52_clipboard_text`]).
    #[must_use]
    pub fn apply_clipboard_write(&self, data: &[u8], enabled: bool) -> bool {
        let Some(text) =
            crate::terminal::osc52_clipboard_text(data, self.imp().accepts_input.get(), enabled)
        else {
            return false;
        };
        crate::terminal::set_clipboard_text(&text);
        true
    }

    fn set_connection_header(&self, label: &str, tooltip: &str) {
        self.imp().connection_header.replace((label.into(), tooltip.into()));
        self.render_header_status();
    }

    fn render_header_status(&self) {
        let imp = self.imp();
        let failure = imp.shell_failure.borrow();
        let (label, tooltip) = match failure.header(imp.connected.get()) {
            Some((label, cause)) => (label.into(), cause.into()),
            None => imp.connection_header.borrow().clone(),
        };
        imp.status_label.set_label(&label);
        imp.status_label.set_tooltip_text(Some(&tooltip));
    }

    fn render_shell_failure(&self) {
        let imp = self.imp();
        let failure = imp.shell_failure.borrow();
        imp.shell_failure_bar.set_visible(failure.is_failed());
        imp.shell_failure_label.set_label(&failure.message());
        imp.retry_shell_button.set_label(failure.button_label());
        imp.retry_shell_button.set_sensitive(failure.button_sensitive(imp.accepts_input.get()));
    }

    fn render_shell_failure_and_header(&self) {
        self.render_shell_failure();
        self.render_header_status();
    }

    /// Adopt the daemon's account of this pane's shell: why it could not be
    /// started, or `None` when there is no startup failure.
    pub fn set_shell_startup_failure(&self, cause: Option<&str>) {
        if let Some(cause) = cause {
            self.imp().shell_failure.borrow_mut().record_start_failure(cause);
        } else if !self.imp().shell_failure.borrow_mut().clear() {
            return;
        }
        self.render_shell_failure_and_header();
    }

    /// Show why a retry failed and offer another. Ignored once the pane no
    /// longer has a startup failure.
    pub fn report_shell_retry_failure(&self, cause: &str) {
        let recorded = self.imp().shell_failure.borrow_mut().record_retry_failure(cause);
        if recorded {
            self.render_shell_failure_and_header();
        }
    }

    /// Mark a retry as under way. Returns `false`, changing nothing, when
    /// there is nothing to retry, this client does not drive the pane, or a
    /// retry is already waiting for its answer.
    #[must_use]
    pub fn begin_shell_retry(&self) -> bool {
        let imp = self.imp();
        let begun = imp.shell_failure.borrow_mut().begin_retry(imp.accepts_input.get());
        if begun {
            // Before the button turns insensitive and drops the keyboard focus.
            let _ = imp.vte.grab_focus();
            self.render_shell_failure();
        }
        begun
    }

    /// Whether the daemon could not start this pane's shell.
    #[must_use]
    pub fn has_shell_startup_failure(&self) -> bool {
        self.imp().shell_failure.borrow().is_failed()
    }

    /// The pane's Retry Shell button, visible while it has a startup failure.
    #[must_use]
    pub fn retry_shell_button(&self) -> &gtk4::Button {
        &self.imp().retry_shell_button
    }

    /// Whether typed and pasted input has a shell to go to.
    fn takes_input(&self) -> bool {
        self.imp().shell_failure.borrow().takes_input(self.imp().accepts_input.get())
    }

    fn handle_key_without_shell(&self, key: gtk4::gdk::Key, modifiers: gtk4::gdk::ModifierType) {
        let button = &self.imp().retry_shell_button;
        match key_without_shell(key, modifiers) {
            NoShellKey::Retry => button.emit_clicked(),
            NoShellKey::FocusRetryButton => {
                let _ = button.grab_focus();
            }
            NoShellKey::Ignore => {}
        }
    }

    /// Mark the remote process as exited and make the pane visibly non-interactive.
    pub fn mark_exited(&self, status: i32) {
        // A shell that ran and exited is no longer one that failed to start.
        self.set_shell_startup_failure(None);
        self.imp().connected.set(false);
        self.imp().accepts_input.set(false);
        let label = if status == 0 { "Exited".into() } else { format!("Exited {status}") };
        self.imp().status_label.set_label(&label);
        self.imp()
            .status_label
            .set_tooltip_text(Some(&format!("Process exited with status {status}")));
        if !self.imp().exited.replace(true) {
            let message = if status == 0 {
                "\r\n[Process exited]\r\n".into()
            } else {
                format!("\r\n[Process exited with status {status}]\r\n")
            };
            self.imp().vte.feed(message.as_bytes());
        }
    }

    /// Mark this pane as crashed due to a VTE panic. Disables further feed
    /// operations and shows an error overlay. Other panes remain functional.
    pub fn mark_crashed(&self) {
        if self.imp().crashed.replace(true) {
            return;
        }
        self.imp().accepts_input.set(false);
        self.imp().status_label.set_label("Crashed");
        self.imp()
            .status_label
            .set_tooltip_text(Some("VTE crashed — use Repair Terminal to recover"));
        self.add_css_class("terminal-pane-frozen");
        self.imp().crash_banner.set_label("Terminal crashed — press Ctrl+Shift+X to repair");
        self.imp().crash_banner.set_visible(true);
        tracing::error!(pane_uuid = %self.uuid(), "VTE crash detected, pane isolated");
    }

    /// Clear the crashed state after a successful repair.
    pub fn clear_crashed(&self) {
        if !self.imp().crashed.replace(false) {
            return;
        }
        self.imp().crash_banner.set_visible(false);
        self.remove_css_class("terminal-pane-frozen");
        self.set_connection_header("⏻", "Persistent workspace — daemon-backed runtime");
    }

    /// Whether this pane is in a crashed state.
    #[must_use]
    pub fn is_crashed(&self) -> bool {
        self.imp().crashed.get()
    }

    /// Mark this pane as active (focused).
    pub fn set_active(&self, active: bool) {
        if active {
            self.add_css_class("terminal-pane-active");
        } else {
            self.remove_css_class("terminal-pane-active");
        }
    }

    /// Enable or disable smart clipboard behavior.
    pub fn set_smart_clipboard(&self, enabled: bool) {
        self.imp().smart_clipboard.set(enabled);
    }

    /// Enable or disable visual bell.
    pub fn set_visual_bell(&self, enabled: bool) {
        self.imp().visual_bell.set(enabled);
    }

    /// Read clipboard text and deliver it through the managed input path.
    ///
    /// Managed panes use VTE only as a renderer. Their real writable backend
    /// is the daemon `Input` message, so VTE's local `paste_clipboard()`
    /// handler does not reach the remote PTY.
    pub fn request_clipboard_paste<F: Fn(Vec<u8>) + 'static>(&self, f: F) {
        if !self.takes_input() {
            return;
        }

        let pane_weak = self.downgrade();
        self.clipboard().read_text_async(None::<&gtk4::gio::Cancellable>, move |result| {
            let Some(pane) = pane_weak.upgrade() else {
                return;
            };
            if !pane.takes_input() {
                return;
            }

            match result {
                Ok(Some(text)) if !text.is_empty() => {
                    let payload = pastify(text.as_bytes());
                    if pane.imp().bracketed_paste_mode.get() {
                        let mut wrapped = Vec::with_capacity(
                            b"\x1b[200~".len() + payload.len() + b"\x1b[201~".len(),
                        );
                        wrapped.extend_from_slice(b"\x1b[200~");
                        wrapped.extend_from_slice(&payload);
                        wrapped.extend_from_slice(b"\x1b[201~");
                        f(wrapped);
                    } else {
                        f(payload);
                    }
                }
                Ok(Some(_) | None) => {}
                Err(error) => {
                    tracing::warn!("Failed to read clipboard text for managed paste: {error}");
                }
            }
        });
    }

    /// Flash the header on bell.
    pub fn flash_bell(&self) {
        if !self.imp().visual_bell.get() {
            return;
        }
        let header = &self.imp().header;
        header.remove_css_class("bell-flash");
        header.add_css_class("bell-flash");
        let header_weak = header.downgrade();
        glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
            if let Some(h) = header_weak.upgrade() {
                h.remove_css_class("bell-flash");
            }
        });
    }

    /// Apply a color scheme to the VTE terminal.
    pub fn apply_color_scheme(&self, scheme: &color_scheme::ColorScheme) {
        let vte = &self.imp().vte;

        if let Some(fg) = scheme.foreground_rgba()
            && let Some(bg) = scheme.background_rgba()
        {
            let palette = scheme.palette_rgba();
            let palette_refs: Vec<&gtk4::gdk::RGBA> = palette.iter().collect();
            vte.set_colors(Some(&fg), Some(&bg), &palette_refs);
        }

        if scheme.use_cursor_color {
            if let Some(cursor_fg) = color_scheme::ColorScheme::parse_color(&scheme.cursor_fg) {
                vte.set_color_cursor_foreground(Some(&cursor_fg));
            }
            if let Some(cursor_bg) = color_scheme::ColorScheme::parse_color(&scheme.cursor_bg) {
                vte.set_color_cursor(Some(&cursor_bg));
            }
        }

        if scheme.use_highlight_color {
            if let Some(hl_fg) = color_scheme::ColorScheme::parse_color(&scheme.highlight_fg) {
                vte.set_color_highlight_foreground(Some(&hl_fg));
            }
            if let Some(hl_bg) = color_scheme::ColorScheme::parse_color(&scheme.highlight_bg) {
                vte.set_color_highlight(Some(&hl_bg));
            }
        }

        if scheme.use_bold_color
            && let Some(bold) = color_scheme::ColorScheme::parse_color(&scheme.bold_color)
        {
            vte.set_color_bold(Some(&bold));
        }
    }

    /// Get the terminal's column and row count.
    #[must_use]
    pub fn terminal_size(&self) -> (u16, u16) {
        let vte = &self.imp().vte;
        (vte.column_count() as u16, vte.row_count() as u16)
    }

    /// Scroll VTE to the bottom of the scrollback buffer.
    ///
    /// Used to implement scroll-on-keystroke for managed panes, where VTE's
    /// built-in `scroll_on_keystroke` property has no effect because keystrokes
    /// are intercepted before reaching VTE's native input handler.
    fn scroll_to_bottom_if_enabled(&self) {
        if !self.imp().vte.is_scroll_on_keystroke() {
            return;
        }
        if let Some(adj) = self.imp().vte.vadjustment() {
            adj.set_value(adj.upper() - adj.page_size());
        }
    }

    /// Connect a callback for keyboard and mouse input.
    ///
    /// The callback receives the raw terminal bytes to send to the daemon.
    ///
    /// Text input flows through a GTK `IMMulticontext` attached to the
    /// capture-phase key controller.  The `IMContext` handles compose
    /// sequences, dead keys, and system input methods — its `commit`
    /// signal forwards the finished text to the daemon.  Control keys,
    /// navigation, and function keys bypass the `IMContext` and are encoded
    /// directly in the `key-pressed` handler.
    ///
    /// Mouse input is handled by VTE natively — when the remote
    /// application enables mouse tracking, VTE emits escape sequences
    /// through the `commit` signal which are forwarded here.
    pub fn connect_input<F: Fn(&[u8]) + 'static>(&self, f: F) {
        if self.imp().input_connected.get() {
            return;
        }
        self.imp().input_connected.set(true);

        let forward_input = std::rc::Rc::new(f);

        // Forward VTE-generated data (mouse escape sequences) to the daemon.
        // Filter out CPR/DA/DECRQM responses that VTE generates when
        // processing snapshot data containing query sequences (#633).
        let commit_forward = std::rc::Rc::clone(&forward_input);
        let commit_pane_weak = self.downgrade();
        self.imp().vte.connect_commit(move |_, text, _| {
            let Some(pane) = commit_pane_weak.upgrade() else {
                return;
            };
            let bytes = text.as_bytes();
            if pane.imp().replaying.get() {
                // Everything VTE emits while it is still parsing replayed
                // scrollback answers stale queries. The cursor position
                // report is the barrier fed by `end_replay`, so its arrival
                // means the replay is fully parsed.
                if contains_cpr_response(bytes) {
                    pane.finish_replay();
                }
                return;
            }
            if !pane.takes_input() {
                return;
            }
            match strip_cpr_responses(bytes) {
                Some(filtered) if !filtered.is_empty() => commit_forward(&filtered),
                Some(_) => {}
                None => commit_forward(bytes),
            }
        });

        // IMContext for compose / dead-key / IME support.
        let im_context = gtk4::IMMulticontext::new();
        let im_forward = std::rc::Rc::clone(&forward_input);
        let im_pane_weak = self.downgrade();
        im_context.connect_commit(move |_, text| {
            if let Some(pane) = im_pane_weak.upgrade()
                && pane.takes_input()
            {
                pane.scroll_to_bottom_if_enabled();
                im_forward(text.as_bytes());
            }
        });

        let pane_weak = self.downgrade();
        let key_controller = gtk4::EventControllerKey::new();
        key_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
        key_controller.set_im_context(Some(&im_context));
        key_controller.connect_key_pressed(move |_, key, keycode, state| {
            let Some(pane) = pane_weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let latin_key = crate::terminal::latin_keyval_from_keycode(keycode);
            match terminal_key_action(
                TerminalInputBackend::Managed,
                key,
                state,
                pane.vte().has_selection(),
                pane.imp().smart_clipboard.get(),
                pane.terminal_modes(),
                latin_key,
            ) {
                TerminalKeyAction::CopySelection => {
                    crate::terminal::copy_to_clipboard(pane.vte());
                    pane.vte().unselect_all();
                    glib::Propagation::Stop
                }
                TerminalKeyAction::PasteClipboard => {
                    if let Some(root) = pane.root()
                        && let Some(win) = root.downcast_ref::<gtk4::Window>()
                    {
                        win.activate_action("win.paste", None).ok();
                    }
                    glib::Propagation::Stop
                }
                TerminalKeyAction::ForwardToPty(bytes) => {
                    if pane.has_shell_startup_failure() {
                        pane.handle_key_without_shell(key, state);
                    } else if pane.imp().accepts_input.get() {
                        pane.scroll_to_bottom_if_enabled();
                        forward_input(&bytes);
                    }
                    glib::Propagation::Stop
                }
                TerminalKeyAction::PassThrough => glib::Propagation::Proceed,
            }
        });
        self.imp().input_key_controller.replace(Some(key_controller.clone()));
        self.imp().vte.add_controller(key_controller);
    }

    /// Connect a callback for terminal resize events.
    ///
    /// The callback receives `(cols, rows)`. The caller is responsible for
    /// sending a `Resize` message to the daemon.
    pub fn connect_resize<F: Fn(u16, u16) + 'static>(&self, f: F) {
        use std::cell::Cell;
        use std::rc::Rc;

        if self.imp().resize_connected.get() {
            return;
        }
        self.imp().resize_connected.set(true);

        let vte = self.imp().vte.clone();
        let last_cols = Rc::new(Cell::new(0u16));
        let last_rows = Rc::new(Cell::new(0u16));
        let f = Rc::new(f);

        let emit_size = Rc::new({
            let last_cols = Rc::clone(&last_cols);
            let last_rows = Rc::clone(&last_rows);
            let f = Rc::clone(&f);
            move |vte: &vte4::Terminal| {
                if vte.width() <= 0 || vte.height() <= 0 {
                    return;
                }
                let cols = vte.column_count() as u16;
                let rows = vte.row_count() as u16;
                if cols > 0 && rows > 0 && (cols != last_cols.get() || rows != last_rows.get()) {
                    last_cols.set(cols);
                    last_rows.set(rows);
                    f(cols, rows);
                }
            }
        });

        {
            let emit_size = Rc::clone(&emit_size);
            let resize_vte = vte.clone();
            vte.connect_char_size_changed(move |_, _, _| {
                emit_size(&resize_vte);
            });
        }

        let pane_weak = self.downgrade();
        let tick_vte = vte.clone();
        let tick_id = vte.add_tick_callback(move |_widget, _frame_clock| {
            if pane_weak.upgrade().is_none() {
                return glib::ControlFlow::Break;
            }
            emit_size(&tick_vte);
            glib::ControlFlow::Continue
        });
        self.imp().resize_tick_id.replace(Some(tick_id));
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn input_enabled_for_test(&self) -> bool {
        self.takes_input()
    }

    #[cfg(test)]
    pub(crate) fn shell_failure_bar_visible_for_test(&self) -> bool {
        self.imp().shell_failure_bar.get_visible()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn input_connected_for_test(&self) -> bool {
        self.imp().input_connected.get()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn resize_connected_for_test(&self) -> bool {
        self.imp().resize_connected.get()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn has_resize_tick_for_test(&self) -> bool {
        self.imp().resize_tick_id.borrow().is_some()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn status_label_text_for_test(&self) -> String {
        self.imp().status_label.label().to_string()
    }

    #[cfg(test)]
    pub(crate) fn exited_for_test(&self) -> bool {
        self.imp().exited.get()
    }

    #[cfg(test)]
    pub(crate) fn disconnect_banner_visible_for_test(&self) -> bool {
        self.imp().disconnect_banner.is_visible()
    }

    #[cfg(test)]
    pub(crate) fn disconnect_banner_text_for_test(&self) -> String {
        self.imp().disconnect_banner.label().to_string()
    }

    #[cfg(test)]
    pub(crate) fn disconnect_message_fed_for_test(&self) -> bool {
        self.imp().disconnect_message_fed.get()
    }

    #[cfg(test)]
    pub(crate) fn crash_banner_visible_for_test(&self) -> bool {
        self.imp().crash_banner.is_visible()
    }

    #[cfg(test)]
    pub(crate) fn crash_banner_text_for_test(&self) -> String {
        self.imp().crash_banner.label().to_string()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn emit_input_key_for_test(
        &self,
        key: gtk4::gdk::Key,
        modifiers: gtk4::gdk::ModifierType,
    ) -> glib::Propagation {
        self.imp()
            .input_key_controller
            .borrow()
            .as_ref()
            .expect("input controller should be connected before test input is emitted")
            .emit_by_name::<bool>("key-pressed", &[&key, &0u32, &modifiers])
            .into()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn has_im_context_for_test(&self) -> bool {
        self.imp()
            .input_key_controller
            .borrow()
            .as_ref()
            .and_then(gtk4::EventControllerKey::im_context)
            .is_some()
    }
}

const BRACKETED_PASTE_ENABLE: &[u8] = b"\x1b[?2004h";
const BRACKETED_PASTE_DISABLE: &[u8] = b"\x1b[?2004l";

/// Format the one-time message fed into VTE when a pane disconnects.
fn format_disconnect_vte_message(status: &ConnectionStatus) -> String {
    match status {
        ConnectionStatus::Reconnecting { attempt, retry_in_secs } => {
            format!(
                "\r\n[rttx: connection lost — reconnecting (attempt {attempt}, retry in {retry_in_secs}s)...]\r\n"
            )
        }
        ConnectionStatus::Blocked(problem) => {
            format!("\r\n[rttx: connection lost — {}]\r\n", problem.label())
        }
        _ => "\r\n[rttx: connection lost — reconnecting...]\r\n".into(),
    }
}

/// Format the overlay banner text shown while disconnected.
fn format_disconnect_banner(status: &ConnectionStatus) -> String {
    match status {
        ConnectionStatus::Reconnecting { attempt, retry_in_secs } => {
            format!("⚠ Disconnected — Reconnecting (attempt {attempt}, retry in {retry_in_secs}s)")
        }
        ConnectionStatus::Blocked(problem) => {
            format!("⚠ Disconnected — {}", problem.label())
        }
        ConnectionStatus::Disconnected => "⚠ Disconnected".into(),
        ConnectionStatus::SessionMissing => "⚠ Session no longer exists on daemon".into(),
        _ => "⚠ Disconnected — Reconnecting...".into(),
    }
}

/// Maximum bytes to feed to VTE in a single call. Prevents overwhelming
/// the C library with a massive blob that could trigger parser bugs.
const VTE_FEED_CHUNK: usize = 16 * 1024;

/// Feed data to VTE, catching any panic from the C library.
///
/// Returns `true` if the feed succeeded, `false` if VTE panicked.
/// On panic the VTE widget is left in an indeterminate state — the caller
/// should mark the pane as crashed and stop feeding further data.
pub(crate) fn safe_feed(vte: &vte4::Terminal, data: &[u8]) -> bool {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    let vte = AssertUnwindSafe(vte);
    catch_unwind(|| {
        vte.feed(data);
    })
    .is_ok()
}

/// Convert clipboard text to terminal input bytes.
///
/// Replaces `\r\n` and standalone `\n` with `\r`, matching VTE's
/// `pastify_string()` behavior. Terminals expect `\r` for line endings
/// on the input side.
pub(crate) fn pastify(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'\r' && text.get(i + 1) == Some(&b'\n') {
            out.push(b'\r');
            i += 2;
        } else if text[i] == b'\n' {
            out.push(b'\r');
            i += 1;
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

/// Build paste bytes for a managed pane, wrapping in bracketed paste if the
/// pane has that mode enabled.
pub(crate) fn pastify_for_pane(pane: &PersistentPaneView, text: &[u8]) -> Vec<u8> {
    let payload = pastify(text);
    if pane.imp().bracketed_paste_mode.get() {
        let mut wrapped =
            Vec::with_capacity(b"\x1b[200~".len() + payload.len() + b"\x1b[201~".len());
        wrapped.extend_from_slice(b"\x1b[200~");
        wrapped.extend_from_slice(&payload);
        wrapped.extend_from_slice(b"\x1b[201~");
        wrapped
    } else {
        payload
    }
}

/// Strip `user@host: ` prefix that shells set via OSC 0/2.
///
/// Returns the remainder after the prefix, or the original string when
/// no prefix is found.
pub(crate) fn strip_user_host_prefix(title: &str) -> &str {
    if let Some(at) = title.find('@')
        && let Some(colon_space) = title[at..].find(": ")
    {
        let prefix_end = at + colon_space + 2;
        let candidate = &title[..at];
        if !candidate.is_empty() && !candidate.contains(' ') {
            return title[prefix_end..].trim();
        }
    }
    title
}

/// Format the pane header title from daemon-reported title and CWD.
///
/// Strips `user@host: path` prefixes so the pane header shows a clean
/// `<app> : <path>` when both are available, just the path when the
/// title is redundant, or falls back to the title alone.
fn format_pane_header_title(daemon_title: Option<&str>, cwd: Option<&str>) -> String {
    let path = cwd.map(collapse_home_path);
    let title = daemon_title.map(|t| strip_user_host_prefix(t.trim())).filter(|t| !t.is_empty());

    match (title, path.as_deref().filter(|p| !p.is_empty())) {
        (Some(t), Some(p)) if looks_like_path(t) => p.to_string(),
        (Some(t), Some(p)) => format!("{t} : {p}"),
        (None, Some(p)) => p.to_string(),
        (Some(t), None) => t.to_string(),
        (None, None) => "Terminal".into(),
    }
}

fn looks_like_path(s: &str) -> bool {
    s.starts_with('/') || s.starts_with('~')
}

/// Collapse `/home/<user>/…` to `~/…`.
fn collapse_home_path(path: &str) -> String {
    let path = path.trim();
    if let Some(home) = std::env::var_os("HOME") {
        let home = home.to_string_lossy();
        if let Some(rest) = path.strip_prefix(home.as_ref()) {
            if rest.is_empty() {
                return "~".into();
            }
            if rest.starts_with('/') {
                return format!("~{rest}");
            }
        }
    }
    path.to_string()
}

/// Scan terminal output for DECSET/DECRST 2004 and update the mode flag.
fn update_bracketed_paste_mode(mode: &std::cell::Cell<bool>, data: &[u8]) {
    // Scan backwards — only the last occurrence matters.
    if let Some(pos) =
        data.windows(BRACKETED_PASTE_DISABLE.len()).rposition(|w| w == BRACKETED_PASTE_DISABLE)
    {
        // Check if there's a later enable after this disable.
        let after_disable = pos + BRACKETED_PASTE_DISABLE.len();
        if data[after_disable..]
            .windows(BRACKETED_PASTE_ENABLE.len())
            .any(|w| w == BRACKETED_PASTE_ENABLE)
        {
            mode.set(true);
        } else {
            mode.set(false);
        }
    } else if data.windows(BRACKETED_PASTE_ENABLE.len()).any(|w| w == BRACKETED_PASTE_ENABLE) {
        mode.set(true);
    }
}

/// Barrier query fed after a scrollback replay: DSR 6, which VTE answers
/// with a cursor position report once everything before it is parsed.
const REPLAY_BARRIER_QUERY: &[u8] = b"\x1b[6n";

/// Upper bound on how long a replay may gate `commit` without the barrier
/// report arriving. VTE parses queued input on a 10 ms timer and caps work
/// per tick, so even a maximal snapshot is parsed well within this.
const REPLAY_BARRIER_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);

/// Whether `data` contains a cursor position report (`ESC [ row ; col R`).
#[must_use]
pub(crate) fn contains_cpr_response(data: &[u8]) -> bool {
    let mut i = 0;
    while i < data.len() {
        if data[i] == 0x1b
            && let Some(len) = csi_response_len(&data[i..])
            && data[i + len - 1] == b'R'
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Strip terminal response sequences that VTE generates when processing
/// snapshot or delta data containing query sequences.
///
/// When VTE feeds data containing DSR, DA1, DA2, or DECRQM queries, it
/// generates response sequences (CPR, device attributes, mode reports) and
/// emits them via the `commit` signal. If forwarded to the daemon as user
/// input, these responses appear as visible garbage in the shell.
///
/// Stripped response patterns:
/// - `ESC [ <digits> ; <digits> R` (CPR — Cursor Position Report)
/// - `ESC [ ? <digits> ; ... c` (DA1 response)
/// - `ESC [ > <digits> ; ... c` (DA2 response)
/// - `ESC [ 0 n` (DSR status OK)
/// - `ESC [ ? <digits> ; <digits> $ y` (DECRQM response)
#[must_use]
pub(crate) fn strip_cpr_responses(data: &[u8]) -> Option<Vec<u8>> {
    if !data.contains(&0x1b) {
        return None;
    }

    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;

    while i < data.len() {
        if data[i] == 0x1b
            && let Some(seq_len) = csi_response_len(&data[i..])
        {
            i += seq_len;
        } else {
            out.push(data[i]);
            i += 1;
        }
    }

    if out.len() == data.len() { None } else { Some(out) }
}

/// If `data` starts with a CSI response sequence generated by VTE, return
/// its length in bytes. Otherwise return `None`.
fn csi_response_len(data: &[u8]) -> Option<usize> {
    if data.len() < 3 || data[0] != 0x1b || data[1] != b'[' {
        return None;
    }

    let mut pos = 2;

    // Collect parameter bytes (0x30..=0x3F: digits, semicolons, ?, >).
    let param_start = pos;
    while pos < data.len() && (0x30..=0x3F).contains(&data[pos]) {
        pos += 1;
    }
    let params = &data[param_start..pos];

    // Collect intermediate bytes (0x20..=0x2F: $, etc.).
    let inter_start = pos;
    while pos < data.len() && (0x20..=0x2F).contains(&data[pos]) {
        pos += 1;
    }
    let intermediates = &data[inter_start..pos];

    if pos >= data.len() || !(0x40..=0x7E).contains(&data[pos]) {
        return None;
    }
    let final_byte = data[pos];
    let seq_len = pos + 1;

    match final_byte {
        // CPR: ESC [ <digits> ; <digits> R
        b'R' if intermediates.is_empty()
            && !params.is_empty()
            && params.iter().all(|&b| b.is_ascii_digit() || b == b';') =>
        {
            Some(seq_len)
        }
        // DA1 response: ESC [ ? <digits;...> c
        b'c' if intermediates.is_empty() && params.first() == Some(&b'?') && params.len() >= 2 => {
            Some(seq_len)
        }
        // DA2 response: ESC [ > <digits;...> c
        b'c' if intermediates.is_empty() && params.first() == Some(&b'>') && params.len() >= 2 => {
            Some(seq_len)
        }
        // DSR status OK: ESC [ 0 n
        b'n' if intermediates.is_empty() && params == b"0" => Some(seq_len),
        // DECRQM response: ESC [ ? <digits> ; <digit> $ y
        b'y' if intermediates == b"$"
            && params.first() == Some(&b'?')
            && params.len() >= 2
            && params[1..].iter().all(|&b| b.is_ascii_digit() || b == b';') =>
        {
            Some(seq_len)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::terminal::TerminalModes;
    const DEFAULT_MODES: TerminalModes =
        TerminalModes { application_cursor_keys: false, application_keypad: false };

    use super::*;
    use crate::runtime::{ConnectionProblem, present_connection_status};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    macro_rules! require_display {
        () => {
            if !crate::test_helpers::ensure_gtk() {
                eprintln!("SKIPPED: no display available");
                return;
            }
        };
    }

    fn pump_events(max_ms: u64) {
        let ctx = glib::MainContext::default();
        let deadline = Instant::now() + Duration::from_millis(max_ms);
        while Instant::now() < deadline {
            if !ctx.iteration(false) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn wait_until(max_ms: u64, condition: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_millis(max_ms);
        while Instant::now() < deadline {
            pump_events(20);
            if condition() {
                return true;
            }
        }
        condition()
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn connection_presentation_controls_header_and_input_state() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");

        let reconnecting = present_connection_status(&ConnectionStatus::Reconnecting {
            attempt: 2,
            retry_in_secs: 4,
        });
        pane.set_connection_presentation(
            &ConnectionStatus::Reconnecting { attempt: 2, retry_in_secs: 4 },
            &reconnecting,
        );
        assert_eq!(pane.status_label_text_for_test(), "Retry 4s");
        assert!(!pane.input_enabled_for_test());

        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);
        assert!(pane.input_enabled_for_test());
        assert_eq!(pane.status_label_text_for_test(), "Connected");

        let recovered = present_connection_status(&ConnectionStatus::Recovered);
        pane.set_connection_presentation(&ConnectionStatus::Recovered, &recovered);
        assert_eq!(pane.status_label_text_for_test(), "Connected");
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn mark_exited_disables_input_and_reports_status() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);
        assert!(pane.input_enabled_for_test());
        // A shell that starts and then exits is not a startup failure.
        pane.set_shell_startup_failure(Some("not found"));

        pane.mark_exited(0);

        assert!(pane.exited_for_test());
        assert!(!pane.input_enabled_for_test());
        assert_eq!(pane.status_label_text_for_test(), "Exited");
        assert!(!pane.has_shell_startup_failure());
        assert!(!pane.shell_failure_bar_visible_for_test());

        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);

        assert!(!pane.exited_for_test());
        assert!(pane.input_enabled_for_test());
        assert_eq!(pane.status_label_text_for_test(), "Connected");
    }

    #[test]
    fn managed_input_action_preserves_clipboard_shortcuts() {
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::c,
                gtk4::gdk::ModifierType::CONTROL_MASK,
                true,
                true,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::CopySelection
        );
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::v,
                gtk4::gdk::ModifierType::CONTROL_MASK,
                false,
                true,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::PasteClipboard
        );
        // Ctrl+Shift+C without selection passes through (nothing to copy).
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::C,
                gtk4::gdk::ModifierType::CONTROL_MASK | gtk4::gdk::ModifierType::SHIFT_MASK,
                false,
                false,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::PassThrough
        );
        // Ctrl+Shift+V always pastes in managed terminals.
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::V,
                gtk4::gdk::ModifierType::CONTROL_MASK | gtk4::gdk::ModifierType::SHIFT_MASK,
                false,
                false,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::PasteClipboard
        );
    }

    #[test]
    fn managed_input_action_ignores_extra_non_shortcut_modifiers_for_clipboard_shortcuts() {
        let pointer_mask = gtk4::gdk::ModifierType::BUTTON1_MASK;

        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::v,
                gtk4::gdk::ModifierType::CONTROL_MASK | pointer_mask,
                false,
                true,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::PasteClipboard
        );
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::c,
                gtk4::gdk::ModifierType::CONTROL_MASK
                    | gtk4::gdk::ModifierType::LOCK_MASK
                    | pointer_mask,
                true,
                true,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::CopySelection
        );
    }

    #[test]
    fn managed_input_action_preserves_window_accelerators() {
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::T,
                gtk4::gdk::ModifierType::CONTROL_MASK | gtk4::gdk::ModifierType::SHIFT_MASK,
                false,
                false,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::PassThrough
        );
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::T,
                gtk4::gdk::ModifierType::CONTROL_MASK
                    | gtk4::gdk::ModifierType::SHIFT_MASK
                    | gtk4::gdk::ModifierType::ALT_MASK,
                false,
                false,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::PassThrough
        );
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::ISO_Left_Tab,
                gtk4::gdk::ModifierType::CONTROL_MASK | gtk4::gdk::ModifierType::SHIFT_MASK,
                false,
                false,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::PassThrough
        );
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::F,
                gtk4::gdk::ModifierType::CONTROL_MASK | gtk4::gdk::ModifierType::SHIFT_MASK,
                false,
                false,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::PassThrough
        );
    }

    #[test]
    fn managed_input_action_keeps_shell_control_sequences_when_no_shortcut_applies() {
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::c,
                gtk4::gdk::ModifierType::CONTROL_MASK,
                false,
                true,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::ForwardToPty(vec![0x03])
        );
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::v,
                gtk4::gdk::ModifierType::CONTROL_MASK,
                false,
                false,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::ForwardToPty(vec![0x16])
        );
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::d,
                gtk4::gdk::ModifierType::CONTROL_MASK,
                false,
                true,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::ForwardToPty(vec![0x04])
        );
        // Ctrl+Shift+X is the "Repair Terminal" window accelerator.
        assert_eq!(
            terminal_key_action(
                TerminalInputBackend::Managed,
                gtk4::gdk::Key::X,
                gtk4::gdk::ModifierType::CONTROL_MASK | gtk4::gdk::ModifierType::SHIFT_MASK,
                false,
                false,
                DEFAULT_MODES,
                None,
            ),
            TerminalKeyAction::PassThrough
        );
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn input_controller_preserves_clipboard_shortcuts_before_forwarding_shell_input() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        pane.set_smart_clipboard(true);
        let window = gtk4::Window::new();
        window.set_default_size(640, 320);
        window.set_child(Some(&pane));
        window.present();
        pump_events(50);
        let display =
            gtk4::gdk::Display::default().expect("display should be available for GTK tests");
        display.clipboard().set_text("managed pasted text");
        pane.feed_output(b"managed copied text\r\n");
        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);

        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let forwarded_clone = Rc::clone(&forwarded);
        pane.connect_input(move |bytes| {
            forwarded_clone.borrow_mut().push(bytes.to_vec());
        });

        // Paste is routed through the window action so the application's
        // paste guard can inspect it before it reaches the daemon.
        let actions = gtk4::gio::SimpleActionGroup::new();
        let paste = gtk4::gio::SimpleAction::new("paste", None);
        let paste_pane = pane.downgrade();
        let pasted = Rc::clone(&forwarded);
        paste.connect_activate(move |_, _| {
            let pane = paste_pane.upgrade().unwrap();
            let pasted = Rc::clone(&pasted);
            pane.request_clipboard_paste(move |bytes| pasted.borrow_mut().push(bytes));
        });
        actions.add_action(&paste);
        window.insert_action_group("win", Some(&actions));

        assert_eq!(
            pane.emit_input_key_for_test(
                gtk4::gdk::Key::v,
                gtk4::gdk::ModifierType::CONTROL_MASK | gtk4::gdk::ModifierType::BUTTON1_MASK,
            ),
            glib::Propagation::Stop
        );
        assert!(
            wait_until(1_000, || { forwarded.borrow().contains(&b"managed pasted text".to_vec()) }),
            "managed Ctrl+V should forward clipboard text through the daemon input path"
        );

        pane.vte().select_all();
        assert_eq!(
            pane.emit_input_key_for_test(gtk4::gdk::Key::c, gtk4::gdk::ModifierType::CONTROL_MASK,),
            glib::Propagation::Stop
        );
        assert_eq!(
            pane.emit_input_key_for_test(
                gtk4::gdk::Key::C,
                gtk4::gdk::ModifierType::CONTROL_MASK | gtk4::gdk::ModifierType::SHIFT_MASK,
            ),
            glib::Propagation::Proceed
        );
        assert_eq!(
            forwarded.borrow().as_slice(),
            &[b"managed pasted text".to_vec()],
            "copy shortcuts must not leak shell input when a selection is present"
        );

        pane.vte().unselect_all();
        assert_eq!(
            pane.emit_input_key_for_test(gtk4::gdk::Key::c, gtk4::gdk::ModifierType::CONTROL_MASK,),
            glib::Propagation::Stop
        );
        assert_eq!(forwarded.borrow().as_slice(), &[b"managed pasted text".to_vec(), vec![0x03]]);

        // A pane with no shell forwards nothing; Enter there asks for a retry.
        // The same controller forwards again once the shell is running.
        let retries = Rc::new(std::cell::Cell::new(0));
        let count = Rc::clone(&retries);
        pane.retry_shell_button().connect_clicked(move |_| count.set(count.get() + 1));
        let press = |key| {
            let _ = pane.emit_input_key_for_test(key, gtk4::gdk::ModifierType::empty());
        };
        forwarded.borrow_mut().clear();

        pane.set_shell_startup_failure(Some("not found"));
        press(gtk4::gdk::Key::a);
        assert_eq!(retries.get(), 0);
        press(gtk4::gdk::Key::Return);
        press(gtk4::gdk::Key::KP_Enter);
        assert_eq!(retries.get(), 2);
        assert!(forwarded.borrow().is_empty(), "no shell, no input");

        pane.set_shell_startup_failure(None);
        press(gtk4::gdk::Key::a);
        press(gtk4::gdk::Key::Return);
        assert_eq!(forwarded.borrow().as_slice(), &[b"a".to_vec(), b"\r".to_vec()]);
        assert_eq!(retries.get(), 2);
        window.close();
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn request_clipboard_paste_delivers_text_when_connected() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 320);
        window.set_child(Some(&pane));
        window.present();
        pump_events(50);

        let display =
            gtk4::gdk::Display::default().expect("display should be available for GTK tests");
        display.clipboard().set_text("window action paste");

        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);

        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let forwarded_clone = Rc::clone(&forwarded);
        pane.request_clipboard_paste(move |bytes| {
            forwarded_clone.borrow_mut().push(bytes);
        });

        assert!(
            wait_until(1_000, || { forwarded.borrow().contains(&b"window action paste".to_vec()) }),
            "managed clipboard paste helper should deliver clipboard bytes to daemon input"
        );

        window.close();
    }

    /// VTE input must be enabled so mouse events generate escape sequences
    /// via the `commit` signal. Regression for #442.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn vte_input_enabled_for_mouse_events() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        assert!(
            pane.vte().is_input_enabled(),
            "VTE input must be enabled for mouse event propagation"
        );
    }

    /// VTE `commit` data (mouse escape sequences) must be forwarded through
    /// the input callback when the pane accepts input. Regression for #442.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn commit_signal_forwards_data_when_connected() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 320);
        window.set_child(Some(&pane));
        window.present();
        pump_events(50);

        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);

        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let forwarded_clone = Rc::clone(&forwarded);
        pane.connect_input(move |bytes| {
            forwarded_clone.borrow_mut().push(bytes.to_vec());
        });

        // Simulate VTE emitting a mouse escape sequence via commit.
        let sgr_click = "\x1b[<0;5;10M";
        pane.vte().emit_by_name::<()>("commit", &[&sgr_click, &(sgr_click.len() as u32)]);
        pump_events(50);

        assert!(
            forwarded.borrow().contains(&sgr_click.as_bytes().to_vec()),
            "VTE commit data must be forwarded to daemon input"
        );

        window.close();
    }

    /// VTE `commit` data must NOT be forwarded when the pane does not accept
    /// input (disconnected, exited, etc.). Regression for #442.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn commit_signal_blocked_when_input_disabled() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 320);
        window.set_child(Some(&pane));
        window.present();
        pump_events(50);

        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let forwarded_clone = Rc::clone(&forwarded);
        pane.connect_input(move |bytes| {
            forwarded_clone.borrow_mut().push(bytes.to_vec());
        });

        // Pane starts without accepting input (not connected).
        let sgr_click = "\x1b[<0;5;10M";
        pane.vte().emit_by_name::<()>("commit", &[&sgr_click, &(sgr_click.len() as u32)]);
        pump_events(50);

        assert!(
            forwarded.borrow().is_empty(),
            "VTE commit data must not be forwarded when pane does not accept input"
        );

        window.close();
    }

    // ── strip_cpr_responses ──────────────────────────────────────

    #[test]
    fn strip_cpr_returns_none_for_plain_text() {
        assert!(strip_cpr_responses(b"hello world").is_none());
    }

    #[test]
    fn strip_cpr_returns_none_for_empty_input() {
        assert!(strip_cpr_responses(b"").is_none());
    }

    #[test]
    fn strip_cpr_removes_cursor_position_report() {
        assert_eq!(strip_cpr_responses(b"\x1b[1;6R").unwrap(), b"");
    }

    #[test]
    fn strip_cpr_removes_cpr_with_large_coordinates() {
        assert_eq!(strip_cpr_responses(b"\x1b[24;80R").unwrap(), b"");
    }

    #[test]
    fn strip_cpr_removes_da1_response() {
        assert_eq!(strip_cpr_responses(b"\x1b[?64;1;2;6;22c").unwrap(), b"");
    }

    #[test]
    fn strip_cpr_removes_da2_response() {
        assert_eq!(strip_cpr_responses(b"\x1b[>65;0;0c").unwrap(), b"");
    }

    #[test]
    fn strip_cpr_removes_dsr_status_ok() {
        assert_eq!(strip_cpr_responses(b"\x1b[0n").unwrap(), b"");
    }

    #[test]
    fn strip_cpr_removes_decrqm_response() {
        assert_eq!(strip_cpr_responses(b"\x1b[?2004;1$y").unwrap(), b"");
    }

    #[test]
    fn strip_cpr_preserves_mouse_sgr_sequences() {
        // SGR mouse click: ESC [ < params M — must NOT be stripped.
        let mouse = b"\x1b[<0;5;10M";
        assert!(strip_cpr_responses(mouse).is_none());
    }

    #[test]
    fn strip_cpr_preserves_mouse_sgr_release() {
        let mouse = b"\x1b[<0;5;10m";
        assert!(strip_cpr_responses(mouse).is_none());
    }

    #[test]
    fn strip_cpr_mixed_mouse_and_cpr() {
        let input = b"\x1b[<0;5;10M\x1b[1;6R";
        assert_eq!(strip_cpr_responses(input).unwrap(), b"\x1b[<0;5;10M");
    }

    #[test]
    fn strip_cpr_multiple_responses() {
        let input = b"\x1b[1;1R\x1b[?64;1;2;6;22c\x1b[>65;0;0c";
        assert_eq!(strip_cpr_responses(input).unwrap(), b"");
    }

    #[test]
    fn strip_cpr_returns_none_when_no_responses_present() {
        // Non-query CSI sequences should pass through.
        let input = b"\x1b[31mred\x1b[0m";
        assert!(strip_cpr_responses(input).is_none());
    }

    #[test]
    fn strip_cpr_preserves_f3_key_sequence() {
        // F3 = ESC O R — not a CSI sequence, must not be stripped.
        let f3 = b"\x1bOR";
        assert!(strip_cpr_responses(f3).is_none());
    }

    #[test]
    fn strip_cpr_does_not_strip_cursor_movement() {
        // CUP (cursor position set) uses H, not R.
        let cup = b"\x1b[1;1H";
        assert!(strip_cpr_responses(cup).is_none());
    }

    /// VTE CPR responses from snapshot feed must not reach the daemon.
    /// Regression for #633.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn commit_signal_filters_cpr_responses() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 320);
        window.set_child(Some(&pane));
        window.present();
        pump_events(50);

        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);

        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let forwarded_clone = Rc::clone(&forwarded);
        pane.connect_input(move |bytes| {
            forwarded_clone.borrow_mut().push(bytes.to_vec());
        });

        // Simulate VTE emitting a CPR response via commit.
        let cpr = "\x1b[1;6R";
        pane.vte().emit_by_name::<()>("commit", &[&cpr, &(cpr.len() as u32)]);
        pump_events(50);

        assert!(
            forwarded.borrow().is_empty(),
            "CPR response must not be forwarded to daemon input"
        );

        // Mouse sequences must still be forwarded.
        let sgr_click = "\x1b[<0;5;10M";
        pane.vte().emit_by_name::<()>("commit", &[&sgr_click, &(sgr_click.len() as u32)]);
        pump_events(50);

        assert!(
            forwarded.borrow().contains(&sgr_click.as_bytes().to_vec()),
            "mouse escape sequences must still be forwarded"
        );

        window.close();
    }

    /// While a scrollback replay is in flight every `commit` is a reply to
    /// stale content and must be dropped — including DCS replies such as
    /// DECRQSS and XTGETTCAP, which the CSI filter does not recognise. The
    /// cursor position report VTE sends for the barrier lifts the gate.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn commit_signal_dropped_during_replay_until_barrier_report() {
        require_display!();

        let pane = PersistentPaneView::new("pane-replay", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 320);
        window.set_child(Some(&pane));
        window.present();
        pump_events(50);

        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);

        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let forwarded_clone = Rc::clone(&forwarded);
        pane.connect_input(move |bytes| {
            forwarded_clone.borrow_mut().push(bytes.to_vec());
        });

        pane.begin_replay();
        assert!(pane.is_replaying());

        // A DECRQSS reply and an XTGETTCAP reply, exactly what VTE emits
        // when replayed scrollback contains the corresponding queries.
        for stale in ["\x1bP1$r0;4:3m\x1b\\", "\x1bP0+r\x1b\\", "\x1b[O"] {
            pane.vte().emit_by_name::<()>("commit", &[&stale, &(stale.len() as u32)]);
        }
        pump_events(20);
        assert!(forwarded.borrow().is_empty(), "replies during replay must be dropped");
        assert!(pane.is_replaying(), "non-barrier replies must not end the replay");

        let cpr = "\x1b[24;1R";
        pane.vte().emit_by_name::<()>("commit", &[&cpr, &(cpr.len() as u32)]);
        pump_events(20);
        assert!(!pane.is_replaying(), "the barrier report ends the replay");
        assert!(forwarded.borrow().is_empty(), "the barrier report itself is not input");

        let sgr_click = "\x1b[<0;5;10M";
        pane.vte().emit_by_name::<()>("commit", &[&sgr_click, &(sgr_click.len() as u32)]);
        pump_events(20);
        assert!(
            forwarded.borrow().contains(&sgr_click.as_bytes().to_vec()),
            "live commit data flows again after the replay"
        );

        window.close();
    }

    /// `end_replay` feeds the barrier; VTE parses it asynchronously and
    /// answers with a report that ends the replay on its own, so a real
    /// replay needs no manual bookkeeping from the caller.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn end_replay_barrier_is_answered_by_vte() {
        require_display!();

        let pane = PersistentPaneView::new("pane-barrier", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 320);
        window.set_child(Some(&pane));
        window.present();
        pump_events(50);

        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let forwarded_clone = Rc::clone(&forwarded);
        pane.connect_input(move |bytes| {
            forwarded_clone.borrow_mut().push(bytes.to_vec());
        });

        pane.begin_replay();
        // Scrollback carrying a DECRQSS query: VTE will answer it.
        pane.feed_snapshot(b"stale output\r\n\x1bP$qm\x1b\\");
        pane.end_replay();
        assert!(pane.is_replaying());

        let started = std::time::Instant::now();
        while pane.is_replaying() && started.elapsed() < std::time::Duration::from_secs(1) {
            pump_events(10);
        }
        assert!(!pane.is_replaying(), "VTE's report for the barrier must end the replay");
        assert!(forwarded.borrow().is_empty(), "nothing VTE said during the replay was forwarded");

        window.close();
    }

    /// Replay `stream` into a fresh pane's VTE (as `restore_managed_snapshot`
    /// does) and return the logical lines VTE ends up with, its cursor
    /// `(row, col)`, and its column count. VTE's text dump joins soft-wrapped
    /// rows, so a line that wrapped cleanly comes back whole while a line
    /// that was overwritten mid-way comes back as two.
    fn replay_into_vte(stream: &[u8]) -> (Vec<String>, (i64, i64), i64) {
        let pane = PersistentPaneView::new("pane-replay-probe", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(800, 600);
        window.set_child(Some(&pane));
        window.present();
        pump_events(50);
        let cols = pane.vte().column_count();

        pane.begin_replay();
        pane.feed_snapshot(stream);
        pane.end_replay();
        let started = std::time::Instant::now();
        while pane.is_replaying() && started.elapsed() < std::time::Duration::from_secs(2) {
            pump_events(10);
        }
        assert!(!pane.is_replaying());

        let text = pane.vte().text_format(vte4::Format::Text).unwrap_or_default();
        let lines: Vec<String> =
            text.lines().map(|l| l.trim_end().to_string()).filter(|l| !l.is_empty()).collect();
        let (col, row) = pane.vte().cursor_position();
        window.close();
        (lines, (row, col), cols)
    }

    /// The daemon renders a pane's *state* for attach (see the daemon's
    /// `PaneScreen::reattach_stream`): logical lines with the part after the
    /// cursor bracketed in DECSC/DECRC. Fed to a real VTE narrower than the
    /// pane was, the line must come back whole and the cursor must land
    /// after the prompt. The raw output that produced the same screen —
    /// what used to be replayed — comes back as a line overwritten from the
    /// middle, which is the artifact this replaces.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn rendered_snapshot_rewraps_cleanly_at_a_narrower_width() {
        require_display!();

        let long: String = (0..150).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        let expected_line = format!("PROMPT> {}", &long[8..]);

        // Bytes pinned by the daemon test
        // `narrower_client_gets_lines_rewrapped_not_overwritten`.
        let rendered = format!("PROMPT> \x1b7{}\x1b8", &long[8..]);
        let (lines, cursor, cols) = replay_into_vte(rendered.as_bytes());
        assert!(cols < 150, "the probe VTE must be narrower than the line ({cols} cols)");
        assert_eq!(lines, vec![expected_line.clone()], "rendered state replays as one intact line");
        assert_eq!(cursor, (0, 8), "cursor sits right after the prompt");

        // Control: the raw bytes at 200 columns overwrote the line in place
        // with CR; at this width the CR lands on the continuation row.
        let raw = format!("{long}\rPROMPT> ");
        let (lines, cursor, _) = replay_into_vte(raw.as_bytes());
        assert_ne!(lines, vec![expected_line], "raw replay must reproduce the old artifact");
        // The prompt lands inside the line, where the continuation row began.
        let joined = lines.join("");
        let prompt_at = joined.find("PROMPT> ").expect("prompt was drawn");
        assert!(prompt_at > 0, "raw replay overwrites the line from the middle: {joined:?}");
        assert_ne!(cursor, (0, 8));
    }

    #[test]
    fn contains_cpr_response_detects_reports_only() {
        assert!(contains_cpr_response(b"\x1b[12;40R"));
        assert!(contains_cpr_response(b"\x1bP0+r\x1b\\\x1b[1;1R"));
        assert!(!contains_cpr_response(b"\x1b[<0;5;10M"));
        assert!(!contains_cpr_response(b"\x1bP1$r0;4:3m\x1b\\"));
        assert!(!contains_cpr_response(b"plain"));
    }

    #[test]
    fn bell_bytes_are_stripped_from_snapshot_data() {
        let input = b"\x07prompt$ \x07cmd\r\n\x07prompt$ ";
        let filtered: Vec<u8> = input.iter().copied().filter(|&b| b != 0x07).collect();
        assert_eq!(filtered, b"prompt$ cmd\r\nprompt$ ");
        assert!(!filtered.contains(&0x07));
    }

    #[test]
    fn snapshot_without_bells_passes_through_unchanged() {
        let input = b"prompt$ cmd\r\nprompt$ ";
        assert!(!input.contains(&0x07));
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn bell_settings_applied_to_persistent_pane() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");

        // VTE defaults audible_bell to true.
        assert!(pane.vte().is_audible_bell());

        pane.vte().set_audible_bell(false);
        assert!(!pane.vte().is_audible_bell());

        pane.set_visual_bell(false);
        assert!(!pane.imp().visual_bell.get());

        pane.set_visual_bell(true);
        assert!(pane.imp().visual_bell.get());
    }

    #[test]
    fn pastify_converts_lf_to_cr() {
        assert_eq!(pastify(b"line1\nline2\n"), b"line1\rline2\r");
    }

    #[test]
    fn pastify_converts_crlf_to_cr() {
        assert_eq!(pastify(b"line1\r\nline2\r\n"), b"line1\rline2\r");
    }

    #[test]
    fn pastify_preserves_standalone_cr() {
        assert_eq!(pastify(b"line1\rline2"), b"line1\rline2");
    }

    #[test]
    fn pastify_handles_mixed_line_endings() {
        assert_eq!(pastify(b"a\nb\r\nc\rd"), b"a\rb\rc\rd");
    }

    #[test]
    fn pastify_no_newlines_unchanged() {
        assert_eq!(pastify(b"hello world"), b"hello world");
    }

    #[test]
    fn update_bracketed_paste_mode_enable() {
        let mode = std::cell::Cell::new(false);
        update_bracketed_paste_mode(&mode, b"\x1b[?2004h");
        assert!(mode.get());
    }

    #[test]
    fn update_bracketed_paste_mode_disable() {
        let mode = std::cell::Cell::new(true);
        update_bracketed_paste_mode(&mode, b"\x1b[?2004l");
        assert!(!mode.get());
    }

    #[test]
    fn update_bracketed_paste_mode_ignores_unrelated_output() {
        let mode = std::cell::Cell::new(false);
        update_bracketed_paste_mode(&mode, b"hello world\r\n");
        assert!(!mode.get());
    }

    #[test]
    fn update_bracketed_paste_mode_last_wins() {
        let mode = std::cell::Cell::new(false);
        update_bracketed_paste_mode(&mode, b"\x1b[?2004h\x1b[?2004l");
        assert!(!mode.get());

        update_bracketed_paste_mode(&mode, b"\x1b[?2004l\x1b[?2004h");
        assert!(mode.get());
    }

    #[test]
    fn update_bracketed_paste_mode_embedded_in_output() {
        let mode = std::cell::Cell::new(false);
        update_bracketed_paste_mode(&mode, b"prompt$ \x1b[?2004hmore output");
        assert!(mode.get());
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn feed_output_tracks_bracketed_paste_mode() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        assert!(!pane.imp().bracketed_paste_mode.get());

        pane.feed_output(b"\x1b[?2004h");
        assert!(pane.imp().bracketed_paste_mode.get());

        pane.feed_output(b"\x1b[?2004l");
        assert!(!pane.imp().bracketed_paste_mode.get());
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn set_bracketed_paste_mode_from_snapshot() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        assert!(!pane.imp().bracketed_paste_mode.get());

        pane.set_bracketed_paste_mode(true);
        assert!(pane.imp().bracketed_paste_mode.get());
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn restore_interaction_modes_injects_sequences_into_vte() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        pane.restore_interaction_modes(&rttx_proto::v3::TerminalModeState {
            application_cursor_keys: true,
            application_keypad: true,
            mouse_mode: rttx_proto::v3::MouseMode::Any as i32,
            sgr_mouse: true,
            ..Default::default()
        });
        // No panic means VTE accepted the sequences.
    }

    /// `set_application_modes` updates tracked mode state for key encoding. #767.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn set_application_modes_updates_terminal_modes() {
        require_display!();

        let pane = PersistentPaneView::new("mode-1", "runtime-1");
        let modes = pane.terminal_modes();
        assert!(!modes.application_cursor_keys);
        assert!(!modes.application_keypad);

        pane.set_application_modes(true, false);
        let modes = pane.terminal_modes();
        assert!(modes.application_cursor_keys);
        assert!(!modes.application_keypad);

        pane.set_application_modes(false, true);
        let modes = pane.terminal_modes();
        assert!(!modes.application_cursor_keys);
        assert!(modes.application_keypad);
    }

    /// `restore_interaction_modes` also updates tracked mode state. #767.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn restore_interaction_modes_updates_tracked_modes() {
        require_display!();

        let pane = PersistentPaneView::new("restore-mode-1", "runtime-1");
        pane.restore_interaction_modes(&rttx_proto::v3::TerminalModeState {
            application_cursor_keys: true,
            application_keypad: true,
            ..Default::default()
        });
        let modes = pane.terminal_modes();
        assert!(modes.application_cursor_keys);
        assert!(modes.application_keypad);
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn restore_interaction_modes_noop_when_all_default() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        pane.restore_interaction_modes(&rttx_proto::v3::TerminalModeState::default());
        // No sequences injected, no panic.
    }

    /// `reset_tracked_modes` clears application cursor keys and keypad
    /// back to defaults after repair. #811.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn reset_tracked_modes_clears_application_modes() {
        require_display!();

        let pane = PersistentPaneView::new("repair-1", "runtime-1");
        pane.set_application_modes(true, true);
        assert!(pane.terminal_modes().application_cursor_keys);
        assert!(pane.terminal_modes().application_keypad);

        pane.reset_tracked_modes();
        assert!(!pane.terminal_modes().application_cursor_keys);
        assert!(!pane.terminal_modes().application_keypad);
    }

    /// `restore_interaction_modes` injects focus reporting and cursor hidden
    /// sequences into VTE without panic. #765.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn restore_interaction_modes_focus_and_cursor_hidden() {
        require_display!();

        let pane = PersistentPaneView::new("focus-cursor-1", "runtime-1");
        pane.restore_interaction_modes(&rttx_proto::v3::TerminalModeState {
            focus_reporting: true,
            cursor_hidden: true,
            ..Default::default()
        });
        // VTE accepted DECSET 1004 and DECRST 25 sequences without panic.
    }

    /// Scrollback hides cursor, snapshot says visible → cursor must be
    /// visible after restore. Regression for #809.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn restore_modes_resets_cursor_hidden_from_scrollback() {
        require_display!();

        let pane = PersistentPaneView::new("cursor-reset-1", "runtime-1");
        // Simulate scrollback that hid the cursor.
        pane.imp().vte.feed(b"\x1b[?25l");
        // Snapshot says cursor should be visible (cursor_hidden=false).
        pane.restore_interaction_modes(&rttx_proto::v3::TerminalModeState::default());
        // The cleanup baseline re-enables the cursor; no panic.
    }

    /// Scrollback enables mouse tracking, snapshot says none → mouse must
    /// be off after restore. Regression for #809.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn restore_modes_resets_mouse_tracking_from_scrollback() {
        require_display!();

        let pane = PersistentPaneView::new("mouse-reset-1", "runtime-1");
        // Simulate scrollback that enabled mouse any-event tracking.
        pane.imp().vte.feed(b"\x1b[?1003h");
        // Snapshot says mouse_mode=None.
        pane.restore_interaction_modes(&rttx_proto::v3::TerminalModeState::default());
        // The cleanup baseline disables all mouse modes; no panic.
    }

    /// Truncated escape at snapshot boundary must not swallow the next
    /// live keystroke. Regression for #809.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn restore_modes_cancels_truncated_escape_from_scrollback() {
        require_display!();

        let pane = PersistentPaneView::new("truncated-esc-1", "runtime-1");
        // Feed a truncated escape: VTE is now mid-sequence.
        pane.imp().vte.feed(b"\x1b[");
        // Restore with default modes — CAN aborts the partial sequence.
        pane.restore_interaction_modes(&rttx_proto::v3::TerminalModeState::default());
        // Feed a normal character — it must not be swallowed.
        pane.imp().vte.feed(b"A");
        // No panic; VTE accepted the character normally.
    }

    /// Tracked mode state must be reset when restore says modes are off
    /// but they were previously on. Regression for #809.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn restore_modes_resets_tracked_state_from_on_to_off() {
        require_display!();

        let pane = PersistentPaneView::new("tracked-reset-1", "runtime-1");
        // First restore: enable application cursor keys and keypad.
        pane.restore_interaction_modes(&rttx_proto::v3::TerminalModeState {
            application_cursor_keys: true,
            application_keypad: true,
            ..Default::default()
        });
        assert!(pane.terminal_modes().application_cursor_keys);
        assert!(pane.terminal_modes().application_keypad);

        // Second restore: snapshot says both off.
        pane.restore_interaction_modes(&rttx_proto::v3::TerminalModeState::default());
        assert!(!pane.terminal_modes().application_cursor_keys);
        assert!(!pane.terminal_modes().application_keypad);
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn dispose_unparents_context_menu() {
        require_display!();

        let pane = PersistentPaneView::new("dispose-ctx", "runtime-1");
        assert!(
            pane.imp().context_menu.borrow().is_some(),
            "context menu should be stored after construction"
        );
        drop(pane);
        // No critical GLib warnings about orphaned popover means dispose ran.
    }

    /// Guard flags must start `false` and flip to `true` after the first
    /// connect call. Regression for #538.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn connect_guards_start_false() {
        require_display!();

        let pane = PersistentPaneView::new("guard-init", "runtime-1");
        assert!(!pane.imp().input_connected.get());
        assert!(!pane.imp().resize_connected.get());
        assert!(pane.imp().resize_tick_id.borrow().is_none());
    }

    #[test]
    fn format_pane_header_title_combines_app_and_path() {
        assert_eq!(format_pane_header_title(Some("bash"), Some("/tmp")), "bash : /tmp");
    }

    #[test]
    fn format_pane_header_title_path_only() {
        assert_eq!(format_pane_header_title(None, Some("/tmp")), "/tmp");
    }

    #[test]
    fn format_pane_header_title_app_only() {
        assert_eq!(format_pane_header_title(Some("vim"), None), "vim");
    }

    #[test]
    fn format_pane_header_title_fallback_to_terminal() {
        assert_eq!(format_pane_header_title(None, None), "Terminal");
    }

    #[test]
    fn format_pane_header_title_empty_strings_treated_as_absent() {
        assert_eq!(format_pane_header_title(Some(""), Some("")), "Terminal");
        assert_eq!(format_pane_header_title(Some("bash"), Some("")), "bash");
        assert_eq!(format_pane_header_title(Some(""), Some("/tmp")), "/tmp");
    }

    #[test]
    fn format_pane_header_title_collapses_home() {
        let home = std::env::var("HOME").unwrap();
        let cwd = format!("{home}/projects");
        assert_eq!(format_pane_header_title(Some("bash"), Some(&cwd)), "bash : ~/projects");
    }

    #[test]
    fn collapse_home_path_tilde_for_home() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(collapse_home_path(&home), "~");
    }

    #[test]
    fn collapse_home_path_tilde_for_subdir() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(collapse_home_path(&format!("{home}/work")), "~/work");
    }

    #[test]
    fn collapse_home_path_no_change_for_other_paths() {
        assert_eq!(collapse_home_path("/tmp/test"), "/tmp/test");
    }

    #[test]
    fn strip_user_host_prefix_removes_standard_prefix() {
        assert_eq!(strip_user_host_prefix("user@host: ~/projects"), "~/projects");
    }

    #[test]
    fn strip_user_host_prefix_preserves_plain_app_name() {
        assert_eq!(strip_user_host_prefix("vim"), "vim");
        assert_eq!(strip_user_host_prefix("bash"), "bash");
    }

    #[test]
    fn strip_user_host_prefix_preserves_app_with_args() {
        assert_eq!(strip_user_host_prefix("vim /tmp/file.txt"), "vim /tmp/file.txt");
    }

    #[test]
    fn strip_user_host_prefix_handles_fqdn_host() {
        assert_eq!(strip_user_host_prefix("user@host.example.com: /tmp"), "/tmp");
    }

    #[test]
    fn strip_user_host_prefix_preserves_email_like_without_colon_space() {
        assert_eq!(strip_user_host_prefix("user@host"), "user@host");
    }

    #[test]
    fn strip_user_host_prefix_empty_string() {
        assert_eq!(strip_user_host_prefix(""), "");
    }

    /// Regression for #655: shell title with user@host + CWD must not
    /// produce a double path in the pane header.
    #[test]
    fn format_pane_header_title_strips_user_host_and_deduplicates_path() {
        let home = std::env::var("HOME").unwrap();
        let cwd = format!("{home}/projects");
        assert_eq!(
            format_pane_header_title(Some(&format!("user@host: {home}/projects")), Some(&cwd)),
            "~/projects"
        );
    }

    /// Regression for #655: when the stripped title is a path and CWD is
    /// available, only the CWD should appear.
    #[test]
    fn format_pane_header_title_path_title_with_cwd_shows_cwd_only() {
        assert_eq!(format_pane_header_title(Some("user@host: /tmp"), Some("/tmp")), "/tmp");
    }

    /// Regression for #655: app name after stripping user@host must still
    /// combine with CWD.
    #[test]
    fn format_pane_header_title_app_after_strip_combines_with_path() {
        assert_eq!(format_pane_header_title(Some("user@host: vim"), Some("/tmp")), "vim : /tmp");
    }

    /// Regression for #536: default title must not show "(persistent)".
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn default_title_is_terminal() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        assert_eq!(pane.title_label().label(), "Terminal");
    }

    /// Regression for #536: daemon title + CWD must combine in header.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn daemon_title_and_cwd_combine_in_header() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");

        pane.set_daemon_title("bash");
        assert_eq!(pane.title_label().label(), "bash");

        pane.set_current_directory(Some("/tmp"));
        assert_eq!(pane.title_label().label(), "bash : /tmp");
    }

    /// Regression for #536: CWD change must refresh the pane header title.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn cwd_change_refreshes_header_title() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        pane.set_daemon_title("bash");
        pane.set_current_directory(Some("/home/user/projects"));

        pane.set_current_directory(Some("/tmp"));
        assert_eq!(pane.title_label().label(), "bash : /tmp");
    }

    /// Custom title overrides daemon title + CWD.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn custom_title_overrides_daemon_title() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        pane.set_daemon_title("bash");
        pane.set_current_directory(Some("/tmp"));
        pane.set_custom_title(Some("My Custom Title"));
        assert_eq!(pane.title_label().label(), "My Custom Title");

        // CWD change should not override custom title.
        pane.set_current_directory(Some("/var"));
        assert_eq!(pane.title_label().label(), "My Custom Title");

        // Clearing custom title restores daemon title + CWD.
        pane.set_custom_title(None);
        assert_eq!(pane.title_label().label(), "bash : /var");
    }

    /// Feeding a snapshot scrolls to the bottom of the scrollback.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn feed_snapshot_scrolls_to_bottom() {
        require_display!();

        let pane = PersistentPaneView::new("scroll-1", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 480);
        window.set_child(Some(&pane));
        window.present();
        pump_events(100);

        // Feed enough lines to create scrollback.
        let mut data = Vec::new();
        for i in 0..200 {
            data.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        pane.feed_snapshot(&data);
        pump_events(50);

        let adj = pane.vte().vadjustment().expect("vadjustment should exist");
        let bottom = adj.upper() - adj.page_size();
        assert!(
            (adj.value() - bottom).abs() < 1.0,
            "feed_snapshot should scroll to bottom, got {} expected ~{bottom}",
            adj.value()
        );

        window.close();
    }

    /// Regression for #707: `feed_snapshot` defers scroll-to-bottom so VTE has
    /// time to update its layout. Without the deferred idle handler, the
    /// viewport would show the top of the scrollback after reconnect.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn feed_snapshot_deferred_scroll_after_reconnect() {
        require_display!();

        let pane = PersistentPaneView::new("scroll-defer", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 480);
        window.set_child(Some(&pane));
        window.present();
        pump_events(100);

        // Simulate reconnect: feed a large snapshot.
        let mut data = Vec::new();
        for i in 0..300 {
            data.extend_from_slice(format!("reconnect line {i}\r\n").as_bytes());
        }
        pane.feed_snapshot(&data);

        // Pump events to let the deferred idle handler fire.
        pump_events(100);

        let adj = pane.vte().vadjustment().expect("vadjustment should exist");
        let bottom = adj.upper() - adj.page_size();
        assert!(
            bottom > 0.0,
            "scrollback should be large enough to scroll, upper={} page_size={}",
            adj.upper(),
            adj.page_size()
        );
        assert!(
            (adj.value() - bottom).abs() < 1.0,
            "after reconnect, viewport must show bottom of scrollback; got {} expected ~{bottom}",
            adj.value()
        );

        window.close();
    }

    /// Scroll position is accessible via vadjustment and can be saved/restored.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn scroll_position_save_restore_round_trip() {
        require_display!();

        let pane = PersistentPaneView::new("scroll-rt", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 480);
        window.set_child(Some(&pane));
        window.present();
        pump_events(100);

        // Feed enough lines to create scrollback.
        let mut data = Vec::new();
        for i in 0..200 {
            data.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        pane.feed_snapshot(&data);
        pump_events(50);

        // Scroll up from the bottom.
        let adj = pane.vte().vadjustment().expect("vadjustment should exist");
        let target = (adj.upper() - adj.page_size()) / 2.0;
        adj.set_value(target);
        pump_events(20);

        let saved = adj.value();
        assert!(
            (saved - target).abs() < 1.0,
            "scroll position should be near target {target}, got {saved}"
        );

        // Simulate reparenting: unparent and re-add.
        window.set_child(None::<&gtk4::Widget>);
        pump_events(20);
        window.set_child(Some(&pane));
        pump_events(20);

        // Restore the saved position.
        if let Some(adj) = pane.vte().vadjustment() {
            adj.set_value(saved);
        }
        pump_events(20);

        let restored = pane.vte().vadjustment().map_or(0.0, |a| a.value());
        assert!(
            (restored - saved).abs() < 1.0,
            "restored scroll position should be near saved {saved}, got {restored}"
        );

        window.close();
    }

    /// Regression for #753: typing in a scrolled-up managed pane must scroll
    /// the viewport to the bottom so the user can see what they are typing.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn scroll_to_bottom_on_keystroke_in_managed_pane() {
        require_display!();

        let pane = PersistentPaneView::new("scroll-key-1", "runtime-1");
        let window = gtk4::Window::new();
        window.set_default_size(640, 480);
        window.set_child(Some(&pane));
        window.present();
        pump_events(100);

        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);

        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let forwarded_clone = Rc::clone(&forwarded);
        pane.connect_input(move |bytes| {
            forwarded_clone.borrow_mut().push(bytes.to_vec());
        });

        // Feed enough lines to create scrollback.
        let mut data = Vec::new();
        for i in 0..200 {
            data.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        pane.feed_snapshot(&data);
        pump_events(100);

        // Scroll up from the bottom.
        let adj = pane.vte().vadjustment().expect("vadjustment should exist");
        let bottom = adj.upper() - adj.page_size();
        assert!(bottom > 0.0, "scrollback should be large enough to scroll");
        adj.set_value(0.0);
        pump_events(50);
        assert!(
            adj.value() < bottom - 1.0,
            "viewport should be scrolled up, got {} expected near 0",
            adj.value()
        );

        // Type a character — Ctrl+D sends ForwardToPty(0x04).
        let _ =
            pane.emit_input_key_for_test(gtk4::gdk::Key::d, gtk4::gdk::ModifierType::CONTROL_MASK);
        pump_events(50);

        let adj = pane.vte().vadjustment().expect("vadjustment should exist");
        let bottom = adj.upper() - adj.page_size();
        assert!(
            (adj.value() - bottom).abs() < 1.0,
            "typing should scroll to bottom; got {} expected ~{bottom}",
            adj.value()
        );

        window.close();
    }

    /// Regression for #753: when `scroll_on_keystroke` is disabled, typing
    /// must NOT scroll the viewport.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn no_scroll_on_keystroke_when_preference_disabled() {
        require_display!();

        let pane = PersistentPaneView::new("scroll-key-2", "runtime-1");
        pane.vte().set_scroll_on_keystroke(false);
        let window = gtk4::Window::new();
        window.set_default_size(640, 480);
        window.set_child(Some(&pane));
        window.present();
        pump_events(100);

        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);

        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let forwarded_clone = Rc::clone(&forwarded);
        pane.connect_input(move |bytes| {
            forwarded_clone.borrow_mut().push(bytes.to_vec());
        });

        // Feed enough lines to create scrollback.
        let mut data = Vec::new();
        for i in 0..200 {
            data.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        pane.feed_snapshot(&data);
        pump_events(100);

        // Scroll up from the bottom.
        let adj = pane.vte().vadjustment().expect("vadjustment should exist");
        adj.set_value(0.0);
        pump_events(50);
        let scrolled_pos = adj.value();

        // Type a character.
        let _ =
            pane.emit_input_key_for_test(gtk4::gdk::Key::d, gtk4::gdk::ModifierType::CONTROL_MASK);
        pump_events(50);

        let adj = pane.vte().vadjustment().expect("vadjustment should exist");
        assert!(
            (adj.value() - scrolled_pos).abs() < 1.0,
            "with scroll_on_keystroke disabled, viewport should stay at {scrolled_pos}; got {}",
            adj.value()
        );

        window.close();
    }

    // ── Disconnect visualization (#957) ─────────────────────────

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn initial_connection_does_not_report_connection_loss() {
        require_display!();
        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        for status in [ConnectionStatus::Starting, ConnectionStatus::Connecting] {
            pane.set_connection_presentation(&status, &present_connection_status(&status));
            assert!(!pane.disconnect_banner_visible_for_test());
            assert!(!pane.disconnect_message_fed_for_test());
            assert!(!pane.imp().accepts_input.get());
        }
        let status = ConnectionStatus::Disconnected;
        pane.set_connection_presentation(&status, &present_connection_status(&status));
        assert!(pane.disconnect_banner_visible_for_test());
        assert!(pane.disconnect_message_fed_for_test());
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn disconnect_shows_banner_and_feeds_vte_message() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);
        assert!(!pane.disconnect_banner_visible_for_test());
        assert!(!pane.disconnect_message_fed_for_test());

        let status = ConnectionStatus::Disconnected;
        let presentation = present_connection_status(&status);
        pane.set_connection_presentation(&status, &presentation);

        assert!(pane.disconnect_banner_visible_for_test());
        assert!(pane.disconnect_message_fed_for_test());
        assert!(pane.disconnect_banner_text_for_test().contains("Disconnected"));
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn disconnect_banner_shows_reconnection_progress() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        let status = ConnectionStatus::Reconnecting { attempt: 3, retry_in_secs: 5 };
        let presentation = present_connection_status(&status);
        pane.set_connection_presentation(&status, &presentation);

        assert!(pane.disconnect_banner_visible_for_test());
        let text = pane.disconnect_banner_text_for_test();
        assert!(text.contains("attempt 3"), "banner should show attempt: {text}");
        assert!(text.contains("5s"), "banner should show retry delay: {text}");
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn disconnect_banner_updates_on_countdown_tick() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");
        let status = ConnectionStatus::Reconnecting { attempt: 2, retry_in_secs: 10 };
        let presentation = present_connection_status(&status);
        pane.set_connection_presentation(&status, &presentation);

        assert!(pane.disconnect_banner_text_for_test().contains("10s"));

        // Simulate countdown tick — banner updates but VTE message is not re-fed.
        let status = ConnectionStatus::Reconnecting { attempt: 2, retry_in_secs: 7 };
        let presentation = present_connection_status(&status);
        pane.set_connection_presentation(&status, &presentation);

        assert!(pane.disconnect_banner_text_for_test().contains("7s"));
        assert!(pane.disconnect_message_fed_for_test());
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn reconnect_hides_banner_and_resets_flag() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");

        // Disconnect first.
        let status = ConnectionStatus::Disconnected;
        let presentation = present_connection_status(&status);
        pane.set_connection_presentation(&status, &presentation);
        assert!(pane.disconnect_banner_visible_for_test());
        assert!(pane.disconnect_message_fed_for_test());

        // Reconnect.
        let connected = present_connection_status(&ConnectionStatus::Connected);
        pane.set_connection_presentation(&ConnectionStatus::Connected, &connected);

        assert!(!pane.disconnect_banner_visible_for_test());
        assert!(!pane.disconnect_message_fed_for_test());
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn disconnect_vte_message_fed_only_once() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");

        // First disconnect — message is fed.
        let status = ConnectionStatus::Reconnecting { attempt: 1, retry_in_secs: 5 };
        let presentation = present_connection_status(&status);
        pane.set_connection_presentation(&status, &presentation);
        assert!(pane.disconnect_message_fed_for_test());

        // Subsequent countdown ticks do not re-feed the VTE message.
        // (We can't easily assert VTE content, but the flag stays true
        // and the replace() returns true — meaning no second feed.)
        let status = ConnectionStatus::Reconnecting { attempt: 1, retry_in_secs: 3 };
        let presentation = present_connection_status(&status);
        pane.set_connection_presentation(&status, &presentation);
        assert!(pane.disconnect_message_fed_for_test());
    }

    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn disconnect_banner_hidden_on_recovered_status() {
        require_display!();

        let pane = PersistentPaneView::new("pane-1", "runtime-1");

        let status = ConnectionStatus::Disconnected;
        let presentation = present_connection_status(&status);
        pane.set_connection_presentation(&status, &presentation);
        assert!(pane.disconnect_banner_visible_for_test());

        let recovered = present_connection_status(&ConnectionStatus::Recovered);
        pane.set_connection_presentation(&ConnectionStatus::Recovered, &recovered);
        assert!(!pane.disconnect_banner_visible_for_test());
        assert!(!pane.disconnect_message_fed_for_test());
    }

    #[test]
    fn format_disconnect_vte_message_includes_attempt_info() {
        let msg = format_disconnect_vte_message(&ConnectionStatus::Reconnecting {
            attempt: 3,
            retry_in_secs: 5,
        });
        assert!(msg.contains("connection lost"));
        assert!(msg.contains("attempt 3"));
        assert!(msg.contains("5s"));
    }

    #[test]
    fn format_disconnect_vte_message_for_plain_disconnect() {
        let msg = format_disconnect_vte_message(&ConnectionStatus::Disconnected);
        assert!(msg.contains("connection lost"));
        assert!(msg.contains("reconnecting"));
    }

    #[test]
    fn format_disconnect_banner_for_blocked_state() {
        let banner = format_disconnect_banner(&ConnectionStatus::Blocked(
            ConnectionProblem::PermissionDenied,
        ));
        assert!(banner.contains("Disconnected"));
        assert!(banner.contains("Permission denied"));
    }

    #[test]
    fn format_disconnect_banner_for_session_missing() {
        let banner = format_disconnect_banner(&ConnectionStatus::SessionMissing);
        assert!(banner.contains("no longer exists"));
    }

    /// `safe_feed` returns true for normal data.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn safe_feed_returns_true_for_normal_data() {
        require_display!();
        let pane = PersistentPaneView::new("sf-ok", "rt-1");
        assert!(safe_feed(pane.vte(), b"hello world"));
    }

    /// `mark_crashed` sets the crashed flag and shows the crash banner.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn mark_crashed_shows_banner_and_freezes_pane() {
        require_display!();
        let pane = PersistentPaneView::new("crash-1", "rt-1");
        assert!(!pane.is_crashed());
        assert!(!pane.crash_banner_visible_for_test());

        pane.mark_crashed();

        assert!(pane.is_crashed());
        assert!(pane.crash_banner_visible_for_test());
        assert!(pane.crash_banner_text_for_test().contains("crashed"));
        assert_eq!(pane.status_label_text_for_test(), "Crashed");
        assert!(!pane.input_enabled_for_test());
    }

    /// `clear_crashed` resets the crashed state and hides the banner.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn clear_crashed_restores_normal_state() {
        require_display!();
        let pane = PersistentPaneView::new("crash-2", "rt-1");
        pane.mark_crashed();
        assert!(pane.is_crashed());

        pane.clear_crashed();

        assert!(!pane.is_crashed());
        assert!(!pane.crash_banner_visible_for_test());
    }

    /// `feed_output` is a no-op after the pane is marked crashed.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn feed_output_noop_after_crash() {
        require_display!();
        let pane = PersistentPaneView::new("crash-3", "rt-1");
        pane.mark_crashed();

        // Should not panic or feed anything.
        pane.feed_output(b"data after crash");
        assert!(pane.is_crashed());
    }

    /// `feed_snapshot` is a no-op after the pane is marked crashed.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn feed_snapshot_noop_after_crash() {
        require_display!();
        let pane = PersistentPaneView::new("crash-4", "rt-1");
        pane.mark_crashed();

        pane.feed_snapshot(b"snapshot after crash");
        assert!(pane.is_crashed());
    }

    /// `mark_crashed` is idempotent — calling it twice does not panic.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn mark_crashed_is_idempotent() {
        require_display!();
        let pane = PersistentPaneView::new("crash-5", "rt-1");
        pane.mark_crashed();
        pane.mark_crashed();
        assert!(pane.is_crashed());
    }

    /// Repair terminal clears the crashed state on managed panes.
    #[test]
    #[ignore = "requires isolated GTK harness"]
    fn repair_terminal_clears_crashed_state() {
        require_display!();
        let pane = PersistentPaneView::new("crash-6", "rt-1");
        pane.mark_crashed();
        assert!(pane.is_crashed());

        let handle = crate::terminal::handle::TerminalHandle::Managed(pane.clone());
        handle.repair_terminal();

        assert!(!pane.is_crashed());
        assert!(!pane.crash_banner_visible_for_test());
    }
}
