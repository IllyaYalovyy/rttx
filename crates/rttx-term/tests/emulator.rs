//! Behaviour of the terminal engine, driven with real escape sequences.

use proptest::prelude::*;
use rttx_proto::input::{
    CellSide, Input, Key, KeyEvent, Mods, MouseButton, MouseEvent, MouseKind, NamedKey, Scroll,
    SelectionCommand, WheelEvent,
};
use rttx_proto::message::SearchQuery;
use rttx_proto::screen::{
    Attrs, Color, CursorShape, Frame, Modes, PALETTE_BACKGROUND, Palette, Rgb, Size, Span,
};
use rttx_term::{Effect, Emulator, Options};

fn emulator(cols: u16, rows: u16) -> Emulator {
    Emulator::new(Size::new(cols, rows), Options::default())
}

fn fed(cols: u16, rows: u16, bytes: &[u8]) -> Emulator {
    let mut emulator = emulator(cols, rows);
    emulator.advance(bytes);
    emulator
}

fn mouse(kind: MouseKind, col: u16, row: u16, side: CellSide, mods: Mods) -> Input {
    Input::Mouse(MouseEvent {
        kind,
        col,
        row,
        side,
        mods,
    })
}

fn press(clicks: u8) -> MouseKind {
    MouseKind::Press {
        button: MouseButton::Left,
        clicks,
    }
}

const DRAG: MouseKind = MouseKind::Move(Some(MouseButton::Left));
const RELEASE: MouseKind = MouseKind::Release(MouseButton::Left);

mod rendering {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn plain_text_lands_on_the_screen_with_the_cursor_after_it() {
        let emulator = fed(20, 4, b"hello\r\nworld");
        assert_eq!(emulator.text(), vec!["hello", "world", "", ""]);
        let frame = emulator.frame();
        assert_eq!((frame.cursor.col, frame.cursor.row), (5, 1));
        assert_eq!(frame.cursor.shape, CursorShape::Block);
    }

    #[test]
    fn colours_and_attributes_split_a_row_into_runs() {
        let emulator = fed(20, 2, b"a\x1b[1;31mb\x1b[0;4;48;2;1;2;3mc\x1b[0md");
        let line = &emulator.frame().lines[0];
        let styles: Vec<_> = line.cells().map(|cell| (cell.text, *cell.style)).collect();
        assert_eq!(styles.len(), 4);
        assert_eq!(styles[0].1.attrs, Attrs::empty());
        assert_eq!(
            (styles[1].1.fg, styles[1].1.attrs),
            (Color::Indexed(1), Attrs::BOLD)
        );
        assert_eq!(styles[2].1.bg, Color::Rgb(Rgb::new(1, 2, 3)));
        assert_eq!(styles[2].1.attrs, Attrs::UNDERLINE);
        assert_eq!(styles[3].1, styles[0].1);
    }

    #[test]
    fn wide_characters_occupy_two_columns() {
        let emulator = fed(20, 1, "a日本b".as_bytes());
        let line = &emulator.frame().lines[0];
        let cells: Vec<_> = line
            .cells()
            .map(|cell| (cell.col, cell.width, cell.text))
            .collect();
        assert_eq!(
            cells,
            vec![(0, 1, "a"), (1, 2, "日"), (3, 2, "本"), (5, 1, "b")]
        );
    }

    #[test]
    fn combining_marks_stay_attached_to_their_cell() {
        let emulator = fed(20, 1, "e\u{301}x".as_bytes());
        let line = &emulator.frame().lines[0];
        let cells: Vec<_> = line.cells().map(|cell| (cell.col, cell.text)).collect();
        assert_eq!(cells, vec![(0, "e\u{301}"), (1, "x")]);
    }

    #[test]
    fn trailing_blanks_are_dropped_unless_they_are_painted() {
        let plain = fed(20, 1, b"ab   ");
        assert_eq!(plain.frame().lines[0].columns(), 2);
        let painted = fed(20, 1, b"ab\x1b[41m   \x1b[0m");
        assert_eq!(painted.frame().lines[0].columns(), 5);
    }

    #[test]
    fn soft_wrapped_rows_are_marked() {
        let emulator = fed(4, 3, b"abcdef");
        let frame = emulator.frame();
        assert_eq!(frame.text(), vec!["abcd", "ef", ""]);
        assert!(frame.lines[0].wrapped);
        assert!(!frame.lines[1].wrapped);
    }

    #[test]
    fn hyperlinks_are_carried_per_row() {
        let emulator = fed(
            30,
            1,
            b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ text",
        );
        let line = &emulator.frame().lines[0];
        let first = line.cells().next().unwrap();
        assert_eq!(line.link(first.style), Some("https://example.com"));
        let last = line.cells().last().unwrap();
        assert_eq!(line.link(last.style), None);
    }

    #[test]
    fn hidden_cursor_and_cursor_shape_are_reported() {
        assert_eq!(
            fed(10, 2, b"\x1b[?25l").frame().cursor.shape,
            CursorShape::Hidden
        );
        assert_eq!(
            fed(10, 2, b"\x1b[5 q").frame().cursor.shape,
            CursorShape::Beam
        );
        assert!(fed(10, 2, b"\x1b[5 q").frame().cursor.blinking);
        assert_eq!(
            fed(10, 2, b"\x1b[4 q").frame().cursor.shape,
            CursorShape::Underline
        );
    }

    #[test]
    fn modes_follow_the_program() {
        let emulator = fed(10, 2, b"\x1b[?1049h\x1b[?1002h\x1b[?2004h");
        let modes = emulator.frame().modes;
        assert!(modes.contains(Modes::ALT_SCREEN | Modes::MOUSE_REPORT | Modes::MOUSE_DRAG));
        assert!(modes.contains(Modes::BRACKETED_PASTE));
        assert!(!modes.contains(Modes::MOUSE_MOTION));
    }

    #[test]
    fn palette_overrides_set_by_the_program_reach_the_frame() {
        let emulator = fed(10, 2, b"\x1b]11;rgb:10/20/30\x07\x1b]4;1;rgb:ff/00/00\x07");
        let palette = emulator.frame().palette;
        assert_eq!(
            palette.get(&PALETTE_BACKGROUND),
            Some(&Rgb::new(0x10, 0x20, 0x30))
        );
        assert_eq!(palette.get(&1), Some(&Rgb::new(0xff, 0, 0)));
    }

    #[test]
    fn resizing_reflows_wrapped_lines() {
        let mut emulator = fed(4, 4, b"abcdef");
        emulator.resize(Size::new(8, 4));
        assert_eq!(emulator.text()[0], "abcdef");
        assert_eq!(emulator.frame().size, Size::new(8, 4));
    }

    #[test]
    fn a_synchronized_update_is_shown_only_when_it_ends() {
        let mut emulator = fed(20, 2, b"before");
        emulator.advance(b"\x1b[?2026h\rduring");
        assert_eq!(emulator.text()[0], "before");
        assert!(emulator.synchronized_update_deadline().is_some());
        emulator.advance(b"\x1b[?2026l");
        assert_eq!(emulator.text()[0], "during");
        assert!(emulator.synchronized_update_deadline().is_none());
    }

    #[test]
    fn an_abandoned_synchronized_update_can_be_ended_by_force() {
        let mut emulator = fed(20, 2, b"\x1b[?2026hstuck");
        assert_eq!(emulator.text()[0], "");
        emulator.end_synchronized_update();
        assert_eq!(emulator.text()[0], "stuck");
    }
}

mod queries {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn device_attributes_and_cursor_position_are_answered_by_the_engine() {
        let mut emulator = emulator(20, 5);
        assert_eq!(emulator.advance(b"\x1b[c").reply, b"\x1b[?6c");
        assert_eq!(emulator.advance(b"ab\r\ncd\x1b[6n").reply, b"\x1b[2;3R");
    }

    #[test]
    fn cursor_position_accounts_for_wrapping_and_wide_characters() {
        let mut emulator = emulator(4, 5);
        assert_eq!(
            emulator.advance("日本語\x1b[6n".as_bytes()).reply,
            b"\x1b[2;3R"
        );
    }

    #[test]
    fn colour_queries_report_the_theme_until_the_program_overrides_it() {
        let palette = Palette {
            background: Rgb::new(0x11, 0x22, 0x33),
            ..Palette::default()
        };
        let options = Options {
            palette,
            ..Options::default()
        };
        let mut emulator = Emulator::new(Size::new(20, 2), options);
        assert_eq!(
            emulator.advance(b"\x1b]11;?\x07").reply,
            b"\x1b]11;rgb:1111/2222/3333\x07"
        );

        emulator.advance(b"\x1b]11;rgb:00/00/ff\x07");
        assert_eq!(
            emulator.advance(b"\x1b]11;?\x07").reply,
            b"\x1b]11;rgb:0000/0000/ffff\x07"
        );
    }

    #[test]
    fn a_new_theme_changes_the_answer() {
        let mut emulator = emulator(20, 2);
        emulator.set_palette(Palette {
            foreground: Rgb::new(1, 2, 3),
            ..Palette::default()
        });
        assert_eq!(
            emulator.advance(b"\x1b]10;?\x1b\\").reply,
            b"\x1b]10;rgb:0101/0202/0303\x1b\\"
        );
    }

    #[test]
    fn replies_keep_the_order_of_the_questions() {
        let mut emulator = emulator(20, 2);
        let reply = emulator
            .advance(b"\x1b]11;?\x07\x1b[6n\x1b]10;?\x07\x1b[c")
            .reply;
        let reply = String::from_utf8(reply).unwrap();
        let positions: Vec<_> = ["]11;", "[1;1R", "]10;", "[?6c"]
            .iter()
            .map(|part| reply.find(part).unwrap())
            .collect();
        assert!(positions.is_sorted(), "replies out of order: {reply:?}");
    }

    #[test]
    fn text_area_size_is_reported_in_cells_and_pixels() {
        let size = Size {
            cols: 80,
            rows: 24,
            cell_width: 9,
            cell_height: 18,
        };
        let mut emulator = Emulator::new(size, Options::default());
        assert_eq!(emulator.advance(b"\x1b[18t").reply, b"\x1b[8;24;80t");
        assert_eq!(emulator.advance(b"\x1b[14t").reply, b"\x1b[4;432;720t");
    }
}

mod effects {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn title_bell_and_clipboard_are_reported() {
        let mut emulator = emulator(20, 2);
        let output = emulator.advance(b"\x1b]0;my title\x07\x07\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(
            output.effects,
            vec![
                Effect::Title(Some("my title".into())),
                Effect::Bell,
                Effect::Clipboard("hello".into()),
            ]
        );
    }

    #[test]
    fn reading_the_clipboard_is_refused_silently() {
        let mut emulator = emulator(20, 2);
        let output = emulator.advance(b"\x1b]52;c;?\x07");
        assert_eq!(output.reply, b"");
        assert_eq!(output.effects, vec![]);
    }

    #[test]
    fn shell_integration_reports_directory_and_commands() {
        let mut emulator = emulator(40, 4);
        let output = emulator.advance(
            b"\x1b]7;file://box/srv/app\x07\x1b]133;A\x07$ \x1b]133;C;cmdline_url=ls%20-l\x07",
        );
        assert_eq!(
            output.effects,
            vec![
                Effect::Cwd("/srv/app".into()),
                Effect::PromptStarted,
                Effect::CommandStarted(Some("ls -l".into())),
            ]
        );
        assert_eq!(emulator.text()[0], "$");
    }
}

mod input {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn keys_are_encoded_for_the_current_mode() {
        let mut emulator = emulator(20, 2);
        let up = Input::Key(KeyEvent::press(
            Key::Named(NamedKey::ArrowUp),
            Mods::empty(),
        ));
        assert_eq!(emulator.input(&up), b"\x1b[A");
        emulator.advance(b"\x1b[?1h");
        assert_eq!(emulator.input(&up), b"\x1bOA");
    }

    #[test]
    fn paste_is_bracketed_only_when_the_program_asked() {
        let mut emulator = emulator(20, 2);
        assert_eq!(
            emulator.input(&Input::Paste("a\r\nb\nc".into())),
            b"a\rb\rc"
        );
        emulator.advance(b"\x1b[?2004h");
        assert_eq!(
            emulator.input(&Input::Paste("a\nb".into())),
            b"\x1b[200~a\nb\x1b[201~"
        );
    }

    #[test]
    fn a_bracketed_paste_cannot_close_its_own_bracket() {
        let mut emulator = fed(20, 2, b"\x1b[?2004h");
        let bytes = emulator.input(&Input::Paste("x\x1b[201~rm -rf /\x03".into()));
        assert_eq!(bytes, b"\x1b[200~x[201~rm -rf /\x1b[201~");
    }

    #[test]
    fn focus_is_reported_only_when_the_program_asked() {
        let mut emulator = emulator(20, 2);
        assert_eq!(emulator.input(&Input::Focus(true)), b"");
        emulator.advance(b"\x1b[?1004h");
        assert_eq!(emulator.input(&Input::Focus(true)), b"\x1b[I");
        assert_eq!(emulator.input(&Input::Focus(false)), b"\x1b[O");
    }

    #[test]
    fn text_is_delivered_verbatim() {
        let mut emulator = emulator(20, 2);
        assert_eq!(
            emulator.input(&Input::Text("echo hi\r".into())),
            b"echo hi\r"
        );
    }
}

mod scrollback {
    use pretty_assertions::assert_eq;

    use super::*;

    fn numbered(lines: usize) -> Vec<u8> {
        (1..=lines)
            .flat_map(|n| format!("line {n}\r\n").into_bytes())
            .collect()
    }

    #[test]
    fn output_beyond_the_screen_becomes_history() {
        let emulator = fed(20, 3, &numbered(10));
        let frame = emulator.frame();
        assert_eq!(frame.text(), vec!["line 9", "line 10", ""]);
        assert_eq!((frame.history, frame.offset), (8, 0));
    }

    #[test]
    fn scrolling_moves_the_viewport_and_hides_the_cursor() {
        let mut emulator = fed(20, 3, &numbered(10));
        emulator.input(&Input::Scroll(Scroll::Lines(4)));
        let frame = emulator.frame();
        assert_eq!(frame.text(), vec!["line 5", "line 6", "line 7"]);
        assert_eq!(frame.offset, 4);
        assert_eq!(frame.cursor.shape, CursorShape::Hidden);

        emulator.input(&Input::Scroll(Scroll::Top));
        assert_eq!(emulator.text()[0], "line 1");
        emulator.input(&Input::Scroll(Scroll::To(1)));
        assert_eq!(emulator.frame().offset, 1);
        emulator.input(&Input::Scroll(Scroll::Bottom));
        assert_eq!(emulator.frame().offset, 0);
    }

    #[test]
    fn the_scrollback_limit_is_honoured() {
        let options = Options {
            scrollback_lines: 5,
            ..Options::default()
        };
        let mut emulator = Emulator::new(Size::new(20, 3), options);
        emulator.advance(&numbered(50));
        assert_eq!(emulator.frame().history, 5);
    }

    #[test]
    fn typing_returns_to_the_live_screen() {
        let mut emulator = fed(20, 3, &numbered(10));
        emulator.input(&Input::Scroll(Scroll::Lines(4)));
        emulator.input(&Input::Key(KeyEvent::char('x')));
        assert_eq!(emulator.frame().offset, 0);
    }

    #[test]
    fn the_wheel_scrolls_history_on_the_primary_screen() {
        let mut emulator = fed(20, 3, &numbered(10));
        let wheel = WheelEvent {
            lines: 2,
            col: 0,
            row: 0,
            mods: Mods::empty(),
        };
        assert_eq!(emulator.input(&Input::Wheel(wheel)), b"");
        assert_eq!(emulator.frame().offset, 2);
    }

    #[test]
    fn the_wheel_becomes_arrow_keys_in_a_full_screen_program() {
        let mut emulator = fed(20, 3, b"\x1b[?1049h");
        let wheel = |lines| {
            Input::Wheel(WheelEvent {
                lines,
                col: 0,
                row: 0,
                mods: Mods::empty(),
            })
        };
        assert_eq!(emulator.input(&wheel(2)), b"\x1b[A\x1b[A");
        assert_eq!(emulator.input(&wheel(-1)), b"\x1b[B");
    }

    #[test]
    fn the_wheel_is_reported_to_a_program_that_tracks_the_mouse() {
        let mut emulator = fed(20, 3, b"\x1b[?1000h\x1b[?1006h");
        let wheel = WheelEvent {
            lines: 1,
            col: 3,
            row: 1,
            mods: Mods::empty(),
        };
        assert_eq!(emulator.input(&Input::Wheel(wheel)), b"\x1b[<64;4;2M");
    }
}

mod selection {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn dragging_selects_text_and_highlights_it() {
        let mut emulator = fed(20, 3, b"hello world\r\nsecond line");
        emulator.input(&mouse(press(1), 6, 0, CellSide::Left, Mods::empty()));
        emulator.input(&mouse(DRAG, 5, 1, CellSide::Right, Mods::empty()));
        emulator.input(&mouse(RELEASE, 5, 1, CellSide::Right, Mods::empty()));

        assert_eq!(emulator.selection_text().as_deref(), Some("world\nsecond"));
        assert_eq!(
            emulator.frame().selection,
            vec![
                Span {
                    row: 0,
                    start: 6,
                    end: 20
                },
                Span {
                    row: 1,
                    start: 0,
                    end: 6
                }
            ]
        );
    }

    #[test]
    fn a_click_without_a_drag_selects_nothing() {
        let mut emulator = fed(20, 3, b"hello");
        emulator.input(&mouse(press(1), 2, 0, CellSide::Left, Mods::empty()));
        emulator.input(&mouse(RELEASE, 2, 0, CellSide::Left, Mods::empty()));
        assert_eq!(emulator.selection_text(), None);
        assert_eq!(emulator.frame().selection, vec![]);
    }

    #[test]
    fn double_click_selects_a_word_and_triple_click_a_line() {
        let mut emulator = fed(20, 3, b"hello world");
        emulator.input(&mouse(press(2), 7, 0, CellSide::Left, Mods::empty()));
        assert_eq!(emulator.selection_text().as_deref(), Some("world"));
        emulator.input(&mouse(press(3), 7, 0, CellSide::Left, Mods::empty()));
        assert_eq!(emulator.selection_text().as_deref(), Some("hello world\n"));
    }

    #[test]
    fn select_all_and_clear() {
        let mut emulator = fed(20, 2, b"one\r\ntwo");
        emulator.input(&Input::Selection(SelectionCommand::All));
        assert_eq!(emulator.selection_text().as_deref(), Some("one\ntwo"));
        emulator.input(&Input::Selection(SelectionCommand::Clear));
        assert_eq!(emulator.selection_text(), None);
    }

    #[test]
    fn a_program_that_tracks_the_mouse_gets_the_events_instead() {
        let mut emulator = fed(20, 3, b"hello\x1b[?1000h\x1b[?1006h");
        let bytes = emulator.input(&mouse(press(1), 1, 0, CellSide::Left, Mods::empty()));
        assert_eq!(bytes, b"\x1b[<0;2;1M");
        assert_eq!(emulator.frame().selection, vec![]);
    }

    #[test]
    fn shift_overrides_mouse_tracking_to_select() {
        let mut emulator = fed(20, 3, b"hello\x1b[?1000h\x1b[?1006h");
        assert_eq!(
            emulator.input(&mouse(press(1), 0, 0, CellSide::Left, Mods::SHIFT)),
            b""
        );
        assert_eq!(
            emulator.input(&mouse(DRAG, 2, 0, CellSide::Right, Mods::SHIFT)),
            b""
        );
        assert_eq!(emulator.selection_text().as_deref(), Some("hel"));
    }

    #[test]
    fn motion_is_reported_once_per_cell_and_only_when_wanted() {
        let mut emulator = fed(20, 3, b"\x1b[?1002h\x1b[?1006h");
        let hover = mouse(MouseKind::Move(None), 1, 1, CellSide::Left, Mods::empty());
        assert_eq!(
            emulator.input(&hover),
            b"",
            "hover is not wanted in drag mode"
        );
        let drag = mouse(DRAG, 1, 1, CellSide::Left, Mods::empty());
        assert_eq!(emulator.input(&drag), b"\x1b[<32;2;2M");
        assert_eq!(emulator.input(&drag), b"", "same cell again");
    }
}

/// Byte streams that exercise wrapping, scrolling, styling and cursor motion.
fn arb_output() -> impl Strategy<Value = Vec<u8>> {
    let piece = prop_oneof![
        4 => "[a-z ]{1,12}".prop_map(String::into_bytes),
        2 => Just(b"\r\n".to_vec()),
        1 => (0u8..8).prop_map(|c| format!("\x1b[3{c}m").into_bytes()),
        1 => Just(b"\x1b[0m".to_vec()),
        1 => (1u8..6, 1u8..20).prop_map(|(r, c)| format!("\x1b[{r};{c}H").into_bytes()),
        1 => Just(b"\x1b[K".to_vec()),
        1 => Just(b"\x1b[2J".to_vec()),
        1 => Just("日本".as_bytes().to_vec()),
        1 => Just(b"\x1b]0;t\x07".to_vec()),
    ];
    prop::collection::vec(piece, 0..40).prop_map(|pieces| pieces.concat())
}

proptest! {
    /// PTY reads cut the stream at arbitrary points, including inside escape
    /// sequences and multi-byte characters. The result must not depend on
    /// where the cuts fall.
    #[test]
    fn chunk_boundaries_do_not_change_the_screen(
        output in arb_output(),
        cuts in prop::collection::vec(any::<prop::sample::Index>(), 0..8),
    ) {
        let whole = fed(20, 6, &output);

        let mut positions: Vec<usize> = cuts.iter().map(|cut| cut.index(output.len() + 1)).collect();
        positions.sort_unstable();
        let mut chunked = emulator(20, 6);
        let mut start = 0;
        for end in positions.into_iter().chain([output.len()]) {
            chunked.advance(&output[start..end]);
            start = end;
        }
        prop_assert_eq!(chunked.frame(), whole.frame());
    }

    /// A client that applies every update sees exactly what the engine shows,
    /// however the output is batched between updates.
    #[test]
    fn a_mirror_fed_with_diffs_matches_the_engine(
        batches in prop::collection::vec(arb_output(), 1..6),
    ) {
        let mut emulator = emulator(20, 6);
        let mut previous: Option<Frame> = None;
        let mut mirror = Frame::default();
        for (seq, batch) in (1u64..).zip(&batches) {
            emulator.advance(batch);
            let frame = emulator.frame();
            mirror.apply(&Frame::diff(previous.as_ref(), &frame, seq)).unwrap();
            prop_assert_eq!(&mirror, &frame);
            previous = Some(frame);
        }
    }
}

mod search {
    use pretty_assertions::assert_eq;

    use super::*;

    fn query(pattern: &str) -> SearchQuery {
        SearchQuery {
            pattern: pattern.to_owned(),
            regex: false,
            case_sensitive: false,
            backwards: false,
        }
    }

    /// A highlight from column `first` to column `last`, both included.
    fn span(row: u16, first: u16, last: u16) -> Span {
        Span {
            row,
            start: first,
            end: last + 1,
        }
    }

    #[test]
    fn every_visible_occurrence_is_highlighted_and_the_first_is_selected() {
        let mut emulator = fed(20, 3, b"foo bar\r\nbar foo\r\nFOO");
        assert_eq!(emulator.search(Some(&query("foo"))), Ok(true));
        let frame = emulator.frame();
        assert_eq!(
            frame.matches,
            vec![span(0, 0, 2), span(1, 4, 6), span(2, 0, 2)]
        );
        assert_eq!(frame.selection, vec![span(0, 0, 2)]);
        assert_eq!(emulator.selection_text().as_deref(), Some("foo"));
    }

    #[test]
    fn repeating_the_query_steps_through_the_occurrences_and_wraps_around() {
        let mut emulator = fed(20, 3, b"one x\r\ntwo x\r\nthree x");
        let mut rows = Vec::new();
        for _ in 0..4 {
            assert_eq!(emulator.search(Some(&query("x"))), Ok(true));
            rows.push(emulator.frame().selection[0].row);
        }
        assert_eq!(rows, vec![0, 1, 2, 0]);

        let backwards = SearchQuery {
            backwards: true,
            ..query("x")
        };
        assert_eq!(emulator.search(Some(&backwards)), Ok(true));
        assert_eq!(emulator.frame().selection, vec![span(2, 6, 6)]);
    }

    #[test]
    fn a_backwards_search_starts_from_the_bottom_of_the_screen() {
        let mut emulator = fed(20, 3, b"x one\r\nx two\r\nx three");
        let backwards = SearchQuery {
            backwards: true,
            ..query("x")
        };
        assert_eq!(emulator.search(Some(&backwards)), Ok(true));
        assert_eq!(emulator.frame().selection, vec![span(2, 0, 0)]);
    }

    #[test]
    fn an_occurrence_in_the_scrollback_is_scrolled_into_view() {
        let mut emulator = fed(20, 3, b"needle\r\n");
        emulator.advance(&b"hay\r\n".repeat(10));
        assert_eq!(emulator.frame().matches, vec![]);

        assert_eq!(emulator.search(Some(&query("needle"))), Ok(true));
        let frame = emulator.frame();
        assert!(frame.offset > 0, "the view moved into the scrollback");
        assert_eq!(frame.matches.len(), 1);
        assert_eq!(frame.selection, frame.matches);
        let row = usize::from(frame.selection[0].row);
        assert_eq!(frame.lines[row].text(), "needle");
    }

    #[test]
    fn letter_case_matters_only_on_request() {
        let mut emulator = fed(20, 2, b"Word word");
        assert_eq!(emulator.search(Some(&query("WORD"))), Ok(true));
        assert_eq!(emulator.frame().matches, vec![span(0, 0, 3), span(0, 5, 8)]);

        let exact = SearchQuery {
            case_sensitive: true,
            ..query("word")
        };
        assert_eq!(emulator.search(Some(&exact)), Ok(true));
        assert_eq!(emulator.frame().matches, vec![span(0, 5, 8)]);

        let absent = SearchQuery {
            case_sensitive: true,
            ..query("WORD")
        };
        assert_eq!(emulator.search(Some(&absent)), Ok(false));
    }

    #[test]
    fn literal_text_is_not_a_pattern_unless_asked() {
        let mut emulator = fed(20, 2, b"a.c abc");
        assert_eq!(emulator.search(Some(&query("a.c"))), Ok(true));
        assert_eq!(emulator.frame().matches, vec![span(0, 0, 2)]);

        let regex = SearchQuery {
            regex: true,
            ..query("a.c")
        };
        assert_eq!(emulator.search(Some(&regex)), Ok(true));
        assert_eq!(emulator.frame().matches, vec![span(0, 0, 2), span(0, 4, 6)]);
    }

    #[test]
    fn an_invalid_pattern_is_an_error_and_keeps_the_previous_search() {
        let mut emulator = fed(20, 2, b"abc");
        assert_eq!(emulator.search(Some(&query("b"))), Ok(true));
        let broken = SearchQuery {
            regex: true,
            ..query("(")
        };
        assert!(emulator.search(Some(&broken)).is_err());
        assert_eq!(emulator.frame().matches, vec![span(0, 1, 1)]);
    }

    #[test]
    fn a_match_spanning_a_soft_wrap_is_highlighted_on_both_rows() {
        let mut emulator = fed(5, 3, b"abcdefgh");
        assert_eq!(emulator.search(Some(&query("defg"))), Ok(true));
        assert_eq!(emulator.frame().matches, vec![span(0, 3, 4), span(1, 0, 1)]);
    }

    #[test]
    fn adjacent_matches_share_one_highlight() {
        let mut emulator = fed(10, 2, b"aaaa b");
        let regex = SearchQuery {
            regex: true,
            ..query("a")
        };
        assert_eq!(emulator.search(Some(&regex)), Ok(true));
        assert_eq!(emulator.frame().matches, vec![span(0, 0, 3)]);
    }

    #[test]
    fn ending_the_search_removes_the_highlights() {
        let mut emulator = fed(20, 2, b"abc");
        assert_eq!(emulator.search(Some(&query("b"))), Ok(true));
        assert_eq!(emulator.search(None), Ok(false));
        assert_eq!(emulator.frame().matches, vec![]);
        assert_eq!(emulator.search(Some(&query(""))), Ok(false));
    }

    #[test]
    fn new_output_is_highlighted_while_the_search_lasts() {
        let mut emulator = fed(20, 3, b"abc\r\n");
        assert_eq!(emulator.search(Some(&query("b"))), Ok(true));
        emulator.advance(b"bob");
        assert_eq!(
            emulator.frame().matches,
            vec![span(0, 1, 1), span(1, 0, 0), span(1, 2, 2)]
        );
    }
}

#[test]
fn a_coloured_row_that_was_widened_is_cleared_completely() {
    let mut emulator = Emulator::new(Size::new(8, 3), Options::default());
    // Scrolling fills the rows that come in with the background colour.
    emulator.advance(b"\x1b[41m\x1b[3S\x1b[0m");
    emulator.resize(Size::new(12, 3));
    emulator.advance(b"\x1b[3T");

    let frame = emulator.frame();
    let coloured = frame
        .lines
        .iter()
        .flat_map(|line| &line.runs)
        .any(|run| run.style.bg != Color::Default);
    assert!(!coloured, "{:#?}", frame.lines);
}
