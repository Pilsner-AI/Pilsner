use super::*;
use crate::attachments::{Attachment, AttachmentLink, TTL_SECONDS, locator};
use hmac::{Hmac, KeyInit, Mac};

pub(super) fn register(
    tx: &Transaction<'_>,
    receipt: &str,
    connection: &str,
    attachments: Vec<Attachment>,
) -> Result<()> {
    for file in attachments {
        tx.execute(
            "INSERT INTO execution_attachments(id,receipt,source_id,provider,connection,filename,content_type,byte_size,locator)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(receipt,provider,source_id) DO NOTHING",
            params![id(), receipt, file.source, file.provider, connection, file.filename, file.mime,
                file.size, file.locator.as_str()],
        )?;
    }
    Ok(())
}

fn mac(key: &[u8], job: &str, attachment: &str, expires: i64) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts the Hub key");
    for part in ["paseo-hub/attachment-download/v1", attachment, job] {
        mac.update(part.as_bytes());
        mac.update(b"\0");
    }
    mac.update(expires.to_string().as_bytes());
    mac
}

pub(super) fn links(
    tx: &Transaction<'_>,
    key: &[u8],
    job: &Job,
    parent: &str,
) -> Result<Vec<AttachmentLink>> {
    tx.query(
        "SELECT a.id,a.filename,a.content_type,a.byte_size,e.received_ms
         FROM runs r JOIN receipts e ON e.id=r.receipt AND e.org=r.org
         JOIN execution_attachments a ON a.receipt=e.id
         WHERE r.id=?1 ORDER BY a.id",
        params![parent],
        |row| {
            let id: String = row.get(0)?;
            let received: i64 = row.get(4)?;
            // Keep the initial prompt identical if the same job is reclaimed.
            let expires = (job.deadline_ms / 1000).min(received / 1000 + TTL_SECONDS);
            let signature = base16ct::lower::encode_string(
                &mac(key, &job.run_id, &id, expires).finalize().into_bytes(),
            );
            let url = format!(
                "/agent-executions/{}/attachments/{id}?expires={expires}&signature={signature}",
                job.run_id
            );
            Ok(AttachmentLink {
                id,
                filename: row.get(1)?,
                content_type: row.get(2)?,
                size: row.get(3)?,
                url,
            })
        },
    )
    .map_err(Into::into)
}

pub(crate) struct Download {
    pub org: String,
    pub connection: String,
    pub provider: String,
    pub locator: reqwest::Url,
    pub filename: String,
    pub mime: Option<String>,
    pub size: Option<i64>,
}

impl Store {
    pub(crate) fn attachment(
        &self,
        ids: (&str, &str),
        proof: (i64, &[u8]),
        grants: &crate::project_grants::ProjectGrants,
        now: i64,
    ) -> Result<Download> {
        let (job, attachment) = ids;
        let (expires, signature) = proof;
        let seconds = now / 1000;
        if Uuid::parse_str(job).is_err()
            || Uuid::parse_str(attachment).is_err()
            || expires <= seconds
            || expires > seconds.saturating_add(TTL_SECONDS)
            || mac(&self.bootstrap, job, attachment, expires)
                .verify_slice(signature)
                .is_err()
        {
            return Err(Fault::NotFound);
        }
        let conn = self.lock()?;
        let (org, connection, provider, url, name, mime, size, workspace, workspaces, binding) = conn
            .query_row(
                "SELECT r.org,a.connection,a.provider,a.locator,a.filename,a.content_type,a.byte_size,
                        r.workspace,w.workspaces,s.binding
                 FROM execution_attachments a JOIN receipts e ON e.id=a.receipt
                 JOIN runs r ON r.receipt=e.id AND r.org=e.org
                 JOIN workers w ON w.id=r.worker AND w.org=r.org AND w.revoked_ms IS NULL
                 LEFT JOIN project_run_sequences q ON q.run_id=r.id
                 LEFT JOIN project_run_steps s ON s.run_id=r.id AND s.position=q.position
                    AND s.state='active' AND s.worker=r.worker AND s.workspace=r.workspace
                 LEFT JOIN run_idle i ON i.run_id=r.id
                 WHERE a.id=?2 AND a.connection=e.route
                   AND ((q.run_id IS NULL AND r.id=?1) OR (s.job_id=?1 AND q.deadline_ms>?3))
                   AND r.state IN ('leased','running') AND r.lease_until_ms>?3 AND r.deadline_ms>?3
                   AND (i.idle_until_ms IS NULL OR i.idle_until_ms>?3)",
                params![job, attachment, now],
                |row| Ok((row.get::<String>(0)?, row.get(1)?, row.get::<String>(2)?,
                    row.get::<String>(3)?, row.get(4)?, row.get(5)?, row.get(6)?,
                    row.get::<String>(7)?, row.get::<String>(8)?, row.get::<Option<String>>(9)?)),
            ).optional()?.ok_or(Fault::NotFound)?;
        if !serde_json::from_str::<BTreeSet<String>>(&workspaces)?.contains(&workspace)
            || binding
                .map(|json| serde_json::from_str::<projects::Binding>(&json))
                .transpose()?
                .is_some_and(|binding| !binding.permits(grants, &org))
        {
            return Err(Fault::NotFound);
        }
        Ok(Download {
            org,
            connection,
            provider: provider.clone(),
            locator: locator(&provider, &url).ok_or(Fault::NotFound)?,
            filename: name,
            mime,
            size,
        })
    }
}
