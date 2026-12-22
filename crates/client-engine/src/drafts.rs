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
    // A corrupt persisted cache must fall back to the TypeScript merge rather
    // than letting NaN timestamps silently win on a version tie.
    if rows.iter().any(|(local, incoming)| {
        !incoming.updated_at.is_finite()
            || local
                .as_ref()
                .is_some_and(|stamp| !stamp.updated_at.is_finite())
    }) {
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
    fn corrupt_timestamp_rejects_the_whole_merge_for_safe_fallback() {
        assert_eq!(select(vec![(None, stamp(f64::NAN, 1, false))]), None);
        assert_eq!(
            select(vec![(
                Some(stamp(1.0, 1, false)),
                stamp(f64::INFINITY, 2, false)
            )]),
            None
        );
        assert_eq!(
            select(vec![(
                Some(stamp(f64::NEG_INFINITY, 1, false)),
                stamp(1.0, 2, false)
            )]),
            None
        );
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
