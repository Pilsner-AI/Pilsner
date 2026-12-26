use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalColors {
    pub foreground: String,
    pub background: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    colors: [[u8; 3]; 3],
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            colors: [[230; 3], [11; 3], [230; 3]],
        }
    }
}

impl Palette {
    pub(crate) fn new(colors: &TerminalColors) -> Option<Self> {
        fn parse(value: &str, backdrop: [u8; 3]) -> Option<[u8; 3]> {
            let hex = value.strip_prefix('#')?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let pair = |part| u8::from_str_radix(part, 16).ok();
            let (rgb, alpha) = match hex.len() {
                3 => Some([
                    pair(&hex[..1])? * 17,
                    pair(&hex[1..2])? * 17,
                    pair(&hex[2..])? * 17,
                ])
                .map(|rgb| (rgb, 255)),
                6 | 8 => Some((
                    [pair(&hex[..2])?, pair(&hex[2..4])?, pair(&hex[4..6])?],
                    if hex.len() == 8 {
                        pair(&hex[6..])?
                    } else {
                        255
                    },
                )),
                _ => None,
            }?;
            let alpha = u16::from(alpha);
            Some(std::array::from_fn(|i| {
                ((u16::from(rgb[i]) * alpha + u16::from(backdrop[i]) * (255 - alpha) + 127) / 255)
                    as u8
            }))
        }
        let background = parse(&colors.background, Self::default().colors[1])?;
        let foreground = parse(&colors.foreground, background)?;
        let cursor = colors
            .cursor
            .as_deref()
            .map_or(Some(foreground), |cursor| parse(cursor, background))?;
        Some(Self {
            colors: [foreground, background, cursor],
        })
    }

    pub(crate) fn scheme(self) -> u8 {
        let [r, g, b] = self.colors[1].map(u32::from);
        if r * 2126 + g * 7152 + b * 722 >= 1_275_000 {
            2
        } else {
            1
        }
    }

    pub(crate) fn colorfgbg(self) -> &'static str {
        if self.scheme() == 2 { "0;15" } else { "15;0" }
    }

    pub(crate) fn osc(self, index: usize) -> String {
        let [r, g, b] = self.colors[index].map(|value| u16::from(value) * 257);
        format!("\x1b]{};rgb:{r:04x}/{g:04x}/{b:04x}\x1b\\", index + 10)
    }
}
