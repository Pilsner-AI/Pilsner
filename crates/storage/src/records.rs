use crate::{Agent, Event, Project, Workspace};
use rusqlite::{Result, Row};
pub(crate) fn project(r: &Row<'_>) -> Result<Project> {
    let custom_name: Option<String> = r.get("custom_name")?;
    Ok(Project {
        id: r.get(0)?,
        name: custom_name.clone().unwrap_or(r.get(1)?),
        custom_name,
        custom_icon_revision: r.get("custom_icon_revision")?,
        root: r.get(2)?,
        kind: r.get(3)?,
    })
}
pub(crate) fn workspace(r: &Row<'_>) -> Result<Workspace> {
    Ok(Workspace {
        id: r.get(0)?,
        project_id: r.get(1)?,
        name: r.get(2)?,
        cwd: r.get(3)?,
        kind: r.get(4)?,
        archived: r.get(5)?,
        background: r.get(6)?,
    })
}
pub(crate) fn agent(r: &Row<'_>) -> Result<Agent> {
    let usage_column = r.as_ref().column_index("last_usage")?;
    let labels_column = r.as_ref().column_index("labels")?;
    let metadata_column = r.as_ref().column_index("metadata")?;
    let options_column = r.as_ref().column_index("provider_options")?;
    Ok(Agent {
        id: r.get(0)?,
        workspace_id: r.get(1)?,
        provider: r.get(2)?,
        model: r.get(3)?,
        mode_id: r.get(13)?,
        thinking_option_id: r.get("thinking_option_id")?,
        provider_options: serde_json::from_str(&r.get::<_, String>(options_column)?).map_err(
            |e| {
                rusqlite::Error::FromSqlConversionFailure(
                    options_column,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            },
        )?,
        archived_at: r.get("archived_at")?,
        attention_reason: r.get("attention_reason")?,
        attention_timestamp: r.get("attention_at")?,
        metadata: serde_json::from_str(&r.get::<_, String>(metadata_column)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                metadata_column,
                rusqlite::types::Type::Text,
                Box::new(e),
            )
        })?,
        labels: serde_json::from_str(&r.get::<_, String>(labels_column)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                labels_column,
                rusqlite::types::Type::Text,
                Box::new(e),
            )
        })?,
        last_usage: r
            .get::<_, Option<String>>(usage_column)?
            .map(|raw| serde_json::from_str(&raw))
            .transpose()
            .map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    usage_column,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
        title: r.get(4)?,
        status: r.get(5)?,
        next_turn_pending: r.get::<_, Option<String>>("deferred_finish_at")?.is_some(),
        session_id: r.get(6)?,
        parent_id: r.get(7)?,
        background: r.get(8)?,
        archived: r.get(9)?,
        created: r.get(10)?,
        updated: r.get(11)?,
    })
}
pub(crate) fn event(r: &Row<'_>) -> Result<Event> {
    let json: String = r.get(3)?;
    let data = serde_json::from_str(&json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(Event {
        agent_id: r.get(0)?,
        seq: r.get(1)?,
        kind: r.get(2)?,
        data,
        at: r.get(4)?,
    })
}
