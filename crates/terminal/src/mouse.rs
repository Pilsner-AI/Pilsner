use serde::{Deserialize, Serialize};
use vt100::{MouseProtocolEncoding as Encoding, MouseProtocolMode as Mode};

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseAction {
    Down,
    Up,
    Move,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct TerminalMouse {
    pub row: u16,
    pub col: u16,
    pub button: u8,
    pub action: MouseAction,
}

impl TerminalMouse {
    pub(crate) fn encode(self, screen: &vt100::Screen) -> Option<Vec<u8>> {
        let (rows, cols) = screen.size();
        if self.row >= rows.get() || self.col >= cols.get() {
            return None;
        }
        let mode = screen.mouse_protocol_mode();
        if mode == Mode::None {
            return None;
        }
        let encoding = screen.mouse_protocol_encoding();
        let button = match self.action {
            MouseAction::Down if self.button <= 2 => self.button,
            MouseAction::Up if self.button <= 2 && mode != Mode::Press => {
                if encoding == Encoding::Sgr {
                    self.button
                } else {
                    3
                }
            }
            MouseAction::Move
                if (mode == Mode::AnyMotion && self.button <= 3)
                    || (mode == Mode::ButtonMotion && self.button <= 2) =>
            {
                self.button + 32
            }
            _ => return None,
        };
        let col = self.col + 1;
        let row = self.row + 1;
        match encoding {
            Encoding::Sgr => {
                let end = if matches!(self.action, MouseAction::Up) {
                    'm'
                } else {
                    'M'
                };
                Some(format!("\x1b[<{button};{col};{row}{end}").into_bytes())
            }
            Encoding::Default => Some(vec![
                b'\x1b',
                b'[',
                b'M',
                button + 32,
                u8::try_from(u32::from(col) + 32).ok()?,
                u8::try_from(u32::from(row) + 32).ok()?,
            ]),
            Encoding::Utf8 if col <= 2015 && row <= 2015 => {
                let mut bytes = vec![b'\x1b', b'[', b'M', button + 32];
                for coord in [col, row] {
                    bytes.extend_from_slice(
                        char::from_u32(u32::from(coord) + 32)?
                            .encode_utf8(&mut [0; 4])
                            .as_bytes(),
                    );
                }
                Some(bytes)
            }
            Encoding::Utf8 => None,
        }
    }
}
