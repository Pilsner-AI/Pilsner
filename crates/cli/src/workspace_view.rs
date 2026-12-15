//! Project workspace descriptors without exposing host metadata or child agents.
use crate::{
    directory::{request, workspace},
    launch_scope::{Scope, valid_id},
    output::{Output, RenderedError, structured},
};
use anyhow::{Context, Result, ensure};
use pilsner_client::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, Write},
    time::Duration,
};
use tokio::time::Instant;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Descriptor {
    id: String,
    project_display_name: String,
    name: String,
    workspace_kind: String,
    status: String,
    workspace_directory: String,
    #[serde(default)]
    background: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    workspace_id: String,
    project: String,
    name: String,
    isolation: &'static str,
    status: String,
    cwd: String,
    background: bool,
}

impl TryFrom<Value> for Row {
    type Error = anyhow::Error;
    fn try_from(value: Value) -> Result<Self> {
        let w: Descriptor =
            serde_json::from_value(value).context("invalid workspace descriptor")?;
        ensure!(valid_id(&w.id, 256), "invalid workspace identity");
        Ok(Self {
            workspace_id: w.id,
            project: w.project_display_name,
            name: w.name,
            isolation: if w.workspace_kind == "worktree" {
                "worktree"
            } else {
                "local"
            },
            status: w.status,
            cwd: w.workspace_directory,
            background: w.background,
        })
    }
}

async fn rows(client: &mut Client, include_background: bool, remote: bool) -> Result<Vec<Row>> {
    let deadline = Instant::now() + Duration::from_secs(60);
    let scope = workspace(client, Scope::from_env()?, remote, deadline).await?;
    if let Some(id) = scope {
        let mut reply = request(
            client,
            deadline,
            json!({"type":"fetch_workspace_request","workspaceId":id}),
            "fetch_workspace_response",
        )
        .await?;
        let value = reply["workspace"].take();
        ensure!(value["id"] == id, "launch workspace is unavailable");
        let row = Row::try_from(value)?;
        return Ok(if include_background || !row.background {
            vec![row]
        } else {
            Vec::new()
        });
    }
    let mut query = json!({"type":"fetch_workspaces_request","page":{"limit":200}});
    if include_background {
        query["filter"] = json!({"includeBackground":true});
    }
    let mut rows = Vec::new();
    let mut seen = HashSet::new();
    let mut cursors = HashSet::new();
    loop {
        let mut page =
            request(client, deadline, query.clone(), "fetch_workspaces_response").await?;
        let entries = page["entries"]
            .as_array_mut()
            .context("invalid workspace page")?;
        ensure!(entries.len() <= 200, "oversized workspace page");
        let empty = entries.is_empty();
        for entry in entries.drain(..) {
            let row = Row::try_from(entry)?;
            if (include_background || !row.background) && seen.insert(row.workspace_id.clone()) {
                rows.push(row);
            }
        }
        let info = page["pageInfo"]
            .as_object()
            .context("missing workspace page information")?;
        let Some(cursor) = info.get("nextCursor").filter(|c| !c.is_null()) else {
            ensure!(
                info.get("hasMore") != Some(&Value::Bool(true)),
                "missing workspace cursor"
            );
            return Ok(rows);
        };
        let cursor = cursor
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 65536)
            .context("invalid workspace cursor")?;
        ensure!(
            !empty && cursors.insert(cursor.to_owned()),
            "workspace cursor did not advance"
        );
        query["page"]["cursor"] = json!(cursor);
    }
}

pub(super) async fn list(
    client: &mut Client,
    background: bool,
    remote: bool,
    output: Output,
    quiet: bool,
) -> Result<()> {
    let rows = rows(client, background, remote).await.map_err(|error| {
        if matches!(output, Output::Table) {
            error
        } else {
            RenderedError(structured(
                output,
                &json!({"error":{"code":"WORKSPACE_LIST_FAILED","message":error.to_string()}}),
            ))
            .into()
        }
    })?;
    let mut out = io::stdout().lock();
    if quiet {
        for row in rows {
            writeln!(out, "{}", row.workspace_id)?;
        }
    } else if !matches!(output, Output::Table) {
        writeln!(out, "{}", structured(output, &json!(rows)))?;
    } else if rows.is_empty() {
        writeln!(out, "No results")?;
    } else {
        let extra = if background { "  BACKGROUND" } else { "" };
        writeln!(
            out,
            "{:<20}  {:<20}  {:<22}  {:<10}  {:<10}  CWD{extra}",
            "WORKSPACE ID", "PROJECT", "NAME", "ISOLATION", "STATUS"
        )?;
        for row in rows {
            let extra = if row.background { "  yes" } else { "" };
            writeln!(
                out,
                "{:<20}  {:<20}  {:<22}  {:<10}  {:<10}  {}{extra}",
                row.workspace_id, row.project, row.name, row.isolation, row.status, row.cwd
            )?;
        }
    }
    Ok(())
}
