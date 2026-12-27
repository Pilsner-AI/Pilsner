//! Native OpenCode fork and snapshot checks for an exact local Git checkout.
use super::*;
use pilsner_providers::{LaunchRequest, opencode};
use std::{
    collections::BTreeSet,
    path::{Component, Path},
    process::Stdio,
};
use tokio::process::{Child, Command};

const HISTORY_LIMIT: usize = 2 * 1024 * 1024;
const MESSAGE_LIMIT: usize = 512;
const FILE_LIMIT: usize = 256;

pub(super) struct Server {
    _child: Child,
    client: reqwest::Client,
    port: u16,
    password: String,
    cwd: PathBuf,
}

impl Server {
    pub async fn start(launch: &LaunchRequest) -> Result<Self> {
        let root = tokio::fs::canonicalize(&launch.cwd).await?;
        ensure!(
            root == launch.cwd,
            "OpenCode rewind needs the exact registered checkout"
        );
        pilsner_workspace_bridge::history::require_checkout_root(&root).await?;
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let password = format!(
            "{}{}",
            pilsner_domain::id("rewind"),
            pilsner_domain::id("local")
        );
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(12))
            .build()?;
        drop(listener);
        let child = opencode::start_session_server(launch, port, &password).await?;
        Ok(Self {
            _child: child,
            client,
            port,
            password,
            cwd: root,
        })
    }

    async fn request(&self, path: &str, body: Option<Value>) -> Result<Value> {
        let mut url = reqwest::Url::parse(&format!("http://127.0.0.1:{}{}", self.port, path))?;
        url.query_pairs_mut().append_pair(
            "directory",
            self.cwd.to_str().context("Invalid OpenCode checkout")?,
        );
        let mut request = if let Some(body) = body {
            self.client.post(url).json(&body)
        } else {
            self.client.get(url)
        };
        request = request.basic_auth("opencode", Some(&self.password));
        let mut response = request
            .send()
            .await
            .context("OpenCode session API unavailable")?;
        ensure!(
            response.status().is_success(),
            "OpenCode rejected the session request"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= HISTORY_LIMIT,
                "OpenCode history is too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).context("Cannot verify OpenCode session reply")
    }

    pub async fn history(&self, session: &str) -> Result<History> {
        ensure!(
            valid_id("ses_", session),
            "Invalid OpenCode session identifier"
        );
        let info = self.request(&format!("/session/{session}"), None).await?;
        self.check_scope(&info, session)?;
        let messages = self
            .request(&format!("/session/{session}/message"), None)
            .await?;
        History::read(info, messages, &self.cwd, session)
    }

    fn check_scope(&self, info: &Value, session: &str) -> Result<()> {
        ensure!(
            info["id"] == session
                && info["directory"].as_str().map(Path::new) == Some(self.cwd.as_path())
                && info["time"]["archived"].is_null(),
            "OpenCode session belongs to another checkout or is archived"
        );
        Ok(())
    }

    pub async fn fork(&self, original: &History, boundary: &Boundary) -> Result<String> {
        let info = self
            .request(
                &format!("/session/{}/fork", original.id),
                Some(json!({"messageID":boundary.message_id})),
            )
            .await?;
        let id = info["id"]
            .as_str()
            .filter(|id| valid_id("ses_", id) && *id != original.id)
            .context("OpenCode did not return a distinct fork")?;
        self.check_scope(&info, id)?;
        let fork = self.history(id).await?;
        ensure!(
            fork.revert.is_null()
                && fork.project == original.project
                && fork.content == original.content[..boundary.message_index],
            "OpenCode fork did not preserve the expected native history"
        );
        Ok(id.into())
    }

    pub async fn revert(&self, original: &History, boundary: &Boundary) -> Result<()> {
        let info = self
            .request(
                &format!("/session/{}/revert", original.id),
                Some(json!({"messageID":boundary.message_id})),
            )
            .await?;
        self.check_scope(&info, &original.id)?;
        ensure!(
            info["revert"]["messageID"] == boundary.message_id
                && info["revert"]["snapshot"] == boundary.last_snapshot,
            "OpenCode did not confirm the file rewind"
        );
        Ok(())
    }

    pub async fn unrevert(&self, original: &History) -> Result<()> {
        let info = self
            .request(
                &format!("/session/{}/unrevert", original.id),
                Some(json!({})),
            )
            .await?;
        self.check_scope(&info, &original.id)?;
        ensure!(
            info["revert"].is_null(),
            "OpenCode did not restore the source"
        );
        Ok(())
    }
}

fn valid_id(prefix: &str, value: &str) -> bool {
    value.starts_with(prefix)
        && value.len() > prefix.len()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn git_hash(hash: &str) -> bool {
    hash.len() == 40
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(PartialEq)]
pub(super) struct History {
    id: String,
    project: String,
    pub revert: Value,
    prompts: Vec<Prompt>,
    content: Vec<Value>,
}
#[derive(PartialEq)]
struct Prompt {
    id: String,
    text: String,
    message_index: usize,
    first_snapshot: Option<String>,
    last_snapshot: Option<String>,
    finish: Option<String>,
    patches: BTreeSet<PathBuf>,
}

pub(super) struct Boundary {
    message_id: String,
    message_index: usize,
    pub first_snapshot: String,
    pub last_snapshot: String,
    paths: BTreeSet<PathBuf>,
}

impl History {
    fn read(info: Value, messages: Value, cwd: &Path, session: &str) -> Result<Self> {
        let project = info["projectID"]
            .as_str()
            .filter(|s| git_hash(s))
            .context("OpenCode rewind requires a local Git project")?
            .to_owned();
        let rows = messages
            .as_array()
            .filter(|rows| rows.len() <= MESSAGE_LIMIT)
            .context("Invalid OpenCode session history")?;
        let mut prompts: Vec<Prompt> = Vec::new();
        let mut content = Vec::new();
        let mut seen = BTreeSet::new();
        for (index, message) in rows.iter().enumerate() {
            let details = &message["info"];
            let id = details["id"]
                .as_str()
                .filter(|s| valid_id("msg_", s) && seen.insert(*s))
                .context("Invalid OpenCode message identity")?;
            ensure!(
                details["sessionID"] == session,
                "OpenCode returned foreign history"
            );
            let parts = message["parts"]
                .as_array()
                .context("OpenCode message parts are missing")?;
            let mut normalized = Vec::new();
            for part in parts {
                ensure!(
                    part["sessionID"] == session
                        && part["messageID"] == id
                        && part["id"]
                            .as_str()
                            .is_some_and(|s| valid_id("prt_", s) && seen.insert(s)),
                    "OpenCode returned foreign or duplicate message parts"
                );
                let mut part = part
                    .as_object()
                    .context("OpenCode part must be an object")?
                    .clone();
                for key in ["id", "messageID", "sessionID"] {
                    part.remove(key);
                }
                normalized.push(Value::Object(part));
            }
            let role = details["role"]
                .as_str()
                .context("OpenCode message role is missing")?;
            match role {
                "user" => {
                    ensure!(
                        prompts
                            .last()
                            .is_none_or(|p| p.finish.as_deref() == Some("stop")),
                        "OpenCode history has an incomplete turn"
                    );
                    let mut text = String::new();
                    for part in parts {
                        ensure!(
                            part["type"] == "text"
                                && part["synthetic"] != true
                                && part["ignored"] != true,
                            "OpenCode rewind requires unambiguous text prompts"
                        );
                        text.push_str(
                            part["text"]
                                .as_str()
                                .context("OpenCode prompt text is missing")?,
                        );
                    }
                    ensure!(!text.trim().is_empty(), "OpenCode prompt is empty");
                    prompts.push(Prompt {
                        id: id.into(),
                        text,
                        message_index: index,
                        first_snapshot: None,
                        last_snapshot: None,
                        finish: None,
                        patches: BTreeSet::new(),
                    });
                }
                "assistant" => {
                    let prompt = prompts
                        .last_mut()
                        .context("OpenCode assistant message has no prompt")?;
                    ensure!(
                        details["parentID"] == prompt.id
                            && details["path"]["cwd"].as_str().map(Path::new) == Some(cwd)
                            && details["time"]["completed"].is_number()
                            && details["error"].is_null(),
                        "OpenCode assistant history is incomplete or belongs to another checkout"
                    );
                    prompt.finish = Some(
                        details["finish"]
                            .as_str()
                            .context("OpenCode turn outcome is missing")?
                            .into(),
                    );
                    for part in parts {
                        match part["type"].as_str() {
                            Some("step-start") if prompt.first_snapshot.is_none() => {
                                prompt.first_snapshot = snapshot(part).map(str::to_owned)
                            }
                            Some("step-finish") => {
                                prompt.last_snapshot = snapshot(part).map(str::to_owned)
                            }
                            Some("patch") => {
                                let files = part["files"]
                                    .as_array()
                                    .context("OpenCode patch paths are missing")?;
                                for file in files {
                                    let path = file
                                        .as_str()
                                        .map(Path::new)
                                        .context("Invalid OpenCode patch path")?;
                                    let relative = path
                                        .strip_prefix(cwd)
                                        .context("OpenCode patch is outside the checkout")?;
                                    ensure!(!relative.as_os_str().is_empty() && relative.components().all(|item|
                                        matches!(item, Component::Normal(name) if name != ".git")),
                                        "OpenCode patch is outside the checkout");
                                    prompt.patches.insert(path.to_path_buf());
                                    ensure!(
                                        prompt.patches.len() <= FILE_LIMIT,
                                        "OpenCode patch is too large"
                                    );
                                }
                            }
                            Some("compaction") | None => {
                                anyhow::bail!("OpenCode history has an unsupported part")
                            }
                            _ => {}
                        }
                    }
                }
                _ => anyhow::bail!("Unknown OpenCode message role"),
            }
            content.push(json!({"role":role,"parts":normalized}));
        }
        ensure!(
            prompts
                .last()
                .is_none_or(|p| p.finish.as_deref() == Some("stop")),
            "OpenCode history has an unfinished turn"
        );
        Ok(Self {
            id: session.into(),
            project,
            revert: info["revert"].clone(),
            prompts,
            content,
        })
    }

    pub fn boundary(&self, local: &[String], remove: u32) -> Result<Boundary> {
        ensure!(
            self.prompts.len() == local.len()
                && self
                    .prompts
                    .iter()
                    .zip(local)
                    .all(|(native, local)| native.text == *local
                        || serde_json::from_str::<String>(&native.text).is_ok_and(|s| s == *local)),
            "OpenCode native history no longer matches the conversation"
        );
        let boundary = local
            .len()
            .checked_sub(remove as usize)
            .context("Invalid OpenCode rewind boundary")?;
        let first = self
            .prompts
            .get(boundary)
            .context("OpenCode rewind boundary is missing")?;
        let last = self.prompts.last().context("OpenCode history is empty")?;
        let first_snapshot = first
            .first_snapshot
            .clone()
            .context("OpenCode rewind has no starting snapshot")?;
        let last_snapshot = last
            .last_snapshot
            .clone()
            .context("OpenCode rewind has no ending snapshot")?;
        let paths: BTreeSet<_> = self.prompts[boundary..]
            .iter()
            .flat_map(|p| p.patches.iter().cloned())
            .collect();
        ensure!(
            paths.len() <= FILE_LIMIT && (!paths.is_empty() || first_snapshot == last_snapshot),
            "Cannot verify the files affected by OpenCode rewind"
        );
        Ok(Boundary {
            message_id: first.id.clone(),
            message_index: first.message_index,
            first_snapshot,
            last_snapshot,
            paths,
        })
    }
}

fn snapshot(part: &Value) -> Option<&str> {
    part["snapshot"].as_str().filter(|hash| git_hash(hash))
}

pub(super) async fn verify_checkouts(
    launch: &LaunchRequest,
    history: &History,
    boundary: &Boundary,
    expected: &str,
) -> Result<()> {
    let cwd = &launch.cwd;
    for path in &boundary.paths {
        let mut candidate = Some(path.as_path());
        while let Some(part) = candidate.filter(|part| *part != cwd) {
            match tokio::fs::symlink_metadata(part).await {
                Ok(meta) => ensure!(
                    !meta.is_symlink()
                        && if part == path {
                            meta.is_file()
                        } else {
                            meta.is_dir()
                        },
                    "OpenCode patch path crosses a symbolic link"
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            candidate = part.parent();
        }
    }
    let data = opencode::read_cli(launch, &["debug", "paths"]).await?;
    let directory = std::str::from_utf8(&data)?
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(char::is_whitespace)?;
            (key == "data").then(|| PathBuf::from(value.trim()))
        })
        .filter(|path| path.is_absolute())
        .context("OpenCode snapshot cache is unavailable")?;
    let project = directory.join("snapshot").join(&history.project);
    let mut reader = tokio::fs::read_dir(&project)
        .await
        .context("OpenCode snapshot project is unavailable")?;
    // A cache with multiple checkouts for this project needs additional native
    // binding evidence. Never guess a tree from another checkout.
    let repo = reader
        .next_entry()
        .await?
        .context("OpenCode snapshots are unavailable")?;
    ensure!(
        reader.next_entry().await?.is_none()
            && repo.file_type().await?.is_dir()
            && repo.file_name().to_str().is_some_and(git_hash),
        "Ambiguous OpenCode snapshot checkout"
    );
    for hash in [&boundary.first_snapshot, &boundary.last_snapshot] {
        let mut git = Command::new("git");
        git.current_dir(cwd)
            .arg("--git-dir")
            .arg(repo.path())
            .args(["rev-parse", "--verify", &format!("{hash}^{{tree}}")])
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env_remove("GIT_WORK_TREE")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        ensure!(
            tokio::time::timeout(Duration::from_secs(3), git.status())
                .await??
                .success(),
            "A required OpenCode snapshot is missing"
        );
    }
    let diff = opencode::read_cli(launch, &["debug", "snapshot", "diff", expected]).await?;
    ensure!(
        diff.iter().all(|b| b.is_ascii_whitespace()),
        "Checkout differs from the recorded OpenCode snapshot"
    );
    Ok(())
}

impl Boundary {
    pub async fn authorize_files(
        &self,
        host: &Host,
        actor: &Principal,
        workspace: &str,
        cwd: &Path,
    ) -> Result<()> {
        if !self.has_file_changes() {
            return Ok(());
        }
        let scope = crate::checkout_scope::Scope::resolve(
            host,
            cwd.to_str()
                .context("Invalid OpenCode checkout")?
                .to_owned(),
            Some(workspace.to_owned()),
        )
        .await?;
        // Native snapshot restoration can touch more than the reported patch list.
        ensure!(
            !*host.stop.borrow()
                && scope.root == tokio::fs::canonicalize(cwd).await?
                && !scope.blocked.iter().any(|root| root.starts_with(cwd)),
            "OpenCode file rewind needs an isolated, unchanged checkout"
        );
        for path in &self.paths {
            let file = json!({"cwd":cwd, "workspaceId":workspace, "path":path.strip_prefix(cwd)?});
            actor.check(host.policy.as_ref(), "fs.file.write.request", &file)?;
            actor.check(host.policy.as_ref(), "fs.entry.delete.request", &file)?;
        }
        Ok(())
    }

    pub fn has_file_changes(&self) -> bool {
        self.first_snapshot != self.last_snapshot
    }
    pub fn matches_revert(&self, marker: &Value) -> bool {
        marker["messageID"] == self.message_id && marker["snapshot"] == self.last_snapshot
    }
}
