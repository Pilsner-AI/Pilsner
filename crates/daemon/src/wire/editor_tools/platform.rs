use super::*;
use pilsner_domain::worker::{WorkerKind, WorkerLimits, WorkerRequest};
use pilsner_runtime::worker::{
    DebugBreakpoint, DebugBreakpointOutcome, DebugOutcome, DebugSource, LspSession,
    NativeDebugProgram, NativeDebugResult, WorkerError, WorkerProgram, run_native_debug,
    run_native_debug_to_breakpoint, run_native_debug_with_source_step,
};
use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::{Component, Path, PathBuf},
};

static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
const MAX_SOURCE: u64 = 256 * 1024;
const MAX_ELF: u64 = 32 * 1024 * 1024;

fn executable(path: PathBuf) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let path = path.canonicalize().ok()?;
    let info = path.metadata().ok()?;
    (info.is_file() && info.mode() & 0o111 != 0 && info.mode() & 0o022 == 0).then_some(path)
}

fn program(debug: bool) -> Option<PathBuf> {
    let sandbox = fs::symlink_metadata("/usr/bin/bwrap").ok()?;
    if !sandbox.is_file()
        || sandbox.uid() != 0
        || sandbox.mode() & 0o022 != 0
        || sandbox.mode() & 0o111 == 0
    {
        return None;
    }
    executable(match debug {
        false => PathBuf::from(std::env::var_os("PILSNER_CLANGD_EXECUTABLE")?),
        true => std::env::current_exe()
            .ok()?
            .parent()?
            .join("pilsner-debug-worker"),
    })
}

pub(super) fn available(debug: bool) -> bool {
    program(debug).is_some()
}

fn relative(input: &str) -> Option<PathBuf> {
    let mut result = PathBuf::new();
    for part in Path::new(input).components() {
        let Component::Normal(part) = part else {
            return None;
        };
        let part = part.to_str()?;
        if pilsner_workspaces::reserved_entry(part) || part.contains([':', '\\']) {
            return None;
        }
        result.push(part);
    }
    (result.as_os_str() == input && !result.as_os_str().is_empty()).then_some(result)
}

fn source_type(path: &Path) -> Option<(&'static str, &'static str)> {
    Some(match path.extension()?.to_str()? {
        "c" => ("source.c", "c"),
        "h" => ("source.h", "c"),
        "cc" | "cpp" | "cxx" => ("source.cpp", "cpp"),
        "hh" | "hpp" | "hxx" => ("source.hpp", "cpp"),
        _ => return None,
    })
}

struct Target {
    root: PathBuf,
    path: PathBuf,
}

async fn authorize(host: &Host, actor: &Principal, request: &Request) -> Result<Target, Outcome> {
    let path = relative(&request.path).ok_or(Outcome::InvalidFile)?;
    authorize_path(host, actor, request, path).await
}

async fn authorize_path(
    host: &Host,
    actor: &Principal,
    request: &Request,
    path: PathBuf,
) -> Result<Target, Outcome> {
    let id = request.workspace_id.clone();
    let joined = path.clone();
    let (workspace, nested) = host
        .db
        .call(move |db| {
            let workspace = db.workspace(&id)?;
            let root = Path::new(&workspace.cwd);
            let target = root.join(joined);
            let nested = db
                .nested_checkout_roots(root)?
                .iter()
                .any(|other| target.starts_with(other));
            Ok((workspace, nested))
        })
        .await
        .map_err(|_| Outcome::InvalidFile)?;
    if nested || workspace.archived {
        return Err(Outcome::InvalidFile);
    }
    let scope = json!({"workspaceId":workspace.id,"projectId":workspace.project_id,
        "cwd":workspace.cwd,"path":path,"action":request.action});
    if !authorized(host, actor, true)
        || ["workspace.get", "file.read", REQUEST]
            .iter()
            .any(|method| actor.check(host.policy.as_ref(), method, &scope).is_err())
        || !host
            .config
            .read()
            .await
            .trusted_workspaces
            .contains(&workspace.id)
    {
        return Err(Outcome::Denied);
    }
    let root = PathBuf::from(&workspace.cwd);
    let home = host.home.canonicalize().map_err(|_| Outcome::InvalidFile)?;
    if !root.is_absolute()
        || home.starts_with(&root)
        || (root.starts_with(&home) && !super::super::managed::is_managed(&home, &workspace))
    {
        return Err(Outcome::InvalidFile);
    }
    Ok(Target { root, path })
}

// Inspect the pinned descriptor before reopening for reads, so special files
// never execute an open operation. No symlink or mount crossing is allowed.
fn file(target: &Target, max: u64) -> Result<Vec<u8>, Outcome> {
    if target.root.canonicalize().ok().as_deref() != Some(&target.root) {
        return Err(Outcome::InvalidFile);
    }
    let dir = openat2(
        rustix::fs::CWD,
        &target.root,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )
    .map_err(|_| Outcome::InvalidFile)?;
    let pin = File::from(
        openat2(
            &dir,
            &target.path,
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
        )
        .map_err(|_| Outcome::InvalidFile)?,
    );
    let info = pin.metadata().map_err(|_| Outcome::InvalidFile)?;
    if !info.is_file() || info.len() > max {
        return Err(Outcome::InvalidFile);
    }
    let mut result = Vec::new();
    File::open(format!("/proc/self/fd/{}", pin.as_raw_fd()))
        .and_then(|file| file.take(max + 1).read_to_end(&mut result))
        .map_err(|_| Outcome::InvalidFile)?;
    if result.len() as u64 > max {
        return Err(Outcome::InvalidFile);
    }
    Ok(result)
}

pub(super) async fn run(host: &Host, actor: &Principal, request: &Request) -> Outcome {
    match execute(host, actor, request).await {
        Ok(result) | Err(result) => result,
    }
}

async fn execute(host: &Host, actor: &Principal, request: &Request) -> Result<Outcome, Outcome> {
    let _slot = SLOTS.try_acquire().map_err(|_| Outcome::Busy)?;
    let tool = program(request.action.revision().is_some()).ok_or(Outcome::Unavailable)?;
    let (bytes, path, root) = {
        // Coordinate snapshot admission with workspace archive.
        let _admission = host.script_ports.lock().await;
        let target = authorize(host, actor, request).await?;
        let revision = request.action.revision().map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            let bytes = file(
                &target,
                if revision.is_some() {
                    MAX_ELF
                } else {
                    MAX_SOURCE
                },
            )?;
            if let Some(revision) = revision {
                check_revision(&bytes, &revision)?;
            }
            Ok((bytes, target.path, target.root))
        })
        .await
        .map_err(|_| Outcome::Failed)??
    };
    let current = authorize(host, actor, request).await?;
    if current.root != root {
        return Err(Outcome::Denied);
    }
    let workspace = tempfile::tempdir().map_err(|_| Outcome::Failed)?;
    let (kind, args, process_count) = match request.action {
        Action::Hover { .. } => (
            WorkerKind::LanguageServer,
            vec![
                "--background-index=false".into(),
                "--clang-tidy=false".into(),
                "--log=error".into(),
            ],
            1,
        ),
        Action::DebugNative { .. }
        | Action::DebugNativeLine { .. }
        | Action::DebugNativeBreakpoint { .. } => (WorkerKind::Debugger, vec![], 2),
    };
    let worker = WorkerRequest {
        id: request.request_id.clone(),
        workspace_id: request.workspace_id.clone(),
        kind,
        command: tool.to_str().ok_or(Outcome::Unavailable)?.to_owned(),
        args,
        environment_keys: Vec::new(),
        limits: WorkerLimits {
            wall_clock_ms: 5_000,
            output_bytes: 512 * 1024,
            artifact_bytes: 1,
            process_count,
            network: false,
        },
    };
    let result = match request.action {
        Action::Hover { line, column } => {
            let (name, language) = source_type(&path).ok_or(Outcome::InvalidFile)?;
            let source = std::str::from_utf8(&bytes).map_err(|_| Outcome::InvalidFile)?;
            let text = source
                .split('\n')
                .nth(line as usize)
                .ok_or(Outcome::InvalidFile)?;
            if !valid_column(text.trim_end_matches('\r'), column) {
                return Err(Outcome::InvalidFile);
            }
            fs::write(workspace.path().join(name), source).map_err(|_| Outcome::Failed)?;
            hover(
                &tool,
                worker,
                workspace.path(),
                name,
                language,
                source,
                line,
                column,
            )
            .await
        }
        Action::DebugNative { .. }
        | Action::DebugNativeLine { .. }
        | Action::DebugNativeBreakpoint { .. } => {
            let mut artifact = tempfile::NamedTempFile::new().map_err(|_| Outcome::Failed)?;
            artifact.write_all(&bytes).map_err(|_| Outcome::Failed)?;
            let program =
                NativeDebugProgram::new(tool, artifact.path()).map_err(|_| Outcome::InvalidFile)?;
            let result = if let Action::DebugNativeBreakpoint { source, .. } = &request.action {
                let path = scoped_source_path(&root, &source.path).ok_or(Outcome::InvalidFile)?;
                source_location(host, actor, request, &root, path, source.line).await?;
                let breakpoint = DebugBreakpoint::new(&root, &source.path, source.line)
                    .map_err(|_| Outcome::InvalidFile)?;
                let result =
                    run_native_debug_to_breakpoint(&program, worker, workspace.path(), breakpoint)
                        .await;
                if result.is_ok() {
                    let path =
                        scoped_source_path(&root, &source.path).ok_or(Outcome::InvalidFile)?;
                    source_location(host, actor, request, &root, path, source.line).await?;
                }
                result
            } else if matches!(request.action, Action::DebugNativeLine { .. }) {
                let root = &root;
                run_native_debug_with_source_step(
                    &program,
                    worker,
                    workspace.path(),
                    |hint| async move {
                        editor_location(host, actor, request, root, Some(&hint))
                            .await
                            .is_some()
                    },
                )
                .await
            } else {
                run_native_debug(&program, worker, workspace.path()).await
            };
            match result {
                Ok(result) if result.worker.status == "completed" => {
                    Ok(debug_outcome(host, actor, request, &root, result).await?)
                }
                Ok(_) => Err(WorkerError::Protocol("native worker failed")),
                Err(error) => Err(error),
            }
        }
    };
    if authorize(host, actor, request).await?.root != root {
        return Err(Outcome::Denied);
    }
    result.map_err(|error| match error {
        WorkerError::Sandbox(_)
        | WorkerError::Spawn(_)
        | WorkerError::UnsupportedNativeBreakpoint => Outcome::Unavailable,
        WorkerError::TimedOut => Outcome::TimedOut,
        _ => Outcome::Failed,
    })
}

async fn debug_outcome(
    host: &Host,
    actor: &Principal,
    request: &Request,
    root: &Path,
    result: NativeDebugResult,
) -> Result<Outcome, Outcome> {
    let entry = editor_location(host, actor, request, root, result.entry.source.as_ref()).await;
    let no_stop = matches!(
        result.breakpoint,
        Some(DebugBreakpointOutcome::Exited | DebugBreakpointOutcome::Unmapped)
    );
    let stepped = if no_stop {
        None
    } else if result.entry.source == result.stepped.source {
        entry.clone()
    } else {
        editor_location(host, actor, request, root, result.stepped.source.as_ref()).await
    };
    let mut step = matches!(request.action, Action::DebugNativeLine { .. }).then(|| {
        if !result.source_step {
            DebugStep::Instruction
        } else if entry.is_some() && stepped.is_some() && entry != stepped {
            DebugStep::SourceLine
        } else {
            DebugStep::SourceBoundary
        }
    });
    if let Some(breakpoint) = result.breakpoint {
        step = Some(match breakpoint {
            DebugBreakpointOutcome::Hit => {
                let Action::DebugNativeBreakpoint { source, .. } = &request.action else {
                    return Err(Outcome::Failed);
                };
                if stepped.as_ref() != Some(source) {
                    return Err(Outcome::Denied);
                }
                DebugStep::BreakpointHit
            }
            DebugBreakpointOutcome::Limit => DebugStep::BreakpointLimit,
            DebugBreakpointOutcome::Exited => DebugStep::BreakpointExited,
            DebugBreakpointOutcome::Interrupted => DebugStep::BreakpointInterrupted,
            DebugBreakpointOutcome::Unmapped => DebugStep::BreakpointUnmapped,
        });
    }
    let locations =
        (entry.is_some() || stepped.is_some()).then(|| Box::new(DebugLocations { entry, stepped }));
    let exit = match result.outcome {
        DebugOutcome::Exited(code) => DebugExit::Exited(code),
        DebugOutcome::Signaled(signal) => DebugExit::Signaled(signal),
        DebugOutcome::ReplacedExecutable => DebugExit::ReplacedExecutable,
    };
    let registers =
        (!no_stop)
            .then_some(result.entry.registers.zip(result.stepped.registers).map(
                |(entry, stepped)| {
                    entry
                        .iter()
                        .zip(stepped.iter())
                        .map(|((name, entry), (_, stepped))| RegisterComparison {
                            name,
                            entry: format!("{entry:#018x}"),
                            stepped: format!("{stepped:#018x}"),
                        })
                        .collect()
                },
            ))
            .flatten();
    Ok(Outcome::Debugged {
        entry: format!("{:#x}", result.entry.instruction_pointer),
        stepped: format!("{:#x}", result.stepped.instruction_pointer),
        exit,
        output: display_text(&result.output),
        registers,
        locations,
        step,
    })
}

fn scoped_source_path(root: &Path, untrusted: &str) -> Option<PathBuf> {
    let hint = Path::new(untrusted);
    let path = if hint.is_absolute() {
        hint.strip_prefix(root).ok()?
    } else {
        hint
    };
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(part) => result.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if result.extension()?.to_str()? != "rs" {
        return None;
    }
    relative(result.to_str()?)
}

async fn editor_location(
    host: &Host,
    actor: &Principal,
    request: &Request,
    root: &Path,
    hint: Option<&DebugSource>,
) -> Option<SourceLocation> {
    let hint = hint?;
    let path = scoped_source_path(root, &hint.path)?;
    source_location(host, actor, request, root, path, hint.line)
        .await
        .ok()
}

async fn source_location(
    host: &Host,
    actor: &Principal,
    request: &Request,
    root: &Path,
    path: PathBuf,
    line: u32,
) -> Result<SourceLocation, Outcome> {
    let _admission = host.script_ports.lock().await;
    let target = authorize_path(host, actor, request, path).await?;
    if target.root != root {
        return Err(Outcome::Denied);
    }
    tokio::task::spawn_blocking(move || {
        let bytes = file(&target, MAX_SOURCE)?;
        let source = std::str::from_utf8(&bytes).map_err(|_| Outcome::InvalidFile)?;
        source
            .split('\n')
            .nth(line.checked_sub(1).ok_or(Outcome::InvalidFile)? as usize)
            .ok_or(Outcome::InvalidFile)?;
        Ok(SourceLocation {
            path: target
                .path
                .into_os_string()
                .into_string()
                .map_err(|_| Outcome::InvalidFile)?,
            line,
        })
    })
    .await
    .map_err(|_| Outcome::Failed)?
}

fn check_revision(bytes: &[u8], revision: &str) -> Result<(), Outcome> {
    let digest = base16ct::lower::encode_string(&Sha256::digest(bytes));
    if revision.strip_prefix("sha256:") != Some(digest.as_str()) {
        return Err(Outcome::InvalidFile);
    }
    Ok(())
}

fn valid_column(line: &str, column: u32) -> bool {
    let mut boundary = 0;
    for ch in line.chars() {
        if boundary >= column {
            break;
        }
        boundary += ch.len_utf16() as u32;
    }
    boundary == column
}

fn display_text(text: &str) -> String {
    text.chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .take(4096)
        .collect()
}

#[allow(clippy::too_many_arguments)]
async fn hover(
    tool: &Path,
    worker: WorkerRequest,
    workspace: &Path,
    name: &str,
    language: &str,
    source: &str,
    line: u32,
    column: u32,
) -> Result<Outcome, WorkerError> {
    let program = WorkerProgram::new(WorkerKind::LanguageServer, tool)?;
    let (mut lsp, _) = LspSession::start(&program, worker, workspace).await?;
    let uri = format!("file:///workspace/{name}");
    lsp.notify(
        "textDocument/didOpen",
        json!({"textDocument":{
            "uri":uri,"languageId":language,"version":1,"text":source,
        }}),
    )?;
    let response = lsp
        .request(
            "textDocument/hover",
            json!({
                "textDocument":{"uri":uri},"position":{"line":line,"character":column},
            }),
        )
        .await?;
    let result = response
        .get("result")
        .ok_or(WorkerError::Protocol("hover was refused"))?;
    let text = if result.is_null() {
        None
    } else {
        let contents = &result["contents"];
        fn item(value: &Value) -> Option<&str> {
            value.as_str().or_else(|| value["value"].as_str())
        }
        let text = if let Some(items) = contents.as_array() {
            items.iter().filter_map(item).collect::<Vec<_>>().join("\n")
        } else {
            item(contents)
                .ok_or(WorkerError::Protocol("invalid hover contents"))?
                .to_owned()
        };
        Some(display_text(&text)).filter(|text| !text.trim().is_empty())
    };
    if lsp.shutdown().await?.status != "completed" {
        return Err(WorkerError::Protocol("language server failed"));
    }
    Ok(Outcome::Hover { text })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_rejects_unscoped_paths_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("real.c"), "abc").unwrap();
        std::os::unix::fs::symlink("real.c", root.join("link.c")).unwrap();
        for bad in [
            "",
            "/tmp/test",
            "../test",
            "a/../test",
            "a//test",
            ".git/config",
            "a\\b",
        ] {
            assert!(relative(bad).is_none(), "{bad}");
        }
        let target = |name| Target {
            root: root.clone(),
            path: relative(name).unwrap(),
        };
        assert!(file(&target("link.c"), 3).is_err());
        assert!(file(&target("real.c"), 2).is_err());
        assert_eq!(file(&target("real.c"), 3).ok().unwrap(), b"abc");
    }

    #[test]
    fn executable_must_match_the_file_seen_in_the_editor() {
        let revision = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(check_revision(b"abc", revision).is_ok());
        assert!(check_revision(b"abd", revision).is_err());
    }

    #[test]
    fn positions_require_a_utf16_boundary() {
        assert!(valid_column("a🧪b", 3));
        assert!(!valid_column("a🧪b", 2));
        assert!(!valid_column("a🧪b", 5));
    }

    #[test]
    fn elf_source_paths_stay_in_the_selected_workspace() {
        let root = Path::new("/repo/selected");
        for allowed in ["src/main.rs", "./src/main.rs", "/repo/selected/src/main.rs"] {
            assert_eq!(
                scoped_source_path(root, allowed).as_deref(),
                Some(Path::new("src/main.rs"))
            );
        }
        for rejected in [
            "/repo/selected-extra/src/main.rs",
            "/home/private/secret.rs",
            "/repo/selected/../other/main.rs",
            "src/../main.rs",
            ".git/secret.rs",
            "x\\..\\secret.rs",
            "src/main.c",
        ] {
            assert!(scoped_source_path(root, rejected).is_none(), "{rejected}");
        }
    }
}
