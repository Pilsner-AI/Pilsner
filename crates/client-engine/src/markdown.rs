//! Fast path for completed lines inside a known top-level CommonMark fence.
use serde::{Deserialize, Serialize};
use serde_json::Number;

const MAX_SCAN_BYTES: usize = 256 * 1024;

#[derive(Deserialize, Serialize)]
pub(crate) struct Marker {
    #[serde(rename = "char")]
    pub(crate) character: String,
    pub(crate) length: Number,
}

impl Marker {
    fn bound(&self) -> Option<(u8, usize)> {
        let [marker @ (b'`' | b'~')] = self.character.as_bytes() else {
            return None;
        };
        let length = usize::try_from(self.length.as_u64()?).ok()?;
        (3..=MAX_SCAN_BYTES)
            .contains(&length)
            .then_some((*marker, length))
    }
}

#[derive(Deserialize)]
pub(crate) struct Scan {
    pub(crate) marker: Option<Marker>,
    pub(crate) lines: String,
}

impl Scan {
    pub(crate) fn process(&self) -> Option<Vec<u8>> {
        if self.lines.len() > MAX_SCAN_BYTES {
            return None;
        }
        Some(match self.unclosed() {
            Some(marker) => serde_json::to_vec(&marker).ok()?,
            None => b"false".to_vec(),
        })
    }

    fn unclosed(&self) -> Option<Marker> {
        let bytes = self.lines.as_bytes().strip_suffix(b"\n")?;
        let mut lines = bytes.split(|&byte| byte == b'\n').map(line);
        // The caller supplies a settled block boundary. Never skip preceding
        // lines to search for an opener inside another Markdown construct.
        let (marker, length) = if let Some(marker) = &self.marker {
            marker.bound()?
        } else {
            opening(lines.next()??)?
        };
        for current in lines {
            if closes(current?, marker, length) {
                return None;
            }
        }
        Some(Marker {
            character: char::from(marker).to_string(),
            length: Number::from(length),
        })
    }
}

fn line(bytes: &[u8]) -> Option<&[u8]> {
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    // A lone CR is a newline to micromark, but the caller slices at LF.
    bytes
        .iter()
        .all(|&byte| !byte.is_ascii_control() || byte == b'\t')
        .then_some(bytes)
}

fn indentation(line: &[u8]) -> Option<&[u8]> {
    let spaces = line
        .iter()
        .take(4)
        .take_while(|&&byte| byte == b' ')
        .count();
    (spaces < 4).then_some(&line[spaces..])
}

fn opening(line: &[u8]) -> Option<(u8, usize)> {
    let line = indentation(line)?;
    let marker @ (b'`' | b'~') = *line.first()? else {
        return None;
    };
    let length = line.iter().take_while(|&&byte| byte == marker).count();
    (length >= 3 && (marker != b'`' || !line[length..].contains(&marker)))
        .then_some((marker, length))
}

fn closes(line: &[u8], marker: u8, length: usize) -> bool {
    let Some(line) = indentation(line) else {
        return false;
    };
    let run = line.iter().take_while(|&&byte| byte == marker).count();
    run >= length && line[run..].iter().all(|byte| matches!(byte, b' ' | b'\t'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn run(marker: Value, lines: &str) -> Value {
        let scan: Scan = serde_json::from_value(json!({"marker":marker,"lines":lines})).unwrap();
        serde_json::from_slice(&scan.process().unwrap()).unwrap()
    }

    #[test]
    fn recognizes_only_a_first_line_top_level_opener() {
        assert_eq!(
            run(Value::Null, "   ````rust\nbody \u{1f680}\n"),
            json!({"char":"`","length":4})
        );
        assert_eq!(
            run(Value::Null, "~~~lang `meta`\r\n\r\n"),
            json!({"char":"~","length":3})
        );
        for text in [
            "    ~~~\n",
            "\t~~~\n",
            "~~~",
            "``\n",
            "```lang `meta\n",
            "> ~~~\n",
            "- ~~~\n",
            "\n~~~\n",
            "<div>\n~~~\n",
            "$$\n~~~\n",
            "~~~lang\r~~~\n",
            "~~~\n\0\n",
        ] {
            assert_eq!(run(Value::Null, text), false, "{text:?}");
        }
    }

    #[test]
    fn detects_exact_closers_and_falls_back_for_incomplete_batches() {
        let marker = json!({"char":"`","length":4});
        for text in [
            "````\n",
            "   ````` \t\r\n",
            "text\n````\nmore\n",
            "````\rtext\n",
            "text",
            "",
        ] {
            assert_eq!(run(marker.clone(), text), false, "{text:?}");
        }
        for text in [
            "```\n",
            "\t````\n",
            "    ````\n",
            "```` info\n",
            "~~~~\n",
            "````\u{a0}\n",
        ] {
            assert_eq!(run(marker.clone(), text), marker, "{text:?}");
        }
        assert_eq!(run(Value::Null, "~~~\ncode\n~~~\n"), false);
    }

    #[test]
    fn invalid_marker_falls_back_and_excessive_utf8_input_is_bounded() {
        for marker in [
            json!({"char":"!", "length":3}),
            json!({"char":"~~", "length":3}),
            json!({"char":"~", "length":2}),
            json!({"char":"~", "length":-3}),
            json!({"char":"~", "length":3.5}),
            json!({"char":"~", "length":MAX_SCAN_BYTES + 1}),
        ] {
            assert_eq!(run(marker, "text\n"), false);
        }
        let lines = format!("~~~\n{}\n", "\u{1f680}".repeat(MAX_SCAN_BYTES / 4));
        assert!(
            Scan {
                marker: None,
                lines
            }
            .process()
            .is_none()
        );
    }
}
