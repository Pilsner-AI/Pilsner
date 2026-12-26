// Pilsner: stream the same cell boundaries as xterm across PTY reads.
include!("grapheme_table.rs");

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cluster(u8);

impl Cluster {
    pub(crate) fn next(self, c: char) -> Self {
        if c.is_ascii() && self.0 >> 3 == 0 {
            return Self(2);
        }
        let pos = RANGES.partition_point(|&entry| entry >> 8 <= u32::from(c));
        let row = usize::try_from(RANGES[pos - 1] & 255).unwrap();
        let prev = usize::from((self.0 >> 3) * 2 + self.width());
        Self(TRANSITIONS[row][prev])
    }

    pub(crate) fn width(self) -> u8 {
        (self.0 >> 1) & 3
    }

    pub(crate) fn joins(self) -> bool {
        self.0 & 1 != 0
    }
}
