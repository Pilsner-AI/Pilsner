use super::catalog::{BUNDLE, Names, Selection, available};
use super::files::{self, Inventory};
use crate::config_home::Home;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    version: u8,
    selection: Option<Selection>,
    // Never replay filesystem operations from a read or at startup. An owner
    // can inspect partial progress and explicitly retry or change the plan.
    pending: Option<Change>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Change {
    Reconcile,
    Uninstall,
    Save(Selection),
}

impl Settings {
    fn load(home: &Home) -> Result<Self> {
        let Some(bytes) = home.read_skills()? else {
            return Ok(Self {
                version: 1,
                selection: None,
                pending: None,
            });
        };
        let record: Self = serde_json::from_slice(&bytes)?;
        ensure!(record.version == 1, "unsupported skill state");
        if let Some(value) = &record.selection {
            value.desired()?;
        }
        if let Some(Change::Save(value)) = &record.pending {
            value.desired()?;
        }
        Ok(record)
    }

    fn persist(&self, home: &Home) -> Result<()> {
        home.replace_skills(&serde_json::to_vec(self)?)
    }
}

pub(super) enum Command {
    Status,
    Reconcile,
    Uninstall,
    Save(Selection, Names, Names),
    Import(Selection),
}

struct Plan {
    writes: Names,
    removals: Names,
    operations: Vec<Value>,
}

impl Plan {
    fn new(files: &Inventory, desired: &Names) -> Self {
        let mut writes = Names::new();
        let mut removals = Names::new();
        let mut operations = Vec::new();
        for name in available() {
            let kind = if desired.contains(&name) {
                if files.changed.contains(&name) {
                    writes.insert(name.clone());
                    "update"
                } else if files.missing.contains(&name) {
                    writes.insert(name.clone());
                    "add"
                } else {
                    continue;
                }
            } else if files.installed.contains(&name) && !files.preserved.contains(&name) {
                removals.insert(name.clone());
                "delete"
            } else {
                continue;
            };
            operations.push(json!({"kind":kind,"name":name}));
        }
        Self {
            writes,
            removals,
            operations,
        }
    }
}

fn status(settings: &Settings, files: &Inventory) -> Result<Value> {
    let selection = settings.selection.clone().unwrap_or_default();
    let plan = Plan::new(files, &selection.desired()?);
    let state = if files.installed.is_empty() {
        "not-installed"
    } else if plan.operations.is_empty() && settings.pending.is_none() {
        "up-to-date"
    } else {
        "drift"
    };
    Ok(
        json!({"state":state,"ops":plan.operations,"selection":selection,
        "available":available(),"installed":files.installed,"preserved":files.preserved}),
    )
}

pub(super) fn execute(
    home: &Path,
    user_home: &Path,
    owner: &str,
    command: Command,
    authorize: impl Fn() -> Result<()>,
) -> Result<Value> {
    let home = Home::open(home)?.context("host home missing")?;
    let _lock = home.lock()?;
    authorize()?;
    let mut settings = Settings::load(&home)?;
    if let Command::Import(selection) = command {
        let imported = settings.selection.is_none() && settings.pending.is_none();
        if imported {
            settings.selection = Some(selection.map_legacy_names()?);
            authorize()?;
            settings.persist(&home)?;
        }
        return Ok(json!({"imported":imported,"selection":settings.selection.unwrap_or_default()}));
    }
    let before = files::inspect(user_home, owner, BUNDLE)?;
    let selection = settings.selection.clone().unwrap_or_default();
    let (change, plan) = match command {
        Command::Status => return status(&settings, &before),
        Command::Import(_) => unreachable!(),
        Command::Save(next, confirmed, acknowledged) => {
            let desired = next.desired()?;
            let plan = Plan::new(&before, &desired);
            let preserved: Names = before.preserved.difference(&desired).cloned().collect();
            if !plan.removals.is_subset(&confirmed) || !preserved.is_subset(&acknowledged) {
                let mut preview = status(&settings, &before)?;
                preview["confirmationRequired"] = json!({"removals":plan.removals});
                if !preserved.is_empty() {
                    preview["confirmationRequired"]["preserved"] = json!(preserved);
                }
                return Ok(preview);
            }
            (Change::Save(next), plan)
        }
        Command::Reconcile => {
            let mut plan = Plan::new(&before, &selection.desired()?);
            plan.removals.clear();
            (Change::Reconcile, plan)
        }
        Command::Uninstall => {
            // Uninstall has no confirmation step. Refuse the entire operation
            // if a selected skill has changed, before touching healthy siblings.
            ensure!(
                before.blocked.is_disjoint(&selection.desired()?),
                "selected skill has unowned content"
            );
            (Change::Uninstall, Plan::new(&before, &Names::new()))
        }
    };
    ensure!(
        before.blocked.is_disjoint(&plan.writes) && before.blocked.is_disjoint(&plan.removals),
        "skill has unowned content"
    );
    settings.pending = Some(change);
    authorize()?;
    settings.persist(&home)?;
    if !plan.writes.is_empty() || !plan.removals.is_empty() {
        files::apply(
            user_home,
            owner,
            BUNDLE,
            &plan.writes,
            &plan.removals,
            &authorize,
        )?;
    }
    let after = files::inspect(user_home, owner, BUNDLE)?;
    let saving = match settings.pending.take().context("skill change missing")? {
        Change::Save(next) => {
            ensure!(
                Plan::new(&after, &next.desired()?).operations.is_empty(),
                "skill selection changed"
            );
            settings.selection = Some(next);
            true
        }
        Change::Reconcile => {
            ensure!(
                Plan::new(&after, &selection.desired()?).writes.is_empty(),
                "skill update incomplete"
            );
            false
        }
        Change::Uninstall => {
            ensure!(
                after.installed.is_subset(&after.preserved),
                "skill removal incomplete"
            );
            false
        }
    };
    authorize()?;
    settings.persist(&home)?;
    let mut result = status(&settings, &after)?;
    if saving {
        result["confirmationRequired"] = Value::Null;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn private_home() -> std::io::Result<tempfile::TempDir> {
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
    }

    #[test]
    fn partial_save_keeps_prior_selection_until_an_explicit_retry() -> Result<()> {
        let host = private_home()?;
        let user = tempfile::tempdir()?;
        let home = host.path();
        crate::init_home(home)?;
        let run = |cmd| execute(home, user.path(), "srv_test", cmd, || Ok(()));
        let custom = |name: &str| Selection::Custom {
            skills: Names::from([name.to_owned()]),
        };
        let previous = custom("pilsner-help");
        run(Command::Import(previous.clone()))?;
        let target = custom("pilsner-advisor");
        let first = user.path().join(".agents/skills/pilsner-advisor/SKILL.md");
        let second = user.path().join(".claude/skills/pilsner-advisor/SKILL.md");
        let save = || Command::Save(target.clone(), Names::new(), Names::new());
        let stopped = execute(home, user.path(), "srv_test", save(), || {
            ensure!(
                !first.exists(),
                "authority withdrawn after first publication"
            );
            Ok(())
        });
        assert!(
            stopped.is_err(),
            "authorization withdrawal unexpectedly succeeded"
        );
        assert!(
            first.is_file(),
            "first skill publication missing after failed save: {stopped:?}"
        );
        assert!(
            !second.exists(),
            "second skill was published after authorization withdrawal: {stopped:?}"
        );
        let cached = fs::read(home.join("skills.json"))?;
        let view = run(Command::Status)?;
        assert_eq!(view["state"], "drift");
        assert_eq!(view["selection"], json!(previous));
        assert_eq!(fs::read(home.join("skills.json"))?, cached);
        assert!(!second.exists());
        let complete = run(save())?;
        assert_eq!(complete["selection"], json!(target));
        assert_eq!(complete["state"], "up-to-date");
        assert_eq!(fs::read(first)?, fs::read(second)?);
        assert_eq!(run(save())?, complete);
        Ok(())
    }

    #[test]
    fn abandoned_skills_are_acknowledged_but_never_removed() -> Result<()> {
        let host = private_home()?;
        let user = tempfile::tempdir()?;
        crate::init_home(host.path())?;
        let run = |command| execute(host.path(), user.path(), "srv_test", command, || Ok(()));
        run(Command::Reconcile)?;
        for name in ["pilsner-help", "paseo-loop"] {
            let folder = user.path().join(".claude/skills").join(name);
            fs::create_dir_all(&folder)?;
            fs::write(folder.join("SKILL.md"), "external instructions")?;
            fs::write(folder.join("notes"), "personal notes")?;
        }
        let next = Selection::Custom {
            skills: Names::from(["pilsner".into()]),
        };
        let first = run(Command::Save(next.clone(), Names::new(), Names::new()))?;
        let warning = &first["confirmationRequired"];
        assert_eq!(warning["preserved"], json!(["paseo-loop", "pilsner-help"]));
        let removals: Names = serde_json::from_value(warning["removals"].clone())?;
        assert!(!removals.contains("pilsner-help"));
        let done = run(Command::Save(
            next.clone(),
            removals,
            Names::from(["paseo-loop".into(), "pilsner-help".into()]),
        ))?;
        assert_eq!(done["selection"], json!(next));
        assert_eq!(done["confirmationRequired"], Value::Null);
        run(Command::Uninstall)?;
        for name in ["pilsner-help", "paseo-loop"] {
            let folder = user.path().join(".claude/skills").join(name);
            assert_eq!(
                fs::read_to_string(folder.join("SKILL.md"))?,
                "external instructions"
            );
            assert_eq!(fs::read_to_string(folder.join("notes"))?, "personal notes");
        }
        Ok(())
    }

    #[test]
    fn invalid_selection_storage_is_never_replaced_by_defaults() -> Result<()> {
        let home = private_home()?;
        let user = tempfile::tempdir()?;
        crate::init_home(home.path())?;
        let path = home.path().join("skills.json");
        let newer = br#"{"version":2,"selection":{"mode":"all"},"pending":null}"#;
        fs::write(&path, newer)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        for command in [
            Command::Reconcile,
            Command::Uninstall,
            Command::Import(Selection::All),
        ] {
            assert!(execute(home.path(), user.path(), "srv_test", command, || Ok(())).is_err());
        }
        assert_eq!(fs::read(&path)?, newer);
        assert!(fs::read_dir(user.path())?.next().is_none());
        Ok(())
    }
}
