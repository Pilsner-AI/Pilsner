//! Translate MCP key tokens to terminal input bytes; ordinary text passes through.
pub(crate) const MAX_KEYS: usize = 16 * 1024;

#[derive(Default)]
pub(crate) struct InputModes {
    kitty_flags: u16,
    kitty_stack: std::collections::VecDeque<u16>,
    win32: bool,
    replies: Vec<u8>,
    palette: crate::palette::Palette,
    watch_scheme: bool,
}

impl InputModes {
    pub(crate) fn set_palette(&mut self, palette: crate::palette::Palette) {
        let changed = self.palette.scheme() != palette.scheme();
        self.palette = palette;
        if changed && self.watch_scheme {
            self.scheme_reply();
        }
    }

    fn scheme_reply(&mut self) {
        if self.replies.len() < 4096 {
            self.replies
                .extend(format!("\x1b[?997;{}n", self.palette.scheme()).bytes());
        }
    }
    // vt100 already restores cursor keys and bracketed paste. These extensions
    // live in the parser callbacks, so snapshot them at the same revision.
    pub(crate) fn replay(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        if self.kitty_flags != 0 {
            bytes.extend(format!("\x1b[={};1u", self.kitty_flags).bytes());
        }
        if self.win32 {
            bytes.extend_from_slice(b"\x1b[?9001h");
        }
        bytes
    }

    pub(crate) fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.replies)
    }
}

impl vt100::Callbacks for InputModes {
    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        let i = match params {
            [b"10", b"?"] => 0,
            [b"11", b"?"] => 1,
            [b"12", b"?"] => 2,
            _ => return,
        };
        if self.replies.len() < 4096 {
            self.replies.extend(self.palette.osc(i).bytes());
        }
    }

    fn unhandled_csi(
        &mut self,
        _: &mut vt100::Screen,
        prefix: Option<u8>,
        suffix: Option<u8>,
        params: &[&[u16]],
        final_byte: char,
    ) {
        if prefix == Some(b'?')
            && suffix == Some(b'$')
            && final_byte == 'p'
            && params == [&[2031][..]]
        {
            if self.replies.len() < 4096 {
                self.replies.extend(
                    format!("\x1b[?2031;{}$y", if self.watch_scheme { 1 } else { 2 }).bytes(),
                );
            }
            return;
        }
        if suffix.is_some() {
            return;
        }
        let param = |index: usize| params.get(index).and_then(|p| p.first().copied());
        match (prefix, final_byte) {
            (Some(b'?'), 'n') if params == [&[996][..]] => self.scheme_reply(),
            (Some(b'?'), 'u') if self.replies.len() < 4096 => {
                self.replies
                    .extend(format!("\x1b[?{}u", self.kitty_flags).bytes());
            }
            (Some(b'?'), 'h' | 'l') => {
                if params.iter().any(|p| *p == [9001]) {
                    self.win32 = final_byte == 'h';
                }
                if params.iter().any(|p| *p == [2031]) {
                    self.watch_scheme = final_byte == 'h';
                }
            }
            (Some(b'>'), 'u') => {
                if self.kitty_stack.len() == 64 {
                    self.kitty_stack.pop_front();
                }
                self.kitty_stack.push_back(self.kitty_flags);
                self.kitty_flags = param(0).unwrap_or(1).max(1);
            }
            (Some(b'='), 'u') => {
                self.kitty_flags = if param(1) == Some(0) {
                    0
                } else {
                    param(0).unwrap_or(0)
                };
            }
            (Some(b'<'), 'u') => {
                let count = usize::from(param(0).unwrap_or(1).max(1));
                if count > self.kitty_stack.len() {
                    self.kitty_stack.clear();
                    self.kitty_flags = 0;
                } else {
                    let retained = self.kitty_stack.len() - count;
                    self.kitty_flags = self.kitty_stack[retained];
                    self.kitty_stack.truncate(retained);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn encode(
    keys: String,
    literal: bool,
    application_cursor: bool,
    modes: &InputModes,
) -> Vec<u8> {
    if literal || keys.contains(['\r', '\n', '\u{2028}', '\u{2029}']) {
        return keys.into_bytes();
    }
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    let mut key = keys.as_str();
    while key.len() > 2 && key.as_bytes()[1] == b'-' {
        match key.as_bytes()[0] {
            b'C' => ctrl = true,
            b'M' => alt = true,
            b'S' => shift = true,
            _ => break,
        }
        key = &key[2..];
    }
    let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let special = |code, ss3| {
        if modifier != 1 {
            format!("\x1b[1;{modifier}{code}")
        } else {
            let prefix = if ss3 { 'O' } else { '[' };
            format!("\x1b{prefix}{code}")
        }
    };
    let tilde = |n| {
        if modifier == 1 {
            format!("\x1b[{n}~")
        } else {
            format!("\x1b[{n};{modifier}~")
        }
    };
    let alt_prefix = |text: &str| {
        if alt {
            format!("\x1b{text}")
        } else {
            text.to_owned()
        }
    };
    let encoded = match key {
        "Enter" if modifier > 1 && modes.win32 => {
            let state = 16 * u8::from(shift) + 8 * u8::from(ctrl) + 2 * u8::from(alt);
            format!("\x1b[13;28;13;1;{state};1_")
        }
        "Enter" if modifier > 1 && modes.kitty_flags != 0 => format!("\x1b[13;{modifier}u"),
        "Enter" => "\r".into(),
        "Escape" => "\x1b".into(),
        "Tab" if modifier == 2 => "\x1b[Z".into(),
        "Tab" => alt_prefix("\t"),
        "BSpace" | "Backspace" => alt_prefix("\x7f"),
        "Up" | "ArrowUp" => special('A', application_cursor),
        "Down" | "ArrowDown" => special('B', application_cursor),
        "Right" | "ArrowRight" => special('C', application_cursor),
        "Left" | "ArrowLeft" => special('D', application_cursor),
        "Home" => special('H', false),
        "End" => special('F', false),
        "Insert" => tilde(2),
        "Delete" => tilde(3),
        "PageUp" => tilde(5),
        "PageDown" => tilde(6),
        "F1" => special('P', true),
        "F2" => special('Q', true),
        "F3" => special('R', true),
        "F4" => special('S', true),
        "F5" => tilde(15),
        "F6" => tilde(17),
        "F7" => tilde(18),
        "F8" => tilde(19),
        "F9" => tilde(20),
        "F10" => tilde(21),
        "F11" => tilde(23),
        "F12" => tilde(24),
        text if text == "Space" || text.encode_utf16().count() == 1 => {
            let text = if text == "Space" { " " } else { text };
            let mut text = if shift {
                text.to_uppercase()
            } else {
                text.to_owned()
            };
            if ctrl
                && let Some(ch) = text
                    .chars()
                    .next()
                    .filter(|_| text.encode_utf16().count() == 1)
            {
                let code = match ch.to_ascii_uppercase() {
                    ' ' | '@' | '2' => 0,
                    '[' | '3' => 27,
                    '\\' | '4' => 28,
                    ']' | '5' => 29,
                    '^' | '6' => 30,
                    '_' | '/' | '7' => 31,
                    '8' | '?' => 127,
                    ch => ch as u32 & 0x1f,
                };
                text = char::from_u32(code).unwrap_or_default().into();
            }
            alt_prefix(&text)
        }
        _ => return keys.into_bytes(),
    };
    encoded.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::{InputModes, encode};

    #[test]
    fn color_queries_and_notifications_follow_the_live_palette() {
        let mut terminal = vt100::Parser::new_with_callbacks(
            vt100::Parser::DEFAULT_ROWS,
            vt100::Parser::DEFAULT_COLS,
            0,
            InputModes::default(),
        );
        terminal.process(b"\x1b]10;?\x07\x1b]11;?\x1b\\\x1b]12;?\x07\x1b[?996n\x1b[?2031$p");
        assert_eq!(
            terminal.callbacks_mut().take_replies(),
            b"\x1b]10;rgb:e6e6/e6e6/e6e6\x1b\\\x1b]11;rgb:0b0b/0b0b/0b0b\x1b\\\x1b]12;rgb:e6e6/e6e6/e6e6\x1b\\\x1b[?997;1n\x1b[?2031;2$y"
        );
        let mut colors = crate::TerminalColors {
            foreground: "#023".into(),
            background: "#fffffffc".into(),
            cursor: None,
        };
        let light = crate::palette::Palette::new(&colors).unwrap();
        assert_eq!(light.osc(1), "\x1b]11;rgb:fcfc/fcfc/fcfc\x1b\\");
        terminal.process(b"\x1b[?2031h\x1b[?2031$p");
        terminal.callbacks_mut().set_palette(light);
        terminal.callbacks_mut().set_palette(light);
        assert_eq!(
            terminal.callbacks_mut().take_replies(),
            b"\x1b[?2031;1$y\x1b[?997;2n"
        );
        terminal.process(b"\x1b[?2031l");
        terminal.callbacks_mut().set_palette(Default::default());
        assert!(terminal.callbacks_mut().take_replies().is_empty());
        colors.cursor = Some("#!bad".into());
        assert!(crate::palette::Palette::new(&colors).is_none());
    }

    #[test]
    fn modified_enter_uses_the_modes_seen_by_the_screen_parser() {
        let mut terminal = vt100::Parser::new_with_callbacks(
            vt100::Parser::DEFAULT_ROWS,
            vt100::Parser::DEFAULT_COLS,
            0,
            InputModes::default(),
        );
        let enter = |terminal: &vt100::Parser<InputModes>| {
            encode("S-Enter".into(), false, false, terminal.callbacks())
        };
        terminal.process(b"\x1b[>");
        terminal.process(b"1u");
        assert_eq!(enter(&terminal), b"\x1b[13;2u");
        terminal.process(b"\x1b[?9001h");
        assert_eq!(enter(&terminal), b"\x1b[13;28;13;1;16;1_");
        terminal.process(b"\x1b[?9001l\x1b[<u");
        assert_eq!(enter(&terminal), b"\r");
    }

    #[test]
    fn key_tokens_preserve_text_and_encode_modifiers_and_cursor_mode() {
        let cases: &[(&str, bool, bool, &[u8])] = &[
            ("Enter", true, false, b"Enter"),
            ("line 1\nline 2", false, false, b"line 1\nline 2"),
            ("C-unknown", false, false, b"C-unknown"),
            ("C-r", false, false, b"\x12"),
            ("M-C-Space", false, false, b"\x1b\0"),
            ("S-Tab", false, false, b"\x1b[Z"),
            ("C-M-Left", false, true, b"\x1b[1;7D"),
            ("Up", false, false, b"\x1b[A"),
            ("Up", false, true, b"\x1bOA"),
            ("M-F12", false, false, b"\x1b[24;3~"),
        ];
        for &(keys, literal, cursor, expected) in cases {
            assert_eq!(
                encode(keys.into(), literal, cursor, &InputModes::default()),
                expected
            );
        }
    }
}
