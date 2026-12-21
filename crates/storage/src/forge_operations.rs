//! An accepted remote write must not be retried after a lost acknowledgment.
use crate::{Result, Store, ensure, params, receipt};
use rusqlite::TransactionBehavior;
use serde_json::Value;

#[derive(Debug, PartialEq, Eq)]
pub enum ForgeClaim {
    Execute,
    Replay {
        target: Option<Value>,
        outcome: ForgeOutcome,
    },
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum ForgeOutcome {
    Applied,
    Created { number: u64, url: String },
    Denied,
    Failed,
    Uncertain,
}

impl Store {
    pub fn reserve_forge(&mut self, key: &str, intent: &Value) -> Result<ForgeClaim> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (_, fresh) = receipt(&tx, "forge", key, intent, "forge")?;
        let claim = if fresh {
            tx.execute("INSERT INTO forge_operations(key) VALUES(?1)", [key])?;
            ForgeClaim::Execute
        } else {
            let (phase, target, number, url) = tx.query_row(
                "SELECT phase,target,created_number,created_url FROM operations
                 JOIN forge_operations USING(kind,key) WHERE kind='forge' AND key=?1",
                [key],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )?;
            let target = target
                .map(|v| serde_json::from_str::<Value>(&v))
                .transpose()?;
            let outcome = match (phase.as_str(), number, url) {
                ("accepted", None, None) => ForgeOutcome::Uncertain,
                ("failed", None, None) => ForgeOutcome::Failed,
                ("denied", None, None) => ForgeOutcome::Denied,
                ("completed", None, None) if target.is_some() => ForgeOutcome::Applied,
                ("completed", Some(number), Some(url)) if target.is_some() => {
                    ForgeOutcome::Created {
                        number: u64::try_from(number)?,
                        url,
                    }
                }
                _ => anyhow::bail!("Invalid forge receipt"),
            };
            ForgeClaim::Replay { target, outcome }
        };
        tx.commit()?;
        Ok(claim)
    }

    /// Only the original executor may bind a resolved, non-secret target. A
    /// duplicate reservation cannot replace it, even when the branch moves.
    pub fn bind_forge_target(&mut self, key: &str, target: &Value) -> Result<()> {
        ensure!(target.is_object(), "Expected a forge target");
        let data = serde_json::to_string(target)?;
        ensure!(data.len() <= 16384, "Forge target too large");
        ensure!(self.0.execute(
            "UPDATE forge_operations SET target=?2 WHERE key=?1 AND target IS NULL
             AND EXISTS(SELECT 1 FROM operations WHERE kind='forge' AND key=?1 AND phase='accepted')",
             params![key,data])?==1,"Forge target already bound or unavailable");
        Ok(())
    }

    pub fn finish_forge(&mut self, key: &str, outcome: &ForgeOutcome) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let phase = match outcome {
            ForgeOutcome::Uncertain => anyhow::bail!("Unconfirmed forge action"),
            ForgeOutcome::Denied => "denied",
            ForgeOutcome::Failed => "failed",
            ForgeOutcome::Applied | ForgeOutcome::Created { .. } => {
                let bound: bool = tx.query_row(
                    "SELECT target IS NOT NULL FROM forge_operations WHERE key=?1",
                    [key],
                    |r| r.get(0),
                )?;
                ensure!(bound, "Missing forge target");
                if let ForgeOutcome::Created { number, url } = outcome {
                    ensure!(
                        *number > 0 && url.starts_with("https://") && url.len() <= 4096,
                        "Invalid created pull request"
                    );
                    tx.execute(
                        "UPDATE forge_operations SET created_number=?2,created_url=?3 WHERE key=?1",
                        params![key, i64::try_from(*number)?, url],
                    )?;
                }
                "completed"
            }
        };
        ensure!(
            tx.execute(
                "UPDATE operations SET phase=?2 WHERE kind='forge' AND key=?1 AND phase='accepted'",
                params![key, phase]
            )? == 1,
            "No pending forge action"
        );
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replay_persists_the_original_target_and_validated_reference() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.db");
        let mut db = Store::open(&path)?;
        let intent =
            json!({"workspace":"one","request":{"title":"original","body":"private discussion"}});
        let target = json!({"repository":"fixture/demo","headSha":"aaa","baseRef":"main"});
        let created = ForgeOutcome::Created {
            number: 11,
            url: "https://github.com/fixture/demo/pull/11".into(),
        };
        assert_eq!(db.reserve_forge("id", &intent)?, ForgeClaim::Execute);
        assert!(db.finish_forge("id", &created).is_err());
        db.bind_forge_target("id", &target)?;
        assert!(
            db.bind_forge_target("id", &json!({"headSha":"bbb"}))
                .is_err()
        );
        drop(db);
        let mut db = Store::open(&path)?;
        assert_eq!(
            db.reserve_forge("id", &intent)?,
            ForgeClaim::Replay {
                target: Some(target.clone()),
                outcome: ForgeOutcome::Uncertain
            }
        );
        assert!(db.reserve_forge("id", &json!({"workspace":"two"})).is_err());
        db.finish_forge("id", &created)?;
        assert!(db.finish_forge("id", &ForgeOutcome::Denied).is_err());
        drop(db);
        let mut db = Store::open(&path)?;
        assert_eq!(
            db.reserve_forge("id", &intent)?,
            ForgeClaim::Replay {
                target: Some(target),
                outcome: created
            }
        );
        Ok(())
    }
}
