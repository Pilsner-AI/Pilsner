//! Durable receipts for Git edits that cannot share a database transaction.
use crate::{Context, Result, Store, ensure, params, receipt};
use rusqlite::TransactionBehavior;
use serde_json::Value;

#[derive(Debug, Clone, Copy)]
pub enum CheckoutEdit {
    Stash,
    Rename,
    Merge,
    Discard,
}

impl CheckoutEdit {
    fn kind(self) -> &'static str {
        match self {
            Self::Stash => "stash",
            Self::Rename => "checkout_rename",
            Self::Merge => "checkout_merge",
            Self::Discard => "checkout_discard",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CheckoutClaim {
    Execute,
    Completed(Option<String>),
    Uncertain,
}

impl Store {
    /// Reserve before calling Git. An interrupted operation is never retried
    /// automatically, since the repository may already have changed.
    pub fn reserve_checkout_edit(
        &mut self,
        kind: CheckoutEdit,
        key: &str,
        intent: &Value,
    ) -> Result<CheckoutClaim> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (_, fresh) = receipt(&tx, kind.kind(), key, intent, kind.kind())?;
        let claim = if fresh {
            CheckoutClaim::Execute
        } else {
            let phase: String = tx.query_row(
                "SELECT phase FROM operations WHERE kind=?1 AND key=?2",
                params![kind.kind(), key],
                |row| row.get(0),
            )?;
            match phase.as_str() {
                "accepted" => CheckoutClaim::Uncertain,
                "completed" => CheckoutClaim::Completed(None),
                phase => CheckoutClaim::Completed(Some(
                    phase
                        .strip_prefix("failed:")
                        .filter(|code| error_code(code))
                        .context("invalid Git edit receipt")?
                        .to_owned(),
                )),
            }
        };
        tx.commit()?;
        Ok(claim)
    }

    pub fn finish_checkout_edit(
        &mut self,
        kind: CheckoutEdit,
        key: &str,
        error: Option<&str>,
    ) -> Result<()> {
        let phase = match error {
            None => "completed".to_owned(),
            Some(code) => {
                ensure!(error_code(code), "invalid Git edit failure code");
                format!("failed:{code}")
            }
        };
        ensure!(
            self.0.execute(
                "UPDATE operations SET phase=?3 WHERE kind=?1 AND key=?2 AND phase='accepted'",
                params![kind.kind(), key, phase],
            )? == 1,
            "Git edit reservation is not pending"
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
        assert_eq!(
            first.reserve_checkout_edit(CheckoutEdit::Stash, "retry", &intent)?,
            CheckoutClaim::Execute
        );
        assert_eq!(
            second.reserve_checkout_edit(CheckoutEdit::Stash, "retry", &intent)?,
            CheckoutClaim::Uncertain
        );
        for (field, value) in [
            ("workspace", json!("other")),
            ("method", json!("save")),
            ("stashIndex", json!(1)),
        ] {
            let mut changed = intent.clone();
            changed[field] = value;
            assert!(
                second
                    .reserve_checkout_edit(CheckoutEdit::Stash, "retry", &changed)
                    .is_err()
            );
        }
        first.finish_checkout_edit(CheckoutEdit::Stash, "retry", None)?;
        assert_eq!(
            second.reserve_checkout_edit(CheckoutEdit::Stash, "retry", &intent)?,
            CheckoutClaim::Completed(None)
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
                assert_eq!(
                    db.reserve_checkout_edit(CheckoutEdit::Stash, key, &intent)?,
                    CheckoutClaim::Execute
                );
            }
            db.finish_checkout_edit(CheckoutEdit::Stash, "success", None)?;
            db.finish_checkout_edit(CheckoutEdit::Stash, "conflict", Some("MERGE_CONFLICT"))?;
            let (digest, resource, phase): (Vec<u8>, String, String) = db.0.query_row(
                "SELECT digest,resource_id,phase FROM operations WHERE kind=?1 AND key='conflict'",
                [CheckoutEdit::Stash.kind()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            assert_eq!(digest.len(), 32);
            assert!(!resource.contains("private-branch"));
            assert_eq!(phase, "failed:MERGE_CONFLICT");
        }
        let mut db = Store::open(&path)?;
        assert_eq!(
            db.reserve_checkout_edit(CheckoutEdit::Stash, "success", &intent)?,
            CheckoutClaim::Completed(None)
        );
        assert_eq!(
            db.reserve_checkout_edit(CheckoutEdit::Stash, "conflict", &intent)?,
            CheckoutClaim::Completed(Some("MERGE_CONFLICT".into()))
        );
        assert_eq!(
            db.reserve_checkout_edit(CheckoutEdit::Stash, "interrupted", &intent)?,
            CheckoutClaim::Uncertain
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_codes_missing_receipts_and_second_completions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut db = Store::open(&temp.path().join("host.db"))?;
        let intent = json!({"workspace":"fixture","method":"save"});
        assert!(
            db.finish_checkout_edit(CheckoutEdit::Stash, "missing", None)
                .is_err()
        );
        assert_eq!(
            db.reserve_checkout_edit(CheckoutEdit::Stash, "ready", &intent)?,
            CheckoutClaim::Execute
        );
        assert!(
            db.finish_checkout_edit(CheckoutEdit::Stash, "ready", Some("raw Git diagnostics"))
                .is_err()
        );
        assert_eq!(
            db.reserve_checkout_edit(CheckoutEdit::Stash, "ready", &intent)?,
            CheckoutClaim::Uncertain
        );
        db.finish_checkout_edit(CheckoutEdit::Stash, "ready", Some("NOT_ALLOWED"))?;
        assert!(
            db.finish_checkout_edit(CheckoutEdit::Stash, "ready", Some("NOT_ALLOWED"))
                .is_err()
        );
        assert!(
            db.finish_checkout_edit(CheckoutEdit::Stash, "ready", None)
                .is_err()
        );
        assert_eq!(
            db.reserve_checkout_edit(CheckoutEdit::Stash, "ready", &intent)?,
            CheckoutClaim::Completed(Some("NOT_ALLOWED".into()))
        );
        Ok(())
    }
}
