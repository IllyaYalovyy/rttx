//! Encodes pointer events as terminal mouse reports.

use alacritty_terminal::term::TermMode;
use rttx_proto::input::{Mods, MouseButton, MouseEvent, MouseKind};

/// Button code of a release in the legacy encodings, which cannot say which
/// button went up.
const RELEASE: u8 = 3;
/// Added to the code of a motion report.
const MOTION: u8 = 32;
/// Code of one wheel step back into history (wheel up).
const WHEEL_UP: u8 = 64;
/// Code of one wheel step towards newer output (wheel down).
const WHEEL_DOWN: u8 = 65;

/// Whether the program asked for the pointer event at all.
pub(crate) fn wanted(kind: MouseKind, mode: TermMode) -> bool {
    match kind {
        MouseKind::Press { .. } | MouseKind::Release(_) => mode.intersects(TermMode::MOUSE_MODE),
        MouseKind::Move(Some(_)) => mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION),
        MouseKind::Move(None) => mode.contains(TermMode::MOUSE_MOTION),
    }
}

/// Encodes a button or motion event; empty if the mode cannot express it.
pub(crate) fn encode(event: MouseEvent, mode: TermMode) -> Vec<u8> {
    let (code, released) = match event.kind {
        MouseKind::Press { button, .. } => (button_code(button), false),
        MouseKind::Release(button) => (button_code(button), true),
        MouseKind::Move(button) => (button.map_or(RELEASE, button_code) + MOTION, false),
    };
    report(
        code + mods_code(event.mods),
        released,
        event.col,
        event.row,
        mode,
    )
}

/// Encodes wheel movement as one report per line.
pub(crate) fn encode_wheel(lines: i16, col: u16, row: u16, mods: Mods, mode: TermMode) -> Vec<u8> {
    let code = if lines > 0 { WHEEL_UP } else { WHEEL_DOWN } + mods_code(mods);
    let one = report(code, false, col, row, mode);
    one.repeat(usize::from(lines.unsigned_abs()))
}

const fn button_code(button: MouseButton) -> u8 {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

fn mods_code(mods: Mods) -> u8 {
    let mut code = 0;
    if mods.contains(Mods::SHIFT) {
        code += 4;
    }
    if mods.contains(Mods::ALT) {
        code += 8;
    }
    if mods.contains(Mods::CTRL) {
        code += 16;
    }
    code
}

fn report(code: u8, released: bool, col: u16, row: u16, mode: TermMode) -> Vec<u8> {
    let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if released { 'm' } else { 'M' };
        return format!("\x1b[<{code};{x};{y}{end}").into_bytes();
    }

    // The legacy encodings add 32 to every value and report any release as
    // button 3, keeping the modifier bits.
    let code = if released {
        (code & !0b11) | RELEASE
    } else {
        code
    };
    let mut out = b"\x1b[M".to_vec();
    out.push(code.saturating_add(32));
    for value in [x, y] {
        let value = value + 32;
        if mode.contains(TermMode::UTF8_MOUSE) {
            let Some(ch) = char::from_u32(value) else {
                return Vec::new();
            };
            out.extend(ch.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            // Positions past column or row 223 do not fit in one byte.
            let Ok(byte) = u8::try_from(value) else {
                return Vec::new();
            };
            out.push(byte);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use rttx_proto::input::CellSide;

    use super::*;

    fn event(kind: MouseKind, col: u16, row: u16, mods: Mods) -> MouseEvent {
        MouseEvent {
            kind,
            col,
            row,
            side: CellSide::Left,
            mods,
        }
    }

    fn press(button: MouseButton) -> MouseKind {
        MouseKind::Press { button, clicks: 1 }
    }

    const SGR: TermMode = TermMode::MOUSE_REPORT_CLICK.union(TermMode::SGR_MOUSE);

    #[test]
    fn sgr_reports_press_and_release_with_one_based_cells() {
        let down = event(press(MouseButton::Left), 4, 9, Mods::empty());
        assert_eq!(encode(down, SGR), b"\x1b[<0;5;10M");
        let up = event(MouseKind::Release(MouseButton::Right), 0, 0, Mods::empty());
        assert_eq!(encode(up, SGR), b"\x1b[<2;1;1m");
    }

    #[test]
    fn modifiers_are_added_to_the_button_code() {
        let down = event(
            press(MouseButton::Middle),
            0,
            0,
            Mods::SHIFT | Mods::ALT | Mods::CTRL,
        );
        assert_eq!(encode(down, SGR), b"\x1b[<29;1;1M");
    }

    #[test]
    fn motion_adds_32_and_uses_button_3_when_none_is_held() {
        let drag = event(
            MouseKind::Move(Some(MouseButton::Left)),
            1,
            1,
            Mods::empty(),
        );
        assert_eq!(encode(drag, SGR), b"\x1b[<32;2;2M");
        let hover = event(MouseKind::Move(None), 1, 1, Mods::empty());
        assert_eq!(encode(hover, SGR), b"\x1b[<35;2;2M");
    }

    #[test]
    fn legacy_encoding_offsets_every_value_by_32() {
        let down = event(press(MouseButton::Left), 0, 0, Mods::empty());
        assert_eq!(
            encode(down, TermMode::MOUSE_REPORT_CLICK),
            b"\x1b[M\x20\x21\x21"
        );
        let up = event(MouseKind::Release(MouseButton::Left), 0, 0, Mods::CTRL);
        assert_eq!(
            encode(up, TermMode::MOUSE_REPORT_CLICK),
            b"\x1b[M\x33\x21\x21"
        );
    }

    #[test]
    fn legacy_encoding_drops_positions_it_cannot_express() {
        let far = event(press(MouseButton::Left), 300, 0, Mods::empty());
        assert_eq!(encode(far, TermMode::MOUSE_REPORT_CLICK), b"");
        let utf8 = TermMode::MOUSE_REPORT_CLICK | TermMode::UTF8_MOUSE;
        assert_eq!(encode(far, utf8), "\x1b[M\x20\u{14d}\x21".as_bytes());
    }

    #[test]
    fn wheel_sends_one_report_per_line() {
        assert_eq!(
            encode_wheel(2, 0, 0, Mods::empty(), SGR),
            b"\x1b[<64;1;1M\x1b[<64;1;1M"
        );
        assert_eq!(encode_wheel(-1, 0, 0, Mods::empty(), SGR), b"\x1b[<65;1;1M");
    }

    #[test]
    fn events_are_wanted_only_in_the_matching_mode() {
        let drag = MouseKind::Move(Some(MouseButton::Left));
        let hover = MouseKind::Move(None);
        assert!(!wanted(press(MouseButton::Left), TermMode::empty()));
        assert!(wanted(
            press(MouseButton::Left),
            TermMode::MOUSE_REPORT_CLICK
        ));
        assert!(!wanted(drag, TermMode::MOUSE_REPORT_CLICK));
        assert!(wanted(drag, TermMode::MOUSE_DRAG));
        assert!(!wanted(hover, TermMode::MOUSE_DRAG));
        assert!(wanted(hover, TermMode::MOUSE_MOTION));
    }
}
