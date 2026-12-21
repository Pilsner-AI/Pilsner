use crate::{Result, Store, ensure, params, receipt};
use rusqlite::TransactionBehavior;
use serde_json::json;

const KIND: &str = "paired_prompt";

impl Store {
    /// Bind an MCP retry key to one exact queue intent. The caller must check
    /// the live grant before using the returned message ID, including on replay.
    pub fn reserve_paired_prompt(
        &mut self,
        key: &str,
        server: &str,
        registration: &str,
        agent: &str,
        prompt: &str,
    ) -> Result<String> {
        check_key(key)?;
        ensure!(
            link_id(server) && link_id(agent),
            "invalid paired target ID"
        );
        ensure!(
            registration.len() == 47 && registration.starts_with("reg_") && link_id(registration),
            "invalid paired registration ID"
        );
        ensure!(
            !prompt.trim().is_empty() && prompt.len() <= 12 * 1024 && !prompt.contains('\0'),
            "invalid paired prompt"
        );
        let body = json!(["queue", server, registration, agent, prompt]);
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (message, _) = receipt(&tx, KIND, key, &body, "pm")?;
        tx.commit()?;
        Ok(message)
    }

    /// Mark the same reservation complete after validating the remote reply.
    pub fn confirm_paired_prompt(&mut self, key: &str, message: &str) -> Result<()> {
        check_key(key)?;
        ensure!(link_id(message), "invalid paired message ID");
        ensure!(
            self.0.execute(
                "UPDATE operations SET phase='completed'
                 WHERE kind=?1 AND key=?2 AND resource_id=?3 AND phase IN ('accepted','completed')",
                params![KIND, key, message],
            )? == 1,
            "paired prompt reservation does not match the reply"
        );
        Ok(())
    }
}

fn check_key(key: &str) -> Result<()> {
    ensure!(
        !key.is_empty()
            && key.len() <= 256
            && key.trim() == key
            && !key.chars().any(char::is_control),
        "invalid operation key"
    );
    Ok(())
}

fn link_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    const SERVER: &str = "srv_paired_fixture_unique";
    const AGENT: &str = "agt_paired_fixture_unique";
    const REGISTRATION: &str = "reg_abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";
    const REPLACEMENT: &str = "reg_ZYXWVUTSRQPONMLKJIHGFEDCBAabcdefghijklmnopq";
    const PROMPT: &str = "  paired private prompt fixture sent to the destination  \n";

    #[test]
    fn exact_intent_and_completed_phase_survive_restart_without_private_fields() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("host.db");
        let mut db = Store::open(&path)?;
        let message =
            db.reserve_paired_prompt("opaque-key", SERVER, REGISTRATION, AGENT, PROMPT)?;
        assert!(link_id(&message));
        assert!(
            db.confirm_paired_prompt("opaque-key", "other-message")
                .is_err()
        );
        assert!(db.confirm_paired_prompt("other-key", &message).is_err());
        drop(db);

        let mut db = Store::open(&path)?;
        assert_eq!(
            db.reserve_paired_prompt("opaque-key", SERVER, REGISTRATION, AGENT, PROMPT)?,
            message
        );
        for (server, registration, agent, prompt) in [
            ("other-server", REGISTRATION, AGENT, PROMPT),
            (SERVER, REPLACEMENT, AGENT, PROMPT),
            (SERVER, REGISTRATION, "other-agent", PROMPT),
            (SERVER, REGISTRATION, AGENT, PROMPT.trim()),
        ] {
            let error = db
                .reserve_paired_prompt("opaque-key", server, registration, agent, prompt)
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "operation key already used for different input"
            );
        }
        db.confirm_paired_prompt("opaque-key", &message)?;
        drop(db);

        let mut db = Store::open(&path)?;
        let (phase, saved, digest): (String, String, Vec<u8>) = db.0.query_row(
            "SELECT phase,resource_id,digest FROM operations WHERE kind=?1 AND key='opaque-key'",
            [KIND],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(phase, "completed");
        assert_eq!(saved, message);
        assert_eq!(digest.len(), 32);
        assert_eq!(
            db.reserve_paired_prompt("opaque-key", SERVER, REGISTRATION, AGENT, PROMPT)?,
            message
        );
        db.confirm_paired_prompt("opaque-key", &message)?;
        for file in [path.clone(), path.with_extension("db-wal")] {
            if file.exists() {
                let bytes = std::fs::read(file)?;
                for private in [SERVER, REGISTRATION, REPLACEMENT, AGENT, PROMPT.trim()] {
                    assert!(
                        !bytes
                            .windows(private.len())
                            .any(|window| window == private.as_bytes())
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn concurrent_reservations_converge_and_changed_intent_cannot_replace_winner() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("host.db");
        let stores = [
            Store::open(&path)?,
            Store::open(&path)?,
            Store::open(&path)?,
        ];
        let barrier = Barrier::new(stores.len());
        let results = std::thread::scope(|scope| {
            let barrier = &barrier;
            stores
                .into_iter()
                .zip([PROMPT, PROMPT, "different prompt"])
                .map(|(mut db, prompt)| {
                    scope.spawn(move || {
                        barrier.wait();
                        db.reserve_paired_prompt("concurrent", SERVER, REGISTRATION, AGENT, prompt)
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .collect::<Vec<_>>()
        });
        match results.as_slice() {
            [Ok(first), Ok(second), Err(conflict)] => {
                assert_eq!(first, second);
                assert_eq!(
                    conflict.to_string(),
                    "operation key already used for different input"
                );
            }
            [Err(first), Err(second), Ok(winner)] => {
                assert_eq!(
                    first.to_string(),
                    "operation key already used for different input"
                );
                assert_eq!(
                    second.to_string(),
                    "operation key already used for different input"
                );
                assert!(link_id(winner));
            }
            _ => panic!("unexpected reservation results: {results:?}"),
        }
        let db = Store::open(&path)?;
        let count: i64 = db.0.query_row(
            "SELECT count(*) FROM operations WHERE kind=?1",
            [KIND],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1);
        Ok(())
    }
}
