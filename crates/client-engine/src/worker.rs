use super::*;
use std::cell::RefCell;

thread_local! {static DATA:RefCell<Vec<u8>>=const{RefCell::new(Vec::new())};}

#[unsafe(no_mangle)]
pub extern "C" fn reserve_input(len: u32) -> *mut u8 {
    if len > 16 * 1024 * 1024 {
        return std::ptr::null_mut();
    }
    DATA.with_borrow_mut(|buf| {
        buf.resize(len as usize, 0);
        buf.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn process_page() -> usize {
    DATA.with_borrow_mut(|buf| {
        let Ok(rows) = serde_json::from_slice::<Vec<Value>>(buf) else {
            return 0;
        };
        buf.clear();
        if serde_json::to_writer(&mut *buf, &project(rows)).is_err() {
            return 0;
        }
        buf.len()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn result_bytes() -> *const u8 {
    DATA.with_borrow(|buf| buf.as_ptr())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum WorkspaceRequest {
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
struct WorkspaceState {
    sidebars:
        std::collections::HashMap<u32, (workspace::SidebarIndex, Option<workspace::SidebarQuery>)>,
    searches: std::collections::HashMap<u32, workspace::SearchIndex>,
}

thread_local! { static WORKSPACES: RefCell<WorkspaceState> = RefCell::default(); }

#[unsafe(no_mangle)]
pub extern "C" fn process_workspace() -> usize {
    const MAX_MODELS: usize = 32;
    DATA.with_borrow_mut(|buf| {
        let Ok(request) = serde_json::from_slice::<WorkspaceRequest>(buf) else {
            return 0;
        };
        buf.clear();
        let result = WORKSPACES.with_borrow_mut(|state| match request {
            WorkspaceRequest::Sidebar {
                id,
                removed,
                changed,
                query,
                incremental,
            } => {
                if !state.sidebars.contains_key(&id) && state.sidebars.len() >= MAX_MODELS {
                    return Ok(());
                }
                let (sidebar, previous) = state.sidebars.entry(id).or_default();
                let changed = if incremental
                    && removed.is_empty()
                    && changed.len() <= 32
                    && previous.as_ref() == Some(&query)
                {
                    match sidebar.incremental(&query, changed) {
                        Ok(moves) => {
                            return serde_json::to_writer(&mut *buf, &json!({"moves":moves}));
                        }
                        Err(changed) => changed,
                    }
                } else {
                    changed
                };
                sidebar.update(removed, changed);
                let result = serde_json::to_writer(&mut *buf, &sidebar.project(&query));
                *previous = Some(query);
                result
            }
            WorkspaceRequest::Search {
                id,
                removed,
                changed,
                tokens,
            } => {
                if !state.searches.contains_key(&id) && state.searches.len() >= MAX_MODELS {
                    return Ok(());
                }
                let search = state.searches.entry(id).or_default();
                search.update(removed, changed);
                serde_json::to_writer(&mut *buf, &search.search(tokens))
            }
            WorkspaceRequest::Release { id } => {
                state.sidebars.remove(&id);
                state.searches.remove(&id);
                serde_json::to_writer(&mut *buf, &true)
            }
        });
        if result.is_err() { 0 } else { buf.len() }
    })
}
