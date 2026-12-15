//! Ordered prompt positions for a chat outline. Labels and UI state stay in the host.
pub(crate) struct Outline(Vec<u64>);

impl Outline {
    pub(crate) fn new(seqs: Vec<u64>) -> Option<Self> {
        const MAX_PROMPTS: usize = 100_000;
        const MAX_JS_SEQ: u64 = (1 << 53) - 1;
        if seqs.len() > MAX_PROMPTS
            || seqs.last().is_some_and(|&seq| seq > MAX_JS_SEQ)
            || !seqs.windows(2).all(|pair| pair[0] <= pair[1])
        {
            return None;
        }
        Some(Self(seqs))
    }

    pub(crate) fn at(&self, anchor: u64) -> Option<usize> {
        self.0.partition_point(|&seq| seq <= anchor).checked_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_last_prompt_at_or_before_a_reading_position() {
        let index = Outline::new(vec![3, 6, 6, 10]).unwrap();
        assert_eq!(index.at(1), None);
        assert_eq!(index.at(3), Some(0));
        assert_eq!(index.at(6), Some(2));
        assert_eq!(index.at(9), Some(2));
        assert_eq!(index.at(u64::MAX), Some(3));
        assert!(Outline::new(vec![5, 1]).is_none());
    }
}
