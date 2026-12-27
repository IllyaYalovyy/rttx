//! What the list of tabs says about each of them.

use rttx_client::State;
use rttx_model::hosts::{Host, HostKey, HostKind};
use rttx_model::layout::PaneRef;
use rttx_model::session::{Tab, TabId};

use super::{Stored, Workspace};

/// What goes on in a tab, the most pressing first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Activity {
    /// A pane rang its bell or posted a notification while out of sight.
    Alert,
    /// A program in it is writing.
    Working,
    /// Something was written that nobody has seen yet.
    Unread,
    /// Nothing.
    Quiet,
}

/// How it stands with the hosts of a tab's panes, the worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Health {
    /// A host cannot be reached, and nothing is being tried.
    Failed,
    /// A host is not connected; it is tried again.
    Away,
    /// A link is being set up.
    Connecting,
    /// Every host is connected.
    Connected,
}

/// One row of the list of tabs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TabSummary {
    /// The tab.
    pub(crate) id: TabId,
    /// Its name.
    pub(crate) name: String,
    /// A pane of it is on another computer.
    pub(crate) remote: bool,
    /// How its hosts are.
    pub(crate) health: Health,
    /// What goes on in it.
    pub(crate) activity: Activity,
    /// Where its focused pane is: the host, unless it is this computer, and
    /// the directory or what the program calls itself.
    pub(crate) place: String,
    /// It is the one in front.
    pub(crate) active: bool,
}

/// `path` with the home directory written as `~`.
fn tilde(path: &str, home: Option<&str>) -> String {
    let rest = home
        .filter(|home| !home.is_empty() && *home != "/")
        .and_then(|home| path.strip_prefix(home))
        .filter(|rest| rest.is_empty() || rest.starts_with('/'));
    rest.map_or_else(|| path.to_owned(), |rest| format!("~{rest}"))
}

/// Where the user's files are on a host, as far as can be told from here.
fn home_on(
    host: Option<&Host>,
    local_home: Option<&str>,
    local_user: Option<&str>,
) -> Option<String> {
    let Some(HostKind::Ssh { destination, .. }) = host.map(|host| &host.kind) else {
        return local_home.map(str::to_owned);
    };
    // `ssh` logs in as the named user, or as the one here.
    let user = destination
        .rsplit_once('@')
        .map(|(user, _)| user)
        .or(local_user)?;
    Some(if user == "root" {
        "/root".to_owned()
    } else {
        format!("/home/{user}")
    })
}

/// Titles that say nothing a directory would not: a bare shell, or the
/// `user@host:path` many prompts set.
fn says_nothing(title: &str) -> bool {
    let shell = ["bash", "zsh", "fish", "sh", "shell"].contains(&title);
    let prompt = title
        .split_once('@')
        .is_some_and(|(user, rest)| !user.contains(' ') && rest.contains(':'));
    title.is_empty() || shell || prompt
}

impl Workspace {
    /// The rows of the list of tabs, in order.
    pub(crate) fn tab_summaries(&self) -> Vec<TabSummary> {
        let active = self.session.active().map(|tab| tab.id);
        self.session
            .tabs
            .iter()
            .map(|tab| self.summary(tab, active == Some(tab.id)))
            .collect()
    }

    fn summary(&self, tab: &Tab, active: bool) -> TabSummary {
        let panes = tab.layout.panes();
        let health = panes
            .iter()
            .map(|pane| self.health(&pane.host))
            .min()
            .unwrap_or(Health::Connected);
        let shown = |pane: &PaneRef| self.panes.get(pane);
        let activity = if panes.iter().any(|pane| {
            shown(pane).is_some_and(|shown| shown.alerted)
                || self.info(pane).is_some_and(|info| info.attention)
        }) {
            Activity::Alert
        } else if panes
            .iter()
            .any(|pane| self.info(pane).is_some_and(|info| info.busy))
        {
            Activity::Working
        } else if panes
            .iter()
            .any(|pane| shown(pane).is_some_and(|shown| shown.unread))
        {
            Activity::Unread
        } else {
            Activity::Quiet
        };
        let place = tab
            .focused
            .as_ref()
            .or_else(|| panes.first())
            .map_or_else(String::new, |pane| self.whereabouts(pane));
        TabSummary {
            id: tab.id,
            name: tab.name.clone(),
            remote: panes.iter().any(|pane| !pane.host.is_local()),
            health,
            activity,
            place,
            active,
        }
    }

    fn health(&self, host: &HostKey) -> Health {
        match self.link(host).map(|link| &link.state) {
            Some(State::Online(_)) => Health::Connected,
            Some(State::Offline { retry: None, .. }) => Health::Failed,
            Some(State::Offline { retry: Some(_), .. }) => Health::Away,
            Some(State::Connecting | State::Installing | State::Updating) | None => {
                Health::Connecting
            }
        }
    }

    /// Where a pane is, in few words.
    fn whereabouts(&self, pane: &PaneRef) -> String {
        let host = self.hosts.get(&pane.host);
        let info = self.info(pane);
        let directory = info.and_then(|info| info.cwd.as_deref()).map(|cwd| {
            let home = home_on(host, self.home.as_deref(), self.user.as_deref());
            tilde(cwd, home.as_deref())
        });
        let what = directory.or_else(|| {
            info.map(|info| info.name.clone().unwrap_or_else(|| info.title.clone()))
                .filter(|title| !says_nothing(title))
        });
        let host = (!pane.host.is_local())
            .then(|| host.map_or_else(|| pane.host.to_string(), |host| host.title().to_owned()));
        match (host, what) {
            (Some(host), Some(what)) => format!("{host} · {what}"),
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => String::new(),
        }
    }

    /// Shows or hides the list of tabs.
    pub(crate) fn toggle_tabs(&mut self) {
        self.session.tabs_hidden = !self.session.tabs_hidden;
        self.save(Stored::Session);
    }

    /// Remembers how large the window is, for the next start.
    pub(crate) fn window_resized(&mut self, width: u32, height: u32) {
        if self.session.window != Some((width, height)) {
            self.session.window = Some((width, height));
            self.save(Stored::Session);
        }
    }

    /// Closes a tab with all of its panes, after asking when programs
    /// run in them.
    pub(crate) fn close_tab(&mut self, tab: TabId) {
        if let Some(tab) = self.session.tab(tab) {
            let panes = tab.layout.panes();
            self.close(panes);
        }
    }

    /// Closes every tab but one, with their panes.
    pub(crate) fn close_other_tabs(&mut self, kept: TabId) {
        let panes = self
            .session
            .tabs
            .iter()
            .filter(|tab| tab.id != kept)
            .flat_map(|tab| tab.layout.panes())
            .collect();
        self.close(panes);
    }

    /// Takes a tab out of the list. Its panes keep running on their
    /// hosts, where the list of hosts shows them.
    pub(crate) fn hide_tab(&mut self, tab: TabId) {
        if let Some(tab) = self.session.tab(tab) {
            for pane in tab.layout.panes() {
                self.hide(&pane);
            }
        }
    }

    /// Moves a tab one place up or down the list.
    pub(crate) fn move_tab(&mut self, tab: TabId, down: bool) {
        let Some(index) = self.session.tabs.iter().position(|other| other.id == tab) else {
            return;
        };
        let to = if down {
            index + 1
        } else {
            index.saturating_sub(1)
        };
        if to != index && self.session.move_tab(tab, to) {
            self.save(Stored::Session);
        }
    }

    /// A tab was pressed in the list: it is shown, and goes with the
    /// pointer until the button is let go of.
    pub(crate) fn pick_up_tab(&mut self, tab: TabId) {
        self.activate(tab);
        self.carried_tab = Some(tab);
    }

    /// The pointer came to the row at `index` of the list: a tab that is
    /// carried takes that place.
    pub(crate) fn carry_tab_to(&mut self, index: usize) {
        let Some(tab) = self.carried_tab else {
            return;
        };
        let from = self.session.tabs.iter().position(|other| other.id == tab);
        if from.is_some_and(|from| from != index) && self.session.move_tab(tab, index) {
            self.save(Stored::Session);
        }
    }

    /// The button was let go of: a carried tab stays where it is.
    pub(crate) fn put_tab_down(&mut self) {
        self.carried_tab = None;
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn the_home_directory_is_written_as_a_tilde() {
        assert_eq!(tilde("/home/me", Some("/home/me")), "~");
        assert_eq!(tilde("/home/me/src/rttx", Some("/home/me")), "~/src/rttx");
        assert_eq!(tilde("/home/meadow", Some("/home/me")), "/home/meadow");
        assert_eq!(tilde("/srv/www", Some("/home/me")), "/srv/www");
        assert_eq!(tilde("/srv/www", None), "/srv/www");
        assert_eq!(tilde("/srv", Some("/")), "/srv");
    }

    #[test]
    fn the_home_on_another_host_follows_the_user_ssh_logs_in_as() {
        let ssh = |destination: &str| Host {
            kind: HostKind::ssh(destination),
            ..Host::local()
        };
        let home = |host: &Host| home_on(Some(host), Some("/Users/me"), Some("me"));
        assert_eq!(home(&Host::local()).as_deref(), Some("/Users/me"));
        assert_eq!(home(&ssh("build")).as_deref(), Some("/home/me"));
        assert_eq!(home(&ssh("deploy@build")).as_deref(), Some("/home/deploy"));
        assert_eq!(home(&ssh("root@build")).as_deref(), Some("/root"));
        assert_eq!(home_on(Some(&ssh("build")), None, None), None);
    }

    #[test]
    fn titles_that_repeat_the_prompt_or_name_a_shell_say_nothing() {
        for title in ["", "bash", "zsh", "me@host:~/src", "me@host: ~"] {
            assert!(says_nothing(title), "{title}");
        }
        for title in ["vim main.rs", "htop", "mail me@example.org"] {
            assert!(!says_nothing(title), "{title}");
        }
    }
}
