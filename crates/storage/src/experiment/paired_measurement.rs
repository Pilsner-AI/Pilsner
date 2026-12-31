use super::*;
use pilsner_domain::{collaboration::WorkspaceMembership, swarm::swarm_binding};
use serde::Deserialize;

pub(crate) const HUB_RECEIPT_PREFIX: &str = "exprun_schedule_";

pub(crate) fn valid_scheduled_research_id(id: &str) -> bool {
    id.strip_prefix(HUB_RECEIPT_PREFIX)
        .is_some_and(swarm_binding)
}

pub(super) fn expire_paired_measurements(
    tx: &rusqlite::Transaction<'_>,
    experiment: Option<&str>,
    now: &str,
) -> Result<()> {
    let scope = if experiment.is_some() {
        " AND r.experiment_id=?2"
    } else {
        ""
    };
    let expired = {
        let mut statement = tx.prepare(&format!(
            "SELECT r.id,p.experiment_attempt_id,p.deadline_at
             FROM experiment_runs r JOIN paired_measurement_receipts p ON p.experiment_run_id=r.id
             WHERE r.status IN ('preparing','running','evaluating','paused')
               AND julianday(p.deadline_at)<=julianday(?1){scope}"
        ))?;
        let read = |row: &rusqlite::Row<'_>| -> rusqlite::Result<(String, String, String)> {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        };
        if let Some(id) = experiment {
            statement
                .query_map(params![now, id], read)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            statement
                .query_map([now], read)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        }
    };
    for (run, attempt, deadline) in expired {
        tx.execute(
            "UPDATE experiment_runs SET status='canceled',revision=revision+1,finished_at=?1,
             spent_seconds=spent_seconds+CASE WHEN status='paused' THEN 0
             ELSE MAX(1,COALESCE(unixepoch(?1)-unixepoch(started_at),1)) END WHERE id=?2",
            params![deadline, run],
        )?;
        tx.execute(
            "UPDATE experiment_attempts SET status='canceled',finished_at=?1
             WHERE id=?2 AND status IN ('running','evaluating')",
            params![deadline, attempt],
        )?;
    }
    Ok(())
}

#[derive(Clone, Debug, serde::Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PairedMeasurementClaim {
    pub workspace_id: String,
    pub experiment_id: String,
    pub binding: String,
    pub source_host_id: String,
    pub run_id: String,
    pub attempt_id: String,
    pub worker_id: String,
    pub deadline_at: String,
}

#[derive(Debug)]
pub struct PairedMeasurementReceipt {
    pub claim: PairedMeasurementClaim,
    pub device_id: String,
    pub membership_id: String,
    pub membership_revision: i64,
    pub experiment_run_id: String,
    pub experiment_attempt_id: String,
}

#[derive(Clone, Debug, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedResearchOffer {
    pub binding: String,
    pub target_binding: String,
    pub workspace_id: String,
    pub experiment_id: String,
    pub source_host_id: String,
    pub device_id: String,
    pub expires_ms: i64,
    #[serde(default)]
    pub owner_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_pin: Option<pilsner_domain::swarm::HubMeasurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserved_claim: Option<PairedMeasurementClaim>,
}

#[test]
fn owner_offer_list_excludes_other_owners_workspaces_and_legacy_rows() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = Store::open(&temp.path().join("offers.db"))?;
    let mut offer = ManagedResearchOffer {
        binding: "first".into(),
        target_binding: "target".into(),
        workspace_id: "workspace".into(),
        experiment_id: "experiment".into(),
        source_host_id: "source".into(),
        device_id: "device".into(),
        expires_ms: 1000,
        owner_key: Some("owner-a".into()),
        hub_pin: None,
        hub_snapshot: None,
        reserved_claim: None,
    };
    db.insert_managed_research_offer(&offer)?;
    offer.binding = "other-owner".into();
    offer.owner_key = Some("owner-b".into());
    db.insert_managed_research_offer(&offer)?;
    offer.binding = "other-workspace".into();
    offer.owner_key = Some("owner-a".into());
    offer.workspace_id = "elsewhere".into();
    db.insert_managed_research_offer(&offer)?;
    offer.binding = "old-record".into();
    offer.workspace_id = "workspace".into();
    offer.owner_key = None;
    db.insert_managed_research_offer(&offer)?;
    let rows = db.managed_research_owner_offers("owner-a", "workspace", "experiment", 500)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0.binding, "first");
    assert!(!rows[0].1);
    assert!(
        db.managed_research_owner_offers("owner-a", "workspace", "experiment", 1000)?
            .is_empty()
    );
    db.revoke_managed_research_offer("first")?;
    assert!(
        db.managed_research_owner_offers("owner-a", "workspace", "experiment", 500)?
            .is_empty()
    );
    Ok(())
}

const SELECT_RECEIPT: &str =
    "SELECT workspace_id,experiment_id,binding,source_host_id,source_run_id,
    source_attempt_id,source_worker_id,deadline_at,device_id,membership_id,membership_revision,
    experiment_run_id,experiment_attempt_id FROM paired_measurement_receipts";

fn read_receipt(row: &rusqlite::Row<'_>) -> rusqlite::Result<PairedMeasurementReceipt> {
    Ok(PairedMeasurementReceipt {
        claim: PairedMeasurementClaim {
            workspace_id: row.get(0)?,
            experiment_id: row.get(1)?,
            binding: row.get(2)?,
            source_host_id: row.get(3)?,
            run_id: row.get(4)?,
            attempt_id: row.get(5)?,
            worker_id: row.get(6)?,
            deadline_at: row.get(7)?,
        },
        device_id: row.get(8)?,
        membership_id: row.get(9)?,
        membership_revision: row.get(10)?,
        experiment_run_id: row.get(11)?,
        experiment_attempt_id: row.get(12)?,
    })
}

impl Store {
    pub fn insert_managed_research_offer(&self, offer: &ManagedResearchOffer) -> Result<()> {
        ensure!(self.0.execute(
            "INSERT INTO managed_research_offers(binding,device_id,expires_ms,offer_json)
             SELECT ?1,?2,?3,?4 WHERE ?5 IS NULL OR NOT EXISTS (
                SELECT 1 FROM managed_research_offers WHERE json_extract(offer_json,'$.hubPin.runId')=?5
             )",
            params![offer.binding, offer.device_id, offer.expires_ms, serde_json::to_string(offer)?,
                offer.hub_pin.as_ref().map(|pin| pin.run_id.to_string())],
        )? == 1, "Hub transfer already has a destination offer");
        Ok(())
    }

    pub fn managed_research_offer(&self, binding: &str) -> Result<Option<ManagedResearchOffer>> {
        let raw: Option<String> = self
            .0
            .query_row(
                "SELECT offer_json FROM managed_research_offers WHERE binding=?1 AND revoked=0",
                [binding],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|raw| serde_json::from_str(&raw).map_err(Into::into))
            .transpose()
    }

    pub fn managed_research_candidates(
        &self,
        device: &str,
        now: i64,
    ) -> Result<Vec<ManagedResearchOffer>> {
        let mut statement = self.0.prepare(
            "SELECT offer_json FROM managed_research_offers WHERE device_id=?1 AND expires_ms>?2
             AND consumed=0 AND revoked=0 AND json_type(offer_json,'$.hubPin') IS NULL
             ORDER BY expires_ms,binding LIMIT 64",
        )?;
        statement
            .query_map(params![device, now], |row| row.get::<_, String>(0))?
            .map(|row| Ok(serde_json::from_str(&row?)?))
            .collect()
    }

    pub fn managed_research_owner_offers(
        &self,
        owner: &str,
        workspace: &str,
        experiment: &str,
        now: i64,
    ) -> Result<Vec<(ManagedResearchOffer, bool)>> {
        self.research_owner_offers(owner, workspace, experiment, now, false)
    }

    pub fn research_owner_offers(
        &self,
        owner: &str,
        workspace: &str,
        experiment: &str,
        now: i64,
        hub: bool,
    ) -> Result<Vec<(ManagedResearchOffer, bool)>> {
        let mut statement = self.0.prepare(
            "SELECT o.offer_json,o.consumed FROM managed_research_offers o
             WHERE o.revoked=0 AND json_extract(o.offer_json,'$.ownerKey')=?1
               AND json_extract(o.offer_json,'$.workspaceId')=?2
               AND json_extract(o.offer_json,'$.experimentId')=?3
               AND (json_type(o.offer_json,'$.hubPin') IS NOT NULL)=?5
               AND ((o.consumed=0 AND (o.expires_ms>?4 OR (?5=1 AND unixepoch(
                    json_extract(o.offer_json,'$.reservedClaim.deadlineAt'))*1000>?4)))
                    OR (o.consumed=1 AND EXISTS (
                    SELECT 1 FROM paired_measurement_receipts p JOIN experiment_runs r
                      ON r.id=p.experiment_run_id
                    WHERE p.binding=o.binding AND p.workspace_id=?2 AND p.experiment_id=?3
                      AND (unixepoch(p.deadline_at)*1000)>?4
                      AND r.status IN ('evaluating','paused'))))
             ORDER BY o.consumed DESC,o.expires_ms,o.binding LIMIT 128",
        )?;
        statement
            .query_map(params![owner, workspace, experiment, now, hub], |row| {
                Ok((row.get::<_, String>(0)?, row.get(1)?))
            })?
            .map(|row| {
                let (raw, consumed) = row?;
                Ok((serde_json::from_str(&raw)?, consumed))
            })
            .collect()
    }

    pub fn reserve_managed_hub_claim(
        &self,
        claim: &PairedMeasurementClaim,
        device: &str,
        now_ms: i64,
    ) -> Result<()> {
        let claim_json = serde_json::to_string(claim)?;
        ensure!(self.0.execute(
            "UPDATE managed_research_offers SET offer_json=json_set(offer_json,'$.reservedClaim',json(?6))
             WHERE binding=?1 AND device_id=?2 AND expires_ms>?3 AND revoked=0 AND consumed=0
               AND json_extract(offer_json,'$.sourceHostId')=?4
               AND json_extract(offer_json,'$.workspaceId')=?5
               AND json_type(offer_json,'$.hubPin') IS NOT NULL
               AND json_type(offer_json,'$.reservedClaim') IS NULL AND NOT EXISTS (
                   SELECT 1 FROM paired_measurement_cancellations WHERE device_id=?2
                     AND source_host_id=?4 AND source_run_id=?7 AND source_attempt_id=?8
               )",
            params![claim.binding,device,now_ms,claim.source_host_id,claim.workspace_id,claim_json,
                claim.run_id,claim.attempt_id],
        )? == 1, "managed Hub offer was already reserved or is unavailable");
        Ok(())
    }

    pub fn revoke_managed_research_offer(&self, binding: &str) -> Result<()> {
        ensure!(
            self.0.execute(
                "UPDATE managed_research_offers SET revoked=1 WHERE binding=?1 AND revoked=0",
                [binding],
            )? == 1,
            "offer is unavailable"
        );
        Ok(())
    }

    pub fn has_paired_measurement_runs(&self, experiment: &str) -> Result<bool> {
        Ok(self.0.prepare(
            "SELECT 1 FROM experiment_runs r JOIN paired_measurement_receipts p ON p.experiment_run_id=r.id
             WHERE r.experiment_id=?1",
        )?.exists([experiment])?)
    }

    pub fn expire_paired_experiment(&mut self, experiment: &str) -> Result<()> {
        let now = self.now()?;
        let tx = self.0.transaction()?;
        expire_paired_measurements(&tx, Some(experiment), &now)?;
        tx.commit()?;
        Ok(())
    }

    pub fn paired_measurement_candidates(&self, device: &str, host: &str) -> Result<Vec<String>> {
        let mut statement = self.0.prepare(
            "SELECT e.id FROM collaboration_memberships m
             JOIN workspaces w ON w.id=m.workspace_id JOIN experiments e ON e.workspace_id=w.id
             WHERE m.subject_id=?1 AND m.subject_kind='device' AND m.role IN ('editor','admin')
               AND m.revoked=0 AND (m.expires_at IS NULL OR unixepoch(m.expires_at)>unixepoch())
               AND w.archived=0 AND e.owner_id='local-owner' AND e.topology='local'
               AND e.target_host_id=json_quote(?2) AND e.sweep_json IS NULL
               AND json_extract(e.evaluator_json,'$.command')='pilsner:source-bytes'
               AND json_extract(e.budget_json,'$.providerBudgetCents')=0
               AND e.provider_allowlist_json='[]'
             ORDER BY e.updated_at DESC,e.id LIMIT 256",
        )?;
        Ok(statement
            .query_map(params![device, host], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn paired_measurement_receipt(
        &self,
        claim: &PairedMeasurementClaim,
    ) -> Result<Option<PairedMeasurementReceipt>> {
        Ok(self.0.query_row(
            &format!("{SELECT_RECEIPT} WHERE source_host_id=?1 AND source_run_id=?2 AND source_attempt_id=?3"),
            params![claim.source_host_id, claim.run_id, claim.attempt_id],
            read_receipt,
        ).optional()?)
    }

    pub fn paired_measurement_receipt_for_run(
        &self,
        run_id: &str,
    ) -> Result<Option<PairedMeasurementReceipt>> {
        Ok(self
            .0
            .query_row(
                &format!("{SELECT_RECEIPT} WHERE experiment_run_id=?1"),
                [run_id],
                read_receipt,
            )
            .optional()?)
    }

    pub fn paired_measurement_canceled(
        &self,
        claim: &PairedMeasurementClaim,
        device: &str,
        deadline: i64,
    ) -> Result<bool> {
        let matched = self.0.query_row(
            "SELECT workspace_id=?5 AND experiment_id=?6 AND binding=?7
                    AND source_worker_id=?8 AND deadline_ms=?9
             FROM paired_measurement_cancellations
             WHERE device_id=?1 AND source_host_id=?2 AND source_run_id=?3 AND source_attempt_id=?4",
            params![device, claim.source_host_id, claim.run_id, claim.attempt_id,
                claim.workspace_id, claim.experiment_id, claim.binding, claim.worker_id, deadline],
            |row| row.get::<_, bool>(0),
        ).optional()?;
        ensure!(
            matched != Some(false),
            "cancellation is bound to another measurement claim"
        );
        Ok(matched.unwrap_or(false))
    }

    pub fn cancel_unclaimed_paired_measurement(
        &mut self,
        claim: &PairedMeasurementClaim,
        device: &str,
        now: i64,
        deadline: i64,
    ) -> Result<()> {
        ensure!(deadline > now, "measurement claim expired");
        let tx = self.0.transaction()?;
        tx.execute(
            "DELETE FROM paired_measurement_cancellations WHERE deadline_ms <= ?1",
            [now],
        )?;
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM paired_measurement_cancellations WHERE device_id=?1",
            [device],
            |row| row.get(0),
        )?;
        ensure!(count < 256, "too many pending measurement cancellations");
        tx.execute(
            "INSERT INTO paired_measurement_cancellations(device_id,source_host_id,source_run_id,
             source_attempt_id,workspace_id,experiment_id,binding,source_worker_id,deadline_ms)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                device,
                claim.source_host_id,
                claim.run_id,
                claim.attempt_id,
                claim.workspace_id,
                claim.experiment_id,
                claim.binding,
                claim.worker_id,
                deadline
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A claim, its exact local run, and the claimed attempt are one receipt.
    pub fn claim_paired_measurement(
        &mut self,
        claim: PairedMeasurementClaim,
        definition: &ExperimentDefinition,
        grant: &WorkspaceMembership,
        now: &str,
    ) -> Result<PairedMeasurementReceipt> {
        self.claim_paired_measurement_with_id(claim, definition, grant, now, None, None)
    }

    pub fn claim_managed_research(
        &mut self,
        claim: PairedMeasurementClaim,
        definition: &ExperimentDefinition,
        grant: &WorkspaceMembership,
        now: &str,
        now_ms: i64,
    ) -> Result<PairedMeasurementReceipt> {
        self.claim_paired_measurement_with_id(claim, definition, grant, now, None, Some(now_ms))
    }

    /// Create the paired receipt at the exact run reserved for the Hub schedule.
    /// The caller resolves the authenticated Hub offer to this deterministic ID.
    pub fn claim_paired_hub_measurement(
        &mut self,
        claim: PairedMeasurementClaim,
        definition: &ExperimentDefinition,
        grant: &WorkspaceMembership,
        now: &str,
        scheduled_run_id: &str,
    ) -> Result<PairedMeasurementReceipt> {
        ensure!(
            valid_scheduled_research_id(scheduled_run_id),
            "invalid scheduled Research receipt"
        );
        self.claim_paired_measurement_with_id(
            claim,
            definition,
            grant,
            now,
            Some(scheduled_run_id),
            None,
        )
    }

    pub fn claim_managed_hub_measurement(
        &mut self,
        claim: PairedMeasurementClaim,
        definition: &ExperimentDefinition,
        grant: &WorkspaceMembership,
        now: &str,
        now_ms: i64,
        scheduled_run_id: &str,
    ) -> Result<PairedMeasurementReceipt> {
        ensure!(
            valid_scheduled_research_id(scheduled_run_id),
            "invalid scheduled Research receipt"
        );
        self.claim_paired_measurement_with_id(
            claim,
            definition,
            grant,
            now,
            Some(scheduled_run_id),
            Some(now_ms),
        )
    }

    fn claim_paired_measurement_with_id(
        &mut self,
        claim: PairedMeasurementClaim,
        definition: &ExperimentDefinition,
        grant: &WorkspaceMembership,
        now: &str,
        scheduled_run_id: Option<&str>,
        managed_now_ms: Option<i64>,
    ) -> Result<PairedMeasurementReceipt> {
        ensure!(
            claim.experiment_id == definition.id
                && claim.workspace_id == definition.workspace_id
                && claim.workspace_id == grant.workspace_id,
            "measurement target changed"
        );
        let tx = if scheduled_run_id.is_some() || managed_now_ms.is_some() {
            self.0
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?
        } else {
            self.0.transaction()?
        };
        if let Some(now_ms) = managed_now_ms {
            ensure!(
                tx.execute(
                    "UPDATE managed_research_offers SET consumed=1
                 WHERE binding=?1 AND device_id=?2 AND expires_ms>?3 AND consumed=0 AND revoked=0
                   AND json_extract(offer_json,'$.sourceHostId')=?4
                   AND json_extract(offer_json,'$.workspaceId')=?5
                   AND json_extract(offer_json,'$.experimentId')=?6
                   AND ((?7 IS NULL AND json_type(offer_json,'$.hubPin') IS NULL)
                     OR (?7 IS NOT NULL AND json_type(offer_json,'$.hubPin') IS NOT NULL
                        AND json_extract(offer_json,'$.reservedClaim')=json(?7)))",
                    params![
                        claim.binding,
                        grant.subject_id,
                        now_ms,
                        claim.source_host_id,
                        claim.workspace_id,
                        claim.experiment_id,
                        scheduled_run_id
                            .map(|_| serde_json::to_string(&claim))
                            .transpose()?
                    ],
                )? == 1,
                "managed Research offer is unavailable or already consumed"
            );
        }
        if scheduled_run_id.is_some() {
            ensure!(
                tx.prepare_cached(
                    "SELECT 1 FROM collaboration_memberships m
                     JOIN workspaces w ON w.id=m.workspace_id AND w.archived=0
                     JOIN experiments e ON e.workspace_id=w.id AND e.id=?1
                     JOIN host h ON e.target_host_id=json_quote(h.id) AND h.id<>?2
                     WHERE m.id=?3 AND m.subject_id=?4 AND m.revision=?5 AND w.id=?6
                       AND m.subject_kind='device' AND m.revoked=0 AND m.role IN ('admin','editor')
                       AND (m.expires_at IS NULL OR julianday(m.expires_at)>julianday(?7))
                       AND julianday(?8)>julianday(?7)
                       AND e.owner_id='local-owner' AND e.topology='local'
                       AND e.baseline_commit=?9 AND e.sweep_json IS NULL
                       AND json_extract(e.evaluator_json,'$.command')='pilsner:source-bytes'
                       AND json_extract(e.budget_json,'$.providerBudgetCents')=0
                       AND json_array_length(e.provider_allowlist_json)=0",
                )?
                .exists(params![
                    definition.id,
                    claim.source_host_id,
                    grant.id,
                    grant.subject_id,
                    grant.revision,
                    claim.workspace_id,
                    now,
                    claim.deadline_at,
                    definition.baseline_commit
                ])?,
                "paired Hub measurement grant, deadline or Research target changed"
            );
        }
        expire_paired_measurements(&tx, Some(&definition.id), now)?;
        ensure!(
            !tx.prepare(
                "SELECT 1 FROM paired_measurement_cancellations WHERE device_id=?1 AND source_host_id=?2
                 AND source_run_id=?3 AND source_attempt_id=?4",
            )?
            .exists(params![grant.subject_id, claim.source_host_id, claim.run_id, claim.attempt_id])?,
            "measurement was canceled before launch"
        );
        ensure!(
            !tx.prepare(
                "SELECT 1 FROM experiment_runs WHERE experiment_id=?1
                 AND status IN ('preparing','running','evaluating','paused')",
            )?
            .exists([&definition.id])?,
            "experiment already has an active run"
        );
        // A collision with any prior run rolls back the entire claim.
        let run = scheduled_run_id
            .map(str::to_owned)
            .unwrap_or_else(|| pilsner_domain::id("exprun_paired"));
        let attempt = pilsner_domain::id("expattempt");
        tx.execute(
            "INSERT INTO experiment_runs(id,experiment_id,status,revision,baseline_commit,started_at,attempt_count,created_at)
             VALUES(?1,?2,'evaluating',2,?3,?4,1,?4)",
            params![run, definition.id, definition.baseline_commit, now],
        )?;
        tx.execute(
            "INSERT INTO experiment_attempts(id,run_id,attempt,status,started_at)
             VALUES(?1,?2,1,'evaluating',?3)",
            params![attempt, run, now],
        )?;
        tx.execute(
            "INSERT INTO paired_measurement_receipts(source_host_id,source_run_id,source_attempt_id,
             source_worker_id,workspace_id,experiment_id,binding,deadline_at,device_id,membership_id,
             membership_revision,experiment_run_id,experiment_attempt_id)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                claim.source_host_id, claim.run_id, claim.attempt_id, claim.worker_id,
                claim.workspace_id, claim.experiment_id, claim.binding, claim.deadline_at,
                grant.subject_id, grant.id, grant.revision, run, attempt,
            ],
        )?;
        tx.commit()?;
        Ok(PairedMeasurementReceipt {
            claim,
            device_id: grant.subject_id.clone(),
            membership_id: grant.id.clone(),
            membership_revision: grant.revision,
            experiment_run_id: run,
            experiment_attempt_id: attempt,
        })
    }

    /// Only the exact measured attempt and its durable human Keep can export bytes.
    pub fn kept_paired_measurement_bytes(
        &self,
        receipt: &PairedMeasurementReceipt,
        definition: &ExperimentDefinition,
    ) -> Result<u64> {
        let value: String = self.0.query_row(
            "SELECT a.metric_value FROM experiment_attempts a
             JOIN experiment_runs r ON r.id=a.run_id AND r.attempt_count=a.attempt
             JOIN experiment_decisions d ON d.run_id=r.id AND d.decision='keep'
             JOIN experiment_metrics m ON m.run_id=r.id AND m.attempt_id=a.id AND m.value=a.metric_value
             WHERE r.id=?1 AND a.id=?2 AND r.status='kept' AND r.experiment_id=?3
               AND r.baseline_commit=?4 AND a.candidate_revision=r.baseline_commit
               AND a.status='measured' AND a.decision='keep' AND a.sweep_result_json IS NULL
               AND m.name='bytes' AND m.evaluator_version=?5
               AND julianday(d.created_at)<=julianday(?6)
               AND EXISTS(SELECT 1 FROM experiment_artifacts e WHERE e.run_id=r.id
                          AND e.attempt_id=a.id AND e.kind='evaluation')",
            params![receipt.experiment_run_id, receipt.experiment_attempt_id, definition.id,
                definition.baseline_commit, definition.evaluator.version, receipt.claim.deadline_at],
            |row| row.get(0),
        ).context("measurement has no confirmed Keep")?;
        let bytes = value
            .parse::<u64>()
            .context("invalid source byte measurement")?;
        ensure!(
            value == bytes.to_string(),
            "invalid source byte measurement"
        );
        Ok(bytes)
    }
}
