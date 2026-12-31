use anyhow::{Context, Result, ensure};
use rusqlite::Transaction;
#[cfg(test)]
use {pilsner_domain::id, rusqlite::Connection, std::path::Path};

pub(crate) const LEGACY_CEILING: i64 = 58;

// The first schema also creates a host identity; subsequent steps are SQL only.
const UPGRADES: [&str; LEGACY_CEILING as usize - 1] = [
    include_str!("002-provider-mode.sql"),
    include_str!("003-message-identity.sql"),
    include_str!("004-queue-sync.sql"),
    include_str!("005-rewind.sql"),
    include_str!("006-agent-usage.sql"),
    include_str!("007-thinking.sql"),
    include_str!("008-archive.sql"),
    include_str!("009-archive-heads.sql"),
    include_str!("010-agent-options.sql"),
    include_str!("011-prompt-parts.sql"),
    include_str!("012-queue-sender.sql"),
    include_str!("013-provider-switch.sql"),
    include_str!("014-annotations.sql"),
    include_str!("015-project-names.sql"),
    include_str!("016-agent-instructions.sql"),
    include_str!("017-scheduled-workspaces.sql"),
    include_str!("018-send-outcomes.sql"),
    include_str!("019-project-icons.sql"),
    include_str!("020-agent-attention.sql"),
    include_str!("021-deferred-attention.sql"),
    include_str!("022-turn-output.sql"),
    include_str!("023-agent-environment.sql"),
    include_str!("024-session-attachments.sql"),
    include_str!("025-forge-operations.sql"),
    include_str!("026-provider-children.sql"),
    include_str!("027-wire-creations.sql"),
    include_str!("028-agent-tool-policy.sql"),
    include_str!("029-agent-mcp-servers.sql"),
    include_str!("030-mobile-push.sql"),
    include_str!("031-turn-trigger.sql"),
    include_str!("032-recoverable-project-removal.sql"),
    include_str!("033-merge-archive.sql"),
    include_str!("034-claude-history.sql"),
    include_str!("035-collaboration.sql"),
    include_str!("036-collaboration-content.sql"),
    include_str!("037-swarms.sql"),
    include_str!("038-swarm-control.sql"),
    include_str!("039-experiments.sql"),
    include_str!("040-memory.sql"),
    include_str!("041-agent-graph.sql"),
    include_str!("042-capability-packages.sql"),
    include_str!("043-capability-package-workspace.sql"),
    include_str!("044-capability-package-key.sql"),
    include_str!("045-capability-package-locks.sql"),
    include_str!("046-memory-citations.sql"),
    include_str!("047-mobile-push-outbox.sql"),
    include_str!("048-mobile-push-delivery.sql"),
    include_str!("049-agent-graph-order.sql"),
    include_str!("050-capability-package-signers.sql"),
    include_str!("051-swarm-scheduler.sql"),
    include_str!("052-experiment-sweeps.sql"),
    include_str!("053-projectless-workspaces.sql"),
    include_str!("054-mobile-push-receipts.sql"),
    include_str!("055-swarm-paired-measurements.sql"),
    include_str!("056-swarm-paired-agents.sql"),
    include_str!("057-swarm-hub-receipts.sql"),
    include_str!("058-managed-research-offers.sql"),
];

pub(crate) fn migrate_host(tx: &Transaction<'_>, current: i64, target: i64) -> Result<()> {
    ensure!(
        (1..=LEGACY_CEILING).contains(&current) && (current..=LEGACY_CEILING).contains(&target),
        "invalid host migration range"
    );
    for version in current + 1..=target {
        tx.execute_batch(UPGRADES[(version - 2) as usize])
            .with_context(|| format!("upgrading host to schema {version}"))?;
        ensure!(
            tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? == version,
            "incomplete host schema migration to {version}"
        );
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn host_at_version(path: &Path, version: i64) -> Result<()> {
    let mut db = Connection::open(path)?;
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction()?;
    tx.execute_batch(include_str!("001-host.sql"))?;
    tx.execute("INSERT INTO host VALUES(?1,1)", [id("srv")])?;
    migrate_host(&tx, 1, version)?;
    tx.commit()?;
    Ok(())
}
