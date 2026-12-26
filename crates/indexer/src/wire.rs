use crate::{EntryKind, Indexer, normalize, validate_query};
use serde_json::{Value, json};
use std::path::Path;

impl Indexer {
    /// Handle an inner session message only against the workspace IDs this connection is granted.
    pub fn handle_wire(&self, authorized_ids: &[String], message: &Value) -> Option<Value> {
        let kind = message["type"].as_str()?;
        let request = message["requestId"].as_str().unwrap_or("");
        let query = message["query"].as_str().unwrap_or("");
        let requested = message["workspaceId"].as_str().unwrap_or("");
        let limit = message["limit"].as_u64().unwrap_or(25).clamp(1, 100) as usize;
        let (response, payload) = match kind {
            "directory_suggestions_request" => {
                let select = message["cwd"].as_str().filter(|path| !path.is_empty());
                let query_path = Path::new(query.trim());
                let absolute = query_path.is_absolute();
                let spaces = self.core.workspaces.read().unwrap();
                let mut candidates = Vec::new();
                for id in authorized_ids {
                    let Some(workspace) = spaces.get(id) else {
                        continue;
                    };
                    if let Some(cwd) = select
                        && Path::new(cwd) != workspace.lexical_root
                    {
                        continue;
                    }
                    let relative = if absolute {
                        let Ok(relative) = query_path.strip_prefix(&workspace.lexical_root) else {
                            continue;
                        };
                        relative
                    } else {
                        query_path
                    };
                    if relative
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
                    {
                        continue;
                    }
                    let search = relative
                        .strip_prefix(".")
                        .unwrap_or(relative)
                        .to_string_lossy()
                        .into_owned();
                    if select.is_none() && query.trim().is_empty() {
                        continue;
                    }
                    candidates.push((id, workspace.lexical_root.clone(), search));
                }
                drop(spaces);
                let mut hits = Vec::new();
                let files = message["includeFiles"].as_bool().unwrap_or(false);
                let dirs = message["includeDirectories"].as_bool().unwrap_or(true);
                for (id, root, search) in candidates {
                    if let Ok(found) = self.quick_open_filtered(
                        id,
                        &search,
                        limit,
                        |path, kind| {
                            (!search.is_empty() || !path.contains('/'))
                                && match kind {
                                    EntryKind::File => files,
                                    EntryKind::Directory => dirs,
                                }
                        },
                        message["matchMode"] == "suffix",
                    ) {
                        // Workspace pickers open paths relative to cwd. Global discovery
                        // needs the full path to distinguish different workspace roots.
                        hits.extend(found.into_iter().map(|hit| {
                            let path = if select.is_some() {
                                hit.path.into()
                            } else {
                                root.join(hit.path)
                            };
                            (path, hit.kind, hit.score)
                        }));
                    }
                }
                hits.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
                hits.dedup_by(|a, b| a.0 == b.0);
                hits.truncate(limit);
                let entries = hits
                    .iter()
                    .map(|(path, kind, _)| json!({"path":path,"kind":kind}))
                    .collect::<Vec<_>>();
                let dirs = hits
                    .iter()
                    .filter(|(_, kind, _)| *kind == EntryKind::Directory)
                    .map(|(path, _, _)| path)
                    .collect::<Vec<_>>();
                (
                    "directory_suggestions_response",
                    json!({"requestId":request,"entries":entries,"directories":dirs,"error":null}),
                )
            }
            "agent.timeline.search.request" => {
                let agent = message["agentId"].as_str().unwrap_or("");
                let cursor = message["cursor"].as_u64().unwrap_or(0);
                let outcome = self.timeline(authorized_ids, agent, query, cursor);
                let (epoch, locations, next, error) = match outcome {
                    Ok((epoch, locations, next)) => (epoch, locations, next, None),
                    Err(error) => (String::new(), Vec::new(), None, Some(error.to_string())),
                };
                (
                    "agent.timeline.search.response",
                    json!({"requestId":request,"agentId":agent,"epoch":epoch,
                    "locations":locations,"nextCursor":next,"error":error}),
                )
            }
            "pilsner.index.search.request" => {
                let result = grant(authorized_ids, requested)
                    .and_then(|_| self.search(requested, query, limit));
                (
                    "pilsner.index.search.response",
                    response_value(request, result),
                )
            }
            "pilsner.index.quick_open.request" => {
                let result = grant(authorized_ids, requested)
                    .and_then(|_| self.quick_open(requested, query, limit));
                (
                    "pilsner.index.quick_open.response",
                    response_value(request, result),
                )
            }
            "pilsner.index.conversations.request" => {
                let result = grant(authorized_ids, requested)
                    .and_then(|_| self.search_conversations(requested, query, limit));
                (
                    "pilsner.index.conversations.response",
                    response_value(request, result),
                )
            }
            "pilsner.index.git.request" => {
                let result =
                    grant(authorized_ids, requested).and_then(|_| self.git_snapshot(requested));
                (
                    "pilsner.index.git.response",
                    response_value(request, result),
                )
            }
            _ => return None,
        };
        Some(json!({"type":"session","message":{"type":response,"payload":payload}}))
    }

    fn timeline(
        &self,
        ids: &[String],
        agent: &str,
        query: &str,
        cursor: u64,
    ) -> anyhow::Result<(String, Vec<Value>, Option<u64>)> {
        validate_query(query)?;
        let needle = normalize(query);
        for id in ids {
            let Ok(workspace) = self.workspace(id) else {
                continue;
            };
            let contents = workspace.conversations.read().unwrap();
            let Some(timeline) = contents.timelines.get(agent) else {
                continue;
            };
            let mut locations = Vec::new();
            let mut next = None;
            if !needle.is_empty() {
                let range = (
                    std::ops::Bound::Excluded(cursor),
                    std::ops::Bound::Unbounded,
                );
                let mut last = 0;
                for (seq, (role, text)) in timeline.messages.range(range) {
                    let count = text.matches(&needle).count();
                    if count == 0 {
                        continue;
                    }
                    if locations.len() == 200 {
                        next = Some(last);
                        break;
                    }
                    locations.push(json!({"seq":seq,"role":role,"count":count}));
                    last = *seq;
                }
            }
            return Ok((timeline.epoch.clone(), locations, next));
        }
        anyhow::bail!("Conversation is not indexed in a granted workspace")
    }
}

fn grant(authorized: &[String], workspace: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        authorized.iter().any(|id| id == workspace),
        "Workspace is not authorized"
    );
    Ok(())
}

fn response_value<T: serde::Serialize>(request: &str, result: anyhow::Result<T>) -> Value {
    match result {
        Ok(value) => json!({"requestId":request,"result":value,"error":null}),
        Err(error) => json!({"requestId":request,"result":null,"error":error.to_string()}),
    }
}
