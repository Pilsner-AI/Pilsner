//! Per-connection Paseo terminal adapter over the authenticated Rust PTY worker.
//! The host authenticates callers and authorizes the returned access class.
mod protocol;

use anyhow::{Context, Result, ensure};
use pilsner_terminal::{CreateTerminal, TerminalClient, TerminalInfo};
pub use protocol::Frame;
use protocol::{
    INPUT, Intent, MAX_INPUT, OUTPUT, RESIZE, Restore, Size, binary, field, message, optional_field,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle};
use uuid::Uuid;

const SUBSCRIPTION_PREFIX: &str = "term_bridge_";
const MAX_STREAMS: usize = 32;
const MAX_COLLECTIONS: usize = 16;
const MAX_ARGS: usize = 64;
const POLL: Duration = Duration::from_millis(750);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

#[derive(Clone, Default)]
pub struct TerminalCatalog(Arc<Mutex<HashMap<String, TerminalMeta>>>);

impl TerminalCatalog {
    /// An explicit workspace binding, without guessing from a shared cwd.
    pub fn bound_workspace(&self, terminal: &TerminalInfo) -> Option<String> {
        terminal
            .workspace
            .clone()
            .or_else(|| self.metadata(&terminal.id).0)
    }

    /// Live compatibility metadata for terminals created or renamed by the bridge.
    pub fn metadata(&self, id: &str) -> (Option<String>, Option<String>) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|entry| (entry.workspace.clone(), entry.name.clone()))
            .unwrap_or_default()
    }
}

#[derive(Default)]
struct TerminalMeta {
    name: Option<String>,
    title: Option<String>,
    workspace: Option<String>,
    size_owner: Option<Uuid>,
    palette_owner: Option<Uuid>,
}

struct Attached {
    id: String,
    subscription: String,
    pump: JoinHandle<()>,
}

#[derive(PartialEq, Eq)]
struct Filter {
    workspace: Option<String>,
    cwd: Option<PathBuf>,
}

struct Collection {
    filter: Filter,
    last: Vec<Value>,
}

enum Event {
    Output {
        slot: u8,
        subscription: String,
        bytes: Vec<u8>,
    },
    Interrupted {
        slot: u8,
        subscription: String,
    },
    Inventory(Vec<TerminalInfo>),
}

pub struct TerminalBridge {
    client: TerminalClient,
    catalog: TerminalCatalog,
    chunked: bool,
    source: Uuid,
    streams: HashMap<u8, Attached>,
    collections: HashMap<String, Collection>,
    poller: Option<JoinHandle<()>>,
    send: mpsc::Sender<Event>,
    events: mpsc::Receiver<Event>,
    pending: VecDeque<Frame>,
    exited: HashSet<String>,
}

impl TerminalBridge {
    pub fn new(client: TerminalClient, catalog: TerminalCatalog, chunked_replay: bool) -> Self {
        let (send, events) = mpsc::channel(128);
        Self {
            client,
            catalog,
            chunked: chunked_replay,
            source: Uuid::new_v4(),
            streams: HashMap::new(),
            collections: HashMap::new(),
            poller: None,
            send,
            events,
            pending: VecDeque::new(),
            exited: HashSet::new(),
        }
    }

    pub fn json_access(message: &Value) -> Option<Access> {
        match message["type"].as_str()? {
            "list_terminals_request"
            | "subscribe_terminals_request"
            | "unsubscribe_terminals_request"
            | "subscribe_terminal_request"
            | "unsubscribe_terminal_request"
            | "capture_terminal_request"
            | "subscription.release.request" => Some(Access::Read),
            "create_terminal_request"
            | "terminal_input"
            | "kill_terminal_request"
            | "terminal.rename.request" => Some(Access::Write),
            _ => None,
        }
    }

    pub fn binary_access(frame: &[u8]) -> Option<Access> {
        matches!(frame, [INPUT | RESIZE, _, ..]).then_some(Access::Write)
    }

    /// Return true for bridge subscription IDs, including expired IDs whose
    /// release still needs to be acknowledged idempotently.
    pub fn owns_subscription(&self, id: &str) -> bool {
        id.strip_prefix(SUBSCRIPTION_PREFIX)
            .is_some_and(|suffix| Uuid::parse_str(suffix).is_ok())
    }

    /// Whether the socket has been sent this terminal in a scoped inventory.
    pub fn watches_terminal(&self, terminal_id: &str) -> bool {
        self.collections.values().any(|collection| {
            (collection.filter.workspace.is_some() || collection.filter.cwd.is_some())
                && collection.last.iter().any(|item| item["id"] == terminal_id)
        })
    }

    /// Handle an inner session message. Pass the registered absolute directory
    /// if the request identifies a workspace. Output is ready for the wire, in
    /// order, including the attach acknowledgment before replay frames.
    pub async fn handle_json(
        &mut self,
        msg: &Value,
        workspace_cwd: Option<&Path>,
    ) -> Result<Vec<Frame>> {
        match field(msg, "type")? {
            "create_terminal_request" => {
                let req = field(msg, "requestId")?;
                let (terminal, error) = match self.create(msg, workspace_cwd).await {
                    Ok(terminal) => (terminal, None),
                    Err(e) => (Value::Null, Some(e.to_string())),
                };
                Ok(vec![message(
                    "create_terminal_response",
                    json!({"terminal":terminal,"error":error,"requestId":req}),
                )])
            }
            "list_terminals_request"
            | "subscribe_terminals_request"
            | "unsubscribe_terminals_request" => self.collect(msg, workspace_cwd).await,
            "subscribe_terminal_request" => {
                let id = field(msg, "terminalId")?;
                let req = field(msg, "requestId")?;
                match self.attach(msg, id, req).await {
                    Ok(frames) => Ok(frames),
                    Err(e) => Ok(vec![message(
                        "subscribe_terminal_response",
                        json!({
                            "terminalId":id,"requestId":req,"error":e.to_string()
                        }),
                    )]),
                }
            }
            "unsubscribe_terminal_request" => {
                let id = field(msg, "terminalId")?;
                self.detach_terminal(id, false);
                Ok(Vec::new())
            }
            "subscription.release.request" => {
                let id = field(msg, "subscriptionId")?;
                let req = field(msg, "requestId")?;
                ensure!(
                    self.owns_subscription(id),
                    "subscription is outside the terminal bridge"
                );
                if let Some(slot) = self
                    .streams
                    .iter()
                    .find_map(|(&slot, x)| (x.subscription == id).then_some(slot))
                {
                    self.detach(slot, None);
                }
                self.collections.remove(id);
                self.update_poller();
                Ok(vec![message(
                    "subscription.release.response",
                    json!({"subscriptionId":id,"requestId":req}),
                )])
            }
            "terminal_input" => {
                let id = field(msg, "terminalId")?;
                let input = &msg["message"];
                match field(input, "type")? {
                    "input" => {
                        let data = input["data"]
                            .as_str()
                            .context("terminal input requires text")?;
                        self.input(id, data.as_bytes()).await?;
                    }
                    "resize" => {
                        self.resize(id, serde_json::from_value(input.clone())?)
                            .await?
                    }
                    "palette" => self.palette(id, input).await?,
                    "mouse" => {
                        self.client
                            .send_mouse(id, serde_json::from_value(input.clone())?)
                            .await?
                    }
                    _ => anyhow::bail!("unsupported terminal input type"),
                }
                Ok(Vec::new())
            }
            "capture_terminal_request" => {
                let id = field(msg, "terminalId")?;
                let req = field(msg, "requestId")?;
                let (lines, total) = match self.client.replay(id).await {
                    Ok(replay) => protocol::capture(
                        replay,
                        msg["start"].as_i64(),
                        msg["end"].as_i64(),
                        msg["stripAnsi"].as_bool().unwrap_or(true),
                    ),
                    Err(_) => (Vec::new(), 0),
                };
                Ok(vec![message(
                    "capture_terminal_response",
                    json!({
                        "terminalId":id,"requestId":req,"totalLines":total,"lines":lines
                    }),
                )])
            }
            "kill_terminal_request" => {
                let id = field(msg, "terminalId")?;
                let req = field(msg, "requestId")?;
                let success = self.client.close_if_present(id).await.is_ok();
                if success {
                    self.detach_terminal(id, true);
                }
                let mut frames: Vec<_> = self.pending.drain(..).collect();
                frames.push(message(
                    "kill_terminal_response",
                    json!({"terminalId":id,"requestId":req,"success":success}),
                ));
                Ok(frames)
            }
            "terminal.rename.request" => {
                let id = field(msg, "terminalId")?;
                let req = field(msg, "requestId")?;
                let title = field(msg, "title")?.trim();
                let error = if title.is_empty() || title.chars().count() > 200 {
                    Some("Terminal title must contain 1 through 200 characters")
                } else if !self
                    .client
                    .list()
                    .await?
                    .iter()
                    .any(|term| term.id == id && term.exit_code.is_none())
                {
                    Some("Terminal not found")
                } else {
                    self.catalog
                        .0
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .entry(id.to_owned())
                        .or_default()
                        .title = Some(title.to_owned());
                    None
                };
                Ok(vec![message(
                    "terminal.rename.response",
                    json!({"requestId":req,"success":error.is_none(),"error":error}),
                )])
            }
            _ => Ok(Vec::new()),
        }
    }

    pub async fn handle_binary(&mut self, frame: &[u8]) -> Result<()> {
        let [opcode, slot, data @ ..] = frame else {
            return Ok(());
        };
        let Some(attachment) = self.streams.get(slot) else {
            return Ok(());
        };
        let id = &attachment.id;
        match *opcode {
            INPUT => self.input(id, data).await,
            RESIZE => {
                ensure!(data.len() <= 256, "oversized terminal resize");
                self.resize(id, serde_json::from_slice(data)?).await
            }
            _ => Ok(()),
        }
    }

    /// Wait for the next worker event. Safe to cancel inside a WebSocket select.
    pub async fn recv(&mut self) -> Option<Frame> {
        loop {
            if let Some(frame) = self.pending.pop_front() {
                return Some(frame);
            }
            match self.events.recv().await? {
                Event::Output {
                    slot,
                    subscription,
                    bytes,
                } => {
                    if self
                        .streams
                        .get(&slot)
                        .is_some_and(|x| x.subscription == subscription)
                    {
                        return Some(binary(OUTPUT, slot, &bytes));
                    }
                }
                Event::Interrupted { slot, subscription } => {
                    if self
                        .streams
                        .get(&slot)
                        .is_some_and(|x| x.subscription == subscription)
                    {
                        self.detach(
                            slot,
                            Some(Some("Terminal stream interrupted; attach again")),
                        );
                    }
                }
                Event::Inventory(inventory) => self.update_inventory(&inventory),
            }
        }
    }

    async fn create(&self, msg: &Value, workspace_cwd: Option<&Path>) -> Result<Value> {
        let ws = optional_field(msg, "workspaceId")?;
        let cwd = std::fs::canonicalize(field(msg, "cwd")?)
            .context("terminal directory does not exist")?;
        ensure!(cwd.is_dir(), "terminal directory is not a directory");
        if ws.is_some() {
            let root = workspace_cwd
                .context("unknown terminal workspace")?
                .canonicalize()?;
            ensure!(
                cwd.starts_with(root),
                "terminal directory is outside its workspace"
            );
        }
        let (program, args) = match optional_field(msg, "command")? {
            Some(program) => {
                let args: Vec<String> = match msg.get("args") {
                    Some(value) => serde_json::from_value(value.clone())
                        .context("terminal args must be strings")?,
                    None => Vec::new(),
                };
                ensure!(
                    args.len() <= MAX_ARGS
                        && args
                            .iter()
                            .all(|arg| arg.len() <= 4096 && !arg.contains('\0')),
                    "invalid terminal arguments"
                );
                (PathBuf::from(program), args)
            }
            None => {
                #[cfg(unix)]
                let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into());
                #[cfg(windows)]
                let shell = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
                (PathBuf::from(shell), Vec::new())
            }
        };
        let size = if let Some(size) = msg.get("size") {
            serde_json::from_value::<Size>(size.clone())?.checked()?
        } else {
            Size {
                rows: 24,
                cols: 80,
                intent: None,
            }
        };
        let name = optional_field(msg, "name")?.map(str::to_owned);
        let default_name = program
            .file_name()
            .and_then(|p| p.to_str())
            .unwrap_or("Terminal")
            .to_owned();
        let options = CreateTerminal {
            default_colors: if self.client.supports_palette() {
                msg.get("defaultColors")
                    .map(|value| serde_json::from_value(value.clone()))
                    .transpose()?
            } else {
                None
            },
            cwd,
            program,
            args,
            env: [("TERM".into(), "xterm-256color".into())].into(),
            rows: size.rows,
            cols: size.cols,
        };
        let claims_palette = options.default_colors.is_some();
        let terminal = if let Some(workspace) = ws.filter(|_| self.client.supports_terminal_tools())
        {
            let worker_name = name.clone().filter(|name| {
                !name.trim().is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
            });
            self.client
                .create_bound(options, workspace, worker_name.or(Some(default_name)))
                .await?
        } else {
            self.client.create(options).await?
        };
        let mut catalog = self.catalog.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = catalog.entry(terminal.id.clone()).or_default();
        entry.name = name;
        entry.workspace = ws.map(str::to_owned);
        if claims_palette {
            entry.palette_owner = Some(self.source);
        }
        Ok(info(&terminal, Some(entry), None))
    }

    async fn collect(&mut self, msg: &Value, root: Option<&Path>) -> Result<Vec<Frame>> {
        let filter = make_filter(msg, root)?;
        let kind = field(msg, "type")?;
        if kind == "unsubscribe_terminals_request" {
            self.collections.retain(|_, c| c.filter != filter);
            self.update_poller();
            return Ok(Vec::new());
        }
        let inventory = self.client.list().await?;
        let items = self.filtered(&inventory, &filter);
        let request = optional_field(msg, "requestId")?;
        if kind == "list_terminals_request" {
            let mut payload =
                json!({"requestId":request.context("missing requestId")?,"terminals":items});
            if let Some(cwd) = &filter.cwd {
                payload["cwd"] = json!(cwd);
            }
            return Ok(vec![message("list_terminals_response", payload)]);
        }
        ensure!(
            self.collections.len() < MAX_COLLECTIONS,
            "terminal collection subscription quota reached"
        );
        let subscription = subscription_id();
        let frame = collection_frame(&filter, &items, &subscription, request);
        self.collections.insert(
            subscription,
            Collection {
                filter,
                last: items,
            },
        );
        self.update_poller();
        Ok(vec![frame])
    }

    async fn attach(&mut self, msg: &Value, id: &str, request: &str) -> Result<Vec<Frame>> {
        let restore = match msg.get("restore") {
            Some(v) => {
                serde_json::from_value::<Restore>(v.clone()).context("invalid restore options")?
            }
            None => Restore::default(),
        };
        ensure!(
            self.streams.len() < MAX_STREAMS,
            "terminal subscription quota reached"
        );
        let slot = (0..=u8::MAX)
            .find(|slot| !self.streams.contains_key(slot))
            .context("no terminal slots available")?;
        let (replay, mut live) = self.client.observe(id).await?;
        let revision = replay.revision;
        let replay_frames = protocol::replay_frames(slot, replay, restore, self.chunked)?;
        let subscription = subscription_id();
        let send = self.send.clone();
        let stream_subscription = subscription.clone();
        let pump = tokio::spawn(async move {
            let mut last = revision;
            while let Some(out) = live.recv().await {
                if out.revision <= last {
                    continue;
                }
                if out.revision != last.saturating_add(1) {
                    break;
                }
                last = out.revision;
                if send
                    .send(Event::Output {
                        slot,
                        subscription: stream_subscription.clone(),
                        bytes: out.bytes,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let _ = send
                .send(Event::Interrupted {
                    slot,
                    subscription: stream_subscription,
                })
                .await;
        });
        self.streams.insert(
            slot,
            Attached {
                id: id.to_owned(),
                subscription: subscription.clone(),
                pump,
            },
        );
        self.update_poller();
        let mut frames = vec![message(
            "subscribe_terminal_response",
            json!({
                "terminalId":id,"requestId":request,"error":null,"slot":slot,"subscriptionId":subscription
            }),
        )];
        frames.extend(replay_frames);
        Ok(frames)
    }

    async fn input(&self, id: &str, data: &[u8]) -> Result<()> {
        ensure!(data.len() <= MAX_INPUT, "terminal input is too large");
        if !data.is_empty() {
            self.client.input(id, data.to_vec()).await?;
        }
        Ok(())
    }

    async fn resize(&self, id: &str, size: Size) -> Result<()> {
        let size = size.checked()?;
        let claim = size.intent != Some(Intent::Update);
        {
            let catalog = self.catalog.0.lock().unwrap_or_else(|e| e.into_inner());
            let owner = catalog.get(id).and_then(|meta| meta.size_owner);
            if !claim && owner != Some(self.source) {
                return Ok(());
            }
        }
        self.client.resize(id, size.rows, size.cols).await?;
        if claim {
            self.catalog
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(id.to_owned())
                .or_default()
                .size_owner = Some(self.source);
        }
        Ok(())
    }

    async fn palette(&self, id: &str, input: &Value) -> Result<()> {
        if !self.client.supports_palette() {
            return Ok(());
        }
        let intent: Option<Intent> = input
            .get("intent")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()?;
        let colors = serde_json::from_value(input["defaultColors"].clone())?;
        let claim = intent != Some(Intent::Update);
        if !claim {
            let catalog = self.catalog.0.lock().unwrap_or_else(|e| e.into_inner());
            if catalog.get(id).and_then(|meta| meta.palette_owner) != Some(self.source) {
                return Ok(());
            }
        }
        self.client.set_palette(id, colors).await?;
        if claim {
            self.catalog
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(id.to_owned())
                .or_default()
                .palette_owner = Some(self.source);
        }
        Ok(())
    }
}

impl TerminalBridge {
    fn update_poller(&mut self) {
        if self.streams.is_empty() && self.collections.is_empty() {
            if let Some(poller) = self.poller.take() {
                poller.abort();
            }
            self.exited.clear();
            return;
        }
        if self.poller.is_some() {
            return;
        }
        let worker = self.client.clone();
        let send = self.send.clone();
        self.poller = Some(tokio::spawn(async move {
            let mut interval = tokio::time::interval(POLL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if let Ok(inventory) = worker.list().await
                    && send.send(Event::Inventory(inventory)).await.is_err()
                {
                    break;
                }
            }
        }));
    }

    fn update_inventory(&mut self, inventory: &[TerminalInfo]) {
        let mut finished = Vec::new();
        let mut seen_exits = HashSet::new();
        for (&slot, current) in &self.streams {
            if !inventory
                .iter()
                .any(|term| term.id == current.id && term.exit_code.is_none())
            {
                // Let the PTY reader flush after the child exits before
                // delivering the connection's natural stream exit event.
                if self.exited.contains(&current.id) {
                    finished.push(slot);
                }
                seen_exits.insert(current.id.clone());
            }
        }
        self.exited = seen_exits;
        for slot in finished {
            self.detach(slot, Some(None));
        }
        let catalog = self.catalog.0.lock().unwrap_or_else(|e| e.into_inner());
        for (subscription, collection) in &mut self.collections {
            let items = filter_inventory(inventory, &collection.filter, &catalog);
            if items != collection.last {
                self.pending.push_back(collection_frame(
                    &collection.filter,
                    &items,
                    subscription,
                    None,
                ));
                collection.last = items;
            }
        }
    }

    fn detach_terminal(&mut self, id: &str, emit: bool) {
        let slots: Vec<_> = self
            .streams
            .iter()
            .filter_map(|(&slot, v)| (v.id == id).then_some(slot))
            .collect();
        for slot in slots {
            self.detach(slot, emit.then_some(None));
        }
    }

    fn detach(&mut self, slot: u8, exit: Option<Option<&str>>) {
        if let Some(stream) = self.streams.remove(&slot) {
            stream.pump.abort();
            if !self.streams.values().any(|s| s.id == stream.id) {
                self.release_size(&stream.id);
            }
            if let Some(error) = exit {
                let mut payload =
                    json!({"terminalId":stream.id,"subscriptionId":stream.subscription});
                if let Some(error) = error {
                    payload["error"] = json!(error);
                }
                self.pending
                    .push_back(message("terminal_stream_exit", payload));
            }
        }
        self.update_poller();
    }

    fn release_size(&self, id: &str) {
        let mut catalog = self.catalog.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(meta) = catalog.get_mut(id)
            && meta.size_owner == Some(self.source)
        {
            meta.size_owner = None;
        }
    }

    fn filtered(&self, inventory: &[TerminalInfo], filter: &Filter) -> Vec<Value> {
        let catalog = self.catalog.0.lock().unwrap_or_else(|e| e.into_inner());
        filter_inventory(inventory, filter, &catalog)
    }
}

impl Drop for TerminalBridge {
    fn drop(&mut self) {
        if let Some(poller) = self.poller.take() {
            poller.abort();
        }
        for (_, stream) in self.streams.drain() {
            stream.pump.abort();
        }
        let mut catalog = self.catalog.0.lock().unwrap_or_else(|e| e.into_inner());
        for meta in catalog.values_mut() {
            if meta.size_owner == Some(self.source) {
                meta.size_owner = None;
            }
            if meta.palette_owner == Some(self.source) {
                meta.palette_owner = None;
            }
        }
    }
}

fn make_filter(msg: &Value, root: Option<&Path>) -> Result<Filter> {
    let workspace = optional_field(msg, "workspaceId")?.map(str::to_owned);
    let cwd = optional_field(msg, "cwd")?.map(PathBuf::from);
    let cwd = if workspace.is_some() {
        Some(root.context("unknown terminal workspace")?.to_path_buf())
    } else {
        cwd
    };
    let cwd = cwd.map(|p| p.canonicalize().unwrap_or(p));
    Ok(Filter { workspace, cwd })
}

fn filter_inventory(
    inventory: &[TerminalInfo],
    filter: &Filter,
    catalog: &HashMap<String, TerminalMeta>,
) -> Vec<Value> {
    inventory
        .iter()
        .filter(|t| t.exit_code.is_none())
        .filter_map(|term| {
            let meta = catalog.get(&term.id);
            let workspace = terminal_workspace(term, meta);
            let matches = match (&filter.workspace, workspace) {
                (Some(wanted), Some(actual)) => wanted == actual,
                _ => filter
                    .cwd
                    .as_ref()
                    .is_none_or(|cwd| term.cwd.starts_with(cwd)),
            };
            matches.then(|| info(term, meta, filter.workspace.as_deref()))
        })
        .collect()
}

fn subscription_id() -> String {
    format!("{SUBSCRIPTION_PREFIX}{}", Uuid::new_v4())
}

fn info(
    term: &TerminalInfo,
    meta: Option<&TerminalMeta>,
    fallback_workspace: Option<&str>,
) -> Value {
    let program = term
        .program
        .file_name()
        .and_then(|p| p.to_str())
        .unwrap_or("Terminal");
    let name = meta
        .and_then(|m| m.name.as_deref())
        .or(term.name.as_deref())
        .unwrap_or(program);
    let mut out = json!({"id":term.id,"name":name,"cwd":term.cwd,"activity":term.activity});
    if let Some(title) = meta.and_then(|m| m.title.as_deref()) {
        out["title"] = json!(title);
    }
    if let Some(workspace) = terminal_workspace(term, meta).or(fallback_workspace) {
        out["workspaceId"] = json!(workspace);
    }
    out
}

fn terminal_workspace<'a>(
    term: &'a TerminalInfo,
    meta: Option<&'a TerminalMeta>,
) -> Option<&'a str> {
    term.workspace
        .as_deref()
        .or_else(|| meta.and_then(|m| m.workspace.as_deref()))
}

fn collection_frame(
    filter: &Filter,
    items: &[Value],
    subscription: &str,
    request: Option<&str>,
) -> Frame {
    let mut payload = json!({"terminals":items,"subscriptionId":subscription});
    if let Some(id) = request {
        payload["requestId"] = json!(id);
    }
    if let Some(ws) = &filter.workspace {
        payload["workspaceId"] = json!(ws);
    }
    if let Some(cwd) = &filter.cwd {
        payload["cwd"] = json!(cwd);
    }
    message("terminals_changed", payload)
}
