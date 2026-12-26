//! The panes shown in tabs.

use rttx_client::LinkError;
use rttx_model::clipboard::{paste_needs_confirmation, single_line};
use rttx_model::keymap::Action;
use rttx_model::layout::PaneRef;
use rttx_proto::input::{
    Input, Key, KeyEvent, KeyKind, Mods, MouseEvent, MouseKind, NamedKey, SelectionCommand,
    WheelEvent,
};
use rttx_proto::message::{Error, Request, Response, SearchQuery};
use rttx_proto::screen::{FrameUpdate, Modes, Size};

use super::{Attachment, Dialog, Effect, Placement, Purpose, SearchBar, Stored, Stray, Workspace};

impl Workspace {
    /// Asks the server to show a pane here, taking it from another client
    /// if `takeover` says so.
    pub(super) fn attach(&mut self, pane: &PaneRef, takeover: bool) {
        // Until the window has given the pane a place its size is not
        // known, and guessing one would make the server resize it twice.
        let size = self.panes.get(pane).and_then(|shown| shown.wanted);
        let palette = self.scheme.palette;
        let Some(shown) = self.panes.get_mut(pane) else {
            return;
        };
        shown.attachment = Attachment::Attaching;
        shown.unconfirmed = None;
        shown.told = size;
        let request = Request::Attach {
            pane: pane.pane,
            size,
            palette,
            takeover,
        };
        self.request(&pane.host, request, Purpose::Attach(pane.pane));
    }

    pub(super) fn attached(&mut self, pane: &PaneRef, result: Result<Response, LinkError>) {
        let attachment = match result {
            Ok(_) => Attachment::Attached,
            Err(LinkError::Server(Error::Held(holder))) => Attachment::Held(holder),
            Err(LinkError::Server(Error::NoSuchPane)) => {
                self.forget(pane);
                return;
            }
            Err(LinkError::Server(error)) => {
                self.fail(error.to_string());
                Attachment::Waiting
            }
            Err(LinkError::Offline) => Attachment::Waiting,
        };
        let Some(shown) = self.panes.get_mut(pane) else {
            return;
        };
        shown.attachment = attachment;
        // The size may have been settled while the answer was on its way.
        if shown.attachment == Attachment::Attached
            && let Some(wanted) = shown.wanted
            && shown.told != Some(wanted)
        {
            shown.told = Some(wanted);
            self.effects.push(Effect::Input {
                pane: pane.clone(),
                input: Input::Resize(wanted),
            });
        }
        // The shell reads it when it is ready, as if typed ahead.
        if let Some(shown) = self.panes.get_mut(pane)
            && shown.attachment == Attachment::Attached
            && let Some(text) = shown.to_type.take()
        {
            self.send(pane, Input::Text(text));
        }
    }

    /// Takes a pane from the client that has it.
    pub(crate) fn take_over(&mut self, pane: &PaneRef) {
        self.attach(pane, true);
    }

    /// Takes in a frame update.
    pub(super) fn frame(&mut self, pane: &PaneRef, update: &FrameUpdate) {
        let in_sight = self.in_sight(pane);
        let Some(shown) = self.panes.get_mut(pane) else {
            return;
        };
        if shown.frame.apply(update).is_err() {
            // Out of step with the server. Attaching again starts afresh.
            self.attach(pane, false);
            return;
        }
        shown.revision += 1;
        if in_sight {
            self.effects.push(Effect::Acknowledge {
                pane: pane.clone(),
                seq: update.seq,
            });
        } else {
            shown.unconfirmed = Some(update.seq);
            // The first frame after attaching is what was there already.
            shown.unread |= !update.reset;
        }
    }

    /// Whether the pane is in the tab in front.
    pub(super) fn in_sight(&self, pane: &PaneRef) -> bool {
        self.session
            .active()
            .is_some_and(|tab| tab.layout.contains(pane))
    }

    /// Confirms the frames of panes that have come into sight, which makes
    /// their servers send what happened since.
    pub(super) fn shown_changed(&mut self) {
        let Some(tab) = self.session.active() else {
            return;
        };
        for pane in tab.layout.panes() {
            let Some(shown) = self.panes.get_mut(&pane) else {
                continue;
            };
            shown.unread = false;
            shown.alerted = false;
            if let Some(seq) = shown.unconfirmed.take() {
                self.effects.push(Effect::Acknowledge { pane, seq });
            }
        }
    }

    /// Removes a pane from its tab; an emptied tab goes with it.
    pub(super) fn forget(&mut self, pane: &PaneRef) {
        if self.panes.remove(pane).is_none() {
            return;
        }
        if let Some(tab) = self.session.remove_pane(pane)
            && self
                .session
                .tab(tab)
                .is_some_and(|tab| tab.layout.is_empty())
        {
            self.session.close_tab(tab);
        }
        if let Some(Dialog::ConfirmClose { panes, .. }) = &mut self.dialog {
            panes.retain(|closing| closing != pane);
            if panes.is_empty() {
                self.dialog = None;
            }
        }
        self.save(Stored::Session);
        self.shown_changed();
    }

    /// The place a pane has in the window gives it this size.
    pub(crate) fn resized(&mut self, pane: &PaneRef, size: Size) {
        let Some(shown) = self.panes.get_mut(pane) else {
            return;
        };
        shown.wanted = Some(size);
        if shown.attachment == Attachment::Attached && shown.told != Some(size) {
            shown.told = Some(size);
            self.effects.push(Effect::Input {
                pane: pane.clone(),
                input: Input::Resize(size),
            });
        }
    }

    /// Sends input to a pane, if it is controlled from here.
    pub(super) fn send(&mut self, pane: &PaneRef, input: Input) {
        if self
            .panes
            .get(pane)
            .is_some_and(|shown| shown.attachment == Attachment::Attached)
        {
            self.effects.push(Effect::Input {
                pane: pane.clone(),
                input,
            });
        }
    }

    /// Sends what was typed to the focused pane, or with broadcasting on to
    /// every pane of the tab.
    pub(super) fn type_into_tab(&mut self, input: &Input) {
        let Some(tab) = self.session.active() else {
            return;
        };
        let targets = if tab.broadcast {
            tab.layout.panes()
        } else {
            tab.focused.iter().cloned().collect()
        };
        for pane in targets {
            self.send(&pane, input.clone());
        }
    }

    /// A key for the terminal: a shortcut of the application, part of a
    /// leader sequence, or input for the focused pane.
    pub(crate) fn key(&mut self, event: KeyEvent) {
        if self.leader_key(&event) || self.smart_clipboard_key(&event) {
            return;
        }
        if let Some(action) = self.keymap.action(&event) {
            self.act(action);
        } else if self.terminal_has_keyboard() {
            self.type_into_tab(&Input::Key(event));
        }
    }

    /// With the smart clipboard on, takes Ctrl+C while text is selected in
    /// the focused pane, to copy it, and Ctrl+V, to paste. Without a
    /// selection Ctrl+C is the program's: it interrupts as ever. Returns
    /// whether the key was taken.
    fn smart_clipboard_key(&mut self, event: &KeyEvent) -> bool {
        if event.kind == KeyKind::Release {
            // The release of a key whose press was taken is not the
            // program's either.
            return self
                .taken_key
                .take_if(|taken| *taken == event.key)
                .is_some();
        }
        if !self.settings.smart_clipboard
            || !self.terminal_has_keyboard()
            || event.mods != Mods::CTRL
        {
            return false;
        }
        let Some(pane) = self.focused().cloned() else {
            return false;
        };
        let action = match event.key {
            Key::Char('c' | 'C') if self.has_selection(&pane) => Action::Copy,
            Key::Char('v' | 'V') => Action::Paste,
            _ => return false,
        };
        self.taken_key = Some(event.key);
        self.act(action);
        true
    }

    /// Whether text is selected in a pane, as far as its screen shows.
    pub(crate) fn has_selection(&self, pane: &PaneRef) -> bool {
        self.panes
            .get(pane)
            .is_some_and(|shown| !shown.frame.selection.is_empty())
    }

    /// Copies what is selected in a pane and lets go of the selection:
    /// that shows that it was copied, and gives Ctrl+C back to the
    /// program where the smart clipboard is on.
    pub(crate) fn copy(&mut self, pane: &PaneRef) {
        let Some(shown) = self.panes.get_mut(pane) else {
            return;
        };
        // A plain drag is the program's while it has the mouse, so that
        // nothing was selected by it: say once how to select there.
        if shown.frame.selection.is_empty()
            && shown.frame.modes.contains(Modes::MOUSE_REPORT)
            && !shown.hinted
        {
            shown.hinted = true;
            self.fail(
                "Nothing is selected. The program in this pane uses the mouse: \
                 hold Shift while dragging to select.",
            );
        }
        self.request(
            &pane.host,
            Request::CopySelection { pane: pane.pane },
            Purpose::Copy { primary: false },
        );
        self.send(pane, Input::Selection(SelectionCommand::Clear));
    }

    /// A key that no widget took. While a dialog, the tools or the search
    /// bar is in front, Escape closes it, Enter says yes to a question and
    /// Tab moves between fields; everything else is a key like any other.
    pub(crate) fn stray_key(&mut self, event: KeyEvent) -> Stray {
        if !self.terminal_has_keyboard() {
            match event.key {
                Key::Named(NamedKey::Escape) => {
                    self.dismiss();
                    return Stray::Done;
                }
                Key::Named(NamedKey::Enter) if self.dialog.is_some() => {
                    self.confirm();
                    return Stray::Done;
                }
                Key::Named(NamedKey::Tab) if event.mods.contains(Mods::SHIFT) => {
                    return Stray::FocusPrevious;
                }
                Key::Named(NamedKey::Tab) => return Stray::FocusNext,
                _ => {}
            }
        }
        self.key(event);
        Stray::Done
    }

    /// Text from an input method.
    pub(crate) fn text(&mut self, text: String) {
        if self.terminal_has_keyboard() {
            self.type_into_tab(&Input::Text(text));
        }
    }

    /// The pointer did something in a pane.
    pub(crate) fn mouse(&mut self, pane: &PaneRef, event: MouseEvent) {
        let pressed = matches!(event.kind, MouseKind::Press { .. });
        if pressed {
            self.focus(pane);
        }
        let released = matches!(
            event.kind,
            MouseKind::Release(rttx_proto::input::MouseButton::Left)
        );
        self.send(pane, Input::Mouse(event));
        // A finished selection goes to the primary selection, as in every
        // terminal, unless the program in the pane has the mouse.
        let selecting = self.panes.get(pane).is_some_and(|shown| {
            !shown.frame.modes.contains(Modes::MOUSE_REPORT) && !shown.frame.selection.is_empty()
        });
        if released && selecting && self.settings.copy_on_select {
            self.request(
                &pane.host,
                Request::CopySelection { pane: pane.pane },
                Purpose::Copy { primary: true },
            );
        }
    }

    /// The wheel turned over a pane.
    pub(crate) fn wheel(&mut self, pane: &PaneRef, event: WheelEvent) {
        self.send(pane, Input::Wheel(event));
    }

    /// Gives a pane the keyboard.
    pub(crate) fn focus(&mut self, pane: &PaneRef) {
        let Some(tab) = self.session.tab_of_mut(pane) else {
            return;
        };
        if tab.focused.as_ref() == Some(pane) {
            return;
        }
        let previous = tab.focused.replace(pane.clone());
        if let Some(previous) = previous {
            self.send(&previous, Input::Focus(false));
        }
        self.send(pane, Input::Focus(true));
        if self.search.take().is_some() {
            self.end_search(pane);
        }
        self.save(Stored::Session);
    }

    /// Text arrived from the clipboard for a pane.
    pub(crate) fn paste(&mut self, pane: &PaneRef, text: String) {
        if text.is_empty() {
            return;
        }
        let bracketed = self
            .panes
            .get(pane)
            .is_some_and(|shown| shown.frame.modes.contains(Modes::BRACKETED_PASTE));
        match paste_needs_confirmation(&text, &self.settings.paste_guard, bracketed) {
            Some(risk) => {
                self.dialog = Some(Dialog::ConfirmPaste {
                    pane: pane.clone(),
                    text,
                    risk,
                });
            }
            None => self.send(pane, Input::Paste(text)),
        }
    }

    /// Pastes the text the dialog asks about as one line: line breaks,
    /// which a shell would take as Enter, become spaces.
    pub(crate) fn paste_as_one_line(&mut self) {
        match self.dialog.take() {
            Some(Dialog::ConfirmPaste { pane, text, .. }) => {
                self.send(&pane, Input::Paste(single_line(&text)));
            }
            other => self.dialog = other,
        }
    }

    /// Closes panes, asking first when that would end running commands.
    pub(crate) fn close(&mut self, panes: Vec<PaneRef>) {
        let running: Vec<String> = panes
            .iter()
            .filter_map(|pane| self.info(pane)?.command.clone())
            .collect();
        if self.settings.confirm_close_running && !running.is_empty() {
            self.dialog = Some(Dialog::ConfirmClose { panes, running });
        } else {
            self.close_now(&panes);
        }
    }

    pub(super) fn close_now(&mut self, panes: &[PaneRef]) {
        for pane in panes {
            if self.is_ready(&pane.host) {
                self.request(
                    &pane.host,
                    Request::ClosePane { pane: pane.pane },
                    Purpose::Tell,
                );
            } else {
                // Not reachable: all that can be done is to stop showing it.
                self.forget(pane);
            }
        }
    }

    /// Stops showing a pane and leaves it running on its host.
    pub(crate) fn hide(&mut self, pane: &PaneRef) {
        if self
            .panes
            .get(pane)
            .is_some_and(|shown| shown.attachment == Attachment::Attached)
        {
            self.request(
                &pane.host,
                Request::Detach { pane: pane.pane },
                Purpose::Tell,
            );
        }
        self.forget(pane);
    }

    /// Shows a pane of a host that no tab shows yet.
    pub(crate) fn show(&mut self, pane: &PaneRef, placement: &Placement) {
        let Some(size) = self.info(pane).map(|info| info.size) else {
            return;
        };
        self.place(pane, size, placement);
    }

    /// Starts the pane's program again after it ended.
    pub(crate) fn respawn(&mut self, pane: &PaneRef) {
        self.request(
            &pane.host,
            Request::RespawnPane { pane: pane.pane },
            Purpose::Tell,
        );
    }

    /// Looks for the search bar's pattern in the focused pane.
    pub(crate) fn find(&mut self, backwards: bool) {
        let (Some(pane), Some(search)) = (self.focused().cloned(), &self.search) else {
            return;
        };
        if search.pattern.is_empty() {
            self.end_search(&pane);
            return;
        }
        let query = SearchQuery {
            pattern: search.pattern.clone(),
            regex: search.regex,
            case_sensitive: search.case_sensitive,
            backwards,
        };
        let request = Request::Search {
            pane: pane.pane,
            query: Some(query),
        };
        self.request(&pane.host, request, Purpose::Search(pane.pane));
    }

    /// Changes what the search bar looks for.
    pub(crate) fn edit_search(&mut self, change: impl FnOnce(&mut SearchBar)) {
        if let Some(search) = &mut self.search {
            change(search);
            search.found = None;
        }
    }

    /// Closes the search bar and removes the highlights.
    pub(crate) fn close_search(&mut self) {
        if self.search.take().is_some()
            && let Some(pane) = self.focused().cloned()
        {
            self.end_search(&pane);
        }
    }

    fn end_search(&mut self, pane: &PaneRef) {
        if self.is_ready(&pane.host) {
            let request = Request::Search {
                pane: pane.pane,
                query: None,
            };
            self.request(&pane.host, request, Purpose::Tell);
        }
    }
}
