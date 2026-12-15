//! Select checkpoint metadata without crossing the bridge with draft text.
use serde::Deserialize;
use std::cmp::Ordering;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Stamp {
    updated_at: f64,
    version: u64,
    finalized: bool,
}

pub(crate) fn select(rows: Vec<(Option<Stamp>, Stamp)>) -> Option<Vec<bool>> {
    if rows.len() > 20_000 {
        return None;
    }
    Some(
        rows.into_iter()
            .map(|(local, incoming)| {
                let Some(local) = local else { return true };
                incoming
                    .updated_at
                    .partial_cmp(&local.updated_at)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| incoming.version.cmp(&local.version))
                    .then_with(|| incoming.finalized.cmp(&local.finalized))
                    .is_gt()
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(updated_at: f64, version: u64, finalized: bool) -> Stamp {
        Stamp {
            updated_at,
            version,
            finalized,
        }
    }

    #[test]
    fn tombstone_wins_a_tie_without_preventing_a_later_edit() {
        assert_eq!(
            select(vec![
                (Some(stamp(1.0, 2, true)), stamp(1.0, 2, false)),
                (Some(stamp(1.0, 2, false)), stamp(1.0, 2, true)),
                (Some(stamp(1.0, 2, true)), stamp(1.0, 3, false)),
                (Some(stamp(2.0, 1, false)), stamp(1.0, 99, true)),
            ]),
            Some(vec![false, true, true, false])
        );
    }
}
