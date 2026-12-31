use super::*;

// Frozen startup steps for existing Hub databases below schema 32.
pub(super) fn sqlite(migration: &Transaction<'_>, version: i64) -> anyhow::Result<()> {
    if version == 0 {
        migration.batch(include_str!("../schema.sql"))?;
    }
    if version < 2 {
        migration.batch(include_str!("../continuation.sql"))?;
    }
    if version < 3 {
        migration.batch(include_str!("../run_order.sql"))?;
    }
    if version < 4 {
        migration.batch(include_str!("../reply_outbox.sql"))?;
    }
    if version < 5 {
        migration.batch(include_str!("../event_replays.sql"))?;
    }
    if version < 6 {
        migrate_trigger_ids(migration)?;
    }
    if version < 7 {
        migration.batch(include_str!("../project_revisions.sql"))?;
    }
    if version < 8 {
        migration.batch(include_str!("../cli_login.sql"))?;
    }
    if version < 9 {
        migration.batch(include_str!("../enrollment.sql"))?;
    }
    if version < 10 {
        migration.batch(include_str!("../worker_grants.sql"))?;
    }
    if version < 11 {
        migration.batch(include_str!("../run_idle.sql"))?;
    }
    if version < 12 {
        migration.batch(include_str!("../project_workflows.sql"))?;
    }
    if version < 13 {
        migration.batch(include_str!("../project_routing.sql"))?;
        migration.batch("PRAGMA user_version = 13")?;
    }
    if version < 14 {
        migration.batch(include_str!("../project_sequences.sql"))?;
        migration.batch("PRAGMA user_version = 14")?;
    }
    if version < 15 {
        migration.batch(include_str!("../project_step_outputs.sql"))?;
        migration.batch("PRAGMA user_version = 15")?;
    }
    if version < 16 {
        migration.batch(include_str!("../project_step_conditions.sql"))?;
        migration.batch("PRAGMA user_version = 16")?;
    }
    if version < 17 {
        migration.batch(include_str!("../project_step_routes.sql"))?;
        migration.batch("PRAGMA user_version = 17")?;
    }
    if version < 18 {
        migration.batch(include_str!("../project_values.sql"))?;
        migration.batch("PRAGMA user_version = 18")?;
    }
    if version < 19 {
        migration.batch(include_str!("../project_execution_mcp.sql"))?;
        migration.batch("PRAGMA user_version = 19")?;
    }
    if version < 20 {
        migration.batch(include_str!("../project_session_mcp.sql"))?;
        migration.batch("PRAGMA user_version = 20")?;
    }
    if version < 21 {
        migration.batch(include_str!("../execution_attachments.sql"))?;
        migration.batch("PRAGMA user_version = 21")?;
    }
    if version < 22 {
        migration.batch(include_str!("../chat_continuation.sql"))?;
        migration.batch("PRAGMA user_version = 22")?;
    }
    if version < 23 {
        migration.batch(include_str!("../trigger_outputs.sql"))?;
        migration.batch("PRAGMA user_version = 23")?;
    }
    if version < 24 {
        migration.batch(include_str!("../trigger_steering.sql"))?;
        migration.batch("PRAGMA user_version = 24")?;
    }
    if version < 25 {
        migration.batch(include_str!("../trigger_implicit_replies.sql"))?;
        migration.batch("PRAGMA user_version = 25")?;
    }
    if version < 26 {
        migration.batch(include_str!("../trigger_session_targets.sql"))?;
        migration.batch("PRAGMA user_version = 26")?;
    }
    if version < 27 {
        migration.batch(include_str!("../trigger_chat_posts.sql"))?;
        migration.batch("PRAGMA user_version = 27")?;
    }
    if version < 28 {
        migration.batch(include_str!("../roam_collaboration.sql"))?;
        migration.batch("PRAGMA user_version = 28")?;
    }
    if version < 29 {
        migration.batch(include_str!("../experiment_schedules.sql"))?;
        migration.batch("PRAGMA user_version = 29")?;
    }
    if version < 30 {
        migration.batch(include_str!("../swarm_schedules.sql"))?;
        migration.batch("PRAGMA user_version = 30")?;
    }
    if version < 31 {
        migration.batch(include_str!("../workflow_outcomes.sql"))?;
        migration.batch("PRAGMA user_version = 31")?;
    }
    if version < 32 {
        migration.batch(include_str!("../workflow_notices.sql"))?;
        migration.batch("PRAGMA user_version = 32")?;
    }
    Ok(())
}

pub(super) fn postgres(migration: &Transaction<'_>, version: i64) -> anyhow::Result<()> {
    if version < 4 {
        migration.batch(include_str!("../reply_outbox.sql"))?;
    }
    if version < 5 {
        migration.batch(include_str!("../event_replays.sql"))?;
    }
    if version < 6 {
        migrate_trigger_ids(migration)?;
    }
    if version < 7 {
        migration.batch(include_str!("../project_revisions.sql"))?;
    }
    if version < 8 {
        migration.batch(include_str!("../cli_login.sql"))?;
    }
    if version < 9 {
        migration.batch(include_str!("../enrollment.sql"))?;
    }
    if version < 10 {
        migration.batch(include_str!("../worker_grants.sql"))?;
    }
    if version < 11 {
        migration.batch(include_str!("../run_idle.sql"))?;
    }
    if version < 12 {
        migration.batch(include_str!("../project_workflows.sql"))?;
    }
    if version < 13 {
        migration.batch(include_str!("../project_routing.sql"))?;
    }
    if version < 14 {
        migration.batch(include_str!("../project_sequences.sql"))?;
    }
    if version < 15 {
        migration.batch(include_str!("../project_step_outputs.sql"))?;
    }
    if version < 16 {
        migration.batch(include_str!("../project_step_conditions.sql"))?;
    }
    if version < 17 {
        migration.batch(include_str!("../project_step_routes.sql"))?;
    }
    if version < 18 {
        migration.batch(include_str!("../project_values.sql"))?;
    }
    if version < 19 {
        migration.batch(include_str!("../project_execution_mcp.sql"))?;
    }
    if version < 20 {
        migration.batch(include_str!("../project_session_mcp.sql"))?;
    }
    if version < 21 {
        migration.batch(include_str!("../execution_attachments.sql"))?;
    }
    if version < 22 {
        migration.batch(include_str!("../chat_continuation.sql"))?;
    }
    if version < 23 {
        migration.batch(include_str!("../trigger_outputs.sql"))?;
    }
    if version < 24 {
        migration.batch(include_str!("../trigger_steering.sql"))?;
    }
    if version < 25 {
        migration.batch(include_str!("../trigger_implicit_replies.sql"))?;
    }
    if version < 26 {
        migration.batch(include_str!("../trigger_session_targets.sql"))?;
    }
    if version < 27 {
        migration.batch(include_str!("../trigger_chat_posts.sql"))?;
    }
    if version < 28 {
        migration.batch(include_str!("../roam_collaboration_postgres.sql"))?;
    }
    if version < 29 {
        migration.batch(include_str!("../experiment_schedules.sql"))?;
    }
    if version < 30 {
        migration.batch(include_str!("../swarm_schedules.sql"))?;
    }
    if version < 31 {
        migration.batch(include_str!("../workflow_outcomes.sql"))?;
    }
    if version < 32 {
        migration.batch(include_str!("../workflow_notices.sql"))?;
        migration.execute(
            "UPDATE pilsner_hub_schema_version SET version=?1 WHERE singleton=TRUE",
            params![VERSION],
        )?;
    }
    Ok(())
}
