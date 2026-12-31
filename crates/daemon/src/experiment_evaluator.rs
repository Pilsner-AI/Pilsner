//! Evaluate an explicitly approved recipe against an immutable Git snapshot.

use anyhow::{Result, bail, ensure};
use pilsner_domain::{
    experiment::{
        BUN_EVALUATOR_PREFIX, ExperimentDefinition, ExperimentSweepResult, ExperimentTrial,
    },
    worker::{WorkerKind, WorkerLimits, WorkerRequest},
};
use pilsner_runtime::worker::{WorkerError, WorkerProgram, run_worker};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    time::{Instant, timeout, timeout_at},
};

const NATIVE: &str = "pilsner:source-bytes";
const BUN: &str = "/usr/local/bin/bun";
const MAX_PATH: usize = 512;
const MAX_ROOTS: usize = 128;
const MAX_FILES: usize = 512;
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;
const MAX_SCRIPT_BYTES: usize = 512 * 1024;
const MAX_TREE_BYTES: usize = MAX_FILES * (MAX_PATH + 96);
const MAX_EVALUATION_SECONDS: u64 = 300;
const GIT_STEP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub(crate) struct Measurement {
    pub value: String,
    pub digest: String,
    pub candidate: String,
    pub sweep: Option<ExperimentSweepResult>,
}

pub(crate) async fn pin_baseline(cwd: &Path, requested: &str) -> Result<String> {
    ensure!(
        requested == "HEAD" || oid(requested),
        "experiment baseline must be HEAD or a full Git commit ID"
    );
    timeout(GIT_STEP_TIMEOUT, async {
        let repo = repo_root(cwd).await?;
        let commit = commit(&repo, requested).await?;
        ensure!(
            requested == "HEAD" || requested.eq_ignore_ascii_case(&commit),
            "experiment baseline must name a commit object"
        );
        Ok(commit)
    })
    .await
    .map_err(|_| anyhow::anyhow!("experiment baseline resolution timed out"))?
}

pub(crate) async fn evaluate(
    cwd: &Path,
    definition: &ExperimentDefinition,
    limit_seconds: u64,
) -> Result<Measurement> {
    evaluate_at(cwd, definition, limit_seconds, None).await
}

pub(crate) async fn evaluate_at(
    cwd: &Path,
    definition: &ExperimentDefinition,
    limit_seconds: u64,
    frozen_candidate: Option<&str>,
) -> Result<Measurement> {
    ensure!(
        limit_seconds > 0,
        "experiment evaluator has no time remaining"
    );
    let deadline = Instant::now() + Duration::from_secs(limit_seconds.min(MAX_EVALUATION_SECONDS));
    timeout_at(
        deadline,
        evaluate_snapshot(cwd, definition, deadline, frozen_candidate),
    )
    .await
    .map_err(|_| anyhow::anyhow!("experiment evaluator timed out"))?
}

async fn evaluate_snapshot(
    cwd: &Path,
    definition: &ExperimentDefinition,
    deadline: Instant,
    frozen_candidate: Option<&str>,
) -> Result<Measurement> {
    if definition.sweep.is_some() {
        definition.validate()?;
    }
    let cmd = definition.evaluator.command.as_str();
    ensure!(
        cmd.len() <= MAX_PATH + 8
            && definition.allowed_commands.len() <= MAX_ROOTS
            && definition.allowed_commands.iter().any(|item| item == cmd),
        "experiment evaluator command is not approved"
    );
    ensure!(
        !definition.evaluator.version.is_empty() && definition.evaluator.version.len() <= 256,
        "invalid experiment evaluator version"
    );
    let script = script_command(cmd)?;

    let allowed = &definition.allowed_paths;
    let selected: Vec<&str> = if allowed.is_empty() {
        vec!["README.md"]
    } else {
        ensure!(
            allowed.len() <= MAX_ROOTS,
            "too many experiment input paths"
        );
        allowed.iter().map(String::as_str).collect()
    };
    let protected = &definition.evaluator.protected_paths;
    ensure!(
        protected.len() <= MAX_ROOTS
            && selected.iter().all(|path| safe_path(path))
            && protected.iter().all(|path| safe_path(path)),
        "unsafe experiment input or protected path"
    );
    ensure!(
        selected
            .iter()
            .all(|a| protected.iter().all(|b| { !within(a, b) && !within(b, a) })),
        "experiment input and protected paths overlap"
    );
    if let Some((_, path)) = script {
        ensure!(
            protected.iter().any(|root| within(path, root)),
            "experiment evaluator script is not protected"
        );
    }
    ensure!(
        oid(&definition.baseline_commit),
        "experiment baseline is not pinned"
    );

    let root = repo_root(cwd).await?;
    let baseline = commit(&root, &definition.baseline_commit).await?;
    ensure!(
        definition.baseline_commit.eq_ignore_ascii_case(&baseline),
        "experiment baseline does not name a commit object"
    );
    let candidate = match frozen_candidate {
        Some(expected) => {
            ensure!(expected == baseline, "frozen evaluator candidate changed");
            baseline.clone()
        }
        None => commit(&root, "HEAD").await?,
    };
    for path in protected {
        let original = entry_at(&root, &baseline, path).await?;
        ensure!(
            matches!(original.mode.as_str(), "040000" | "100644" | "100755")
                && original == entry_at(&root, &candidate, path).await?,
            "experiment protected path changed or is not a regular file or directory"
        );
    }
    let script = if let Some((kind, path)) = script {
        let original = entry_at(&root, &baseline, path).await?;
        ensure!(
            original.is_file() && original == entry_at(&root, &candidate, path).await?,
            "experiment evaluator script changed or is not a regular file"
        );
        Some((kind, path, blob(&root, &original, MAX_SCRIPT_BYTES).await?))
    } else {
        None
    };

    let entries = selected_entries(&root, &candidate, &selected).await?;
    let mut inputs = Vec::with_capacity(entries.len());
    let mut bytes = 0;
    for (path, entry) in entries {
        let n = (MAX_SNAPSHOT_BYTES - bytes).min(MAX_FILE_BYTES);
        let data = blob(&root, &entry, n).await?;
        bytes += data.len();
        inputs.push(Input {
            path,
            mode: entry.mode,
            data,
        });
    }

    let mut hasher = Sha256::new();
    field(&mut hasher, b"pilsner:experiment-evaluator:v1");
    field(&mut hasher, cmd.as_bytes());
    field(&mut hasher, definition.evaluator.version.as_bytes());
    if let Some((_, path, data)) = &script {
        field(&mut hasher, path.as_bytes());
        field(&mut hasher, data);
    }
    field(&mut hasher, &(inputs.len() as u64).to_be_bytes());
    let recipe = Recipe {
        hasher,
        script,
        inputs,
        deadline,
    };

    let (trial, sweep) = match &definition.sweep {
        None => (recipe.measure(None).await?, None),
        Some(sweep) => {
            let index = recipe
                .inputs
                .iter()
                .position(|input| input.path == sweep.path)
                .ok_or_else(|| {
                    anyhow::anyhow!("experiment sweep path is not an approved input file")
                })?;
            let original = &recipe.inputs[index].data;
            let (before, after) = split_literal(original, &sweep.find)?;
            let limit = (MAX_SNAPSHOT_BYTES - (bytes - original.len())).min(MAX_FILE_BYTES);
            let fixed = before.len() + after.len();
            ensure!(
                sweep
                    .replacements
                    .iter()
                    .all(|value| value.len() <= limit - fixed),
                "experiment sweep replacement exceeds its byte budget"
            );

            let mut trials = Vec::with_capacity(sweep.replacements.len() + 1);
            trials.push(recipe.measure(None).await?);
            for replacement in &sweep.replacements {
                let mut data = Vec::with_capacity(fixed + replacement.len());
                data.extend_from_slice(before);
                data.extend_from_slice(replacement.as_bytes());
                data.extend_from_slice(after);
                trials.push(recipe.measure(Some((index, &data))).await?);
            }
            let result = ExperimentSweepResult::from_trials(definition, candidate.clone(), trials)?;
            let selected = &result.trials[result.selected];
            (
                ExperimentTrial {
                    value: selected.value.clone(),
                    digest: selected.digest.clone(),
                },
                Some(result),
            )
        }
    };
    Ok(Measurement {
        value: trial.value,
        digest: trial.digest,
        candidate,
        sweep,
    })
}

fn split_literal<'a>(data: &'a [u8], find: &str) -> Result<(&'a [u8], &'a [u8])> {
    ensure!(!find.is_empty(), "experiment sweep find text is empty");
    let source = std::str::from_utf8(data)
        .map_err(|_| anyhow::anyhow!("experiment sweep input is not UTF-8"))?;
    let start = source
        .find(find)
        .ok_or_else(|| anyhow::anyhow!("experiment sweep find text must occur exactly once"))?;
    // Start after the first character so overlapping occurrences count too.
    let next = start + find.chars().next().expect("nonempty find text").len_utf8();
    ensure!(
        !source[next..].contains(find),
        "experiment sweep find text must occur exactly once"
    );
    Ok((&data[..start], &data[start + find.len()..]))
}

struct Input {
    path: String,
    mode: String,
    data: Vec<u8>,
}

struct Recipe<'a> {
    hasher: Sha256,
    script: Option<(ScriptKind, &'a str, Vec<u8>)>,
    inputs: Vec<Input>,
    deadline: Instant,
}

impl Recipe<'_> {
    async fn measure(&self, replacement: Option<(usize, &[u8])>) -> Result<ExperimentTrial> {
        remaining_ms(self.deadline)?;
        let mut hasher = self.hasher.clone();
        // Each script trial gets a fresh snapshot of the committed inputs and evaluator.
        let snapshot = self
            .script
            .as_ref()
            .map(|_| {
                tempfile::Builder::new()
                    .prefix("pilsner-evaluator-")
                    .tempdir()
            })
            .transpose()?;
        let mut bytes = 0;
        for (index, input) in self.inputs.iter().enumerate() {
            remaining_ms(self.deadline)?;
            let data = match replacement {
                Some((target, data)) if target == index => data,
                _ => &input.data,
            };
            bytes += data.len();
            field(&mut hasher, input.path.as_bytes());
            field(&mut hasher, input.mode.as_bytes());
            field(&mut hasher, data);
            if let Some(snapshot) = &snapshot {
                write_snapshot(snapshot.path(), &input.path, data).await?;
            }
        }
        let value = if let (Some((kind, path, source)), Some(snapshot)) = (&self.script, &snapshot)
        {
            write_snapshot(snapshot.path(), path, source).await?;
            script_metric(*kind, snapshot.path(), path, self.deadline).await?
        } else {
            bytes.to_string()
        };
        field(&mut hasher, value.as_bytes());
        remaining_ms(self.deadline)?;
        Ok(ExperimentTrial {
            value,
            digest: base16ct::lower::encode_string(&hasher.finalize()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScriptKind {
    Python,
    Bun,
}

pub(crate) fn script_command(command: &str) -> Result<Option<(ScriptKind, &str)>> {
    let (kind, script) = if command == NATIVE {
        return Ok(None);
    } else if let Some(path) = command.strip_prefix("python3 ") {
        (ScriptKind::Python, path)
    } else if let Some(path) = command.strip_prefix(BUN_EVALUATOR_PREFIX) {
        (ScriptKind::Bun, path)
    } else {
        bail!("choose the built-in evaluator or one protected Python or Bun script");
    };
    let extension = match kind {
        ScriptKind::Python => script.ends_with(".py"),
        ScriptKind::Bun => script.ends_with(".js") || script.ends_with(".ts"),
    };
    ensure!(
        extension && safe_path(script) && !script.contains(' '),
        "invalid experiment evaluator script path"
    );
    Ok(Some((kind, script)))
}

pub(crate) fn bun_available() -> bool {
    #[cfg(all(
        target_os = "linux",
        target_endian = "little",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    {
        use std::os::unix::fs::MetadataExt;

        // Only system installations are eligible. Do not resolve workspace or PATH
        // binaries, or follow symlinks into an owner-writable install location.
        fn trusted_executable(path: &Path) -> bool {
            let trusted = |path: &Path| {
                path.symlink_metadata()
                    .ok()
                    .filter(|info| info.uid() == 0 && info.mode() & 0o022 == 0)
            };
            trusted(path).is_some_and(|info| info.is_file() && info.mode() & 0o111 != 0)
                && path
                    .ancestors()
                    .skip(1)
                    .all(|parent| trusted(parent).is_some_and(|info| info.is_dir()))
        }
        trusted_executable(Path::new(BUN)) && trusted_executable(Path::new("/usr/bin/bwrap"))
    }
    #[cfg(not(all(
        target_os = "linux",
        target_endian = "little",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    false
}

fn remaining_ms(deadline: Instant) -> Result<u64> {
    let ms = deadline
        .saturating_duration_since(Instant::now())
        .as_millis() as u64;
    ensure!(ms > 0, "experiment evaluator timed out");
    Ok(ms)
}

fn field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn within(path: &str, root: &str) -> bool {
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn safe_path(path: &str) -> bool {
    path.len() <= MAX_PATH
        && path.split('/').count() <= 24
        && path.split('/').all(|part| {
            !part.is_empty()
                && part.len() <= 255
                && !part.starts_with('-')
                && !part.ends_with(['.', ' '])
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._- ".contains(&c))
                && !sensitive_component(part)
        })
}

fn sensitive_component(part: &str) -> bool {
    let name = part.to_ascii_lowercase();
    let stem = name.split('.').next().unwrap_or_default();
    matches!(
        name.as_str(),
        ".git"
            | ".ssh"
            | ".gnupg"
            | ".aws"
            | ".azure"
            | ".kube"
            | ".docker"
            | ".npmrc"
            | ".pypirc"
            | ".netrc"
            | ".git-credentials"
            | ".envrc"
            | "credentials"
            | "secrets"
            | "secret"
            | "id_rsa"
            | "id_ed25519"
            | "id_ecdsa"
            | "id_dsa"
    ) || matches!(
        stem,
        "credential" | "credentials" | "secret" | "secrets" | "token" | "tokens"
    ) || name.starts_with(".env")
        || ["pem", "key", "p12", "pfx", "jks", "keystore"]
            .iter()
            .any(|ext| {
                name.rsplit_once('.')
                    .is_some_and(|(_, suffix)| suffix == *ext)
            })
}

async fn repo_root(cwd: &Path) -> Result<std::path::PathBuf> {
    let root = tokio::fs::canonicalize(cwd).await?;
    let git_metadata = tokio::fs::symlink_metadata(root.join(".git")).await?;
    ensure!(
        git_metadata.is_dir() || git_metadata.is_file(),
        "experiment evaluator requires a Git checkout root"
    );
    let objects = git(
        &root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ],
        4096,
    )
    .await?;
    let text = std::str::from_utf8(&objects)?.trim_end_matches('\n');
    let objects = Path::new(text);
    ensure!(
        objects.is_absolute() && tokio::fs::canonicalize(objects).await? == objects,
        "experiment checkout requires a regular Git object directory"
    );
    for item in ["info/alternates", "info/http-alternates"] {
        match tokio::fs::symlink_metadata(objects.join(item)).await {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => bail!("experiment checkout must not use alternate Git object stores"),
        }
    }
    Ok(root)
}

async fn commit(cwd: &Path, revision: &str) -> Result<String> {
    let raw = git(
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
        65,
    )
    .await?;
    let value = std::str::from_utf8(&raw)?.trim_end_matches('\n');
    ensure!(oid(value), "Git returned an invalid experiment commit ID");
    Ok(value.to_owned())
}

#[derive(Debug, PartialEq, Eq)]
struct Entry {
    mode: String,
    object: String,
}

impl Entry {
    fn is_file(&self) -> bool {
        matches!(self.mode.as_str(), "100644" | "100755")
    }
}

fn tree_entries(raw: &[u8]) -> Result<impl Iterator<Item = Result<(&str, Entry)>>> {
    ensure!(
        raw.is_empty() || raw.last() == Some(&0),
        "invalid Git experiment tree"
    );
    Ok(raw.split_inclusive(|b| *b == 0).map(|record| {
        let record = &record[..record.len() - 1];
        let line = std::str::from_utf8(record)?;
        let (meta, path) = line
            .split_once('\t')
            .ok_or_else(|| anyhow::anyhow!("invalid Git experiment tree entry"))?;
        let mut words = meta.split(' ');
        let (Some(mode), Some(kind), Some(object), None) =
            (words.next(), words.next(), words.next(), words.next())
        else {
            bail!("invalid Git experiment tree entry");
        };
        ensure!(oid(object), "invalid Git experiment tree object");
        ensure!(
            matches!(
                (mode, kind),
                ("040000", "tree")
                    | ("100644" | "100755" | "120000", "blob")
                    | ("160000", "commit")
            ),
            "unsupported Git experiment tree entry"
        );
        Ok((
            path,
            Entry {
                mode: mode.to_owned(),
                object: object.to_owned(),
            },
        ))
    }))
}

async fn entry_at(cwd: &Path, commit: &str, path: &str) -> Result<Entry> {
    let raw = git(
        cwd,
        &["ls-tree", "-z", "--full-tree", commit, "--", path],
        MAX_PATH + 96,
    )
    .await?;
    let mut entries = tree_entries(&raw)?;
    let Some(entry) = entries.next() else {
        bail!("experiment path is missing from the committed tree")
    };
    let (actual, entry) = entry?;
    ensure!(
        actual == path && entries.next().is_none(),
        "inexact Git experiment path"
    );
    Ok(entry)
}

async fn selected_entries(
    cwd: &Path,
    candidate: &str,
    selected: &[&str],
) -> Result<BTreeMap<String, Entry>> {
    let mut entries = BTreeMap::new();
    for root in selected {
        let entry = entry_at(cwd, candidate, root).await?;
        if entry.mode == "040000" {
            let raw = git(
                cwd,
                &["ls-tree", "-r", "-t", "-z", &entry.object],
                MAX_TREE_BYTES,
            )
            .await?;
            for (count, record) in tree_entries(&raw)?.enumerate() {
                ensure!(
                    count < MAX_FILES,
                    "experiment input directory has too many entries"
                );
                let (relative, item) = record?;
                let path = format!("{root}/{relative}");
                ensure!(
                    safe_path(&path),
                    "unsafe path in experiment input directory"
                );
                if item.mode != "040000" {
                    ensure!(item.is_file(), "experiment inputs must be regular files");
                    entries.insert(path, item);
                }
                ensure!(
                    entries.len() <= MAX_FILES,
                    "too many experiment input files"
                );
            }
        } else {
            ensure!(entry.is_file(), "experiment inputs must be regular files");
            entries.insert((*root).to_owned(), entry);
            ensure!(
                entries.len() <= MAX_FILES,
                "too many experiment input files"
            );
        }
    }
    Ok(entries)
}

async fn blob(cwd: &Path, entry: &Entry, limit: usize) -> Result<Vec<u8>> {
    let raw = git(cwd, &["cat-file", "-s", &entry.object], 32).await?;
    let size = std::str::from_utf8(&raw)?
        .trim_end_matches('\n')
        .parse::<usize>()?;
    ensure!(size <= limit, "experiment Git blob exceeds its byte budget");
    let data = git(cwd, &["cat-file", "blob", &entry.object], size).await?;
    ensure!(data.len() == size, "experiment Git blob size changed");
    Ok(data)
}

async fn git(cwd: &Path, args: &[&str], limit: usize) -> Result<Vec<u8>> {
    let mut child = Command::new("/usr/bin/git")
        .current_dir(cwd)
        .env_clear()
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "--no-pager",
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped Git stdout");
    let result = timeout(GIT_STEP_TIMEOUT, async {
        let mut data = Vec::new();
        (&mut stdout)
            .take((limit + 1) as u64)
            .read_to_end(&mut data)
            .await?;
        ensure!(data.len() <= limit, "experiment Git output bound exceeded");
        ensure!(
            child.wait().await?.success(),
            "experiment Git object is unavailable"
        );
        Ok(data)
    })
    .await;
    match result {
        Ok(Ok(data)) => Ok(data),
        failed => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            failed.map_err(|_| anyhow::anyhow!("experiment Git operation timed out"))?
        }
    }
}

async fn write_snapshot(root: &Path, path: &str, data: &[u8]) -> Result<()> {
    let target = root.join(path);
    tokio::fs::create_dir_all(target.parent().expect("snapshot file has a parent")).await?;
    tokio::fs::write(target, data).await?;
    Ok(())
}

fn python_program() -> Result<WorkerProgram> {
    let executable = Path::new("/usr/bin/python3");
    let canonical = executable.canonicalize()?;
    let library = Path::new("/usr/lib").join(
        canonical
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("experiment Python standard library is unavailable"))?,
    );
    Ok(WorkerProgram::new(WorkerKind::Python, executable)?
        .with_runtime_mount(&library, &library)?)
}

async fn script_metric(
    kind: ScriptKind,
    snapshot: &Path,
    script: &str,
    deadline: Instant,
) -> Result<String> {
    let (name, kind, program, command, mut args) = match kind {
        ScriptKind::Python => (
            "Python",
            WorkerKind::Python,
            python_program()?,
            "/usr/bin/python3",
            vec!["-I", "-B", "-S"],
        ),
        ScriptKind::Bun => {
            ensure!(bun_available(), "experiment Bun sandbox is unavailable");
            (
                "Bun",
                WorkerKind::Bun,
                WorkerProgram::new(WorkerKind::Bun, BUN)?,
                BUN,
                vec![
                    "run",
                    "--config=/dev/null",
                    "--tsconfig-override=/dev/null",
                    "--no-install",
                    "--no-env-file",
                ],
            )
        }
    };
    let path = format!("/workspace/{script}");
    args.push(&path);
    let request = WorkerRequest {
        id: "experiment-evaluator".into(),
        workspace_id: "experiment-snapshot".into(),
        kind,
        command: command.into(),
        args: args.into_iter().map(str::to_owned).collect(),
        environment_keys: vec![],
        limits: WorkerLimits {
            wall_clock_ms: remaining_ms(deadline)?,
            output_bytes: 4096,
            artifact_bytes: 1,
            process_count: 1,
            network: false,
        },
    };
    let result = match run_worker(&program, request, snapshot).await {
        Ok(result) => result,
        Err(WorkerError::Sandbox(_)) => bail!("experiment {name} sandbox is unavailable"),
        Err(WorkerError::OutputLimit) => bail!("experiment evaluator exceeded its output limit"),
        Err(_) => bail!("experiment {name} worker failed"),
    };
    ensure!(
        result.status != "timed_out",
        "experiment evaluator timed out"
    );
    ensure!(
        result.status == "completed",
        "experiment {name} script failed"
    );
    metric_value(&result.stdout)
}

fn metric_value(stdout: &str) -> Result<String> {
    let number = serde_json::from_str::<serde_json::Number>(stdout)
        .ok()
        .filter(|number| number.as_f64().is_some_and(f64::is_finite))
        .ok_or_else(|| anyhow::anyhow!("experiment evaluator must print one finite JSON number"))?;
    Ok(number.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pilsner_domain::experiment::{
        ExperimentBudget, ExperimentEvaluator, ExperimentHostTarget, ExperimentMetricDirection,
        ExperimentSweep,
    };

    #[test]
    fn bun_command_accepts_only_one_relative_javascript_or_typescript_file() {
        for path in ["checks/measure.js", "checks/measure.ts"] {
            assert_eq!(
                script_command(&format!("bun {path}")).unwrap(),
                Some((ScriptKind::Bun, path))
            );
        }
        for command in [
            "bun",
            "bun run check.ts",
            "bun /check.ts",
            "bun ../check.ts",
            "bun check.py",
            "bun --eval",
            "bun dir/-check.js",
            "bun check.ts --flag",
            "/usr/local/bin/bun check.ts",
        ] {
            assert!(script_command(command).is_err(), "{command}");
        }
    }

    #[test]
    fn metric_requires_one_finite_json_number() {
        assert_eq!(metric_value("  2.5\n").unwrap(), "2.5");
        assert_eq!(metric_value("-2e4").unwrap(), "-20000.0");
        for invalid in [
            "NaN", "Infinity", "1e999", "1 2", "\"2\"", "true", "[1]", "log: 2",
        ] {
            assert!(metric_value(invalid).is_err(), "{invalid}");
        }
    }

    struct Fixture(tempfile::TempDir);

    impl Fixture {
        fn new() -> Self {
            let repo = Self(tempfile::tempdir().unwrap());
            repo.git(&["init", "-q"]);
            repo.git(&["config", "user.email", "experiment@invalid.test"]);
            repo.git(&["config", "user.name", "Experiment Fixture"]);
            repo.write("README.md", b"readme");
            repo.write("data/one.txt", b"one");
            repo.write("data/two.txt", b"four");
            repo.write("ignored.txt", b"ignored");
            repo.write("evaluator/main.py", b"print(7)\n");
            repo.commit();
            repo
        }

        fn root(&self) -> &Path {
            self.0.path()
        }

        fn write(&self, path: &str, contents: &[u8]) {
            let path = self.root().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }

        fn git(&self, args: &[&str]) {
            let status = std::process::Command::new("/usr/bin/git")
                .current_dir(self.root())
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success());
        }

        fn commit(&self) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-qm", "fixture"]);
        }

        async fn definition(&self, command: &str) -> ExperimentDefinition {
            ExperimentDefinition {
                id: "test".into(),
                workspace_id: "workspace".into(),
                owner_id: "owner".into(),
                title: "Source bytes".into(),
                objective: "Read committed content".into(),
                hypothesis: String::new(),
                baseline_commit: pin_baseline(self.root(), "HEAD").await.unwrap(),
                target_host_id: None,
                topology: ExperimentHostTarget::Local,
                allowed_paths: vec![],
                allowed_commands: vec![command.into()],
                provider_allowlist: vec![],
                budget: ExperimentBudget::default(),
                evaluator: ExperimentEvaluator {
                    command: command.into(),
                    metric_name: "metric".into(),
                    direction: ExperimentMetricDirection::LowerIsBetter,
                    target_value: None,
                    tolerance: None,
                    version: "1".into(),
                    protected_paths: vec![],
                },
                sweep: None,
                created_at: String::new(),
                updated_at: String::new(),
            }
        }
    }

    #[tokio::test]
    async fn frozen_native_evaluation_uses_the_baseline_instead_of_a_moved_head() {
        let repo = Fixture::new();
        let mut definition = repo.definition(NATIVE).await;
        definition.allowed_paths = vec!["data".into()];
        repo.write("data/one.txt", b"longer replacement");
        repo.commit();

        let current = evaluate(repo.root(), &definition, 10).await.unwrap();
        assert_ne!(current.candidate, definition.baseline_commit);
        let frozen = evaluate_at(
            repo.root(),
            &definition,
            10,
            Some(&definition.baseline_commit),
        )
        .await
        .unwrap();
        assert_eq!(frozen.candidate, definition.baseline_commit);
        assert_eq!(frozen.value, "7");
        assert_ne!(current.value, frozen.value);
    }

    fn add_sweep(
        definition: &mut ExperimentDefinition,
        path: &str,
        find: &str,
        replacements: &[&str],
    ) {
        definition.target_host_id = Some("local-host".into());
        definition.budget.provider_budget_cents = 0;
        definition.allowed_paths.push(path.into());
        definition.sweep = Some(ExperimentSweep {
            path: path.into(),
            find: find.into(),
            replacements: replacements.iter().map(|value| (*value).into()).collect(),
        });
    }

    #[tokio::test]
    async fn built_in_uses_only_committed_inputs_and_hashes_contents() {
        let repo = Fixture::new();
        let mut definition = repo.definition(NATIVE).await;
        let first = evaluate(repo.root(), &definition, 10).await.unwrap();
        assert_eq!(first.value, "6");
        assert!(first.sweep.is_none());
        assert_eq!(first.candidate, definition.baseline_commit);
        assert_eq!(
            pin_baseline(repo.root(), &first.candidate).await.unwrap(),
            first.candidate
        );
        assert!(
            pin_baseline(repo.root(), &first.candidate[..7])
                .await
                .is_err()
        );

        definition.allowed_paths = vec!["data".into(), "data/one.txt".into()];
        let m = evaluate(repo.root(), &definition, 10).await.unwrap();
        assert_eq!(m.value, "7");
        repo.write("data/one.txt", b"two");
        let dirty = evaluate(repo.root(), &definition, 10).await.unwrap();
        assert_eq!(dirty.digest, m.digest);
        repo.commit();
        let committed = evaluate(repo.root(), &definition, 10).await.unwrap();
        assert_eq!(committed.value, "7");
        assert_ne!(committed.candidate, m.candidate);
        assert_ne!(committed.digest, m.digest);

        repo.write("ignored.txt", b"unrelated");
        repo.commit();
        let unrelated = evaluate(repo.root(), &definition, 10).await.unwrap();
        assert_ne!(unrelated.candidate, committed.candidate);
        assert_eq!(unrelated.digest, committed.digest);
    }

    #[tokio::test]
    async fn sweep_uses_independent_committed_inputs_and_preserves_the_checkout() {
        let repo = Fixture::new();
        let mut definition = repo.definition(NATIVE).await;
        definition.allowed_paths = vec!["data/two.txt".into()];
        add_sweep(
            &mut definition,
            "data/one.txt",
            "one",
            &["oneone", "o", "single"],
        );
        let mut control = definition.clone();
        control.sweep = None;
        let original = evaluate(repo.root(), &control, 10).await.unwrap();
        repo.write("data/one.txt", b"dirty");

        let result = evaluate(repo.root(), &definition, 10).await.unwrap();
        let sweep = result.sweep.unwrap();
        assert_eq!(sweep.selected, 2);
        assert_eq!(sweep.source_commit, original.candidate);
        assert_eq!(result.candidate, original.candidate);
        assert_eq!(sweep.trials[0].digest, original.digest);
        assert_eq!(
            sweep
                .trials
                .iter()
                .map(|trial| trial.value.as_str())
                .collect::<Vec<_>>(),
            ["7", "10", "5", "10"],
        );
        assert_eq!(result.value, "5");
        assert_eq!(result.digest, sweep.trials[2].digest);
        assert_ne!(sweep.trials[1].digest, sweep.trials[3].digest);
        assert_eq!(
            std::fs::read(repo.root().join("data/one.txt")).unwrap(),
            b"dirty",
        );
        let head = git(repo.root(), &["status", "--porcelain"], 128)
            .await
            .unwrap();
        assert_eq!(head, b" M data/one.txt\n");

        repo.write("data/one.txt", b"o");
        repo.commit();
        let equivalent = evaluate(repo.root(), &control, 10).await.unwrap();
        assert_eq!(result.digest, equivalent.digest);
    }

    #[test]
    fn sweep_requires_an_exactly_once_utf8_literal() {
        for (source, find) in [
            (b"abc".as_slice(), ""),
            (b"abc", "missing"),
            (b"aaaa", "aaa"),
            (b"ab\nabc", "ab"),
            (b"\xffa", "a"),
            ("x\u{00e9}\u{00e9}\u{00e9}x".as_bytes(), "\u{00e9}\u{00e9}"),
        ] {
            assert!(split_literal(source, find).is_err(), "{source:?}, {find:?}");
        }
        assert_eq!(
            split_literal("x\u{00e9}yx".as_bytes(), "\u{00e9}").unwrap(),
            (b"x".as_slice(), b"yx".as_slice()),
        );
    }

    #[tokio::test]
    async fn sweep_refuses_an_unapproved_directory_or_too_many_trials() {
        let repo = Fixture::new();
        let mut definition = repo.definition(NATIVE).await;
        add_sweep(&mut definition, "data", "one", &["other"]);
        assert!(
            evaluate(repo.root(), &definition, 10)
                .await
                .unwrap_err()
                .to_string()
                .contains("not an approved input file")
        );
        let sweep = definition.sweep.as_mut().unwrap();
        sweep.path = "data/one.txt".into();
        sweep.replacements = (0..13).map(|i| i.to_string()).collect();
        definition.allowed_paths = vec![sweep.path.clone()];
        assert!(
            evaluate(repo.root(), &definition, 10)
                .await
                .unwrap_err()
                .to_string()
                .contains("1 to 12")
        );
    }

    #[tokio::test]
    async fn sweep_refuses_replacement_over_the_file_byte_budget() {
        let repo = Fixture::new();
        let mut data = vec![b'a'; MAX_FILE_BYTES];
        data[0] = b'x';
        repo.write("data/one.txt", &data);
        repo.commit();
        let mut definition = repo.definition(NATIVE).await;
        add_sweep(&mut definition, "data/one.txt", "x", &["xx"]);
        assert!(
            evaluate(repo.root(), &definition, 10)
                .await
                .unwrap_err()
                .to_string()
                .contains("replacement exceeds its byte budget")
        );
    }

    #[tokio::test]
    async fn rejects_unsafe_paths_and_unapproved_commands() {
        let repo = Fixture::new();
        let mut definition = repo.definition(NATIVE).await;
        repo.write("data/.env.local", b"placeholder");
        repo.commit();
        for path in [
            "../README.md",
            "data/.env.local",
            "data",
            ":/README.md",
            ".git/config",
        ] {
            definition.allowed_paths = vec![path.into()];
            assert!(
                evaluate(repo.root(), &definition, 10).await.is_err(),
                "{path}"
            );
        }
        definition.allowed_paths.clear();
        definition.allowed_commands.clear();
        assert!(evaluate(repo.root(), &definition, 10).await.is_err());
        definition.evaluator.command = "python3 evaluator/main.py -c print(7)".into();
        definition
            .allowed_commands
            .push(definition.evaluator.command.clone());
        assert!(evaluate(repo.root(), &definition, 10).await.is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_git_symlinks_and_alternate_object_stores() {
        let repo = Fixture::new();
        let mut definition = repo.definition(NATIVE).await;
        std::os::unix::fs::symlink("../README.md", repo.root().join("data/link.txt")).unwrap();
        repo.commit();
        for path in ["data/link.txt", "data"] {
            definition.allowed_paths = vec![path.into()];
            assert!(
                evaluate(repo.root(), &definition, 10).await.is_err(),
                "{path}"
            );
        }
        repo.write(".git/objects/info/alternates", b"\n");
        assert!(pin_baseline(repo.root(), "HEAD").await.is_err());
    }

    #[tokio::test]
    async fn rejects_committed_protected_path_changes_before_python_runs() {
        let repo = Fixture::new();
        let mut definition = repo.definition("python3 evaluator/main.py").await;
        assert!(
            evaluate(repo.root(), &definition, 10)
                .await
                .unwrap_err()
                .to_string()
                .contains("script is not protected")
        );
        definition.evaluator.protected_paths = vec!["evaluator".into()];
        definition.allowed_paths = vec!["evaluator/main.py".into()];
        assert!(
            evaluate(repo.root(), &definition, 10)
                .await
                .unwrap_err()
                .to_string()
                .contains("paths overlap")
        );
        definition.allowed_paths.clear();
        repo.write("evaluator/main.py", b"print(9)\n");
        repo.commit();
        assert!(
            evaluate(repo.root(), &definition, 10)
                .await
                .unwrap_err()
                .to_string()
                .contains("protected path changed")
        );
    }

    #[tokio::test]
    async fn bun_rejects_unprotected_and_modified_committed_scripts() {
        let repo = Fixture::new();
        repo.write("evaluator/main.ts", b"console.log(7);\n");
        repo.commit();
        let mut definition = repo.definition("bun evaluator/main.ts").await;
        assert!(
            evaluate(repo.root(), &definition, 10)
                .await
                .unwrap_err()
                .to_string()
                .contains("script is not protected")
        );
        definition.evaluator.protected_paths = vec!["evaluator/main.ts".into()];
        repo.write("evaluator/main.ts", b"console.log(9);\n");
        repo.commit();
        assert!(
            evaluate(repo.root(), &definition, 10)
                .await
                .unwrap_err()
                .to_string()
                .contains("protected path changed")
        );
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[tokio::test]
    #[ignore = "requires the pinned root-installed Bun binary and functional Linux worker sandbox"]
    async fn bun_sandbox_measures_js_and_ts_and_enforces_limits() {
        assert!(bun_available(), "trusted Bun and bubblewrap are required");
        let repo = Fixture::new();
        let ts = r#"import { readdirSync, writeFileSync } from "node:fs";
const check = (ok: boolean) => { if (!ok) throw new Error("fixture failure"); };
check(readdirSync("/workspace").sort().join(",") === "bunfig.toml,data,evaluator,tsconfig.json");
check(readdirSync("/workspace/evaluator").join(",") === "main.ts");
check(!Bun.env.PILSNER_REQUIRE_WORKER_SANDBOX);
check(!await Bun.file("/etc/passwd").exists());
let blocked = 0;
try { writeFileSync("data/cannot-write", "x"); } catch { blocked++; }
try { Bun.listen({ hostname: "127.0.0.1", port: 0, socket: {} }).stop(); } catch { blocked++; }
try { Bun.spawnSync(["/runtime/worker", "--version"]); } catch { blocked++; }
check(blocked === 3);
const value: string = await Bun.file("data/one.txt").text();
console.log(value === "one" ? 2.5 : 1);
"#;
        repo.write("evaluator/main.ts", ts.as_bytes());
        repo.write("evaluator/main.js", b"console.log(8);\n");
        repo.write("bunfig.toml", b"preload = [\"./data/preload.js\"]\n");
        repo.write("data/preload.js", b"throw new Error('must not preload');\n");
        repo.write("tsconfig.json", b"{\"extends\": \"./data/absent.json\"}\n");
        repo.commit();
        let mut definition = repo.definition("bun evaluator/main.ts").await;
        definition.evaluator.protected_paths = vec!["evaluator/main.ts".into()];
        definition.allowed_paths =
            vec!["data".into(), "bunfig.toml".into(), "tsconfig.json".into()];
        repo.write("evaluator/main.ts", b"throw new Error('dirty script');\n");
        repo.write("data/one.txt", b"dirty input");
        let baseline = evaluate(repo.root(), &definition, 15).await.unwrap();
        assert_eq!(baseline.value, "2.5");
        definition.allowed_paths.push("data/one.txt".into());
        add_sweep(&mut definition, "data/one.txt", "one", &["two"]);
        let measured = evaluate(repo.root(), &definition, 15).await.unwrap();
        assert_eq!(measured.value, "1");
        let sweep = measured.sweep.unwrap();
        assert_eq!(sweep.selected, 1);
        assert_eq!(sweep.trials[0].digest, baseline.digest);
        assert_ne!(sweep.trials[0].digest, sweep.trials[1].digest);

        let mut js = repo.definition("bun evaluator/main.js").await;
        js.evaluator.protected_paths = vec!["evaluator/main.js".into()];
        assert_eq!(evaluate(repo.root(), &js, 10).await.unwrap().value, "8");
        for (source, seconds, expected) in [
            (
                "console.log('private text'); console.log(2);",
                10,
                "one finite JSON number",
            ),
            ("console.log(Infinity);", 10, "one finite JSON number"),
            ("console.log('x'.repeat(5000));", 10, "output limit"),
            ("await Bun.sleep(5000); console.log(2);", 1, "timed out"),
        ] {
            repo.write("evaluator/main.js", source.as_bytes());
            repo.commit();
            js.baseline_commit = pin_baseline(repo.root(), "HEAD").await.unwrap();
            let error = evaluate(repo.root(), &js, seconds)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(expected) && !error.contains("private text"),
                "{error}"
            );
        }
    }

    #[cfg(all(
        target_os = "linux",
        target_endian = "little",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[tokio::test]
    async fn python_sees_only_the_selected_snapshot_and_accepts_one_number() {
        let repo = Fixture::new();
        repo.write(
            "evaluator/main.py",
            br#"from pathlib import Path
assert sorted(p.name for p in Path.cwd().iterdir()) == ['data', 'evaluator']
assert sorted(p.name for p in Path('evaluator').iterdir()) == ['main.py']
value = Path('data/one.txt').read_text()
assert value in {'one', 'small', 'large'}
try:
    Path('data/cannot-write').write_text('x')
except OSError:
    print({'one': 2.5, 'small': 3, 'large': 1}[value])
else:
    raise AssertionError('workspace must be read-only')
"#,
        );
        repo.write("evaluator/not-exposed.txt", b"hidden");
        repo.commit();
        let mut definition = repo.definition("python3 evaluator/main.py").await;
        definition.evaluator.protected_paths = vec!["evaluator".into()];
        definition.allowed_paths = vec!["data".into()];
        repo.write(
            "evaluator/main.py",
            b"raise AssertionError('dirty evaluator')\n",
        );
        repo.write("data/one.txt", b"dirty input");
        match evaluate(repo.root(), &definition, 15).await {
            Ok(result) => assert_eq!(result.value, "2.5"),
            Err(error)
                if error.to_string() == "experiment Python sandbox is unavailable"
                    && std::env::var_os("PILSNER_REQUIRE_WORKER_SANDBOX").is_none() =>
            {
                eprintln!("sandbox unavailable; Python fixture did not run");
                return;
            }
            Err(error) => panic!("{error}"),
        }
        let mut sweep_definition = definition.clone();
        add_sweep(
            &mut sweep_definition,
            "data/one.txt",
            "one",
            &["small", "large"],
        );
        let swept = evaluate(repo.root(), &sweep_definition, 15).await.unwrap();
        assert_eq!(swept.value, "1");
        let sweep = swept.sweep.unwrap();
        assert_eq!(sweep.selected, 2);
        assert_eq!(sweep.trials.len(), 3);
        sweep_definition
            .sweep
            .as_mut()
            .unwrap()
            .replacements
            .push("invalid".into());
        assert!(
            evaluate(repo.root(), &sweep_definition, 15)
                .await
                .unwrap_err()
                .to_string()
                .contains("script failed")
        );
        // The previous dirty input must not enter the new timeout baseline.
        repo.write("data/one.txt", b"one");
        repo.write(
            "evaluator/main.py",
            b"from time import sleep\nsleep(0.4)\nprint(2)\n",
        );
        repo.commit();
        sweep_definition.baseline_commit = pin_baseline(repo.root(), "HEAD").await.unwrap();
        sweep_definition.sweep.as_mut().unwrap().replacements.pop();
        let error = evaluate(repo.root(), &sweep_definition, 1)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        for source in [
            b"print('fixture private text'); print(2)\n".as_slice(),
            b"print('1e999')\n",
            b"print('1 2')\n",
            b"raise ValueError('fixture private text')\n",
        ] {
            repo.write("evaluator/main.py", source);
            repo.commit();
            definition.baseline_commit = pin_baseline(repo.root(), "HEAD").await.unwrap();
            let error = evaluate(repo.root(), &definition, 15)
                .await
                .unwrap_err()
                .to_string();
            assert!(!error.contains("fixture private text"));
            assert!(error.contains("one finite JSON number") || error.contains("script failed"));
        }
    }
}
