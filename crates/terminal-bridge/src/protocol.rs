use anyhow::{Context, Result, ensure};
use pilsner_terminal::TerminalReplay;
use serde::Deserialize;
use serde_json::{Value, json};
use std::num::NonZeroU16;

pub(crate) const OUTPUT: u8 = 1;
pub(crate) const INPUT: u8 = 2;
pub(crate) const RESIZE: u8 = 3;
const RESTORE: u8 = 5;
const REPLAY_BEGIN: u8 = 6;
const REPLAY_DATA: u8 = 7;
const REPLAY_END: u8 = 8;
pub(crate) const MAX_INPUT: usize = 256 * 1024;
const REPLAY_CHUNK: usize = 64 * 1024;

#[derive(Debug, PartialEq)]
pub enum Frame {
    Json(Value),
    Binary(Vec<u8>),
}

pub(crate) fn message(kind: &str, payload: Value) -> Frame {
    Frame::Json(json!({"type":"session","message":{"type":kind,"payload":payload}}))
}

pub(crate) fn binary(opcode: u8, slot: u8, payload: &[u8]) -> Frame {
    let mut data = Vec::with_capacity(2 + payload.len());
    data.extend([opcode, slot]);
    data.extend_from_slice(payload);
    Frame::Binary(data)
}

pub(crate) fn field<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    optional_field(value, name)?.with_context(|| format!("missing terminal field {name}"))
}

pub(crate) fn optional_field<'a>(value: &'a Value, name: &str) -> Result<Option<&'a str>> {
    match value.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(v)) if !v.is_empty() && v.len() <= 4096 && !v.contains('\0') => {
            Ok(Some(v))
        }
        _ => anyhow::bail!("invalid terminal field {name}"),
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Mode {
    Live,
    VisibleSnapshot,
    FullSnapshot,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Restore {
    pub(crate) mode: Mode,
    pub(crate) scrollback_lines: Option<usize>,
}

impl Default for Restore {
    fn default() -> Self {
        Self {
            mode: Mode::FullSnapshot,
            scrollback_lines: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Intent {
    Claim,
    Update,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub(crate) struct Size {
    pub(crate) rows: u16,
    pub(crate) cols: u16,
    pub(crate) intent: Option<Intent>,
}

impl Size {
    pub(crate) fn checked(self) -> Result<Self> {
        ensure!(
            (1..=500).contains(&self.rows) && (1..=500).contains(&self.cols),
            "terminal size must be 1 through 500 rows and columns"
        );
        Ok(self)
    }
}

fn replay_size(replay: &TerminalReplay) -> Result<(NonZeroU16, NonZeroU16)> {
    ensure!(
        replay.rows <= 500 && replay.cols <= 500,
        "terminal replay dimensions exceed the supported size"
    );
    let rows = NonZeroU16::new(replay.rows).context("missing replay rows")?;
    let cols = NonZeroU16::new(replay.cols).context("missing replay columns")?;
    Ok((rows, cols))
}

pub(crate) fn replay_frames(
    slot: u8,
    replay: TerminalReplay,
    restore: Restore,
    chunked: bool,
) -> Result<Vec<Frame>> {
    let size = replay_size(&replay)?;
    let limit = match restore.mode {
        Mode::Live => return Ok(Vec::new()),
        Mode::VisibleSnapshot => Some(restore.scrollback_lines.unwrap_or(200).min(500)),
        Mode::FullSnapshot => restore.scrollback_lines,
    };
    let (history, ansi) = match limit {
        Some(limit) if limit < replay.retained_history => limited_replay(&replay, limit, size),
        _ => (replay.retained_history, replay.ansi),
    };
    if !chunked {
        return Ok(vec![binary(RESTORE, slot, &ansi)]);
    }
    let metadata =
        json!({"rows":replay.rows,"cols":replay.cols,"retainedHistoryLines":history}).to_string();
    let mut frames = Vec::with_capacity(ansi.len().div_ceil(REPLAY_CHUNK) + 2);
    frames.push(binary(REPLAY_BEGIN, slot, metadata.as_bytes()));
    frames.extend(
        ansi.chunks(REPLAY_CHUNK)
            .map(|data| binary(REPLAY_DATA, slot, data)),
    );
    frames.push(binary(REPLAY_END, slot, &[]));
    Ok(frames)
}

fn limited_replay(
    replay: &TerminalReplay,
    limit: usize,
    (rows, cols): (NonZeroU16, NonZeroU16),
) -> (usize, Vec<u8>) {
    let mut parser = vt100::Parser::new(rows, cols, limit + usize::from(replay.rows));
    parser.process(&replay.ansi);
    let screen = parser.screen_mut();
    screen.set_scrollback(usize::MAX);
    // The worker pushes the stored history off the grid before restoring
    // the cursor-addressed visible screen. Exclude the padding it used there.
    let history = screen
        .scrollback()
        .saturating_sub(usize::from(replay.rows))
        .min(limit);
    let mut remaining = history + usize::from(replay.rows);
    let mut to_copy = history;
    let mut data = Vec::new();
    while to_copy != 0 {
        screen.set_scrollback(remaining);
        let rows = to_copy.min(usize::from(replay.rows));
        for row in screen.rows_formatted(0, replay.cols).take(rows) {
            data.extend_from_slice(b"\x1b[0m");
            data.extend_from_slice(row.as_bytes());
            data.extend_from_slice(b"\r\n");
        }
        remaining -= rows;
        to_copy -= rows;
    }
    screen.set_scrollback(0);
    if history > 0 {
        for _ in 0..replay.rows {
            data.extend_from_slice(b"\r\n");
        }
    }
    data.extend(screen.state_formatted().into_bytes());
    (history, data)
}

pub(crate) fn capture(
    replay: TerminalReplay,
    start: Option<i64>,
    end: Option<i64>,
    strip: bool,
) -> (Vec<String>, usize) {
    let Ok((rows, cols)) = replay_size(&replay) else {
        return (Vec::new(), 0);
    };
    let mut parser = vt100::Parser::new(
        rows,
        cols,
        replay.retained_history + usize::from(replay.rows),
    );
    parser.process(&replay.ansi);
    let screen = parser.screen_mut();
    screen.set_scrollback(usize::MAX);
    let raw_history = screen.scrollback();
    let history = raw_history.saturating_sub(usize::from(replay.rows));
    let total = history + usize::from(replay.rows);
    let index = |idx: Option<i64>, default| {
        let idx = idx.unwrap_or(default);
        let idx = if idx < 0 { total as i64 + idx } else { idx };
        idx.clamp(0, total as i64 - 1) as usize
    };
    let start = index(start, 0);
    let end = index(end, total as i64 - 1);
    if start > end {
        return (Vec::new(), total);
    }
    let mut lines = Vec::with_capacity(end - start + 1);
    let mut offset = start;
    while offset <= end {
        if offset < history {
            screen.set_scrollback(raw_history - offset);
            let rows = (end - offset + 1)
                .min(history - offset)
                .min(usize::from(replay.rows));
            lines.extend(screen_lines(screen, 0, rows, replay.cols, strip));
            offset += rows;
        } else {
            screen.set_scrollback(0);
            lines.extend(screen_lines(
                screen,
                offset - history,
                end - offset + 1,
                replay.cols,
                strip,
            ));
            break;
        }
    }
    (lines, total)
}

fn screen_lines(
    screen: &vt100::Screen,
    skip: usize,
    count: usize,
    cols: u16,
    strip: bool,
) -> Vec<String> {
    if strip {
        screen
            .rows(0, cols)
            .skip(skip)
            .take(count)
            .map(|line| line.trim_end().to_owned())
            .collect()
    } else {
        screen
            .rows_formatted(0, cols)
            .skip(skip)
            .take(count)
            .map(|row| row.trim_end().to_owned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_sized_replay_is_rejected_before_reconstruction() {
        let replay = TerminalReplay {
            revision: 0,
            rows: 0,
            cols: 80,
            retained_history: 20,
            ansi: b"fixture".to_vec(),
        };
        assert!(replay_frames(0, replay.clone(), Restore::default(), true).is_err());
        assert_eq!(capture(replay, None, None, false), (Vec::new(), 0));
    }
}
