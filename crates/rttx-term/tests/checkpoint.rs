//! A terminal restored from a checkpoint must be indistinguishable from the
//! original, wherever in the output stream the checkpoint was taken.

#![allow(clippy::unwrap_used, reason = "helpers shared by tests")]

use std::fmt::Write;

use pretty_assertions::assert_eq;
use proptest::prelude::*;
use rttx_proto::cbor;
use rttx_proto::input::{Input, Scroll};
use rttx_proto::screen::Size;
use rttx_term::{Checkpoint, Emulator, Options};

const SIZE: Size = Size {
    cols: 16,
    rows: 6,
    cell_width: 0,
    cell_height: 0,
};

fn options() -> Options {
    Options {
        scrollback_lines: 40,
        ..Options::default()
    }
}

fn restored(emulator: &mut Emulator) -> Emulator {
    let (checkpoint, _) = emulator.checkpoint();
    // Through the serializer, as it would be when written to disk.
    let bytes = cbor::to_vec(&checkpoint).unwrap();
    let checkpoint: Checkpoint = cbor::from_slice(&bytes).unwrap().unwrap();
    Emulator::restore(&checkpoint, options())
}

/// Compares everything observable: the screen, the whole scrollback, the
/// answers to queries, and how both react to further output.
fn assert_indistinguishable(a: &mut Emulator, b: &mut Emulator) {
    // Output held back by an unfinished synchronized update counts too.
    a.end_synchronized_update();
    b.end_synchronized_update();
    assert_eq!(a.frame(), b.frame(), "live screen");

    for emulator in [&mut *a, &mut *b] {
        emulator.input(&Input::Scroll(Scroll::Top));
    }
    for page in 0..12 {
        assert_eq!(a.frame(), b.frame(), "scrollback page {page}");
        for emulator in [&mut *a, &mut *b] {
            emulator.input(&Input::Scroll(Scroll::PageDown));
        }
    }

    let probes: [&[u8]; 5] = [
        b"\x1b[6n\x1b]11;?\x07\x1b[?u",
        b"probe \xe6\x97\xa5 text that is long enough to wrap around\r\n",
        b"\x1b8restored cursor\x1b[?1049l",
        b"\x1b[?6l\x1b[r\x1b[Hhome\x1b[20l\r\nnext",
        b"\x1b[<u\x1b[?u\x1b[6n",
    ];
    for probe in probes {
        assert_eq!(
            a.advance(probe),
            b.advance(probe),
            "reaction to {:?}",
            probe.escape_ascii()
        );
        assert_eq!(
            a.frame(),
            b.frame(),
            "screen after {:?}",
            probe.escape_ascii()
        );
    }

    // Reflowing depends on details of the rows that no frame shows.
    for size in [Size::new(9, 4), Size::new(31, 9)] {
        for emulator in [&mut *a, &mut *b] {
            emulator.resize(size);
            emulator.input(&Input::Scroll(Scroll::Top));
        }
        for page in 0..12 {
            assert_eq!(a.frame(), b.frame(), "page {page} at {size:?}");
            for emulator in [&mut *a, &mut *b] {
                emulator.input(&Input::Scroll(Scroll::PageDown));
            }
        }
    }
}

/// Output that reaches every kind of state a checkpoint has to preserve.
fn arb_stream() -> impl Strategy<Value = Vec<u8>> {
    let fixed: Vec<&'static [u8]> = vec![
        b"\r\n",
        b"\r\n\r\n\r\n\r\n",
        b"\t",
        b"\x1b[0m",
        b"\x1b[1;3;4;7;9m",
        b"\x1b[4:3;58;5;2m",
        b"\x1b[38;2;10;20;30;48;5;200m",
        b"\x1b[K",
        b"\x1b[2J",
        b"\x1b[3J",
        b"\x1b[L",
        b"\x1b[M",
        b"\x1b[2@",
        b"\x1bM",
        b"\x1b7",
        b"\x1b8",
        b"\x1b[?1049h",
        b"\x1b[?1049l",
        b"\x1b[2;4r",
        b"\x1b[r",
        b"\x1b[?6h",
        b"\x1b[?6l",
        b"\x1b[4h",
        b"\x1b[4l",
        b"\x1b[?7l",
        b"\x1b[?7h",
        b"\x1b[?25l",
        b"\x1b[?25h",
        b"\x1b[?1h",
        b"\x1b[?1000h\x1b[?1006h",
        b"\x1b[?1002h",
        b"\x1b[?1003h",
        b"\x1b[?1000l",
        b"\x1b[?2004h",
        b"\x1b[?1004h",
        b"\x1b[20h",
        b"\x1b=",
        b"\x1b>",
        b"\x1b(0",
        b"\x1b(B",
        b"\x1b[5 q",
        b"\x1b[2 q",
        // Only the top of the keyboard mode stack is preserved, so the
        // stream never nests pushes: it empties the stack before each one.
        b"\x1b[<8u\x1b[>5u",
        b"\x1b[=9;1u",
        b"\x1b]0;a title\x07",
        b"\x1b]2;other\x1b\\",
        b"\x1b]8;;https://example.com/x\x1b\\",
        b"\x1b]8;;\x1b\\",
        b"\x1b]11;rgb:12/34/56\x07",
        b"\x1b]4;3;rgb:aa/bb/cc\x07",
        b"\x1b]104\x07",
        b"\x1b[?2026h",
        b"\x1b[?2026l",
        b"\x1bP1$r0m\x1b\\",
        b"\x1b]7;file://h/tmp\x07",
        "日本語".as_bytes(),
        "e\u{301}".as_bytes(),
        "🙂".as_bytes(),
    ];
    let piece = prop_oneof![
        6 => "[a-z ]{1,20}".prop_map(String::into_bytes),
        6 => prop::sample::select(fixed).prop_map(<[u8]>::to_vec),
        2 => (1u8..8, 1u8..18).prop_map(|(row, col)| format!("\x1b[{row};{col}H").into_bytes()),
        1 => (1u8..5).prop_map(|n| format!("\x1b[{n}S").into_bytes()),
        1 => (1u8..5).prop_map(|n| format!("\x1b[{n}T").into_bytes()),
    ];
    prop::collection::vec(piece, 0..80).prop_map(|pieces| pieces.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// The central guarantee behind surviving a server restart: checkpoint at
    /// any byte of the stream, restore, continue, and nothing differs.
    #[test]
    fn restoring_at_any_point_changes_nothing(
        stream in arb_stream(),
        cut in any::<prop::sample::Index>(),
        resized in prop::option::of((2u16..40, 2u16..12)),
    ) {
        let cut = cut.index(stream.len() + 1);
        let (before, after) = stream.split_at(cut);
        let (first, second) = before.split_at(before.len() / 2);

        let mut original = Emulator::new(SIZE, options());
        original.advance(first);
        if let Some((cols, rows)) = resized {
            original.resize(Size::new(cols, rows));
        }
        original.advance(second);
        let mut copy = restored(&mut original);
        prop_assert_eq!(original.title(), copy.title());

        original.advance(after);
        copy.advance(after);
        assert_indistinguishable(&mut original, &mut copy);
    }

    /// Checkpointing a restored terminal yields the same checkpoint: nothing
    /// is lost or invented on the way through.
    #[test]
    fn a_checkpoint_is_a_fixed_point(stream in arb_stream()) {
        let mut original = Emulator::new(SIZE, options());
        original.advance(&stream);
        let (first, _) = original.checkpoint();
        let (second, _) = Emulator::restore(&first, options()).checkpoint();
        prop_assert_eq!(first, second);
    }
}

#[test]
fn scrollback_and_screen_survive() {
    let mut original = Emulator::new(SIZE, options());
    let lines: Vec<u8> = (1..=20)
        .flat_map(|n| format!("line {n}\r\n").into_bytes())
        .collect();
    original.advance(&lines);
    let mut copy = restored(&mut original);
    assert_eq!(copy.frame().history, 15);
    assert_indistinguishable(&mut original, &mut copy);
}

#[test]
fn a_full_screen_program_survives_with_the_shell_screen_behind_it() {
    let mut original = Emulator::new(SIZE, options());
    original.advance(b"$ vim\r\n\x1b[?1049h\x1b[2J\x1b[Hbuffer\x1b[3;1Hmore\x1b[?1000h\x1b[>1u");
    let mut copy = restored(&mut original);
    assert_eq!(copy.text()[0], "buffer");

    for emulator in [&mut original, &mut copy] {
        emulator.advance(b"\x1b[?1000l\x1b[<u\x1b[?1049l");
    }
    assert_eq!(copy.text()[0], "$ vim");
    assert_indistinguishable(&mut original, &mut copy);
}

#[test]
fn a_checkpoint_in_the_middle_of_an_escape_sequence_does_not_leak_it_as_text() {
    let mut original = Emulator::new(SIZE, options());
    original.advance(b"ok \x1b[3");
    let mut copy = restored(&mut original);
    copy.advance(b"1mred");
    assert_eq!(copy.text()[0], "ok red");
}

#[test]
fn a_restored_terminal_can_be_resized() {
    let mut original = Emulator::new(SIZE, options());
    original.advance(b"a line that wraps at sixteen columns");
    let mut copy = restored(&mut original);
    for emulator in [&mut original, &mut copy] {
        emulator.resize(Size::new(40, 6));
    }
    assert_eq!(copy.text()[0], "a line that wraps at sixteen columns");
    assert_eq!(original.frame(), copy.frame());
}

/// A terminal with something of everything a checkpoint holds: scrollback,
/// colours, a wide character, a link, a title, a changed palette entry, a
/// scroll region, modes, and an escape sequence cut short.
fn busy() -> Emulator {
    let mut emulator = Emulator::new(SIZE, options());
    for line in 0..9 {
        emulator.advance(format!("line {line}\r\n").as_bytes());
    }
    emulator.advance(b"\x1b]2;a title\x07\x1b]4;1;rgb:c8/00/00\x07");
    emulator.advance(b"\x1b[?2004h\x1b[2;5r\x1b[4 q");
    emulator.advance(b"\x1b[1;4;38;5;1;48;2;10;20;30mred\x1b[0m ");
    emulator.advance("\u{4e16}\x1b]8;;https://example.org\x07link\x1b]8;;\x07".as_bytes());
    emulator.advance(b"\x1b[38;5");
    emulator
}

/// What the first build that wrote checkpoints by the rules of
/// `rttx_proto::cbor` wrote for [`busy`]. Checkpoints like it are on disk
/// wherever rttx ran, and reading them is what keeps the screens over an
/// update. These bytes are never changed; what a checkpoint gains later is
/// tested with a new terminal and new bytes.
const KEPT: &str = "aa00a20010010601a3008aa10081a30101020603666c696e652030a10081a301 \
    01020603666c696e652031a10081a30101020603666c696e652032a10081a301 \
    01020603666c696e652033a20084a400a3008201a10001018202a100830a1418 \
    1e021841010102030363726564a201010201a3010202010363e4b896a400a104 \
    000101020403646c696e6b01817368747470733a2f2f6578616d706c652e6f72 \
    67a10081a30101020603666c696e652035a10081a30101020603666c696e6520 \
    36a10081a30101020603666c696e652037a10081a30101020603666c696e6520 \
    38a002a1000a03a002a202a1000a03a00419c5010519ffff078201a009820205 \
    0a6761207469746c650b8182018318c800000c461b5b33383b35";

fn unhex(text: &str) -> Vec<u8> {
    let digits: Vec<_> = text.chars().filter(|c| !c.is_whitespace()).collect();
    digits
        .chunks(2)
        .map(|pair| u8::from_str_radix(&pair.iter().collect::<String>(), 16).unwrap())
        .collect()
}

#[test]
fn a_checkpoint_of_an_older_build_restores_the_terminal() {
    let (now, _) = busy().checkpoint();
    let written = cbor::to_vec(&now).unwrap();
    let hex = written.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    assert!(!KEPT.is_empty(), "this build writes:\n{hex}");

    let kept: Checkpoint = cbor::from_slice(&unhex(KEPT)).unwrap().unwrap();
    assert_eq!(kept, now);
    let mut restored = Emulator::restore(&kept, options());
    assert_indistinguishable(&mut busy(), &mut restored);
}

#[test]
fn a_checkpoint_of_a_newer_build_restores_the_terminal() {
    let (now, _) = busy().checkpoint();
    let written = cbor::to_vec(&now).unwrap();
    let newer = cbor::future::with_new_fields(&written);
    assert!(newer.len() > 30, "structs all through the checkpoint");
    for bytes in newer {
        let read: Option<Checkpoint> = cbor::from_slice(&bytes).unwrap();
        assert_eq!(read.as_ref(), Some(&now));
    }
    // Colours, cursor shapes and the like that this build does not know
    // are replaced by plain ones. The terminal is still there.
    let newer = cbor::future::with_new_variants(&written);
    assert!(newer.len() >= 3, "the colours and the shape of the cursor");
    for bytes in newer {
        let read: Option<Checkpoint> = cbor::from_slice(&bytes).unwrap();
        let mut restored = Emulator::restore(&read.unwrap(), options());
        assert_eq!(restored.text(), busy().text());
        assert_eq!(restored.title(), Some("a title"));
        restored.advance(b"more");
    }
}

/// What is on disk may be damaged. Whatever of it can still be read must
/// give a terminal, not take the server down with it.
#[test]
fn a_damaged_checkpoint_that_can_be_read_gives_a_terminal() {
    let written = unhex(KEPT);
    let mut read = 0;
    for number in [0, 1, 7, 200, 60_000, u64::from(u32::MAX), u64::MAX] {
        for bytes in cbor::future::with_other_numbers(&written, number) {
            let Ok(Some(checkpoint)) = cbor::from_slice::<Checkpoint>(&bytes) else {
                continue;
            };
            read += 1;
            let mut restored = Emulator::restore(&checkpoint, options());
            restored.advance(b"more\r\n\x1b[2J\x1b[H\x1b[?1049h\x1b[?1049l");
            let _ = restored.frame();
            let _ = restored.checkpoint();
        }
    }
    assert!(read > 300, "only {read} damaged checkpoints could be read");
}
