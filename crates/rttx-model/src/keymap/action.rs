//! The things a key binding can trigger.

/// Something the user can do with a key binding or a menu entry.
///
/// Every action has a stable kebab-case name, used in the `bindings` table
/// of the preferences, and a short description for menus and the
/// preferences page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    /// Open a new tab.
    NewTab,
    /// Close the current tab.
    CloseTab,
    /// Switch to the next tab.
    NextTab,
    /// Switch to the previous tab.
    PreviousTab,
    /// Switch to the tab with this number, from 1 to 9; 9 means the last
    /// tab.
    Tab(u8),
    /// Rename the current tab.
    RenameTab,
    /// Move the current tab one place up in the list.
    MoveTabUp,
    /// Move the current tab one place down in the list.
    MoveTabDown,
    /// Split the focused pane, placing a new pane to its right.
    SplitRight,
    /// Split the focused pane, placing a new pane below it.
    SplitDown,
    /// Close the focused pane.
    ClosePane,
    /// Let the focused pane fill the tab, or end that.
    ZoomPane,
    /// Turn the split holding the focused pane from side-by-side to stacked
    /// or back.
    RotateSplit,
    /// Rename the focused pane.
    RenamePane,
    /// Move the focus to the pane on the left.
    FocusLeft,
    /// Move the focus to the pane on the right.
    FocusRight,
    /// Move the focus to the pane above.
    FocusUp,
    /// Move the focus to the pane below.
    FocusDown,
    /// Move the focus to the next pane in reading order.
    FocusNext,
    /// Move the focus to the previous pane in reading order.
    FocusPrevious,
    /// Move the focused pane's border to the left.
    ResizeLeft,
    /// Move the focused pane's border to the right.
    ResizeRight,
    /// Move the focused pane's border up.
    ResizeUp,
    /// Move the focused pane's border down.
    ResizeDown,
    /// Copy the selection to the clipboard.
    Copy,
    /// Paste the clipboard.
    Paste,
    /// Paste the primary selection.
    PasteSelection,
    /// Select the whole scrollback and screen.
    SelectAll,
    /// Search the scrollback.
    Search,
    /// Scroll back by one screen.
    ScrollPageUp,
    /// Scroll forward by one screen.
    ScrollPageDown,
    /// Scroll to the oldest line.
    ScrollTop,
    /// Scroll to the live screen.
    ScrollBottom,
    /// Increase the font size.
    FontLarger,
    /// Decrease the font size.
    FontSmaller,
    /// Return to the configured font size.
    FontReset,
    /// Show or hide the tab list.
    ToggleTabs,
    /// Show or hide the drawer with places and commands.
    ToggleTools,
    /// Start or stop typing into every pane of the tab at once.
    ToggleBroadcast,
    /// Enter or leave full screen.
    ToggleFullscreen,
    /// Connect to a host.
    ConnectHost,
    /// List the panes that exist on a host and take some of them over.
    AttachExisting,
    /// Open the preferences.
    Preferences,
    /// Start a leader sequence: the keys typed next choose a saved command.
    Leader,
    /// Open a new window.
    NewWindow,
    /// Quit the application.
    Quit,
}

impl Action {
    /// Every action, in the order the preferences page lists them.
    pub fn all() -> Vec<Self> {
        let mut actions = vec![
            Self::NewTab,
            Self::CloseTab,
            Self::NextTab,
            Self::PreviousTab,
        ];
        actions.extend((1..=9).map(Self::Tab));
        actions.extend([
            Self::RenameTab,
            Self::MoveTabUp,
            Self::MoveTabDown,
            Self::SplitRight,
            Self::SplitDown,
            Self::ClosePane,
            Self::ZoomPane,
            Self::RotateSplit,
            Self::RenamePane,
            Self::FocusLeft,
            Self::FocusRight,
            Self::FocusUp,
            Self::FocusDown,
            Self::FocusNext,
            Self::FocusPrevious,
            Self::ResizeLeft,
            Self::ResizeRight,
            Self::ResizeUp,
            Self::ResizeDown,
            Self::Copy,
            Self::Paste,
            Self::PasteSelection,
            Self::SelectAll,
            Self::Search,
            Self::ScrollPageUp,
            Self::ScrollPageDown,
            Self::ScrollTop,
            Self::ScrollBottom,
            Self::FontLarger,
            Self::FontSmaller,
            Self::FontReset,
            Self::ToggleTabs,
            Self::ToggleTools,
            Self::ToggleBroadcast,
            Self::ToggleFullscreen,
            Self::ConnectHost,
            Self::AttachExisting,
            Self::Preferences,
            Self::Leader,
            Self::NewWindow,
            Self::Quit,
        ]);
        actions
    }

    /// The stable name of the action, such as `new-tab` or `tab-3`.
    pub fn name(self) -> String {
        match self {
            Self::Tab(number) => format!("tab-{number}"),
            other => other.label().0.to_owned(),
        }
    }

    /// A short description for menus and the preferences page.
    pub fn description(self) -> String {
        match self {
            Self::Tab(9) => "Switch to the last tab".to_owned(),
            Self::Tab(number) => format!("Switch to tab {number}"),
            other => other.label().1.to_owned(),
        }
    }

    /// The action with this name; surrounding blanks and letter case are
    /// ignored.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        Self::all().into_iter().find(|action| action.name() == name)
    }

    /// Name and description of the actions that have fixed ones.
    const fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::NewTab => ("new-tab", "Open a new tab"),
            Self::CloseTab => ("close-tab", "Close the tab"),
            Self::NextTab => ("next-tab", "Switch to the next tab"),
            Self::PreviousTab => ("previous-tab", "Switch to the previous tab"),
            Self::Tab(_) => ("tab", "Switch to a tab"),
            Self::RenameTab => ("rename-tab", "Rename the tab"),
            Self::MoveTabUp => ("move-tab-up", "Move the tab up in the list"),
            Self::MoveTabDown => ("move-tab-down", "Move the tab down in the list"),
            Self::SplitRight => ("split-right", "Split the pane to the right"),
            Self::SplitDown => ("split-down", "Split the pane downwards"),
            Self::ClosePane => ("close-pane", "Close the pane"),
            Self::ZoomPane => ("zoom-pane", "Zoom the pane to fill the tab"),
            Self::RotateSplit => ("rotate-split", "Rotate the split"),
            Self::RenamePane => ("rename-pane", "Rename the pane"),
            Self::FocusLeft => ("focus-left", "Focus the pane on the left"),
            Self::FocusRight => ("focus-right", "Focus the pane on the right"),
            Self::FocusUp => ("focus-up", "Focus the pane above"),
            Self::FocusDown => ("focus-down", "Focus the pane below"),
            Self::FocusNext => ("focus-next", "Focus the next pane"),
            Self::FocusPrevious => ("focus-previous", "Focus the previous pane"),
            Self::ResizeLeft => ("resize-left", "Move the pane border left"),
            Self::ResizeRight => ("resize-right", "Move the pane border right"),
            Self::ResizeUp => ("resize-up", "Move the pane border up"),
            Self::ResizeDown => ("resize-down", "Move the pane border down"),
            Self::Copy => ("copy", "Copy"),
            Self::Paste => ("paste", "Paste"),
            Self::PasteSelection => ("paste-selection", "Paste the selection"),
            Self::SelectAll => ("select-all", "Select all"),
            Self::Search => ("search", "Search"),
            Self::ScrollPageUp => ("scroll-page-up", "Scroll up one page"),
            Self::ScrollPageDown => ("scroll-page-down", "Scroll down one page"),
            Self::ScrollTop => ("scroll-top", "Scroll to the top"),
            Self::ScrollBottom => ("scroll-bottom", "Scroll to the bottom"),
            Self::FontLarger => ("font-larger", "Increase the font size"),
            Self::FontSmaller => ("font-smaller", "Decrease the font size"),
            Self::FontReset => ("font-reset", "Reset the font size"),
            Self::ToggleTabs => ("toggle-tabs", "Show or hide the tab list"),
            Self::ToggleTools => ("toggle-tools", "Show or hide places and commands"),
            Self::ToggleBroadcast => ("toggle-broadcast", "Type into all panes of the tab"),
            Self::ToggleFullscreen => ("toggle-fullscreen", "Toggle full screen"),
            Self::ConnectHost => ("connect-host", "Connect to a host"),
            Self::AttachExisting => ("attach-existing", "Attach panes that exist on a host"),
            Self::Preferences => ("preferences", "Open the preferences"),
            Self::Leader => ("leader", "Start a command shortcut"),
            Self::NewWindow => ("new-window", "Open a new window"),
            Self::Quit => ("quit", "Quit"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn every_action_is_listed_once_in_declaration_order() {
        let all = Action::all();
        assert_eq!(all.len(), 54);
        let mut sorted = all.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, all);
    }

    #[test]
    fn names_are_unique_kebab_case_and_round_trip() {
        let mut seen = HashSet::new();
        for action in Action::all() {
            let name = action.name();
            assert!(
                name.chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'),
                "{name}"
            );
            assert!(seen.insert(name.clone()), "{name} is used twice");
            assert_eq!(Action::from_name(&name), Some(action));
        }
    }

    #[test]
    fn well_known_names_are_stable() {
        let cases = [
            ("new-tab", Action::NewTab),
            ("tab-1", Action::Tab(1)),
            ("tab-9", Action::Tab(9)),
            ("split-right", Action::SplitRight),
            ("paste-selection", Action::PasteSelection),
            ("scroll-page-up", Action::ScrollPageUp),
            ("toggle-fullscreen", Action::ToggleFullscreen),
            ("attach-existing", Action::AttachExisting),
            ("quit", Action::Quit),
        ];
        for (name, action) in cases {
            assert_eq!(action.name(), name);
            assert_eq!(Action::from_name(name), Some(action));
        }
    }

    #[test]
    fn names_are_read_leniently_but_unknown_ones_are_refused() {
        assert_eq!(Action::from_name("  New-Tab "), Some(Action::NewTab));
        for unknown in ["", "tab", "tab-0", "tab-10", "none", "newtab", "new_tab"] {
            assert_eq!(Action::from_name(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn every_action_has_a_description() {
        let mut seen = HashSet::new();
        for action in Action::all() {
            let description = action.description();
            assert_ne!(description, "");
            assert!(
                seen.insert(description.clone()),
                "{description} is used twice"
            );
        }
        assert_eq!(Action::Tab(3).description(), "Switch to tab 3");
        assert_eq!(Action::Tab(9).description(), "Switch to the last tab");
    }
}
