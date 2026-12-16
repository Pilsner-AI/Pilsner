use anyhow::{Context, Result, bail, ensure};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use pilsner_hub_bundle::{MAX_PARTIALS, includes};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const PASEO: &str = ".paseo";
const TRIGGERS: &str = ".paseo/triggers";
const WORKFLOWS: &str = ".paseo/workflows";
const HUB: &str = ".paseo/hub.yml";
const MAX_ENTRIES: usize = 128;
const MAX_WORKFLOWS: usize = 32;
const MAX_FILE: usize = 128 * 1024;
const MAX_REQUEST: usize = 256 * 1024;
const MAX_TRIGGER_BATCH: usize = 4 * 1024 * 1024;

pub(super) enum Deployment {
    Triggers(Vec<Trigger>),
    Project { body: Value, workflows: usize },
}

pub(super) struct Trigger {
    pub path: String,
    pub yaml: String,
}

pub(super) fn discover(cwd: &Path, project: Option<&str>) -> Result<Deployment> {
    if let Some(slug) = project {
        ensure!(
            server_slug(slug)
                && slug.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric())),
            "Use a project slug such as my-project."
        );
    }
    let root = open_root(cwd)?;
    let paseo = root.open_dir_nofollow(PASEO).context(
        "Cannot open the .paseo directory without following links. Run from the project root.",
    )?;
    match project {
        Some(slug) => project_bundle(&paseo, slug),
        None => trigger_files(&paseo),
    }
}

fn open_root(cwd: &Path) -> Result<Dir> {
    let path = std::path::absolute(cwd).context("Cannot resolve the project directory")?;
    let mut anchor = PathBuf::new();
    let mut dir: Option<Dir> = None;
    for component in path.components().take(257).enumerate() {
        let (depth, component) = component;
        ensure!(depth < 256, "Project directory path is too deep");
        match component {
            Component::Prefix(_) | Component::RootDir if dir.is_none() => anchor.push(component),
            Component::Normal(name) => {
                let parent = match dir.take() {
                    Some(dir) => dir,
                    None => Dir::open_ambient_dir(&anchor, ambient_authority())
                        .context("Cannot open the project root")?,
                };
                dir = Some(
                    parent
                        .open_dir_nofollow(name)
                        .context("Cannot open the project directory without following links")?,
                );
            }
            Component::CurDir => (),
            _ => bail!("Use a project directory without parent path components"),
        }
    }
    match dir {
        Some(dir) => Ok(dir),
        None => Dir::open_ambient_dir(anchor, ambient_authority())
            .context("Cannot open the project root"),
    }
}

pub(super) fn check_starter(cwd: &Path, name: &str, yaml: &str) -> Result<()> {
    ensure!(server_slug(name), "Invalid starter trigger name");
    let dir = open_root(cwd)?
        .open_dir_nofollow(PASEO)?
        .open_dir_nofollow("triggers")?;
    let file = format!("{name}.yml");
    ensure!(
        read(&dir, &file, &file, MAX_FILE)? == yaml,
        "The trigger changed after validation; review it before deployment"
    );
    Ok(())
}

fn trigger_files(paseo: &Dir) -> Result<Deployment> {
    let dir = match paseo.open_dir_nofollow("triggers") {
        Ok(dir) => dir,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if exists(paseo, "hub.yml")? {
                bail!(
                    "This directory contains a legacy .paseo/hub.yml bundle. Pass --project <slug> to deploy it."
                );
            }
            bail!("{TRIGGERS} does not exist. Run from the project root.");
        }
        Err(_) => bail!("{TRIGGERS} must be a directory and must not use a symlink."),
    };
    let mut triggers = Vec::new();
    let mut total = 0;
    for name in entries(&dir, TRIGGERS, false)? {
        let path = format!("{TRIGGERS}/{name}");
        let yaml = read(&dir, &name, &path, MAX_REQUEST)?;
        total += yaml.len();
        ensure!(
            total <= MAX_TRIGGER_BATCH,
            "Trigger files exceed the deployment size limit"
        );
        ensure!(
            serde_json::to_vec(&json!({"yaml": &yaml}))?.len() <= MAX_REQUEST,
            "{path} exceeds the Hub request size limit"
        );
        triggers.push(Trigger { path, yaml });
    }
    Ok(Deployment::Triggers(triggers))
}

fn project_bundle(paseo: &Dir, slug: &str) -> Result<Deployment> {
    ensure!(
        !exists(paseo, "hub.toml")?,
        ".paseo/hub.toml is unsupported. Use {HUB}."
    );
    let dir = paseo
        .open_dir_nofollow("workflows")
        .context("Cannot open .paseo/workflows without following links")?;
    let workflows = entries(&dir, WORKFLOWS, true)?;
    ensure!(
        workflows.len() <= MAX_WORKFLOWS,
        "Hub project deploy supports up to 32 direct-child .yml workflows."
    );
    ensure!(
        workflows
            .iter()
            .all(|name| name.strip_suffix(".yml").is_some_and(server_slug)),
        "Use Hub-compatible slugs for workflow filenames."
    );
    let hub = read(paseo, "hub.yml", HUB, MAX_FILE)?;
    let mut remaining = MAX_REQUEST - hub.len();
    let mut documents = Vec::with_capacity(workflows.len());
    for name in &workflows {
        let path = format!("{WORKFLOWS}/{name}");
        let content = read(&dir, name, &path, remaining.min(MAX_FILE))?;
        remaining -= content.len();
        documents.push((path, content));
    }

    let mut files = Vec::with_capacity(workflows.len() + 1);
    files.push(json!({"path":HUB,"content":hub}));
    let mut partials = BTreeSet::new();
    for (path, content) in documents {
        for partial in includes(&content)
            .map_err(|_| anyhow::anyhow!("Invalid workflow prompt includes in {path}"))?
        {
            partials.insert(partial);
            ensure!(
                partials.len() <= MAX_PARTIALS,
                "Project bundle contains too many referenced prompt partials"
            );
        }
        files.push(json!({"path":path,"content":content}));
    }
    for partial in partials {
        let path = format!("{WORKFLOWS}/{partial}");
        let content = read_partial(&dir, &partial, remaining.min(MAX_FILE))?;
        remaining -= content.len();
        files.push(json!({"path":path,"content":content}));
    }
    let body = json!({"projectSlug":slug,"files":files});
    ensure!(
        serde_json::to_vec(&body)?.len() <= MAX_REQUEST,
        "Project bundle exceeds the Hub request size limit"
    );
    Ok(Deployment::Project {
        body,
        workflows: workflows.len(),
    })
}

fn read_partial(workflows: &Dir, path: &str, limit: usize) -> Result<String> {
    let (directories, file) = path
        .rsplit_once('/')
        .context("Invalid prompt partial path")?;
    let mut parent = workflows
        .try_clone()
        .context("Cannot open the workflow directory")?;
    for name in directories.split('/') {
        parent = parent.open_dir_nofollow(name).context(
            "Cannot open the referenced prompt partial directory without following links",
        )?;
    }
    read(&parent, file, "Referenced prompt partial", limit)
}

fn server_slug(s: &str) -> bool {
    s.len() <= 64
        && s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
}

fn exists(dir: &Dir, name: &str) -> Result<bool> {
    match dir.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("Cannot inspect .paseo/{name}")),
    }
}

fn entries(dir: &Dir, relative: &str, workflows: bool) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for (index, item) in dir
        .entries()
        .with_context(|| format!("Cannot read {relative}"))?
        .enumerate()
    {
        ensure!(index < MAX_ENTRIES, "{relative} contains too many entries");
        let item = item.with_context(|| format!("Cannot read {relative}"))?;
        let ty = item
            .file_type()
            .with_context(|| format!("Cannot inspect an entry in {relative}"))?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("{relative} contains a non-UTF-8 filename"))?;
        ensure!(
            name.len() <= 255
                && !name
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':')),
            "{relative} contains an unsupported filename"
        );
        if workflows && name == "partials" && ty.is_dir() {
            // Unused partials are outside the supported bundle and are never opened.
            continue;
        }
        ensure!(
            ty.is_file() && name.ends_with(".yml"),
            "{relative} must contain only direct-child .yml files without symlinks"
        );
        names.push(name);
    }
    ensure!(
        !names.is_empty(),
        "{relative} must contain a direct-child .yml file"
    );
    names.sort_unstable();
    Ok(names)
}

fn read(dir: &Dir, name: &str, relative: &str, limit: usize) -> Result<String> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = dir
        .open_with(name, &options)
        .with_context(|| format!("Cannot open {relative} without following links"))?;
    let metadata = file
        .metadata()
        .with_context(|| format!("Cannot inspect {relative}"))?;
    ensure!(metadata.is_file(), "{relative} must be a regular file");
    ensure!(
        metadata.len() <= limit as u64,
        "{relative} exceeds the deployment size limit"
    );
    let mut text = String::new();
    file.take(limit as u64 + 1)
        .read_to_string(&mut text)
        .with_context(|| format!("Cannot read {relative} as UTF-8"))?;
    ensure!(
        !text.is_empty() && !text.contains('\0'),
        "{relative} must be nonempty text without NUL bytes"
    );
    ensure!(
        text.len() <= limit,
        "{relative} exceeds the deployment size limit"
    );
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".paseo")).unwrap();
        root
    }

    fn workflow(name: &str) -> String {
        format!(
            "name: {name}\non: manual.run\nsteps:\n  - id: build\n    environment: fixture\n    agent: fixture\n    prompt: Review\n"
        )
    }

    fn bundle(root: &Path) {
        fs::create_dir(root.join(WORKFLOWS)).unwrap();
        fs::write(root.join(HUB), "name: fixture\n").unwrap();
        fs::write(root.join(WORKFLOWS).join("check.yml"), workflow("check")).unwrap();
    }

    #[test]
    fn discovery_defaults_to_sorted_trigger_paths_and_requires_explicit_project_mode() {
        let temp = fixture();
        let root = temp.path();
        bundle(root);
        let error = discover(root, None).err().unwrap().to_string();
        assert!(error.contains("--project"));
        let Deployment::Project { body, workflows } = discover(root, Some("fixture")).unwrap()
        else {
            panic!("expected project bundle");
        };
        assert_eq!(workflows, 1);
        assert_eq!(
            body,
            json!({"projectSlug":"fixture","files":[
                {"path":HUB,"content":"name: fixture\n"},
                {"path":".paseo/workflows/check.yml","content":workflow("check")}
            ]})
        );
        fs::create_dir(root.join(TRIGGERS)).unwrap();
        fs::write(root.join(TRIGGERS).join("z.yml"), "z: true\n").unwrap();
        fs::write(root.join(TRIGGERS).join("a.yml"), "a: true\n").unwrap();
        let Deployment::Triggers(triggers) = discover(root, None).unwrap() else {
            panic!("expected trigger files");
        };
        assert_eq!(
            triggers
                .iter()
                .map(|item| item.path.as_str())
                .collect::<Vec<_>>(),
            [".paseo/triggers/a.yml", ".paseo/triggers/z.yml"]
        );
        assert_eq!(triggers[0].yaml, "a: true\n");
    }

    #[test]
    fn rejects_unsupported_bundle_shapes_and_escaped_request_overflow() {
        let temp = fixture();
        let root = temp.path();
        bundle(root);
        assert!(discover(root, Some("path/fixture")).is_err());
        let extra = root.join(WORKFLOWS).join("alpha.yml");
        fs::write(&extra, workflow("alpha")).unwrap();
        let partials = root.join(WORKFLOWS).join("partials");
        fs::create_dir(&partials).unwrap();
        fs::write(partials.join("partial.yml"), vec![0; MAX_FILE + 1]).unwrap();
        let Deployment::Project { body, workflows } = discover(root, Some("fixture")).unwrap()
        else {
            panic!("expected project bundle");
        };
        assert_eq!(workflows, 2);
        assert_eq!(
            body,
            json!({"projectSlug":"fixture","files":[
                {"path":HUB,"content":"name: fixture\n"},
                {"path":".paseo/workflows/alpha.yml","content":workflow("alpha")},
                {"path":".paseo/workflows/check.yml","content":workflow("check")}
            ]})
        );
        let invalid = root.join(WORKFLOWS).join("Bad Name.yml");
        fs::write(&invalid, "private fixture").unwrap();
        let error = discover(root, Some("fixture")).err().unwrap().to_string();
        assert!(error.contains("workflow filenames"));
        assert!(!error.contains("private fixture"));
        fs::remove_file(invalid).unwrap();
        let unsupported = root.join(WORKFLOWS).join("check.yaml");
        fs::write(&unsupported, "private fixture").unwrap();
        assert!(discover(root, Some("fixture")).is_err());
        fs::remove_file(unsupported).unwrap();
        fs::write(root.join(HUB), "\n".repeat(MAX_FILE)).unwrap();
        assert!(
            discover(root, Some("fixture"))
                .err()
                .unwrap()
                .to_string()
                .contains("request size")
        );
        fs::write(root.join(".paseo/hub.toml"), "").unwrap();
        assert!(
            discover(root, Some("fixture"))
                .err()
                .unwrap()
                .to_string()
                .contains("hub.toml")
        );
    }

    #[test]
    fn project_workflow_count_and_cumulative_raw_size_are_bounded() {
        let temp = fixture();
        let root = temp.path();
        bundle(root);
        for index in 1..MAX_WORKFLOWS {
            fs::write(
                root.join(WORKFLOWS).join(format!("flow-{index}.yml")),
                workflow(&format!("flow-{index}")),
            )
            .unwrap();
        }
        let Deployment::Project { workflows, .. } = discover(root, Some("fixture")).unwrap() else {
            panic!("expected project bundle");
        };
        assert_eq!(workflows, MAX_WORKFLOWS);
        let overflow = root.join(WORKFLOWS).join("overflow.yml");
        fs::write(&overflow, workflow("overflow")).unwrap();
        assert!(
            discover(root, Some("fixture"))
                .err()
                .unwrap()
                .to_string()
                .contains("up to 32")
        );
        fs::remove_file(overflow).unwrap();

        let private = "private fixture ".repeat(MAX_FILE / "private fixture ".len());
        fs::write(root.join(HUB), &private).unwrap();
        let padded = format!("{}# {}", workflow("check"), "x".repeat(MAX_FILE - 128));
        fs::write(root.join(WORKFLOWS).join("check.yml"), &padded).unwrap();
        fs::write(root.join(WORKFLOWS).join("flow-1.yml"), &padded).unwrap();
        let error = discover(root, Some("fixture")).err().unwrap().to_string();
        assert!(error.contains("deployment size limit"));
        assert!(!error.contains("private fixture"));

        fs::write(root.join(HUB), "secret".repeat(MAX_FILE / 6 + 1)).unwrap();
        let error = discover(root, Some("fixture")).err().unwrap().to_string();
        assert!(error.contains("deployment size limit"));
        assert!(!error.contains("secret"));
    }

    fn included(paths: &[&str]) -> String {
        let mut workflow = "name: fixture\non: manual.run\nsteps:\n  - id: build\n    environment: fixture\n    agent: fixture\n    prompt:\n".to_owned();
        for path in paths {
            workflow.push_str(&format!("      - include: {path}\n"));
        }
        workflow
    }

    #[test]
    fn includes_only_referenced_nested_partials_in_sorted_order() {
        let temp = fixture();
        let root = temp.path();
        bundle(root);
        let dir = root.join(WORKFLOWS);
        fs::create_dir_all(dir.join("partials/style")).unwrap();
        let first = included(&["partials/z.md", "partials/style/review.md"]);
        let second = included(&["partials/z.md"]);
        fs::write(dir.join("check.yml"), &first).unwrap();
        fs::write(dir.join("alpha.yml"), &second).unwrap();
        fs::write(dir.join("partials/z.md"), "tail\n").unwrap();
        fs::write(dir.join("partials/style/review.md"), "review\n").unwrap();
        fs::write(dir.join("partials/unused.md"), vec![0; MAX_FILE + 1]).unwrap();
        let Deployment::Project { body, workflows } = discover(root, Some("fixture")).unwrap()
        else {
            panic!("expected project bundle");
        };
        assert_eq!(workflows, 2);
        assert_eq!(
            body["files"],
            json!([
                {"path":HUB,"content":"name: fixture\n"},
                {"path":".paseo/workflows/alpha.yml","content":second},
                {"path":".paseo/workflows/check.yml","content":first},
                {"path":".paseo/workflows/partials/style/review.md","content":"review\n"},
                {"path":".paseo/workflows/partials/z.md","content":"tail\n"},
            ])
        );
        fs::remove_file(dir.join("partials/style/review.md")).unwrap();
        let error = discover(root, Some("fixture")).err().unwrap().to_string();
        assert!(error.contains("Referenced prompt partial"));
        assert!(!error.contains("include:"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_partial_files_and_nested_directories() {
        use std::os::unix::fs::symlink;

        let temp = fixture();
        let root = temp.path();
        bundle(root);
        let dir = root.join(WORKFLOWS);
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("review.md");
        fs::write(&outside_file, "fixture-private-content").unwrap();
        fs::create_dir(dir.join("partials")).unwrap();
        fs::write(dir.join("check.yml"), included(&["partials/review.md"])).unwrap();
        symlink(outside_file, dir.join("partials/review.md")).unwrap();
        let error = discover(root, Some("fixture")).err().unwrap().to_string();
        assert!(!error.contains("fixture-private-content"));
        fs::write(
            dir.join("check.yml"),
            included(&["partials/style/review.md"]),
        )
        .unwrap();
        symlink(outside.path(), dir.join("partials/style")).unwrap();
        let error = discover(root, Some("fixture")).err().unwrap().to_string();
        assert!(error.contains("prompt partial directory"));
        assert!(!error.contains("fixture-private-content"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_in_ancestors_directories_and_files() {
        use std::os::unix::fs::symlink;

        let temp = fixture();
        let root = temp.path();
        let target = tempfile::tempdir().unwrap();
        fs::write(target.path().join("private.yml"), "fixture-private-content").unwrap();
        symlink(target.path(), root.join(TRIGGERS)).unwrap();
        assert!(discover(root, None).is_err());
        fs::remove_file(root.join(TRIGGERS)).unwrap();
        fs::create_dir(root.join(TRIGGERS)).unwrap();
        symlink(
            target.path().join("private.yml"),
            root.join(TRIGGERS).join("send.yml"),
        )
        .unwrap();
        let error = discover(root, None).err().unwrap().to_string();
        assert!(!error.contains("fixture-private-content"));
        let alias = target.path().join("alias");
        symlink(root, &alias).unwrap();
        assert!(discover(&alias, None).is_err());
    }
}
