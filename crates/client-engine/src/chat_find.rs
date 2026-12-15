//! Index the daemon's results without retaining message text or rendered rows.
use serde::Deserialize;
use std::{collections::BTreeSet, ops::Bound};

const MAX_RESULTS: usize = 50_000;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    User,
    Assistant,
}

#[derive(Clone, Copy, Deserialize)]
pub(crate) struct Hit(u64, Role, u64); // (sequence, role, estimated count)

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum Operation {
    Start {
        hits: Vec<Hit>,
    },
    At {
        rank: usize,
    },
    Collapse {
        slot: usize,
        after: u64,
        through: u64,
    },
    Count {
        slot: usize,
        count: u64,
    },
    Remove {
        slot: usize,
    },
}

#[derive(Default, Clone, Copy)]
struct Sum {
    live: usize,
    count: u64,
}

pub(crate) struct Index {
    hits: Vec<Option<Hit>>,
    by_role: [BTreeSet<(u64, usize)>; 2],
    // Fenwick tree over host page order. Retired slots stay stable for cached reveals.
    tree: Vec<Sum>,
}

impl Index {
    pub(crate) fn new(hits: Vec<Hit>) -> Option<Self> {
        if hits.len() > MAX_RESULTS
            || hits.iter().any(|hit| hit.0 > MAX_SAFE_INTEGER)
            || hits
                .iter()
                .try_fold(0u64, |total, hit| total.checked_add(hit.2))?
                > MAX_SAFE_INTEGER
        {
            return None;
        }
        let mut index = Self {
            tree: vec![Sum::default(); hits.len() + 1],
            by_role: std::array::from_fn(|_| BTreeSet::new()),
            hits: hits.into_iter().map(Some).collect(),
        };
        for slot in 0..index.hits.len() {
            let Hit(seq, role, count) = index.hits[slot]?;
            index.by_role[role as usize].insert((seq, slot));
            let key = slot + 1;
            index.tree[key].live += 1;
            index.tree[key].count += count;
            let parent = key + (key & key.wrapping_neg());
            if parent < index.tree.len() {
                index.tree[parent].live += index.tree[key].live;
                index.tree[parent].count += index.tree[key].count;
            }
        }
        Some(index)
    }

    fn prefix(&self, mut end: usize) -> Sum {
        let mut sum = Sum::default();
        while end > 0 {
            sum.live += self.tree[end].live;
            sum.count += self.tree[end].count;
            end &= end - 1;
        }
        sum
    }

    fn at(&self, mut rank: usize) -> Option<usize> {
        let len = self.hits.len();
        if rank >= self.prefix(len).live {
            return None;
        }
        let mut slot = 0;
        let mut width = len.next_power_of_two();
        while width > 0 {
            let candidate = slot + width;
            if candidate <= len && self.tree[candidate].live <= rank {
                rank -= self.tree[candidate].live;
                slot = candidate;
            }
            width >>= 1;
        }
        Some(slot)
    }

    fn change(&mut self, slot: usize, old: u64, count: u64, remove: bool) {
        let mut key = slot + 1;
        while key < self.tree.len() {
            self.tree[key].live -= usize::from(remove);
            self.tree[key].count = self.tree[key].count - old + count;
            key += key & key.wrapping_neg();
        }
    }

    fn remove(&mut self, slot: usize) -> Option<()> {
        let Hit(seq, role, count) = self.hits.get_mut(slot)?.take()?;
        self.by_role[role as usize].remove(&(seq, slot));
        self.change(slot, count, 0, true);
        Some(())
    }

    fn collapse(&mut self, slot: usize, after: u64, through: u64) -> Option<(usize, Vec<usize>)> {
        let Hit(_, role, _) = self.hits.get(slot).copied().flatten()?;
        let removed: Vec<_> = if through > after {
            self.by_role[role as usize]
                .range((
                    Bound::Excluded((after, usize::MAX)),
                    Bound::Included((through, usize::MAX)),
                ))
                .map(|&(_, candidate)| candidate)
                .filter(|&candidate| candidate != slot)
                .collect()
        } else {
            Vec::new()
        };
        for &other in &removed {
            self.remove(other)?;
        }
        Some((self.prefix(slot).live, removed))
    }

    fn report(&mut self, slot: usize, count: u64) -> Option<(u64, u64)> {
        let old = self.hits.get(slot).copied().flatten()?.2;
        let total = (self.prefix(self.hits.len()).count - old).checked_add(count)?;
        if total > MAX_SAFE_INTEGER {
            return None;
        }
        self.hits[slot].as_mut()?.2 = count;
        self.change(slot, old, count, false);
        Some((self.prefix(slot).count, total))
    }

    pub(crate) fn process(&mut self, operation: Operation) -> Option<Vec<u8>> {
        match operation {
            Operation::Start { .. } => None,
            Operation::At { rank } => serde_json::to_vec(&self.at(rank)?).ok(),
            Operation::Collapse {
                slot,
                after,
                through,
            } => serde_json::to_vec(&self.collapse(slot, after, through)?).ok(),
            Operation::Count { slot, count } => serde_json::to_vec(&self.report(slot, count)?).ok(),
            Operation::Remove { slot } => {
                self.remove(slot)?;
                serde_json::to_vec(&true).ok()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_preserves_page_order_and_role_boundaries_after_sparse_changes() {
        use Role::*;
        let mut index = Index::new(vec![
            Hit(3, Assistant, 2),
            Hit(6, User, 7),
            Hit(5, Assistant, 1),
            Hit(7, Assistant, 4),
            Hit(6, Assistant, 5),
            Hit(2, Assistant, 1),
        ])
        .unwrap();
        assert_eq!(index.at(2), Some(2));
        assert_eq!(index.collapse(2, 2, 7), Some((1, vec![0, 4, 3])));
        assert_eq!(index.at(0), Some(1));
        assert_eq!(index.at(1), Some(2));
        assert_eq!(index.at(2), Some(5));
        assert_eq!(index.report(2, 3), Some((7, 11)));
        index.remove(2).unwrap();
        assert_eq!(index.at(1), Some(5));
        assert_eq!(index.at(2), None);
        assert_eq!(index.report(5, 4), Some((7, 11)));
    }
}
