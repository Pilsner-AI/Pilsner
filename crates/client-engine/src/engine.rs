//! Shared JSON boundary for browser and native hosts.
use crate::{chat_find, drafts, markdown, outline, project, timeline, workspace};
use serde::Deserialize;
use serde_json::{Value, json};

pub const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_MODELS: usize = 32;
const MAX_CHAT_FIND_MODELS: usize = 4;
const MAX_WORKSPACE_ROWS: usize = 20_000;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum WorkspaceRequest {
    MarkdownFence(markdown::Scan),
    TimelineBatch(timeline::Batch),
    OutlineInstall {
        id: u32,
        seqs: Vec<u64>,
    },
    OutlineAt {
        id: u32,
        anchor: u64,
    },
    DraftMerge {
        rows: Vec<(Option<drafts::Stamp>, drafts::Stamp)>,
    },
    TimelineRetirements {
        ranges: Vec<(u64, u64)>,
    },
    ChatFind {
        id: u32,
        #[serde(flatten)]
        operation: chat_find::Operation,
    },
    Sidebar {
        id: u32,
        removed: Vec<String>,
        changed: Vec<workspace::SidebarRow>,
        query: workspace::SidebarQuery,
        #[serde(default)]
        incremental: bool,
    },
    Search {
        id: u32,
        removed: Vec<usize>,
        changed: Vec<workspace::SearchRow>,
        tokens: Vec<String>,
    },
    Release {
        id: u32,
    },
}

#[derive(Default)]
pub struct ClientEngine {
    sidebars:
        std::collections::HashMap<u32, (workspace::SidebarIndex, Option<workspace::SidebarQuery>)>,
    searches: std::collections::HashMap<u32, workspace::SearchIndex>,
    chat_finds: std::collections::HashMap<u32, chat_find::Index>,
    outlines: std::collections::HashMap<u32, outline::Outline>,
}

impl ClientEngine {
    pub fn process_timeline(input: &[u8]) -> Option<Vec<u8>> {
        if input.len() > MAX_INPUT_BYTES {
            return None;
        }
        let rows: Vec<Value> = serde_json::from_slice(input).ok()?;
        serde_json::to_vec(&project(rows)).ok()
    }

    pub fn process_workspace(&mut self, input: &[u8]) -> Option<Vec<u8>> {
        if input.len() > MAX_INPUT_BYTES {
            return None;
        }
        let request = serde_json::from_slice::<WorkspaceRequest>(input).ok()?;
        match request {
            WorkspaceRequest::MarkdownFence(scan) => scan.process(),
            WorkspaceRequest::OutlineInstall { id, seqs } => {
                if !self.outlines.contains_key(&id) && self.outlines.len() >= MAX_MODELS {
                    return None;
                }
                self.outlines.insert(id, outline::Outline::new(seqs)?);
                serde_json::to_vec(&true).ok()
            }
            WorkspaceRequest::OutlineAt { id, anchor } => {
                serde_json::to_vec(&[self.outlines.get(&id)?.at(anchor)]).ok()
            }
            WorkspaceRequest::DraftMerge { rows } => {
                serde_json::to_vec(&drafts::select(rows)?).ok()
            }
            WorkspaceRequest::TimelineBatch(batch) => batch.process(),
            WorkspaceRequest::TimelineRetirements { ranges } => {
                serde_json::to_vec(&timeline::merge_retirements(ranges)?).ok()
            }
            WorkspaceRequest::ChatFind { id, operation } => {
                if let chat_find::Operation::Start { hits } = operation {
                    if !self.chat_finds.contains_key(&id)
                        && self.chat_finds.len() >= MAX_CHAT_FIND_MODELS
                    {
                        return None;
                    }
                    self.chat_finds.insert(id, chat_find::Index::new(hits)?);
                    serde_json::to_vec(&true).ok()
                } else {
                    self.chat_finds.get_mut(&id)?.process(operation)
                }
            }
            WorkspaceRequest::Sidebar {
                id,
                removed,
                changed,
                query,
                incremental,
            } => {
                if (!self.sidebars.contains_key(&id) && self.sidebars.len() >= MAX_MODELS)
                    || changed
                        .iter()
                        .any(|row| row.ordinal as usize >= MAX_WORKSPACE_ROWS)
                {
                    return None;
                }
                let (sidebar, previous) = self.sidebars.entry(id).or_default();
                if !sidebar.retains_at_most(&removed, &changed, MAX_WORKSPACE_ROWS) {
                    return None;
                }
                let changed = if incremental
                    && removed.is_empty()
                    && changed.len() <= 32
                    && previous.as_ref() == Some(&query)
                {
                    match sidebar.incremental(&query, changed) {
                        Ok(moves) => return serde_json::to_vec(&json!({"moves":moves})).ok(),
                        Err(changed) => changed,
                    }
                } else {
                    changed
                };
                sidebar.update(removed, changed);
                let output = serde_json::to_vec(&sidebar.project(&query)).ok();
                *previous = Some(query);
                output
            }
            WorkspaceRequest::Search {
                id,
                removed,
                changed,
                tokens,
            } => {
                if (!self.searches.contains_key(&id) && self.searches.len() >= MAX_MODELS)
                    || changed.iter().any(|row| row.key >= MAX_WORKSPACE_ROWS)
                {
                    return None;
                }
                let search = self.searches.entry(id).or_default();
                search.update(removed, changed);
                serde_json::to_vec(&search.search(tokens)).ok()
            }
            WorkspaceRequest::Release { id } => {
                self.sidebars.remove(&id);
                self.searches.remove(&id);
                self.chat_finds.remove(&id);
                self.outlines.remove(&id);
                serde_json::to_vec(&true).ok()
            }
        }
    }
}
