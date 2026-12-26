//! Choosing a saved command by typing its shortcut after the leader key.

use uuid::Uuid;

use crate::library::Command;

/// Where a leader sequence stands after a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaderState {
    /// What was typed so far begins at least one shortcut; keep typing.
    Pending,
    /// The shortcut of the command with this identifier was typed.
    Matched(Uuid),
    /// No shortcut begins with what was typed.
    NoMatch,
}

/// Follows the characters typed after the leader key.
///
/// Shortcuts are compared without regard to blanks and letter case, so the
/// shortcut `g s` is typed as `g`, `s`. A shortcut that is the beginning of
/// a longer one wins as soon as it is complete; the longer one can then
/// never be typed. Of two commands with the same shortcut the first wins.
#[derive(Clone, Debug)]
pub struct LeaderMatcher {
    shortcuts: Vec<(String, Uuid)>,
    typed: String,
}

impl LeaderMatcher {
    /// A matcher for the commands that have a shortcut.
    pub fn new(commands: &[Command]) -> Self {
        let shortcuts = commands
            .iter()
            .filter_map(|command| {
                let shortcut = normalize(command.shortcut.as_deref()?);
                (!shortcut.is_empty()).then_some((shortcut, command.id))
            })
            .collect();
        Self {
            shortcuts,
            typed: String::new(),
        }
    }

    /// Takes the next typed character and reports where the sequence
    /// stands. After [`LeaderState::Matched`] or [`LeaderState::NoMatch`]
    /// the matcher starts over.
    pub fn push(&mut self, ch: char) -> LeaderState {
        if !ch.is_whitespace() {
            self.typed.extend(ch.to_lowercase());
        }
        let exact = self
            .shortcuts
            .iter()
            .find(|(shortcut, _)| *shortcut == self.typed);
        if let Some((_, id)) = exact {
            self.typed.clear();
            return LeaderState::Matched(*id);
        }
        let pending = self
            .shortcuts
            .iter()
            .any(|(shortcut, _)| shortcut.starts_with(&self.typed));
        if pending {
            LeaderState::Pending
        } else {
            self.typed.clear();
            LeaderState::NoMatch
        }
    }

    /// What was typed since the sequence started, in lower case and without
    /// blanks, for showing it while the sequence is pending.
    pub fn typed(&self) -> &str {
        &self.typed
    }

    /// Abandons the sequence typed so far.
    pub fn reset(&mut self) {
        self.typed.clear();
    }
}

fn normalize(shortcut: &str) -> String {
    shortcut
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn command(shortcut: Option<&str>) -> Command {
        Command {
            shortcut: shortcut.map(str::to_owned),
            ..Command::new("title", "body")
        }
    }

    fn type_keys(matcher: &mut LeaderMatcher, keys: &str) -> Vec<LeaderState> {
        keys.chars().map(|ch| matcher.push(ch)).collect()
    }

    #[test]
    fn typing_a_shortcut_matches_its_command() {
        let commands = [
            command(Some("g s")),
            command(Some("g l")),
            command(Some("d")),
        ];
        let mut matcher = LeaderMatcher::new(&commands);

        assert_eq!(
            type_keys(&mut matcher, "gs"),
            [LeaderState::Pending, LeaderState::Matched(commands[0].id)]
        );
        assert_eq!(
            type_keys(&mut matcher, "gl"),
            [LeaderState::Pending, LeaderState::Matched(commands[1].id)]
        );
        assert_eq!(
            type_keys(&mut matcher, "d"),
            [LeaderState::Matched(commands[2].id)]
        );
    }

    #[test]
    fn a_key_that_starts_no_shortcut_ends_the_sequence() {
        let commands = [command(Some("g s"))];
        let mut matcher = LeaderMatcher::new(&commands);

        assert_eq!(type_keys(&mut matcher, "x"), [LeaderState::NoMatch]);
        assert_eq!(
            type_keys(&mut matcher, "gx"),
            [LeaderState::Pending, LeaderState::NoMatch]
        );
        // The matcher starts over after a miss.
        assert_eq!(
            type_keys(&mut matcher, "gs"),
            [LeaderState::Pending, LeaderState::Matched(commands[0].id)]
        );
    }

    #[test]
    fn blanks_and_case_are_ignored_on_both_sides() {
        let commands = [command(Some(" G  s ")), command(Some("Ä"))];
        let mut matcher = LeaderMatcher::new(&commands);

        assert_eq!(
            type_keys(&mut matcher, "g S"),
            [
                LeaderState::Pending,
                LeaderState::Pending,
                LeaderState::Matched(commands[0].id)
            ]
        );
        assert_eq!(
            type_keys(&mut matcher, "ä"),
            [LeaderState::Matched(commands[1].id)]
        );
    }

    #[test]
    fn commands_without_a_shortcut_are_never_matched() {
        let commands = [command(None), command(Some("")), command(Some("  "))];
        let mut matcher = LeaderMatcher::new(&commands);
        assert_eq!(type_keys(&mut matcher, "a"), [LeaderState::NoMatch]);
        assert_eq!(type_keys(&mut matcher, " "), [LeaderState::NoMatch]);
        assert_eq!(LeaderMatcher::new(&[]).push('a'), LeaderState::NoMatch);
    }

    #[test]
    fn a_complete_shortcut_wins_over_a_longer_one() {
        let commands = [command(Some("gs")), command(Some("g")), command(Some("g"))];
        let mut matcher = LeaderMatcher::new(&commands);
        assert_eq!(
            type_keys(&mut matcher, "g"),
            [LeaderState::Matched(commands[1].id)]
        );
    }

    #[test]
    fn the_pending_keys_can_be_shown_and_abandoned() {
        let commands = [command(Some("a b c"))];
        let mut matcher = LeaderMatcher::new(&commands);
        assert_eq!(type_keys(&mut matcher, "A "), [LeaderState::Pending; 2]);
        assert_eq!(matcher.typed(), "a");

        matcher.reset();
        assert_eq!(matcher.typed(), "");
        assert_eq!(matcher.push('b'), LeaderState::NoMatch);
    }
}
