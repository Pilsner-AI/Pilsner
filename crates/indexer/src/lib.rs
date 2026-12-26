//! Daemon-owned indexes for explicitly registered workspaces.
mod files;
mod git;
mod rank;
mod wire;

pub use files::EntryKind;
pub use git::{GitChange, GitSnapshot};

use anyhow::{Context, Result, ensure};
use files::{MAX_ENTRIES, Row, Scope, TEXT_BUDGET, label};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use rank::{Index, Ranked, push_best};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, BinaryHeap},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, sync_channel},
    },
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

const MAX_RESULTS: usize = 500;
const MAX_QUERY_BYTES: usize = 1024;
const MAX_MESSAGE_BYTES: usize = 128 * 1024;
const MAX_MESSAGES: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexEvent {
    Files {
        workspace_id: String,
        scanned: usize,
    },
    Conversation {
        workspace_id: String,
        conversation_id: String,
    },
    Git {
        workspace_id: String,
    },
    Removed {
        workspace_id: String,
    },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub path: String,
    pub score: f64,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathHit {
    pub path: String,
    pub kind: EntryKind,
    pub score: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationHit {
    pub conversation_id: String,
    pub message_id: String,
    pub score: f64,
    pub snippet: String,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug)]
pub struct TimelineMessage<'a> {
    pub sequence: u64,
    pub epoch: &'a str,
    pub role: Role,
    pub text: &'a str,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub paths: usize,
    pub text_files: usize,
    pub messages: usize,
}

#[derive(Clone)]
pub struct Indexer {
    core: Arc<Core>,
    watchers: Arc<Mutex<RecommendedWatcher>>,
}

struct Core {
    workspaces: RwLock<BTreeMap<String, Arc<Workspace>>>,
    updates: broadcast::Sender<IndexEvent>,
    overflow: AtomicBool,
}

struct Workspace {
    id: String,
    scope: Arc<Scope>,
    lexical_root: PathBuf,
    git_dir: Option<PathBuf>,
    update: Arc<Mutex<()>>,
    active: AtomicBool,
    files: Arc<RwLock<Files>>,
    conversations: RwLock<Conversations>,
    git: Arc<RwLock<GitSnapshot>>,
}

#[derive(Default)]
struct Files {
    paths: BTreeMap<String, PathEntry>,
    contents: Index<String>,
}

struct PathEntry {
    kind: EntryKind,
    folded: String,
    letters: u128,
}

#[derive(Default)]
struct Conversations {
    members: BTreeMap<String, BTreeSet<String>>,
    records: Index<(String, String)>,
    timelines: BTreeMap<String, Timeline>,
}

struct Timeline {
    epoch: String,
    messages: BTreeMap<u64, (Role, String)>,
}

impl Indexer {
    pub fn new() -> Result<Self> {
        let (events, received) = sync_channel(4096);
        let (updates, _) = broadcast::channel(256);
        let core = Arc::new(Core {
            workspaces: RwLock::default(),
            updates,
            overflow: AtomicBool::default(),
        });
        let owner = Arc::downgrade(&core);
        let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            if events.try_send(event).is_err()
                && let Some(owner) = owner.upgrade()
            {
                owner.overflow.store(true, Ordering::Release);
            }
        })?;
        let background = Arc::downgrade(&core);
        std::thread::Builder::new()
            .name("pilsner-index-watch".into())
            .spawn(move || watch(background, received))?;
        Ok(Self {
            core,
            watchers: Arc::new(Mutex::new(watcher)),
        })
    }

    pub fn register_workspace(&self, id: &str, root: &Path) -> Result<()> {
        self.register_workspace_with_exclusions(id, root, &[])
    }

    pub fn register_workspace_with_exclusions(
        &self,
        id: &str,
        root: &Path,
        excluded: &[PathBuf],
    ) -> Result<()> {
        ensure!(valid_id(id), "Invalid workspace ID");
        let scope = Scope::new(root, excluded)?;
        let mut registered = self.core.workspaces.write().unwrap();
        ensure!(
            !registered.contains_key(id),
            "Workspace is already registered"
        );
        if let Some(shared) = registered.values().find(|w| w.scope.root == scope.root) {
            ensure!(
                shared.scope.excluded == scope.excluded,
                "Workspace aliases must use the same index exclusions"
            );
            let workspace = Arc::new(Workspace {
                id: id.into(),
                lexical_root: root.into(),
                scope: shared.scope.clone(),
                git_dir: shared.git_dir.clone(),
                update: shared.update.clone(),
                active: AtomicBool::new(true),
                files: shared.files.clone(),
                conversations: RwLock::default(),
                git: shared.git.clone(),
            });
            registered.insert(id.into(), workspace);
            return Ok(());
        }
        let git_dir = git::discover(&scope.root).ok().flatten();
        let workspace = Arc::new(Workspace {
            id: id.into(),
            lexical_root: root.into(),
            scope: Arc::new(scope),
            git_dir,
            update: Arc::default(),
            active: AtomicBool::new(true),
            files: Arc::default(),
            conversations: RwLock::default(),
            git: Arc::default(),
        });
        {
            let mut watcher = self.watchers.lock().unwrap();
            watcher.watch(&workspace.scope.root, RecursiveMode::Recursive)?;
            if let Some(git_dir) = workspace
                .git_dir
                .as_ref()
                .filter(|p| !p.starts_with(&workspace.scope.root))
            {
                let _ = watcher.watch(git_dir, RecursiveMode::NonRecursive);
            }
            registered.insert(id.into(), workspace.clone());
        }
        drop(registered);
        if let Err(error) = workspace.rescan(&self.core) {
            self.remove_workspace(id);
            return Err(error);
        }
        let _ = workspace.refresh_git(&self.core);
        Ok(())
    }

    pub fn remove_workspace(&self, id: &str) -> bool {
        let mut registered = self.core.workspaces.write().unwrap();
        let Some(workspace) = registered.remove(id) else {
            return false;
        };
        workspace.active.store(false, Ordering::Release);
        let mut watcher = self.watchers.lock().unwrap();
        if registered
            .values()
            .all(|w| w.scope.root != workspace.scope.root)
        {
            let _ = watcher.unwatch(&workspace.scope.root);
        }
        if let Some(git_dir) = workspace
            .git_dir
            .as_ref()
            .filter(|p| !p.starts_with(&workspace.scope.root))
            && registered
                .values()
                .all(|other| other.git_dir.as_ref() != Some(git_dir))
        {
            let _ = watcher.unwatch(git_dir);
        }
        let _ = self.core.updates.send(IndexEvent::Removed {
            workspace_id: id.into(),
        });
        true
    }

    pub fn rescan_workspace(&self, id: &str) -> Result<()> {
        self.workspace(id)?.rescan(&self.core)
    }

    /// Apply paths relative to the registered checkout. Native watcher events use this same path.
    pub fn apply_fs_delta(&self, id: &str, paths: &[PathBuf]) -> Result<()> {
        let workspace = self.workspace(id)?;
        ensure!(
            paths.iter().all(|path| label(path).is_some()),
            "Delta paths must stay inside the workspace"
        );
        workspace.apply(paths, &self.core)
    }

    pub fn refresh_git(&self, id: &str) -> Result<GitSnapshot> {
        self.workspace(id)?.refresh_git(&self.core)
    }

    pub fn git_snapshot(&self, id: &str) -> Result<GitSnapshot> {
        let workspace = self.workspace(id)?;
        workspace.verify_lexical()?;
        Ok(workspace.git.read().unwrap().clone())
    }

    pub fn stats(&self, id: &str) -> Result<Stats> {
        let w = self.workspace(id)?;
        let files = w.files.read().unwrap();
        let conversations = w.conversations.read().unwrap();
        Ok(Stats {
            paths: files.paths.len(),
            text_files: files.contents.len(),
            messages: conversations.records.len(),
        })
    }

    pub fn search(&self, id: &str, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        validate_query(query)?;
        let w = self.workspace(id)?;
        w.verify_lexical()?;
        Ok(w.files
            .read()
            .unwrap()
            .contents
            .search(query, limit.min(MAX_RESULTS), |_| true)
            .into_iter()
            .map(|(key, score, snippet)| SearchHit {
                path: key.clone(),
                score,
                snippet,
            })
            .collect())
    }

    pub fn quick_open(&self, id: &str, query: &str, limit: usize) -> Result<Vec<PathHit>> {
        self.quick_open_filtered(id, query, limit, |_, _| true, false)
    }

    fn quick_open_filtered(
        &self,
        id: &str,
        query: &str,
        limit: usize,
        accept: impl Fn(&str, EntryKind) -> bool,
        suffix: bool,
    ) -> Result<Vec<PathHit>> {
        validate_query(query)?;
        let limit = limit.min(MAX_RESULTS);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let w = self.workspace(id)?;
        w.verify_lexical()?;
        let files = w.files.read().unwrap();
        let mut best = BinaryHeap::with_capacity(limit + 1);
        let query = query.trim().to_lowercase();
        let query_letters = letter_mask(&query);
        for (path, entry) in &files.paths {
            if accept(path, entry.kind)
                && entry.letters & query_letters == query_letters
                && let Some(score) = path_score(&entry.folded, &query, suffix)
            {
                push_best(&mut best, Ranked { key: path, score }, limit);
            }
        }
        Ok(best
            .into_sorted_vec()
            .into_iter()
            .map(|hit| PathHit {
                path: hit.key.clone(),
                kind: files.paths[hit.key].kind,
                score: hit.score,
            })
            .collect())
    }

    pub fn index_conversation(
        &self,
        id: &str,
        conversation: &str,
        message: &str,
        text: &str,
    ) -> Result<()> {
        ensure!(
            valid_id(conversation) && valid_id(message),
            "Invalid conversation or message ID"
        );
        validate_message(text)?;
        let w = self.workspace(id)?;
        let mut contents = w.conversations.write().unwrap();
        let key = (conversation.to_owned(), message.to_owned());
        ensure!(
            (contents.records.len() < MAX_MESSAGES || contents.records.get(&key).is_some())
                && contents.records.bytes() + text.len()
                    <= TEXT_BUDGET + contents.records.get(&key).map_or(0, str::len),
            "Conversation index is full"
        );
        contents
            .members
            .entry(conversation.into())
            .or_default()
            .insert(message.into());
        if contents.records.put(key, text.into(), "") {
            self.conversation_changed(id, conversation);
        }
        Ok(())
    }

    /// Accepts a displayed timeline message from the daemon, never by scanning transcripts on disk.
    pub fn index_timeline_message(
        &self,
        id: &str,
        agent: &str,
        entry: TimelineMessage<'_>,
    ) -> Result<()> {
        ensure!(
            valid_id(agent) && valid_id(entry.epoch),
            "Invalid agent ID or timeline epoch"
        );
        validate_message(entry.text)?;
        let w = self.workspace(id)?;
        let mut contents = w.conversations.write().unwrap();
        let stale = contents
            .timelines
            .get(agent)
            .is_some_and(|timeline| timeline.epoch != entry.epoch);
        if stale {
            contents.remove(agent);
        }
        let key = (agent.to_owned(), entry.sequence.to_string());
        ensure!(
            (contents.records.len() < MAX_MESSAGES || contents.records.get(&key).is_some())
                && contents.records.bytes() + entry.text.len()
                    <= TEXT_BUDGET + contents.records.get(&key).map_or(0, str::len),
            "Conversation index is full"
        );
        contents
            .members
            .entry(agent.into())
            .or_default()
            .insert(key.1.clone());
        contents.records.put(key, entry.text.into(), "");
        contents
            .timelines
            .entry(agent.to_owned())
            .or_insert_with(|| Timeline {
                epoch: entry.epoch.into(),
                messages: BTreeMap::new(),
            })
            .messages
            .insert(entry.sequence, (entry.role, normalize(entry.text)));
        self.conversation_changed(id, agent);
        Ok(())
    }

    pub fn remove_conversation(&self, id: &str, conversation: &str) -> Result<()> {
        let w = self.workspace(id)?;
        if w.conversations.write().unwrap().remove(conversation) {
            self.conversation_changed(id, conversation);
        }
        Ok(())
    }

    pub fn search_conversations(
        &self,
        id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ConversationHit>> {
        validate_query(query)?;
        let w = self.workspace(id)?;
        Ok(w.conversations
            .read()
            .unwrap()
            .records
            .search(query, limit.min(MAX_RESULTS), |_| true)
            .into_iter()
            .map(
                |((conversation, message), score, snippet)| ConversationHit {
                    conversation_id: conversation.clone(),
                    message_id: message.clone(),
                    score,
                    snippet,
                },
            )
            .collect())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<IndexEvent> {
        self.core.updates.subscribe()
    }

    fn workspace(&self, id: &str) -> Result<Arc<Workspace>> {
        self.core
            .workspaces
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .context("Workspace is not registered")
    }

    fn conversation_changed(&self, id: &str, conversation: &str) {
        let _ = self.core.updates.send(IndexEvent::Conversation {
            workspace_id: id.into(),
            conversation_id: conversation.into(),
        });
    }
}

impl Conversations {
    fn remove(&mut self, conversation: &str) -> bool {
        let known = self.members.remove(conversation);
        let changed = known.is_some() || self.timelines.contains_key(conversation);
        for key in known.into_iter().flatten() {
            self.records.remove(&(conversation.into(), key));
        }
        self.timelines.remove(conversation);
        changed
    }
}

impl Workspace {
    fn verify_lexical(&self) -> Result<()> {
        ensure!(
            self.lexical_root.canonicalize()? == self.scope.root,
            "Workspace root changed"
        );
        self.scope.verify()
    }

    fn rescan(&self, core: &Core) -> Result<()> {
        let _update = self.update.lock().unwrap();
        self.rescan_locked(core)
    }

    fn rescan_locked(&self, core: &Core) -> Result<()> {
        ensure!(
            self.active.load(Ordering::Acquire),
            "Workspace is not registered"
        );
        let rows = self.scope.walk(Path::new(""))?;
        let count = rows.len();
        let mut next = Files::default();
        for row in rows {
            next.put(row);
        }
        if self.active.load(Ordering::Acquire) {
            *self.files.write().unwrap() = next;
            self.files_changed(core, count);
        }
        Ok(())
    }

    fn apply(&self, paths: &[PathBuf], core: &Core) -> Result<()> {
        let _update = self.update.lock().unwrap();
        ensure!(
            self.active.load(Ordering::Acquire),
            "Workspace is not registered"
        );
        let mut paths = paths
            .iter()
            .filter(|p| self.scope.allows(p))
            .cloned()
            .collect::<BTreeSet<_>>();
        if paths.iter().any(|p| {
            p.as_os_str().is_empty()
                || p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| matches!(n, ".gitignore" | ".ignore"))
        }) {
            return self.rescan_locked(core);
        }
        let mut selected = BTreeSet::<PathBuf>::new();
        while let Some(path) = paths.pop_first() {
            if !path
                .ancestors()
                .skip(1)
                .any(|ancestor| selected.contains(ancestor))
            {
                selected.insert(path);
            }
        }
        let mut rows = Vec::new();
        let mut remaining = TEXT_BUDGET;
        for path in selected {
            let Some(name) = label(&path) else {
                continue;
            };
            let mut discovered = match self.scope.walk(&path) {
                Ok(rows) => rows,
                Err(error)
                    if error.downcast_ref::<std::io::Error>().is_some_and(|e| {
                        matches!(
                            e.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                        )
                    }) =>
                {
                    Vec::new()
                }
                Err(error) => return Err(error),
            };
            for row in &mut discovered {
                row.limit(&mut remaining);
            }
            rows.push((name, discovered));
        }
        // Prevent a failed batch from partly modifying the index.
        ensure!(
            self.active.load(Ordering::Acquire),
            "Workspace is not registered"
        );
        let mut files = self.files.write().unwrap();
        let available = MAX_ENTRIES.saturating_sub(files.paths.len());
        let added = rows
            .iter()
            .map(|(key, new)| new.len().saturating_sub(files.subtree_count(key)))
            .sum::<usize>();
        ensure!(
            added <= available,
            "Workspace exceeds the index entry limit"
        );
        let mut changed = 0;
        for (key, new) in rows {
            changed += new.len().max(1);
            files.replace(&key, new);
        }
        drop(files);
        if changed > 0 {
            self.files_changed(core, changed);
        }
        Ok(())
    }

    fn files_changed(&self, core: &Core, scanned: usize) {
        let _ = core.updates.send(IndexEvent::Files {
            workspace_id: self.id.clone(),
            scanned,
        });
    }

    fn refresh_git(&self, core: &Core) -> Result<GitSnapshot> {
        let _update = self.update.lock().unwrap();
        ensure!(
            self.active.load(Ordering::Acquire),
            "Workspace is not registered"
        );
        self.scope.verify()?;
        let next = git::read(&self.scope.root, |path| self.scope.allows(path))?;
        let mut old = self.git.write().unwrap();
        if *old != next {
            *old = next.clone();
            let _ = core.updates.send(IndexEvent::Git {
                workspace_id: self.id.clone(),
            });
        }
        Ok(next)
    }
}

impl Files {
    fn put(&mut self, row: Row) {
        if let Some(text) = row.text.filter(|text| {
            self.contents.bytes() + text.len()
                <= TEXT_BUDGET + self.contents.get(&row.path).map_or(0, str::len)
        }) {
            self.contents.put(row.path.clone(), text, &row.path);
        } else {
            self.contents.remove(&row.path);
        }
        let folded = row.path.to_lowercase();
        let letters = letter_mask(&folded);
        self.paths.insert(
            row.path,
            PathEntry {
                kind: row.kind,
                folded,
                letters,
            },
        );
    }

    fn subtree(&self, key: &str) -> impl Iterator<Item = &String> {
        let prefix = format!("{key}/");
        self.paths
            .range(prefix.clone()..)
            .take_while(move |(p, _)| p.starts_with(&prefix))
            .map(|(p, _)| p)
    }

    fn subtree_count(&self, key: &str) -> usize {
        self.subtree(key).count() + usize::from(self.paths.contains_key(key))
    }

    fn replace(&mut self, key: &str, rows: Vec<Row>) {
        let old = self
            .paths
            .get_key_value(key)
            .map(|(name, _)| name)
            .into_iter()
            .chain(self.subtree(key))
            .cloned()
            .collect::<Vec<_>>();
        let actual = rows
            .iter()
            .map(|row| row.path.as_str())
            .collect::<BTreeSet<_>>();
        for removed in old {
            if !actual.contains(removed.as_str()) {
                self.paths.remove(&removed);
                self.contents.remove(&removed);
            }
        }
        for row in rows {
            self.put(row);
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
}

fn validate_query(query: &str) -> Result<()> {
    ensure!(
        query.len() <= MAX_QUERY_BYTES,
        "Search query exceeds the limit"
    );
    Ok(())
}

fn validate_message(text: &str) -> Result<()> {
    ensure!(
        text.len() <= MAX_MESSAGE_BYTES,
        "Conversation message exceeds the index size limit"
    );
    Ok(())
}

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn letter_mask(text: &str) -> u128 {
    text.bytes()
        .filter(u8::is_ascii)
        .fold(0, |mask, byte| mask | (1_u128 << byte))
}

fn path_score(lowercase: &str, query: &str, suffix: bool) -> Option<f64> {
    let length = lowercase.len() as f64;
    if query.is_empty() {
        return Some(100.0 - length * 0.01);
    }
    if suffix {
        return lowercase.ends_with(query).then_some(500.0 - length * 0.01);
    }
    let name = lowercase.rsplit('/').next().unwrap_or("");
    if name == query {
        return Some(1000.0 - length * 0.01);
    }
    if name.starts_with(query) {
        return Some(800.0 - length * 0.01);
    }
    if let Some(start) = lowercase.find(query) {
        return Some(600.0 - start as f64 - length * 0.01);
    }
    let mut seek = query.chars().peekable();
    let mut score = 200.0;
    let mut prior = None;
    for (i, ch) in lowercase.chars().enumerate() {
        if seek.peek() == Some(&ch) {
            seek.next();
            if prior == i.checked_sub(1) {
                score += 10.0;
            } else {
                score -= i as f64 * 0.02;
            }
            prior = Some(i);
            if seek.peek().is_none() {
                return Some(score - length * 0.01);
            }
        }
    }
    None
}

fn watch(core: Weak<Core>, events: Receiver<notify::Result<Event>>) {
    loop {
        let first = match events.recv_timeout(Duration::from_millis(250)) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let Some(core) = core.upgrade() else {
            break;
        };
        let mut path_changes = BTreeSet::new();
        let mut all = core.overflow.swap(false, Ordering::AcqRel);
        if let Some(first) = first {
            collect_event(first, &mut path_changes, &mut all);
            let until = Instant::now() + Duration::from_millis(50);
            while let Ok(event) =
                events.recv_timeout(until.saturating_duration_since(Instant::now()))
            {
                collect_event(event, &mut path_changes, &mut all);
                if Instant::now() >= until {
                    break;
                }
            }
        }
        if !all && path_changes.is_empty() {
            continue;
        }
        let workspaces = core
            .workspaces
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut watched_roots = BTreeSet::new();
        for w in workspaces {
            if !w.active.load(Ordering::Acquire) || !watched_roots.insert(w.scope.root.clone()) {
                continue;
            }
            if all {
                let _ = w.rescan(&core);
                let _ = w.refresh_git(&core);
                continue;
            }
            let mut files = Vec::new();
            let mut git_dirty = false;
            for path in &path_changes {
                if let Some(path) = w
                    .git_dir
                    .as_ref()
                    .and_then(|git_dir| path.strip_prefix(git_dir).ok())
                {
                    git_dirty |= git_metadata(path);
                } else if let Ok(path) = path.strip_prefix(&w.scope.root) {
                    if let Ok(metadata) = path.strip_prefix(".git") {
                        git_dirty |= metadata.as_os_str().is_empty() || git_metadata(metadata);
                    } else if w.scope.allows(path) {
                        files.push(path.to_owned());
                        git_dirty |= w.git_dir.is_some() || w.git.read().unwrap().is_repository;
                    }
                }
            }
            if !files.is_empty() {
                let _ = w.apply(&files, &core);
            }
            if git_dirty {
                let _ = w.refresh_git(&core);
            }
        }
    }
}

fn collect_event(event: notify::Result<Event>, changes: &mut BTreeSet<PathBuf>, all: &mut bool) {
    match event {
        Ok(event) => {
            *all |= event.need_rescan();
            if !matches!(event.kind, EventKind::Access(_)) {
                changes.extend(event.paths);
            }
        }
        Err(_) => *all = true,
    }
}

fn git_metadata(path: &Path) -> bool {
    path.components()
        .next()
        .and_then(|p| p.as_os_str().to_str())
        .is_some_and(|p| {
            matches!(
                p,
                "HEAD" | "index" | "refs" | "packed-refs" | "config" | "commondir"
            )
        })
}
