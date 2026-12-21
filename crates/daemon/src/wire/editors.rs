//! Local editor launch for legacy clients. Operator configuration never enters wire replies.
use super::{Host, protocol_error, session_frame};
use crate::access::{Origin, Principal};
use serde_json::{Value, json};

pub(super) const LIST: &str = "list_available_editors_request";
pub(super) const OPEN: &str = "open_in_editor_request";
const DENIED: &str = "Editor access is unavailable for this session";
const UNAVAILABLE: &str = "The requested editor is unavailable";
const UNSUPPORTED: &str = "The requested editor action is unavailable";
const INVALID: &str = "The file is unavailable in a trusted workspace";
const ID: &str = "vscode";

pub(super) fn failure(m: &Value, error: &'static str) -> Value {
    let Some(request_id) = m["requestId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256)
    else {
        return protocol_error(&Value::Null, "Invalid editor request ID");
    };
    if m["type"] == LIST {
        session_frame(
            "list_available_editors_response",
            json!({
                "requestId": request_id, "editors": [], "error": error,
            }),
        )
    } else {
        session_frame(
            "open_in_editor_response",
            json!({
                "requestId": request_id, "error": error,
            }),
        )
    }
}

pub(super) async fn reply(
    host: &Host,
    principal: &Principal,
    local_owner: bool,
    m: &Value,
) -> Value {
    let request_id = m["requestId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256);
    let Some(id) = request_id else {
        return failure(m, INVALID);
    };
    // The session grant was derived from a runtime credential or an owner-bound desktop ticket.
    if !local_owner
        || !host.listen.ip().is_loopback()
        || !matches!(
            principal.origin,
            Origin::Local | Origin::ManagedLocal | Origin::RecoveryLocal
        )
        || principal
            .check(host.policy.as_ref(), "connect", &Value::Null)
            .is_err()
    {
        return failure(m, DENIED);
    }
    if m["type"] == LIST {
        if principal
            .check(host.policy.as_ref(), LIST, &Value::Null)
            .is_err()
        {
            return failure(m, DENIED);
        }
        let configured = platform::editor().is_some();
        return session_frame(
            "list_available_editors_response",
            json!({
                "requestId": id,
                "editors": if configured { json!([{"id": ID, "label": "Visual Studio Code"}]) } else { json!([]) },
                "error": null,
            }),
        );
    }
    if m["mode"].as_str().unwrap_or("open") != "open"
        || (m.get("mode").is_some() && !m["mode"].is_string())
    {
        return failure(m, UNSUPPORTED);
    }
    if m["editorId"] != ID {
        return failure(m, UNAVAILABLE);
    }
    match platform::open(host, principal, m).await {
        Ok(()) => session_frame(
            "open_in_editor_response",
            json!({"requestId":id,"error":null}),
        ),
        Err(error) => failure(m, error),
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    use std::{
        os::{
            fd::AsRawFd,
            unix::fs::{MetadataExt, PermissionsExt},
        },
        path::{Component, Path, PathBuf},
        process::Stdio,
    };

    const BUSY: &str = "Editor launch is busy";
    const FAILED: &str = "Could not open the file in the editor";
    static LAUNCHES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

    pub(super) fn editor() -> Option<PathBuf> {
        let path = PathBuf::from(std::env::var_os("PILSNER_VSCODE_EXECUTABLE")?);
        if !path.is_absolute() {
            return None;
        }
        let target = path.canonicalize().ok()?;
        let info = target.metadata().ok()?;
        (info.is_file()
            && info.permissions().mode() & 0o111 != 0
            && info.permissions().mode() & 0o022 == 0)
            .then_some(target)
    }

    fn input(value: &Value) -> Option<&str> {
        value.as_str().filter(|value| {
            !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)
        })
    }

    fn relative(root: &Path, path: &Path) -> Option<PathBuf> {
        let path = if path.is_absolute() {
            path.strip_prefix(root).ok()?
        } else {
            path
        };
        let mut result = PathBuf::new();
        for component in path.components() {
            let Component::Normal(segment) = component else {
                return None;
            };
            let text = segment.to_str()?;
            if pilsner_workspaces::reserved_entry(text) || text.contains(':') {
                return None;
            }
            result.push(segment);
        }
        (result.as_os_str() == path.as_os_str() && !result.as_os_str().is_empty()).then_some(result)
    }

    pub(super) async fn open(
        host: &Host,
        principal: &Principal,
        m: &Value,
    ) -> Result<(), &'static str> {
        let permit = LAUNCHES.try_acquire().map_err(|_| BUSY)?;
        let executable = editor().ok_or(UNAVAILABLE)?;
        let cwd = input(&m["cwd"]).ok_or(INVALID)?;
        let root = PathBuf::from(cwd);
        if !root.is_absolute() {
            return Err(INVALID);
        }
        let requested = Path::new(input(&m["path"]).ok_or(INVALID)?);
        let relative = relative(&root, requested).ok_or(INVALID)?;
        let target = root.join(&relative);
        let home = tokio::fs::canonicalize(&host.home)
            .await
            .map_err(|_| INVALID)?;
        if home.starts_with(&root) || target == executable {
            return Err(INVALID);
        }
        let canonical = tokio::fs::canonicalize(&root).await.map_err(|_| INVALID)?;
        if canonical.as_os_str() != root.as_os_str() {
            return Err(INVALID);
        }
        // Serialize admission with checkout archive; never pick an ambiguous cwd.
        let _admission = host.script_ports.lock().await;
        let lookup = cwd.to_owned();
        let nested_root = root.clone();
        let (workspace, blocked) = host
            .db
            .call(move |db| {
                let rows = db.index_scopes(Some(&lookup), 2)?;
                anyhow::ensure!(rows.len() == 1, "No unique editor workspace");
                let workspace = rows.into_iter().next().expect("one row");
                let blocked = db.nested_checkout_roots(&nested_root)?;
                Ok((workspace, blocked))
            })
            .await
            .map_err(|_| INVALID)?;
        if (root.starts_with(&home) && !super::super::managed::is_managed(&home, &workspace))
            || blocked.iter().any(|path| target.starts_with(path))
        {
            return Err(INVALID);
        }
        let scope = json!({"workspaceId":workspace.id,"projectId":workspace.project_id,
            "cwd":cwd,"path":relative});
        let authorized = || {
            principal
                .check(host.policy.as_ref(), "workspace.get", &scope)
                .is_ok()
                && principal.check(host.policy.as_ref(), OPEN, &scope).is_ok()
                && principal
                    .check(host.policy.as_ref(), "file.read", &scope)
                    .is_ok()
        };
        if !authorized() {
            return Err(DENIED);
        }
        // Fail closed instead of following a symlink, mount crossing or special file.
        let dir = openat2(
            rustix::fs::CWD,
            &root,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map_err(|_| INVALID)?;
        let file = openat2(
            &dir,
            &relative,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
        .map_err(|_| INVALID)?;
        let pin = std::fs::File::from(file);
        let info = pin.metadata().map_err(|_| INVALID)?;
        if !info.is_file() {
            return Err(INVALID);
        }
        // Read admission uses the same file handle inspected above, without opening devices or FIFOs.
        let checked_file = std::fs::File::open(format!("/proc/self/fd/{}", pin.as_raw_fd()))
            .map_err(|_| INVALID)?;
        let found = tokio::fs::symlink_metadata(&target)
            .await
            .map_err(|_| INVALID)?;
        if !found.is_file()
            || info.dev() != found.dev()
            || info.ino() != found.ino()
            || tokio::fs::canonicalize(&target)
                .await
                .map_err(|_| INVALID)?
                != target
        {
            return Err(INVALID);
        }
        let config = host.config.read().await;
        if !config.trusted_workspaces.contains(&workspace.id) || !authorized() {
            return Err(DENIED);
        }
        let mut command = tokio::process::Command::new(executable);
        command
            .args(["--reuse-window", "--"])
            .arg(&target)
            .current_dir(&root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for key in [
            "HOME",
            "USER",
            "LANG",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let mut child = command.spawn().map_err(|_| FAILED)?;
        drop(checked_file);
        tokio::spawn(async move {
            let _permit = permit;
            let _ = child.wait().await;
        });
        Ok(())
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::*;
    pub(super) fn editor() -> Option<std::path::PathBuf> {
        None
    }
    pub(super) async fn open(_: &Host, _: &Principal, _: &Value) -> Result<(), &'static str> {
        Err(UNAVAILABLE)
    }
}
