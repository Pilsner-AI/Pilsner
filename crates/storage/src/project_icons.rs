//! Replace custom icon bytes and their small directory revision in one transaction.
use super::*;

impl Store {
    pub fn set_project_icon(&mut self, project: &str, icon: Option<(&str, &[u8])>) -> Result<()> {
        let tx = self
            .0
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let revision = icon.map(|(revision, _)| revision);
        ensure!(
            revision.is_none_or(|s| s.len() == 71
                && s.strip_prefix("custom:")
                    .is_some_and(|hex| hex.bytes().all(|c| c.is_ascii_hexdigit()))),
            "invalid icon revision"
        );
        ensure!(
            tx.execute(
                "UPDATE projects SET custom_icon_revision=?2 WHERE id=?1 AND (
            NOT EXISTS(SELECT 1 FROM workspaces WHERE project_id=?1)
            OR EXISTS(SELECT 1 FROM workspaces WHERE project_id=?1 AND archived=0))",
                params![project, revision]
            )? == 1,
            "active project not found"
        );
        if let Some((_, bytes)) = icon {
            tx.execute(
                "INSERT INTO project_icons(project_id,encoded_image) VALUES(?1,?2)
                ON CONFLICT(project_id) DO UPDATE SET encoded_image=excluded.encoded_image",
                params![project, bytes],
            )?;
        } else {
            tx.execute("DELETE FROM project_icons WHERE project_id=?1", [project])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn project_icon(&self, project: &str, revision: &str) -> Result<Vec<u8>> {
        self.0.query_row("SELECT i.encoded_image FROM project_icons i JOIN projects p ON p.id=i.project_id
            WHERE p.id=?1 AND p.custom_icon_revision=?2 AND length(i.encoded_image) BETWEEN 1 AND 524288",
            params![project,revision], |r| r.get(0)).context("project icon unavailable")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_atomic_across_restart_and_bad_replacements() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("host.db");
        let mut db = Store::open(&path)?;
        let p = db.register(dir.path().to_str().unwrap(), "fixture", false)?;
        let a = format!("custom:{}", "a".repeat(64));
        let b = format!("custom:{}", "b".repeat(64));
        db.set_project_icon(&p.id, Some((&a, b"first")))?;
        assert!(db.set_project_icon(&p.id, Some((&b, &[0; 0]))).is_err());
        assert!(
            db.set_project_icon(&p.id, Some((&b, &vec![0; 524289])))
                .is_err()
        );
        drop(db);
        let mut db = Store::open(&path)?;
        assert_eq!(db.projects()?[0].custom_icon_revision.as_ref(), Some(&a));
        assert_eq!(db.project_icon(&p.id, &a)?, b"first");
        db.set_project_icon(&p.id, Some((&b, b"next")))?;
        assert!(db.project_icon(&p.id, &a).is_err());
        assert_eq!(db.project_icon(&p.id, &b)?, b"next");
        db.set_project_icon(&p.id, None)?;
        assert!(db.project_icon(&p.id, &b).is_err());
        assert_eq!(db.project(&p.id)?.custom_icon_revision, None);
        assert!(
            db.set_project_icon("missing", Some((&b, b"unrelated")))
                .is_err()
        );
        Ok(())
    }
}
