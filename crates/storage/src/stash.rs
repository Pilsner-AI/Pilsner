//! Durable receipts for stash mutations that cannot share a database transaction.
use crate::{Context, Result, Store, ensure, params, receipt};
use rusqlite::TransactionBehavior;
use serde_json::Value;

const KIND: &str = "stash";

#[derive(Debug, PartialEq, Eq)]
pub enum StashClaim {
    Execute,
    Completed(Option<String>),
    Uncertain,
}

impl Store {
    /// Reserve before calling Git. An interrupted operation is never retried
    /// automatically, since the stash reflog may already have changed.
    pub fn reserve_stash(&mut self, key: &str, intent: &Value) -> Result<StashClaim> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (_, fresh) = receipt(&tx, KIND, key, intent, "stash")?;
        let claim = if fresh {
            StashClaim::Execute
        } else {
            let phase: String = tx.query_row(
                "SELECT phase FROM operations WHERE kind=?1 AND key=?2",
                params![KIND, key],
                |row| row.get(0),
            )?;
            match phase.as_str() {
                "accepted" => StashClaim::Uncertain,
                "completed" => StashClaim::Completed(None),
                phase => StashClaim::Completed(Some(
                    phase
                        .strip_prefix("failed:")
                        .filter(|code| error_code(code))
                        .context("invalid stash receipt")?
                        .to_owned(),
                )),
            }
        };
        tx.commit()?;
        Ok(claim)
    }

    pub fn finish_stash(&mut self, key: &str, error: Option<&str>) -> Result<()> {
        let phase = match error {
            None => "completed".to_owned(),
            Some(code) => {
                ensure!(error_code(code), "invalid stash failure code");
                format!("failed:{code}")
            }
        };
        ensure!(
            self.0.execute(
                "UPDATE operations SET phase=?3 WHERE kind=?1 AND key=?2 AND phase='accepted'",
                params![KIND, key, phase],
            )? == 1,
            "stash reservation is not pending"
        );
        Ok(())
    }
}

fn error_code(code: &str) -> bool {
    matches!(
        code,
        "NOT_GIT_REPO" | "NOT_ALLOWED" | "MERGE_CONFLICT" | "UNKNOWN"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn duplicates_never_execute_again_and_bind_the_whole_intent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("host.db");
        let mut first = Store::open(&path)?;
        let mut second = Store::open(&path)?;
        let intent = json!({"workspace":"fixture","method":"pop","stashIndex":2});
        assert_eq!(first.reserve_stash("retry", &intent)?, StashClaim::Execute);
        assert_eq!(
            second.reserve_stash("retry", &intent)?,
            StashClaim::Uncertain
        );
        for (field, value) in [
            ("workspace", json!("other")),
            ("method", json!("save")),
            ("stashIndex", json!(1)),
        ] {
            let mut changed = intent.clone();
            changed[field] = value;
            assert!(second.reserve_stash("retry", &changed).is_err());
        }
        first.finish_stash("retry", None)?;
        assert_eq!(
            second.reserve_stash("retry", &intent)?,
            StashClaim::Completed(None)
        );
        Ok(())
    }

    #[test]
    fn restart_preserves_finished_and_unconfirmed_operations() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("host.db");
        let intent = json!({"workspace":"fixture","method":"save","branch":"private-branch"});
        {
            let mut db = Store::open(&path)?;
            for key in ["success", "conflict", "interrupted"] {
                assert_eq!(db.reserve_stash(key, &intent)?, StashClaim::Execute);
            }
            db.finish_stash("success", None)?;
            db.finish_stash("conflict", Some("MERGE_CONFLICT"))?;
            let (digest, resource, phase): (Vec<u8>, String, String) = db.0.query_row(
                "SELECT digest,resource_id,phase FROM operations WHERE kind=?1 AND key='conflict'",
                [KIND],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            assert_eq!(digest.len(), 32);
            assert!(!resource.contains("private-branch"));
            assert_eq!(phase, "failed:MERGE_CONFLICT");
        }
        let mut db = Store::open(&path)?;
        assert_eq!(
            db.reserve_stash("success", &intent)?,
            StashClaim::Completed(None)
        );
        assert_eq!(
            db.reserve_stash("conflict", &intent)?,
            StashClaim::Completed(Some("MERGE_CONFLICT".into()))
        );
        assert_eq!(
            db.reserve_stash("interrupted", &intent)?,
            StashClaim::Uncertain
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_codes_missing_receipts_and_second_completions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut db = Store::open(&temp.path().join("host.db"))?;
        let intent = json!({"workspace":"fixture","method":"save"});
        assert!(db.finish_stash("missing", None).is_err());
        assert_eq!(db.reserve_stash("ready", &intent)?, StashClaim::Execute);
        assert!(
            db.finish_stash("ready", Some("raw Git diagnostics"))
                .is_err()
        );
        assert_eq!(db.reserve_stash("ready", &intent)?, StashClaim::Uncertain);
        db.finish_stash("ready", Some("NOT_ALLOWED"))?;
        assert!(db.finish_stash("ready", Some("NOT_ALLOWED")).is_err());
        assert!(db.finish_stash("ready", None).is_err());
        assert_eq!(
            db.reserve_stash("ready", &intent)?,
            StashClaim::Completed(Some("NOT_ALLOWED".into()))
        );
        Ok(())
    }
}
