//! The add, open, and create-folder requests have different side effects.
use super::{Host, managed, project, session_frame};
use crate::access::Principal;
use pilsner_storage::{DirectoryClaim, Project};
use pilsner_workspaces::project_directory::{self, DirectoryError, PreparedDirectory};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const ADD: &str = "project.add.request";
const OPEN: &str = "open_project_request";
const CREATE: &str = "project.create_directory.request";

fn problem(request: &Value, code: &str, message: &str) -> Value {
    session_frame(
        "rpc_error",
        json!({
            "requestType":request["type"], "code":code, "error":message,
            "requestId":request["requestId"].as_str().filter(|s| s.len()<=512).unwrap_or_default()
        }),
    )
}

pub(super) fn reject(m: &Value, bytes: usize, active: usize) -> Option<Value> {
    let valid_id = m["requestId"]
        .as_str()
        .is_some_and(|s| !s.is_empty() && s.len() <= 256);
    let fields = if m["type"] == CREATE {
        m["parentPath"].is_string() && m["name"].is_string()
    } else {
        m["cwd"].is_string()
    };
    if !valid_id || !fields || bytes > 32 * 1024 {
        Some(problem(m, "invalid_request", "Invalid project request"))
    } else if active >= 4 {
        Some(problem(m, "busy", "Project registration is busy"))
    } else {
        None
    }
}

pub(super) fn absolute(path: &str) -> Option<PathBuf> {
    if path.len() > 8192 || path.chars().any(char::is_control) {
        return None;
    }
    let path = Path::new(path);
    if let Ok(relative) = path.strip_prefix("~") {
        Some(std::env::home_dir()?.join(relative))
    } else {
        path.is_absolute().then(|| path.to_path_buf())
    }
}

struct Operation {
    host: Arc<Host>,
    principal: Principal,
    request: Value,
    key: String,
    method: &'static str,
}

impl Operation {
    fn error(&self, code: &str, message: &str, path: Option<&str>) -> Value {
        let mut payload = json!({"requestId":self.key,"error":message,"errorCode":code});
        let kind = match self.method {
            OPEN => {
                payload["workspace"] = Value::Null;
                "open_project_response"
            }
            ADD => {
                payload["project"] = Value::Null;
                "project.add.response"
            }
            _ => {
                payload["project"] = Value::Null;
                payload["directoryPath"] = json!(path);
                "project.create_directory.response"
            }
        };
        session_frame(kind, payload)
    }

    fn denied(&self) -> Value {
        problem(&self.request, "access_denied", "Project access denied")
    }

    fn allowed(&self, cwd: &str) -> bool {
        let scope = json!({"cwd":cwd,"repoRoot":cwd});
        let check = |action| {
            self.principal
                .check(self.host.policy.as_ref(), action, &scope)
                .is_ok()
        };
        check(self.method)
            && check("project.create")
            && (self.method != OPEN || check("workspace.create"))
            && (self.method != CREATE || check("file.write"))
    }

    fn notify(&self, project: &Project) {
        let _ = self
            .host
            .events
            .send(json!({"projectChanged":project.id,"registered":true}));
    }

    async fn register(&self, path: PathBuf) -> Value {
        let missing = || self.error("directory_not_found", "Directory not found", None);
        let Ok(home) = tokio::fs::canonicalize(&self.host.home).await else {
            return self.denied();
        };
        let Ok(cwd) = crate::workspace_actions::directory(&path, &home).await else {
            return missing();
        };
        let Some(root) = cwd.to_str().map(str::to_owned) else {
            return missing();
        };
        let Some(name) = cwd.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            return missing();
        };
        if !self.allowed(&root) {
            return self.denied();
        }
        let git = tokio::fs::symlink_metadata(cwd.join(".git"))
            .await
            .is_ok_and(|m| m.is_dir() || m.is_file());
        let key = self.key.clone();
        let lookup = root.clone();
        let open = self.method == OPEN;
        let saved = self
            .host
            .db
            .call(move |db| {
                if open {
                    let (ws, p, new) = db.open_project(&key, &lookup, &name, git)?;
                    let fields = db.workspace_fields(&ws.id)?;
                    Ok((p, new, Some((ws, fields))))
                } else {
                    let (p, new) = db.add_project(&key, &lookup, &name, git)?;
                    Ok((p, new, None))
                }
            })
            .await;
        let Ok((p, new, workspace)) = saved else {
            return self.error(
                "registration_failed",
                "Could not register or select one active checkout",
                None,
            );
        };
        if new {
            self.notify(&p);
        }
        if let Some((w, _)) = &workspace {
            let _ = self.host.events.send(json!({"workspaceChanged":w.id}));
        }
        if !self.allowed(&root) {
            return self.denied();
        }
        match workspace {
            Some((w, fields)) => session_frame(
                "open_project_response",
                json!({"requestId":self.key,"workspace":managed::descriptor(&w,&p,Some(&fields)),"error":null}),
            ),
            None => session_frame(
                "project.add.response",
                json!({"requestId":self.key,"project":project(&p),"error":null}),
            ),
        }
    }

    async fn create(&self, parent: PathBuf) -> Value {
        let name = self.request["name"].as_str().unwrap_or_default().to_owned();
        let prepared =
            tokio::task::spawn_blocking(move || project_directory::prepare(&parent, &name)).await;
        let prepared = match prepared {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => return self.error(e.code(), &e.to_string(), None),
            Err(_) => {
                return self.error(
                    "filesystem_error",
                    "Cannot inspect the parent directory",
                    None,
                );
            }
        };
        let Ok(home) = tokio::fs::canonicalize(&self.host.home).await else {
            return self.denied();
        };
        let target = prepared.directory_path();
        let Some(root) = target.to_str().map(str::to_owned) else {
            return self.denied();
        };
        if target.starts_with(&home) || home.starts_with(target) || !self.allowed(&root) {
            return self.denied();
        }
        let key = self.key.clone();
        let path = root.clone();
        let claim = self
            .host
            .db
            .call(move |db| db.reserve_project_directory(&key, &path))
            .await;
        let result = match claim {
            Ok(DirectoryClaim::Create) => self.mkdir(prepared, &root).await,
            Ok(DirectoryClaim::Published(p)) => Ok(p),
            Ok(DirectoryClaim::Failed(code)) => {
                return self.error(&code, "The directory was not created", Some(&root));
            }
            Ok(DirectoryClaim::Uncertain) => {
                return self.error(
                    "registration_failed",
                    "Creation may be incomplete. Inspect the directory before retrying.",
                    Some(&root),
                );
            }
            Err(_) => return self.error("registration_failed", "Project reservation failed", None),
        };
        let p = match result {
            Ok(p) => p,
            Err(frame) => return frame,
        };
        if !self.allowed(&root) {
            return self.denied();
        }
        session_frame(
            "project.create_directory.response",
            json!({
                "requestId":self.key, "directoryPath":root, "project":project(&p), "error":null,"errorCode":null
            }),
        )
    }

    async fn mkdir(&self, prepared: PreparedDirectory, root: &str) -> Result<Project, Value> {
        let failed = || {
            self.error(
                "registration_failed",
                "Check the directory before retrying registration",
                Some(root),
            )
        };
        let result = if self.allowed(root) {
            tokio::task::spawn_blocking(move || prepared.create())
                .await
                .map_err(|_| failed())?
        } else {
            Err(DirectoryError::PermissionDenied)
        };
        let key = self.key.clone();
        let child = match result {
            Ok(child) => child,
            Err(e) => {
                let code = e.code();
                self.host
                    .db
                    .call(move |db| db.fail_project_directory(&key, code))
                    .await
                    .map_err(|_| failed())?;
                return Err(self.error(code, &e.to_string(), Some(root)));
            }
        };
        if !self.allowed(root) {
            return Err(self.denied());
        }
        let path = root.to_owned();
        let p = self
            .host
            .db
            .call(move |db| {
                child.verify()?;
                db.publish_project_directory(&key, &path)
            })
            .await
            .map_err(|_| failed())?;
        self.notify(&p);
        Ok(p)
    }
}

pub(super) async fn reply(host: Arc<Host>, principal: Principal, request: Value) -> Value {
    let Ok(permit) = host.project_edits.clone().try_acquire_owned() else {
        return problem(&request, "busy", "Project registration is busy");
    };
    let method = match request["type"].as_str() {
        Some(ADD) => ADD,
        Some(OPEN) => OPEN,
        _ => CREATE,
    };
    let key = request["requestId"].as_str().unwrap_or_default().to_owned();
    let op = Operation {
        host,
        principal,
        request,
        key: key.clone(),
        method,
    };
    let field = if method == CREATE {
        "parentPath"
    } else {
        "cwd"
    };
    let path = absolute(op.request[field].as_str().unwrap_or_default());
    // The host, not the receiving socket, owns an admitted operation through publication.
    tokio::spawn(async move {
        let _permit = permit;
        if op.principal.check(op.host.policy.as_ref(),"project.list.request",&Value::Null).is_err() {
            return op.denied()
        }
        match (method,path) {
            (CREATE,Some(parent)) => op.create(parent).await,
            (CREATE,None)=>op.error("parent_directory_not_found","Parent directory not found",None),
            (_,Some(path))=>op.register(path).await,
            (_,None)=>op.error("directory_not_found","Directory not found",None),
        }
    }).await.unwrap_or_else(|_|session_frame("rpc_error",json!({
        "requestId":key,"requestType":method,"code":"handler_error","error":"Project registration outcome is unknown"
    })))
}
