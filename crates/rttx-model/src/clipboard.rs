//! Checks and clean-up applied to text on its way to and from the clipboard.

use crate::settings::PasteGuard;

/// Why a paste should be confirmed before it is sent to a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteRisk {
    /// The text contains control characters other than tab and line breaks,
    /// which a program may take as commands.
    ControlCharacters,
    /// The text contains line breaks and the program reads pasted text like
    /// typed text, so a shell would run each line as it arrives.
    Multiline {
        /// Number of lines in the text.
        lines: usize,
    },
    /// The text is longer than the configured limit.
    Large {
        /// Length of the text in bytes.
        bytes: usize,
    },
}

/// Decides whether pasting `text` needs the user's confirmation.
///
/// `bracketed` says whether the program in the pane asked for bracketed
/// paste, which lets it tell pasted text from typed text. The checks, most
/// serious first:
///
/// 1. Control characters other than tab, line feed and carriage return are
///    always reported.
/// 2. With `guard.multiline`, a line break is reported unless `bracketed`:
///    a shell without bracketed paste runs every complete line at once. One
///    line that ends with a line break counts, because it would run too.
/// 3. More than `guard.max_bytes` bytes are reported.
///
/// Returns `None` when the paste is harmless or the guard is disabled.
pub fn paste_needs_confirmation(
    text: &str,
    guard: &PasteGuard,
    bracketed: bool,
) -> Option<PasteRisk> {
    if !guard.enabled {
        return None;
    }
    let is_dangerous = |ch: char| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r');
    if text.chars().any(is_dangerous) {
        return Some(PasteRisk::ControlCharacters);
    }
    if guard.multiline && !bracketed && text.contains(['\n', '\r']) {
        return Some(PasteRisk::Multiline {
            lines: count_lines(text),
        });
    }
    if text.len() > guard.max_bytes {
        return Some(PasteRisk::Large { bytes: text.len() });
    }
    None
}

/// Number of lines, where `\r\n`, `\n` and `\r` each end a line and a final
/// line break does not start another line.
fn count_lines(text: &str) -> usize {
    let unified = text.replace("\r\n", "\n");
    let breaks = unified.matches(['\n', '\r']).count();
    let last_line_is_open = !unified.ends_with(['\n', '\r']);
    breaks + usize::from(last_line_is_open)
}

/// Joins the lines of `text` into one, for pasting where a line break
/// would run what was pasted so far: every run of blanks and line breaks
/// becomes one space, and those at the ends are dropped.
pub fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Tidies text taken from a pane before it goes to the clipboard.
///
/// With `trim_trailing` unset the text is returned unchanged. Otherwise:
///
/// * Spaces and tabs at the end of every line are removed. Lines are
///   separated by `\n`; a `\r` directly before it stays part of the break.
/// * The number of lines stays the same: blank lines are kept, including
///   lines that consisted only of blanks.
/// * If the text then ends with a line break that follows a non-empty line,
///   that one break is removed, so copying a whole line and pasting it into
///   a shell does not run it. Blank lines at the end of the text are left
///   alone: `"a\n\n"` stays as it is, and so does text consisting only of
///   line breaks.
pub fn clean_copied_text(text: &str, trim_trailing: bool) -> String {
    if !trim_trailing {
        return text.to_owned();
    }
    let blank = [' ', '\t'];
    let mut cleaned = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            cleaned.push('\n');
        }
        match line.strip_suffix('\r') {
            Some(content) => {
                cleaned.push_str(content.trim_end_matches(blank));
                cleaned.push('\r');
            }
            None => cleaned.push_str(line.trim_end_matches(blank)),
        }
    }

    let without_break = cleaned
        .strip_suffix("\r\n")
        .or_else(|| cleaned.strip_suffix('\n'));
    if let Some(body) = without_break
        && !body.is_empty()
        && !body.ends_with(['\n', '\r'])
    {
        cleaned.truncate(body.len());
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn several_lines_become_one_without_the_breaks_a_shell_would_run() {
        assert_eq!(
            single_line("make clean \n\tmake -j8\r\n"),
            "make clean make -j8"
        );
        assert_eq!(single_line("one line"), "one line");
        assert_eq!(single_line(" \n "), "");
    }

    fn guard() -> PasteGuard {
        PasteGuard {
            enabled: true,
            multiline: true,
            max_bytes: 20,
            ..PasteGuard::default()
        }
    }

    #[test]
    fn a_short_single_line_is_harmless() {
        assert_eq!(paste_needs_confirmation("ls -la", &guard(), false), None);
        assert_eq!(paste_needs_confirmation("a\tb", &guard(), false), None);
        assert_eq!(paste_needs_confirmation("", &guard(), false), None);
    }

    #[test]
    fn several_lines_are_risky_without_bracketed_paste() {
        let cases = [
            ("a\nb", 2),
            ("a\nb\n", 2),
            ("a\r\nb\r\nc", 3),
            ("a\rb", 2),
            ("ls\n", 1),
            ("\n", 1),
            ("\n\n", 2),
        ];
        for (text, lines) in cases {
            assert_eq!(
                paste_needs_confirmation(text, &guard(), false),
                Some(PasteRisk::Multiline { lines }),
                "{text:?}"
            );
        }
    }

    #[test]
    fn several_lines_are_fine_with_bracketed_paste() {
        assert_eq!(paste_needs_confirmation("a\nb\nc", &guard(), true), None);
    }

    #[test]
    fn the_multiline_check_can_be_switched_off() {
        let guard = PasteGuard {
            multiline: false,
            ..guard()
        };
        assert_eq!(paste_needs_confirmation("a\nb", &guard, false), None);
    }

    #[test]
    fn control_characters_are_always_risky() {
        for text in [
            "\u{1b}[201~rm -rf",
            "a\u{7}",
            "a\u{0}b",
            "a\u{7f}",
            "a\u{9b}b",
        ] {
            for bracketed in [false, true] {
                assert_eq!(
                    paste_needs_confirmation(text, &guard(), bracketed),
                    Some(PasteRisk::ControlCharacters),
                    "{text:?}"
                );
            }
        }
    }

    #[test]
    fn control_characters_outrank_the_other_risks() {
        let text = "line one\nline two with an escape \u{1b} and more than twenty bytes";
        assert_eq!(
            paste_needs_confirmation(text, &guard(), false),
            Some(PasteRisk::ControlCharacters)
        );
    }

    #[test]
    fn a_paste_over_the_limit_is_large() {
        let exactly = "x".repeat(20);
        let over = "x".repeat(21);
        assert_eq!(paste_needs_confirmation(&exactly, &guard(), true), None);
        assert_eq!(
            paste_needs_confirmation(&over, &guard(), true),
            Some(PasteRisk::Large { bytes: 21 })
        );
        // The size is counted in bytes, not characters.
        assert_eq!(
            paste_needs_confirmation("ééééééééééé", &guard(), true),
            Some(PasteRisk::Large { bytes: 22 })
        );
    }

    #[test]
    fn a_disabled_guard_lets_everything_through() {
        let guard = PasteGuard {
            enabled: false,
            ..guard()
        };
        let text = "a\nb\u{1b} and a lot more text than the limit";
        assert_eq!(paste_needs_confirmation(text, &guard, false), None);
    }

    #[test]
    fn copied_lines_lose_their_trailing_blanks() {
        let cases = [
            ("ls -la   ", "ls -la"),
            ("a  \nb\t\t\nc", "a\nb\nc"),
            ("  indented  ", "  indented"),
            ("a\t b", "a\t b"),
            ("a  \r\nb  ", "a\r\nb"),
            ("", ""),
            ("   ", ""),
            ("plain", "plain"),
        ];
        for (text, expected) in cases {
            assert_eq!(clean_copied_text(text, true), expected, "{text:?}");
        }
    }

    #[test]
    fn the_line_structure_is_kept() {
        let cases = [
            ("a\n\nb", "a\n\nb"),
            ("a\n   \nb", "a\n\nb"),
            ("\n\na", "\n\na"),
            ("a\n\n", "a\n\n"),
            ("a\n  \n", "a\n\n"),
        ];
        for (text, expected) in cases {
            assert_eq!(clean_copied_text(text, true), expected, "{text:?}");
        }
    }

    #[test]
    fn one_final_line_break_after_text_is_dropped() {
        let cases = [
            ("ls -la\n", "ls -la"),
            ("ls -la  \n", "ls -la"),
            ("a\nb\n", "a\nb"),
            ("a\r\nb\r\n", "a\r\nb"),
            ("\n", "\n"),
            ("\n\n", "\n\n"),
            ("   \n", "\n"),
        ];
        for (text, expected) in cases {
            assert_eq!(clean_copied_text(text, true), expected, "{text:?}");
        }
    }

    #[test]
    fn without_trimming_the_text_is_copied_exactly() {
        for text in ["a  \nb\t\n", "ls\n", "", "  "] {
            assert_eq!(clean_copied_text(text, false), text);
        }
    }
}
