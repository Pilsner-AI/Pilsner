//! Plan live changes from source positions alone; the host retains display rows.
use serde::{Deserialize, Serialize};

const MAX_EVENTS: usize = 4096;
const MAX_REORDER_RUN: usize = 64;
const MAX_JS_SEQ: u64 = (1 << 53) - 1;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Batch {
    cursor: Option<Cursor>,
    authoritative: bool,
    events: Vec<Option<Event>>,
    #[serde(default)]
    reconcile: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cursor {
    epoch: String,
    end_seq: u64,
}

#[derive(Deserialize)]
struct Event {
    kind: Kind,
    epoch: String,
    seq: u64,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Timeline,
    Rewind,
    Barrier,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Overlay,
    Append,
    Start,
    Reset,
    Recover,
    Drop,
}

impl Batch {
    pub(crate) fn process(&self) -> Option<Vec<u8>> {
        if self.events.len() > MAX_EVENTS
            || self.cursor.as_ref().is_some_and(|c| c.end_seq > MAX_JS_SEQ)
            || self.events.iter().flatten().any(|e| e.seq > MAX_JS_SEQ)
        {
            return None;
        }
        let mut order: Vec<_> = (0..self.events.len()).collect();
        if self.reconcile
            && self.authoritative
            && let Some(cursor) = &self.cursor
        {
            self.reconcile_order(&cursor.epoch, &mut order);
        }
        let actions = self.plan(&order);
        if !self.reconcile {
            return serde_json::to_vec(&actions).ok();
        }
        #[derive(Serialize)]
        struct Planned {
            actions: Vec<Option<Action>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            order: Option<Vec<usize>>,
        }
        let order = order
            .iter()
            .copied()
            .ne(0..self.events.len())
            .then_some(order);
        serde_json::to_vec(&Planned { actions, order }).ok()
    }

    fn reconcile_order(&self, epoch: &str, order: &mut [usize]) {
        let mut start = 0;
        while start < self.events.len() {
            let event = self.events[start].as_ref();
            if event.is_some_and(|event| event.epoch != epoch) {
                // A different epoch must go through the normal reset/recovery path.
                break;
            }
            if !event.is_some_and(|event| event.kind == Kind::Timeline) {
                start += 1;
                continue;
            }
            let mut end = start + 1;
            while self
                .events
                .get(end)
                .and_then(Option::as_ref)
                .is_some_and(|event| event.epoch == epoch && event.kind == Kind::Timeline)
            {
                end += 1;
            }
            if end - start <= MAX_REORDER_RUN {
                order[start..end].sort_by_key(|&index| self.events[index].as_ref().unwrap().seq);
            }
            start = end;
        }
    }

    fn plan(&self, order: &[usize]) -> Vec<Option<Action>> {
        let mut cursor = self.cursor.as_ref().map(|c| (c.epoch.as_str(), c.end_seq));
        order
            .iter()
            .map(|&index| {
                let Event { kind, epoch, seq } = self.events[index].as_ref()?;
                let same_epoch_end = cursor.filter(|(previous, _)| *previous == epoch);
                let action = if !self.authoritative {
                    Action::Overlay
                } else if let Some((_, end)) = same_epoch_end {
                    if *seq <= end {
                        Action::Drop
                    } else if *seq == end + 1 {
                        cursor = Some((epoch, *seq));
                        Action::Append
                    } else {
                        Action::Recover
                    }
                } else if cursor.is_none() && *seq == 1 {
                    cursor = Some((epoch, *seq));
                    Action::Start
                } else if *kind == Kind::Rewind {
                    // Wait for a page to install a different epoch before retiring its rows.
                    Action::Drop
                } else if *seq == 1 {
                    cursor = Some((epoch, *seq));
                    Action::Reset
                } else {
                    Action::Recover
                };
                Some(action)
            })
            .collect()
    }
}

/// Normalize half-open source ranges so a canonical page can retire retained rows in one pass.
pub(crate) fn merge_retirements(mut ranges: Vec<(u64, u64)>) -> Option<Vec<(u64, u64)>> {
    if ranges.len() > MAX_EVENTS
        || ranges
            .iter()
            .any(|&(start, end)| start > MAX_JS_SEQ || end > MAX_JS_SEQ)
    {
        return None;
    }
    ranges.retain(|(start, end)| start < end);
    ranges.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            merged.push((start, end));
        }
    }
    Some(merged)
}

#[cfg(test)]
mod tests {
    use crate::ClientEngine;
    use serde_json::{Value, json};

    #[test]
    fn gaps_and_rewinds_only_advance_a_certified_epoch() {
        let input = json!({
            "kind": "timeline_batch",
            "cursor": {"epoch": "before", "endSeq": 3},
            "authoritative": true,
            "events": [
                {"kind": "timeline", "epoch": "before", "seq": 5},
                {"kind": "rewind", "epoch": "after", "seq": 1},
                {"kind": "timeline", "epoch": "before", "seq": 4},
                {"kind": "rewind", "epoch": "before", "seq": 5},
                {"kind": "timeline", "epoch": "before", "seq": 5},
                {"kind": "timeline", "epoch": "after", "seq": 2},
                {"kind": "timeline", "epoch": "after", "seq": 1},
                null,
                {"kind": "timeline", "epoch": "after", "seq": 2}
            ]
        });
        let output = ClientEngine::default()
            .process_workspace(&serde_json::to_vec(&input).unwrap())
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!([
                "recover", "drop", "append", "append", "drop", "recover", "reset", null, "append"
            ])
        );
    }

    #[test]
    fn a_reordered_run_cannot_cross_a_rewind_or_a_foreign_epoch() {
        let batch = json!({
            "kind": "timeline_batch", "authoritative": true, "reconcile": true,
            "cursor": {"epoch": "a", "endSeq": 3},
            "events": [
                {"kind":"timeline","epoch":"a","seq":5},
                {"kind":"timeline","epoch":"a","seq":4},
                {"kind":"timeline","epoch":"a","seq":5},
                {"kind":"rewind","epoch":"a","seq":6},
                {"kind":"timeline","epoch":"b","seq":2},
                {"kind":"timeline","epoch":"b","seq":1},
                {"kind":"timeline","epoch":"b","seq":2}
            ]
        });
        let bytes = ClientEngine::default()
            .process_workspace(&serde_json::to_vec(&batch).unwrap())
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({
                "order": [1, 0, 2, 3, 4, 5, 6],
                "actions": ["append","append","drop","append","recover","reset","append"]
            })
        );
    }

    #[test]
    fn merges_overlapping_and_adjacent_retirements_without_bridging_a_gap() {
        assert_eq!(
            super::merge_retirements(vec![(8, 12), (3, 5), (12, 20), (6, 10), (4, 5), (0, 0)]),
            Some(vec![(3, 5), (6, 20)]),
        );
    }
}
