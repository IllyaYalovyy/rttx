//! Deciding which command to start again after a reboot.

use regex::Regex;
use rttx_proto::message::RerunRule;

/// The command to run in place of `interrupted`, the command line that was
/// running when the host went down.
///
/// The first rule whose pattern matches decides. Its command may refer to
/// what the pattern captured: `$1`, `${name}`, and `$0` for the whole match.
/// A rule with a pattern that does not compile is skipped.
pub(crate) fn command(rules: &[RerunRule], interrupted: &str) -> Option<String> {
    rules.iter().find_map(|rule| {
        let captures = Regex::new(&rule.pattern).ok()?.captures(interrupted)?;
        let mut command = String::new();
        captures.expand(&rule.command, &mut command);
        Some(command)
    })
}

/// Why a rule cannot be used, if it cannot.
pub(crate) fn check(rule: &RerunRule) -> Result<(), String> {
    Regex::new(&rule.pattern)
        .map(drop)
        .map_err(|error| format!("{}: {error}", rule.pattern))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(pattern: &str, command: &str) -> RerunRule {
        RerunRule {
            pattern: pattern.to_owned(),
            command: command.to_owned(),
        }
    }

    #[test]
    fn the_first_matching_rule_decides() {
        let rules = [
            rule(r"^claude(\s.*)?$", "claude --continue"),
            rule(r"^(vim|nvim) (?<file>.+)$", "$1 ${file}"),
            rule(r".*", "never reached for vim"),
        ];
        assert_eq!(
            command(&rules, "claude").as_deref(),
            Some("claude --continue")
        );
        assert_eq!(
            command(&rules, "claude --model x").as_deref(),
            Some("claude --continue")
        );
        assert_eq!(
            command(&rules, "nvim src/main.rs").as_deref(),
            Some("nvim src/main.rs")
        );
    }

    #[test]
    fn a_command_no_rule_matches_is_not_run_again() {
        let rules = [rule(r"^claude$", "claude --continue")];
        assert_eq!(command(&rules, "rm -rf build"), None);
        assert_eq!(command(&[], "claude"), None);
    }

    #[test]
    fn the_whole_match_can_be_reused() {
        let rules = [rule(r"^tail -f .*$", "$0")];
        assert_eq!(
            command(&rules, "tail -f /var/log/x").as_deref(),
            Some("tail -f /var/log/x")
        );
    }

    #[test]
    fn a_broken_rule_is_skipped_and_reported() {
        let rules = [rule("(", "x"), rule("^a$", "b")];
        assert_eq!(command(&rules, "a").as_deref(), Some("b"));
        assert!(check(&rules[0]).is_err());
        assert_eq!(check(&rules[1]), Ok(()));
    }
}
