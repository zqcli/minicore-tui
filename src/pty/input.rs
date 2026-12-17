use super::{MouseEncoding, MouseMode};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

pub fn encode_key(key: KeyEvent) -> Option<Vec<u8>> {
    use KeyCode::*;
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let mods = key.modifiers;
    let arrow = match key.code {
        Up => Some(b'A'),
        Down => Some(b'B'),
        Right => Some(b'C'),
        Left => Some(b'D'),
        _ => None,
    };
    if let Some(final_byte) = arrow {
        // Unix xterm and ConPTY both take arrow modifiers in the second CSI parameter.
        let modifier = 1
            + u8::from(mods.contains(KeyModifiers::SHIFT))
            + 2 * u8::from(mods.contains(KeyModifiers::ALT))
            + 4 * u8::from(mods.contains(KeyModifiers::CONTROL));
        return Some(if modifier == 1 {
            vec![0x1b, b'[', final_byte]
        } else {
            vec![0x1b, b'[', b'1', b';', b'0' + modifier, final_byte]
        });
    }
    let mut bytes = Vec::new();
    if mods.contains(KeyModifiers::ALT) {
        bytes.push(0x1b);
    }
    let sequence: &[u8] = match key.code {
        Char(ch) if mods.contains(KeyModifiers::CONTROL) => {
            bytes.push(match ch.to_ascii_uppercase() {
                ' ' | '2' => 0,
                '@'..='_' => ch.to_ascii_uppercase() as u8 & 0x1f,
                '3'..='7' => ch as u8 - b'3' + 27,
                '?' | '8' => 127,
                _ => return None,
            });
            return Some(bytes);
        }
        Char(ch) => {
            let ch = if mods.contains(KeyModifiers::SHIFT) {
                ch.to_ascii_uppercase()
            } else {
                ch
            };
            bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
            return Some(bytes);
        }
        Enter => b"\r",
        Backspace => b"\x7f",
        Esc => b"\x1b",
        Tab => b"\t",
        BackTab => b"\x1b[Z",
        Home => b"\x1b[H",
        End => b"\x1b[F",
        Insert => b"\x1b[2~",
        Delete => b"\x1b[3~",
        PageUp => b"\x1b[5~",
        PageDown => b"\x1b[6~",
        F(1) => b"\x1bOP",
        F(2) => b"\x1bOQ",
        F(3) => b"\x1bOR",
        F(4) => b"\x1bOS",
        F(5) => b"\x1b[15~",
        F(6) => b"\x1b[17~",
        F(7) => b"\x1b[18~",
        F(8) => b"\x1b[19~",
        F(9) => b"\x1b[20~",
        F(10) => b"\x1b[21~",
        F(11) => b"\x1b[23~",
        F(12) => b"\x1b[24~",
        _ => return None,
    };
    bytes.extend_from_slice(sequence);
    Some(bytes)
}

pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    if !bracketed {
        return text.as_bytes().to_vec();
    }
    const END: &[u8] = b"\x1b[201~";
    let mut bytes = Vec::with_capacity(text.len() + 12);
    bytes.extend_from_slice(b"\x1b[200~");
    // Removing an inner terminator can reassemble another across the cut.
    for byte in text.bytes() {
        bytes.push(byte);
        if byte == b'~' && bytes.ends_with(END) {
            bytes.truncate(bytes.len() - END.len());
        }
    }
    bytes.extend_from_slice(END);
    bytes
}

pub fn encode_mouse(
    event: MouseEvent,
    rel_col: u16,
    rel_row: u16,
    mode: MouseMode,
    encoding: MouseEncoding,
) -> Option<Vec<u8>> {
    use MouseEventKind::*;
    if mode == MouseMode::None {
        return None;
    }
    let button = |b| match b {
        MouseButton::Left => 0u8,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let mut code = match event.kind {
        Down(b) => button(b),
        Up(b) if mode != MouseMode::Press => {
            if encoding == MouseEncoding::Sgr {
                button(b)
            } else {
                3
            }
        }
        Drag(b) if matches!(mode, MouseMode::ButtonMotion | MouseMode::AnyMotion) => 32 + button(b),
        Moved if mode == MouseMode::AnyMotion => 35,
        ScrollUp => 64,
        ScrollDown => 65,
        ScrollLeft => 66,
        ScrollRight => 67,
        _ => return None,
    };
    if mode != MouseMode::Press {
        for (modifier, bit) in [
            (KeyModifiers::SHIFT, 4),
            (KeyModifiers::ALT, 8),
            (KeyModifiers::CONTROL, 16),
        ] {
            if event.modifiers.contains(modifier) {
                code |= bit;
            }
        }
    }
    let (x, y) = (u32::from(rel_col) + 1, u32::from(rel_row) + 1);
    if encoding == MouseEncoding::Sgr {
        let suffix = if matches!(event.kind, Up(_)) {
            'm'
        } else {
            'M'
        };
        return Some(format!("\x1b[<{code};{x};{y}{suffix}").into_bytes());
    }
    let mut bytes = vec![0x1b, b'[', b'M', 32 + code];
    for coord in [x + 32, y + 32] {
        if encoding == MouseEncoding::Default {
            bytes.push(coord.try_into().ok()?);
        } else if coord <= 0x7ff {
            bytes.extend_from_slice(char::from_u32(coord)?.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            return None;
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_and_paste() {
        let key = |code, mods| encode_key(KeyEvent::new(code, mods)).unwrap();
        for ch in ['a', 'A', '界'] {
            assert_eq!(
                key(KeyCode::Char(ch), KeyModifiers::NONE),
                ch.to_string().as_bytes()
            );
        }
        assert_eq!(key(KeyCode::Char('c'), KeyModifiers::CONTROL), b"\x03");
        assert_eq!(key(KeyCode::Char('D'), KeyModifiers::CONTROL), b"\x04");
        assert_eq!(key(KeyCode::Char('x'), KeyModifiers::ALT), b"\x1bx");
        assert_eq!(key(KeyCode::F(6), KeyModifiers::NONE), b"\x1b[17~");
        assert_eq!(key(KeyCode::Up, KeyModifiers::NONE), b"\x1b[A");
        assert_eq!(
            encode_paste("a\x1b[201~b\x1b[2\x1b[201~01~", true),
            b"\x1b[200~ab\x1b[201~"
        );
        assert_eq!(encode_paste("raw", false), b"raw");
    }
    #[test]
    fn arrows_encode_modifiers_in_one_csi_sequence() {
        use KeyCode::{Down, Left, Right, Up};
        let (shift, alt, ctrl) = (
            KeyModifiers::SHIFT,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
        );
        for (code, mods, expected) in [
            (Right, shift, b"\x1b[1;2C"),
            (Left, alt, b"\x1b[1;3D"),
            (Up, shift | alt, b"\x1b[1;4A"),
            (Up, ctrl, b"\x1b[1;5A"),
            (Down, ctrl, b"\x1b[1;5B"),
            (Down, shift | ctrl, b"\x1b[1;6B"),
            (Right, alt | ctrl, b"\x1b[1;7C"),
            (Left, shift | alt | ctrl, b"\x1b[1;8D"),
        ] {
            assert_eq!(encode_key(KeyEvent::new(code, mods)).unwrap(), expected);
        }
    }
    #[test]
    fn mouse_protocols() {
        let mut event = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 20,
            row: 10,
            modifiers: KeyModifiers::NONE,
        };
        assert_eq!(
            encode_mouse(event, 1, 2, MouseMode::Press, MouseEncoding::Default).unwrap(),
            b"\x1b[M \x22\x23"
        );
        assert!(encode_mouse(event, 223, 0, MouseMode::Press, MouseEncoding::Default).is_none());
        event.kind = MouseEventKind::Up(MouseButton::Right);
        assert!(encode_mouse(event, 1, 2, MouseMode::Press, MouseEncoding::Sgr).is_none());
        assert_eq!(
            encode_mouse(event, 1, 2, MouseMode::PressRelease, MouseEncoding::Sgr).unwrap(),
            b"\x1b[<2;2;3m"
        );
    }
}
