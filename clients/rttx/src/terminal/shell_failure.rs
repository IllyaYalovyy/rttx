//! What a managed pane with no shell shows, when it may ask for another try,
//! and what its keys do. Kept apart from the widget so that every state can be
//! exercised without a display.

use gtk4::gdk;

/// The attempt whose failure the pane is showing.
#[derive(Debug, Clone, Copy)]
enum Attempt {
    Start,
    Retry,
}

#[derive(Debug)]
struct Failure {
    attempt: Attempt,
    cause: String,
}

/// A pane's shell startup failure, if it has one, and the retry in flight.
#[derive(Debug, Default)]
pub(crate) struct ShellFailure {
    failure: Option<Failure>,
    retrying: bool,
}

impl ShellFailure {
    /// The daemon says the pane's shell could not be started.
    pub(crate) fn record_start_failure(&mut self, cause: &str) {
        self.record(Attempt::Start, cause);
    }

    /// A retry did not start a shell either. Returns `false`, changing
    /// nothing, once the pane no longer has a startup failure.
    pub(crate) fn record_retry_failure(&mut self, cause: &str) -> bool {
        let failed = self.is_failed();
        if failed {
            self.record(Attempt::Retry, cause);
        }
        failed
    }

    fn record(&mut self, attempt: Attempt, cause: &str) {
        let cause = if cause.is_empty() { "the cause is unknown" } else { cause };
        self.failure = Some(Failure { attempt, cause: cause.to_string() });
        self.retrying = false;
    }

    /// There is no startup failure any more. Returns whether there was one.
    pub(crate) fn clear(&mut self) -> bool {
        self.retrying = false;
        self.failure.take().is_some()
    }

    /// Mark a retry as under way. Returns `false`, changing nothing, when
    /// there is nothing to retry, this client does not drive the pane, or a
    /// retry is already waiting for its answer.
    pub(crate) const fn begin_retry(&mut self, accepts_input: bool) -> bool {
        if !self.is_failed() || !accepts_input || self.retrying {
            return false;
        }
        self.retrying = true;
        true
    }

    /// Whatever answer a retry was waiting for is not coming.
    pub(crate) const fn abandon_retry(&mut self) {
        self.retrying = false;
    }

    pub(crate) const fn is_failed(&self) -> bool {
        self.failure.is_some()
    }

    /// Whether typed and pasted input has a shell to go to, given what the
    /// connection allows.
    pub(crate) const fn takes_input(&self, accepts_input: bool) -> bool {
        accepts_input && !self.is_failed()
    }

    /// The text of the failure bar; empty when there is no failure.
    pub(crate) fn message(&self) -> String {
        self.failure.as_ref().map_or_else(String::new, |failure| {
            let heading = match failure.attempt {
                Attempt::Start => "Shell failed to start",
                Attempt::Retry => "Retry failed",
            };
            format!("{heading}: {}\nPress Enter to retry.", failure.cause)
        })
    }

    pub(crate) const fn button_label(&self) -> &'static str {
        if self.retrying { "Retrying…" } else { "Retry Shell" }
    }

    pub(crate) const fn button_sensitive(&self, accepts_input: bool) -> bool {
        accepts_input && !self.retrying
    }

    /// The header status and its tooltip, when the missing shell is what the
    /// header should say: a connection problem outranks it.
    pub(crate) fn header(&self, connected: bool) -> Option<(&'static str, &str)> {
        self.failure
            .as_ref()
            .filter(|_| connected)
            .map(|failure| ("Shell failed", failure.cause.as_str()))
    }
}

/// What a key pressed in a pane with no shell does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoShellKey {
    Retry,
    FocusRetryButton,
    Ignore,
}

/// Enter retries and Tab moves to the Retry Shell button.
pub(crate) fn key_without_shell(key: gdk::Key, modifiers: gdk::ModifierType) -> NoShellKey {
    let command_modifiers = gdk::ModifierType::CONTROL_MASK
        | gdk::ModifierType::ALT_MASK
        | gdk::ModifierType::SUPER_MASK;
    if modifiers.intersects(command_modifiers) {
        return NoShellKey::Ignore;
    }
    match key {
        gdk::Key::Return | gdk::Key::KP_Enter => NoShellKey::Retry,
        gdk::Key::Tab | gdk::Key::ISO_Left_Tab => NoShellKey::FocusRetryButton,
        _ => NoShellKey::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(cause: &str) -> ShellFailure {
        let mut shell = ShellFailure::default();
        shell.record_start_failure(cause);
        shell
    }

    #[test]
    fn a_pane_without_a_failure_shows_nothing_and_has_nothing_to_retry() {
        let mut shell = ShellFailure::default();

        assert!(!shell.is_failed());
        assert!(shell.takes_input(true));
        assert!(shell.message().is_empty());
        assert_eq!(shell.header(true), None);
        assert!(!shell.begin_retry(true));
        assert!(!shell.clear());
    }

    #[test]
    fn a_startup_failure_shows_its_cause_refuses_input_and_offers_a_retry() {
        let shell = failed("could not start /bin/gone: not found");

        assert!(shell.is_failed());
        assert!(shell.message().starts_with("Shell failed to start: "));
        assert!(shell.message().contains("could not start /bin/gone: not found"));
        assert_eq!(
            shell.header(true),
            Some(("Shell failed", "could not start /bin/gone: not found"))
        );
        assert!(!shell.takes_input(true));
        assert_eq!(shell.button_label(), "Retry Shell");
        assert!(shell.button_sensitive(true));
    }

    #[test]
    fn a_missing_cause_is_said_to_be_unknown() {
        assert!(failed("").message().contains("the cause is unknown"));
    }

    #[test]
    fn a_lost_connection_outranks_the_failure_and_takes_the_retry_away() {
        let mut shell = failed("not found");

        assert_eq!(shell.header(false), None);
        assert!(!shell.button_sensitive(false));
        assert!(!shell.begin_retry(false));
        assert_eq!(shell.button_label(), "Retry Shell");
        assert!(shell.is_failed(), "the cause stays on show while disconnected");
    }

    #[test]
    fn only_one_retry_can_be_in_flight() {
        let mut shell = failed("not found");

        assert!(shell.begin_retry(true));
        assert_eq!(shell.button_label(), "Retrying…");
        assert!(!shell.button_sensitive(true));
        assert!(!shell.begin_retry(true));

        shell.abandon_retry();
        assert!(shell.button_sensitive(true));
        assert!(shell.begin_retry(true));
    }

    #[test]
    fn a_failed_retry_shows_the_new_cause_and_offers_another() {
        let mut shell = failed("not found");
        assert!(shell.begin_retry(true));

        assert!(shell.record_retry_failure("permission denied"));

        assert!(shell.message().starts_with("Retry failed: "));
        assert!(shell.message().contains("permission denied"));
        assert_eq!(shell.button_label(), "Retry Shell");
        assert!(shell.button_sensitive(true));
        assert!(shell.begin_retry(true));
    }

    #[test]
    fn recovery_clears_the_failure_and_a_late_report_changes_nothing() {
        let mut shell = failed("not found");
        assert!(shell.begin_retry(true));

        assert!(shell.clear());
        assert!(!shell.record_retry_failure("stale"));

        assert!(!shell.is_failed());
        assert!(shell.takes_input(true));
        assert_eq!(shell.header(true), None);
        assert_eq!(shell.button_label(), "Retry Shell");
    }

    #[test]
    fn a_recovered_pane_still_takes_no_input_while_the_connection_refuses_it() {
        assert!(!ShellFailure::default().takes_input(false));
    }

    #[test]
    fn enter_retries_a_pane_without_a_shell() {
        for key in [gdk::Key::Return, gdk::Key::KP_Enter] {
            assert_eq!(key_without_shell(key, gdk::ModifierType::empty()), NoShellKey::Retry);
        }
    }

    #[test]
    fn tab_moves_to_the_retry_button_in_both_directions() {
        for (key, modifiers) in [
            (gdk::Key::Tab, gdk::ModifierType::empty()),
            (gdk::Key::ISO_Left_Tab, gdk::ModifierType::SHIFT_MASK),
        ] {
            assert_eq!(key_without_shell(key, modifiers), NoShellKey::FocusRetryButton);
        }
    }

    #[test]
    fn typing_and_command_combinations_do_nothing_without_a_shell() {
        assert_eq!(key_without_shell(gdk::Key::a, gdk::ModifierType::empty()), NoShellKey::Ignore);
        for modifiers in [
            gdk::ModifierType::CONTROL_MASK,
            gdk::ModifierType::ALT_MASK,
            gdk::ModifierType::SUPER_MASK,
        ] {
            for key in [gdk::Key::Return, gdk::Key::Tab] {
                assert_eq!(key_without_shell(key, modifiers), NoShellKey::Ignore);
            }
        }
    }
}
