//! Local-owner folder workspaces, with read-only browsing from a checked directory handle.
use super::*;
use access::Principal;
use serde::Deserialize;
use std::path::Path;

const CREATE: &str = "workspace.folder.create";
const LIST: &str = "workspace.folder.list";
const RENAME: &str = "workspace.folder.rename";
const ARCHIVE: &str = "workspace.folder.archive";
const RESTORE: &str = "workspace.folder.restore";
const LIST_FILES: &str = "workspace.folder.files.list";
const READ_FILE: &str = "workspace.folder.file.read";

pub(crate) fn supported(host: &Host, principal: &Principal, local_owner: bool) -> bool {
    cfg!(unix)
        && local_owner
        && !host.remote_listener
        && principal.session.is_none()
        && principal.origin == access::Origin::Local
        && principal
            .check(
                host.policy.as_ref(),
                "workspace.folder.request",
                &Value::Null,
            )
            .is_ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    cwd: String,
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    archived: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Select {
    workspace_id: String,
    title: Option<String>,
    path: Option<String>,
}

enum FolderReply {
    Immediate(Value),
    Read(std::fs::File, &'static str, String),
}

impl Host {
    pub(crate) async fn projectless_workspace_request(
        &self,
        principal: &Principal,
        request: &Value,
        local_owner: bool,
    ) -> Result<Value> {
        ensure!(
            supported(self, principal, local_owner),
            "folder workspace unavailable"
        );
        let _permit = self
            .archive_queries
            .try_acquire()
            .context("folder workspace requests are busy")?;
        let mut fields = request["operation"]
            .as_object()
            .context("missing folder operation")?
            .clone();
        let kind = fields
            .remove("kind")
            .and_then(|value| value.as_str().map(str::to_owned))
            .context("missing folder operation")?;
        let key = fields.remove("key");
        ensure!(
            key.is_some() == (kind == "create"),
            "invalid folder receipt"
        );
        let key = key
            .as_ref()
            .map(|value| {
                let text = value.as_str().context("invalid folder receipt")?;
                let id = uuid::Uuid::parse_str(text)?;
                ensure!(
                    !id.is_nil() && id.to_string() == text,
                    "invalid folder receipt"
                );
                Ok::<_, anyhow::Error>(text)
            })
            .transpose()?
            .unwrap_or_default();
        let action = match kind.as_str() {
            "create" => CREATE,
            "list" => LIST,
            "rename" => RENAME,
            "archive" => ARCHIVE,
            "restore" => RESTORE,
            "files" => LIST_FILES,
            "read" => READ_FILE,
            _ => anyhow::bail!("unsupported folder workspace action"),
        };
        let args = Value::Object(fields);
        let result = self
            .projectless_workspace_action(principal, action, &args, key)
            .await?;
        Ok(match action {
            LIST => json!({"kind":"list","workspaces":result["workspaces"]}),
            LIST_FILES => {
                let entries = result["entries"]
                    .as_array()
                    .context("invalid folder entries")?;
                json!({"kind":"files","workspaceId":args["workspaceId"],"path":args["path"],
                    "entries":entries.iter().take(512).map(|entry| json!({"name":entry["name"],"kind":entry["kind"]})).collect::<Vec<_>>(),
                    "truncated":entries.len()>512})
            }
            READ_FILE => {
                json!({"kind":"read","workspaceId":args["workspaceId"],"path":args["path"],
                "text":result["text"].as_str().filter(|text| text.len() <= 65_536 && !text.contains('\0'))})
            }
            _ => json!({"kind":"workspace","workspace":result}),
        })
    }

    async fn projectless_workspace_action(
        &self,
        principal: &Principal,
        action: &str,
        args: &Value,
        key: &str,
    ) -> Result<Value> {
        let home = tokio::fs::canonicalize(&self.home).await?;
        let policy = self.policy.clone();
        let principal = principal.clone();
        let args = args.clone();
        let action = action.to_owned();
        let key = key.to_owned();
        let reply = self
            .db
            .call(move |db| {
                if action == LIST {
                    let input: List = serde_json::from_value(args)?;
                    principal.check(policy.as_ref(), LIST, &json!({"archived":input.archived}))?;
                    let rows = db
                        .projectless_workspaces(input.archived)?
                        .into_iter()
                        .filter(|workspace| {
                            let scope = json!({"workspaceId":workspace.id,"cwd":workspace.cwd});
                            principal
                                .check(policy.as_ref(), "workspace.get", &scope)
                                .is_ok()
                        })
                        .collect::<Vec<_>>();
                    return Ok(FolderReply::Immediate(json!({"workspaces":rows})));
                }
                if action == CREATE {
                    let input: Create = serde_json::from_value(args)?;
                    let path = Path::new(&input.cwd);
                    ensure!(
                        path.is_absolute() && input.cwd.len() <= 8192,
                        "invalid folder path"
                    );
                    let resolved = path.canonicalize()?;
                    ensure!(
                        resolved.as_os_str() == path.as_os_str(),
                        "use the canonical folder path"
                    );
                    workspace_actions::require_private_separation(&resolved, &home)?;
                    let scope = json!({"cwd":resolved});
                    principal.check(policy.as_ref(), CREATE, &scope)?;
                    principal.check(policy.as_ref(), "workspace.create", &scope)?;
                    return Ok(FolderReply::Immediate(json!(
                        db.create_projectless_workspace(&key, &resolved, input.title.as_deref())?
                    )));
                }
                let input: Select = serde_json::from_value(args)?;
                ensure!(
                    !input.workspace_id.is_empty() && input.workspace_id.len() <= 256,
                    "invalid workspace ID"
                );
                ensure!(
                    input.title.is_some() == (action == RENAME),
                    "invalid folder title"
                );
                ensure!(
                    input.path.is_some() == matches!(action.as_str(), LIST_FILES | READ_FILE)
                        && input
                            .path
                            .as_ref()
                            .is_none_or(|p| p.len() <= 4096 && !p.chars().any(char::is_control)),
                    "invalid folder-relative path"
                );
                let workspace = db.projectless_workspace(&input.workspace_id)?;
                let scope =
                    json!({"workspaceId":workspace.id,"cwd":workspace.cwd,"path":input.path});
                principal.check(policy.as_ref(), &action, &scope)?;
                principal.check(policy.as_ref(), "workspace.get", &scope)?;
                match action.as_str() {
                    RENAME => {
                        principal.check(policy.as_ref(), "workspace.rename", &scope)?;
                        Ok(FolderReply::Immediate(json!(
                            db.rename_projectless_workspace(
                                &workspace.id,
                                input.title.as_deref().unwrap()
                            )?
                        )))
                    }
                    ARCHIVE | RESTORE => {
                        let archive = action == ARCHIVE;
                        principal.check(
                            policy.as_ref(),
                            if archive {
                                "workspace.archive"
                            } else {
                                "workspace.restore"
                            },
                            &scope,
                        )?;
                        if !archive {
                            workspace_actions::require_private_separation(
                                Path::new(&workspace.cwd),
                                &home,
                            )?;
                        }
                        Ok(FolderReply::Immediate(json!(
                            db.set_projectless_workspace_archived(&workspace.id, archive)?
                        )))
                    }
                    LIST_FILES | READ_FILE => {
                        ensure!(!workspace.archived, "workspace is archived");
                        workspace_actions::require_private_separation(
                            Path::new(&workspace.cwd),
                            &home,
                        )?;
                        let file_action = if action == LIST_FILES {
                            "file.list"
                        } else {
                            "file.read"
                        };
                        principal.check(policy.as_ref(), file_action, &scope)?;
                        let directory = db.open_projectless_directory(&workspace)?;
                        Ok(FolderReply::Read(
                            directory,
                            file_action,
                            input.path.unwrap(),
                        ))
                    }
                    _ => anyhow::bail!("unsupported folder workspace action"),
                }
            })
            .await?;
        match reply {
            FolderReply::Immediate(value) => Ok(value),
            FolderReply::Read(directory, action, path) => {
                tokio::task::spawn_blocking(move || {
                    pilsner_workspaces::read_projectless(directory, action, json!({"path":path}))
                })
                .await?
            }
        }
    }
}
