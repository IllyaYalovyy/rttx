//! Watches the PTY stream for what the emulator does not expose.
//!
//! Three things are needed that the emulator keeps to itself or ignores:
//!
//! - Operating system commands that describe what the shell is doing: the
//!   working directory (OSC 7), command boundaries (OSC 133 and 633) and
//!   desktop notifications (OSC 9, 99 and 777).
//! - The scroll region, which is part of the terminal's state but cannot be
//!   read back, so it is recorded as the program sets it.
//! - Where the stream is *between* sequences. A snapshot taken in the middle
//!   of an escape sequence must carry the unfinished bytes, or the rest of the
//!   sequence would later be printed as text.

use alacritty_terminal::vte::{Params, Parser, Perform};

use crate::Effect;

const ESC: u8 = 0x1b;
/// Cancel and substitute abort the sequence in progress.
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

/// Scroll region as the program requested it: the raw parameters of DECSTBM.
pub(crate) type ScrollRegion = (usize, Option<usize>);

/// Incremental scanner; sequences may span any number of chunks.
#[derive(Default)]
pub(crate) struct StreamScanner {
    parser: Parser,
    /// Bytes of the sequence (or character) the stream is in the middle of.
    unfinished: Vec<u8>,
    scroll_region: Option<ScrollRegion>,
}

impl StreamScanner {
    /// Feeds a chunk and appends what it found to `effects`.
    pub(crate) fn scan(&mut self, bytes: &[u8], effects: &mut Vec<Effect>) {
        let mut collector = Collector {
            effects,
            scroll_region: &mut self.scroll_region,
            finished: false,
            in_sequence: false,
        };
        // Start of the unfinished sequence within `bytes`, if the stream is
        // inside one. A sequence carried over from earlier chunks starts at 0.
        let mut sequence = (!self.unfinished.is_empty()).then_some(0);
        let mut at = 0;
        while at < bytes.len() {
            if sequence.is_none() {
                let rest = &bytes[at..];
                let text = rest
                    .iter()
                    .position(|&byte| byte == ESC)
                    .unwrap_or(rest.len());
                self.parser.advance(&mut collector, &rest[..text]);
                at += text;
                if at == bytes.len() {
                    break;
                }
                sequence = Some(at);
                self.unfinished.clear();
            }

            collector.finished = false;
            collector.in_sequence = true;
            at += self
                .parser
                .advance_until_terminated(&mut collector, &bytes[at..]);
            collector.in_sequence = false;
            if !collector.finished {
                break;
            }
            self.unfinished.clear();
            // A string terminated by ESC leaves the parser inside the escape
            // sequence that the ESC begins.
            sequence = (bytes[at - 1] == ESC).then_some(at - 1);
        }

        let start = sequence.unwrap_or_else(|| bytes.len() - incomplete_utf8_suffix(bytes));
        self.unfinished.extend_from_slice(&bytes[start..]);
    }

    /// Bytes received since the stream was last between sequences.
    ///
    /// Feeding them to a fresh parser puts it in the same state as this one.
    pub(crate) fn unfinished(&self) -> &[u8] {
        &self.unfinished
    }

    /// The scroll region the program set, if it is not the whole screen.
    pub(crate) const fn scroll_region(&self) -> Option<ScrollRegion> {
        self.scroll_region
    }

    /// Records a scroll region set or reset outside the stream.
    pub(crate) const fn set_scroll_region(&mut self, region: Option<ScrollRegion>) {
        self.scroll_region = region;
    }
}

/// Length of a UTF-8 character cut off at the end of `bytes`.
fn incomplete_utf8_suffix(bytes: &[u8]) -> usize {
    let tail = &bytes[bytes.len().saturating_sub(3)..];
    for (back, &byte) in tail.iter().rev().enumerate() {
        let needed = match byte {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            // A continuation byte: keep looking for its lead byte.
            0x80..=0xbf => continue,
            _ => return 0,
        };
        let have = back + 1;
        return if have < needed { have } else { 0 };
    }
    0
}

struct Collector<'a> {
    effects: &'a mut Vec<Effect>,
    scroll_region: &'a mut Option<ScrollRegion>,
    /// Set when a callback shows that the sequence being watched is over.
    finished: bool,
    /// Whether the scanner is inside an escape sequence and wants to stop at
    /// its end.
    in_sequence: bool,
}

impl Perform for Collector<'_> {
    fn terminated(&self) -> bool {
        self.in_sequence && self.finished
    }

    // Text after an escape sequence means the sequence is over. This is how
    // the end of a sequence the parser silently discards is noticed.
    fn print(&mut self, _c: char) {
        self.finished = true;
    }

    fn execute(&mut self, byte: u8) {
        if matches!(byte, CAN | SUB) {
            self.finished = true;
        }
    }

    fn unhook(&mut self) {
        self.finished = true;
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        self.finished = true;
        if action == 'r' && intermediates.is_empty() && !ignore {
            // Mirrors how the emulator reads DECSTBM, so replaying the pair
            // later produces the same region.
            let mut values = params.iter().map(|param| usize::from(param[0]));
            let top = values.next().filter(|&top| top != 0).unwrap_or(1);
            let bottom = values.next().filter(|&bottom| bottom != 0);
            *self.scroll_region = (top != 1 || bottom.is_some()).then_some((top, bottom));
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        self.finished = true;
        if byte == b'c' && intermediates.is_empty() {
            // Full reset.
            *self.scroll_region = None;
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        self.finished = true;
        let text = |index: usize| {
            params
                .get(index)
                .map(|param| String::from_utf8_lossy(param))
        };
        let Some(code) = text(0) else { return };
        let effect = match (code.as_ref(), text(1).as_deref()) {
            ("7", Some(uri)) => file_uri_path(uri).map(Effect::Cwd),
            ("133", Some("A")) => Some(Effect::PromptStarted),
            ("133", Some("C")) => Some(Effect::CommandStarted(command_line(&params[2..]))),
            ("133", Some("D")) => Some(Effect::CommandFinished(
                text(2).and_then(|code| code.parse().ok()),
            )),
            ("633", Some("E")) => {
                text(2).map(|line| Effect::CommandStarted(Some(line.into_owned())))
            }
            // `OSC 9 ; 4 ; …` is a progress report, not a message.
            ("9", Some(body)) if body != "4" && !body.is_empty() => Some(Effect::Notification {
                title: String::new(),
                body: body.to_owned(),
            }),
            ("777", Some("notify")) => Some(Effect::Notification {
                title: text(2).unwrap_or_default().into_owned(),
                body: text(3).unwrap_or_default().into_owned(),
            }),
            ("99", Some(metadata)) => kitty_notification(metadata, &text(2).unwrap_or_default()),
            _ => None,
        };
        self.effects.extend(effect);
    }
}

/// Extracts `cmdline=` or `cmdline_url=` from the options of `OSC 133 ; C`.
fn command_line(options: &[&[u8]]) -> Option<String> {
    options.iter().find_map(|option| {
        let option = String::from_utf8_lossy(option);
        option
            .strip_prefix("cmdline_url=")
            .map(percent_decode)
            .or_else(|| option.strip_prefix("cmdline=").map(str::to_owned))
    })
}

/// The simple form of kitty's notification protocol: one complete message.
fn kitty_notification(metadata: &str, payload: &str) -> Option<Effect> {
    let field = |key: &str| {
        metadata
            .split(':')
            .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='))
    };
    // Chunked (`d=0`) and non-text payloads are not supported; dropping them
    // is better than showing half a message.
    if field("d") == Some("0") || field("e") == Some("1") || payload.is_empty() {
        return None;
    }
    let (title, body) = if field("p") == Some("body") {
        (String::new(), payload.to_owned())
    } else {
        (payload.to_owned(), String::new())
    };
    Some(Effect::Notification { title, body })
}

/// Path of a `file://host/path` URI, as shells report the working directory.
fn file_uri_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    Some(percent_decode(path))
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok());
        match (
            bytes[index],
            hex.and_then(|pair| u8::from_str_radix(pair, 16).ok()),
        ) {
            (b'%', Some(byte)) => {
                out.push(byte);
                index += 3;
            }
            (byte, _) => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    fn scan(chunks: &[&[u8]]) -> Vec<Effect> {
        let mut scanner = StreamScanner::default();
        let mut effects = Vec::new();
        for chunk in chunks {
            scanner.scan(chunk, &mut effects);
        }
        effects
    }

    #[test]
    fn working_directory_is_decoded_from_a_file_uri() {
        let effects = scan(&[b"\x1b]7;file://host/home/me/My%20Docs\x07"]);
        assert_eq!(effects, vec![Effect::Cwd("/home/me/My Docs".into())]);
    }

    #[test]
    fn working_directory_without_a_path_is_ignored() {
        assert_eq!(
            scan(&[b"\x1b]7;file://host\x07", b"\x1b]7;nonsense\x07"]),
            vec![]
        );
    }

    #[test]
    fn command_boundaries_are_reported_in_order() {
        let effects = scan(&[
            b"\x1b]133;A\x1b\\$ ",
            b"\x1b]133;C;cmdline_url=make%20test\x1b\\",
            b"output\r\n\x1b]133;D;2\x1b\\",
        ]);
        assert_eq!(
            effects,
            vec![
                Effect::PromptStarted,
                Effect::CommandStarted(Some("make test".into())),
                Effect::CommandFinished(Some(2)),
            ]
        );
    }

    #[test]
    fn command_start_without_a_command_line_is_still_a_start() {
        assert_eq!(
            scan(&[b"\x1b]133;C\x07"]),
            vec![Effect::CommandStarted(None)]
        );
        assert_eq!(
            scan(&[b"\x1b]133;D\x07"]),
            vec![Effect::CommandFinished(None)]
        );
    }

    #[test]
    fn vscode_command_line_report_is_understood() {
        assert_eq!(
            scan(&[b"\x1b]633;E;cargo build\x07"]),
            vec![Effect::CommandStarted(Some("cargo build".into()))]
        );
    }

    #[test]
    fn a_sequence_split_across_chunks_is_reassembled() {
        let effects = scan(&[b"\x1b]7;file://h/tm", b"p/a\x1b", b"\\"]);
        assert_eq!(effects, vec![Effect::Cwd("/tmp/a".into())]);
    }

    #[test]
    fn notifications_from_three_dialects() {
        let effects = scan(&[
            b"\x1b]9;build done\x07",
            b"\x1b]777;notify;Title;Body text\x07",
            b"\x1b]99;;Hello\x1b\\",
            b"\x1b]99;p=body;World\x1b\\",
        ]);
        let note = |title: &str, body: &str| Effect::Notification {
            title: title.into(),
            body: body.into(),
        };
        assert_eq!(
            effects,
            vec![
                note("", "build done"),
                note("Title", "Body text"),
                note("Hello", ""),
                note("", "World")
            ]
        );
    }

    #[test]
    fn progress_reports_and_partial_notifications_are_not_notifications() {
        assert_eq!(
            scan(&[b"\x1b]9;4;1;50\x07", b"\x1b]99;d=0;part\x07"]),
            vec![]
        );
    }

    #[test]
    fn unrelated_sequences_and_text_are_ignored() {
        assert_eq!(
            scan(&[b"plain \x1b[31mred\x1b[0m \x1b]0;title\x07 \x1b]52;c;aGk=\x07"]),
            vec![]
        );
    }

    fn unfinished_after(chunks: &[&[u8]]) -> Vec<u8> {
        let mut scanner = StreamScanner::default();
        for chunk in chunks {
            scanner.scan(chunk, &mut Vec::new());
        }
        scanner.unfinished().to_vec()
    }

    #[test]
    fn complete_sequences_leave_nothing_unfinished() {
        assert_eq!(
            unfinished_after(&[b"text \x1b[31mred\x1b[0m \x1b]0;t\x07 \x1b7 done"]),
            b""
        );
        assert_eq!(unfinished_after(&[b"\x1b]0;title\x1b\\"]), b"");
        assert_eq!(unfinished_after(&[b"\x1bP1$r0m\x1b\\"]), b"");
    }

    #[test]
    fn a_cut_inside_a_sequence_keeps_its_bytes() {
        assert_eq!(unfinished_after(&[b"abc\x1b[3"]), b"\x1b[3");
        assert_eq!(unfinished_after(&[b"abc\x1b"]), b"\x1b");
        assert_eq!(
            unfinished_after(&[b"\x1b]0;long ti", b"tle goes"]),
            b"\x1b]0;long title goes"
        );
        assert_eq!(
            unfinished_after(&[b"\x1b]0;t\x1b"]),
            b"\x1b",
            "inside a string terminator"
        );
        assert_eq!(
            unfinished_after(&[b"\x1bP1$r", b"0m"]),
            b"\x1bP1$r0m",
            "inside a control string"
        );
    }

    #[test]
    fn a_sequence_finished_by_a_later_chunk_is_forgotten() {
        assert_eq!(unfinished_after(&[b"\x1b[3", b"1mtext"]), b"");
        assert_eq!(unfinished_after(&[b"\x1b[3", b"1m\x1b[4"]), b"\x1b[4");
    }

    #[test]
    fn cancelled_and_discarded_sequences_end_at_the_next_text() {
        assert_eq!(unfinished_after(&[b"\x1b[3\x18text"]), b"");
        // More intermediates than any sequence has: the parser drops it.
        assert_eq!(unfinished_after(&[b"\x1b[  !!x", b"text"]), b"");
    }

    #[test]
    fn a_character_cut_in_half_is_unfinished() {
        let bytes = "日".as_bytes();
        assert_eq!(unfinished_after(&[&bytes[..1]]), &bytes[..1]);
        assert_eq!(unfinished_after(&[&bytes[..2]]), &bytes[..2]);
        assert_eq!(unfinished_after(&[bytes]), b"");
        assert_eq!(unfinished_after(&[&bytes[..2], &bytes[2..]]), b"");
    }

    #[test]
    fn scroll_region_is_recorded_and_reset() {
        let mut scanner = StreamScanner::default();
        let mut effects = Vec::new();
        scanner.scan(b"\x1b[2;10r", &mut effects);
        assert_eq!(scanner.scroll_region(), Some((2, Some(10))));
        scanner.scan(b"\x1b[5r", &mut effects);
        assert_eq!(scanner.scroll_region(), Some((5, None)));
        scanner.scan(b"\x1b[r", &mut effects);
        assert_eq!(scanner.scroll_region(), None);
        scanner.scan(b"\x1b[3;4r\x1bc", &mut effects);
        assert_eq!(scanner.scroll_region(), None);
    }
}
