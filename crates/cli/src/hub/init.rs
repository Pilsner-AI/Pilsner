//! Guided creation of a single actor-scoped trigger in the current workspace.
mod catalog;
mod onboarding;
mod runtime;

use super::{
    connection, export,
    prompt::{Cancelled, ask, choose},
};
use anyhow::{Context, Result, bail, ensure};
use catalog::Choice;
use pilsner_hub_connector::{Registration, load};
use reqwest::StatusCode;
use runtime::Runtime;
use serde_json::{Value, json};
use std::{
    io::{self, IsTerminal},
    path::Path,
};

fn confirm(prompt: &str) -> Result<bool> {
    loop {
        match ask(prompt)?.to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "" | "n" | "no" => return Ok(false),
            _ => println!("Enter y or n."),
        }
    }
}

fn optional_setting<'a>(items: &'a [String], label: &str) -> Result<Option<&'a str>> {
    if items.is_empty() {
        return Ok(None);
    }
    let choices: Vec<_> = std::iter::once(None)
        .chain(items.iter().map(|id| Some(id.as_str())))
        .collect();
    choose(&choices, label, |id| {
        id.unwrap_or("Provider default").to_owned()
    })
    .copied()
}

fn scaffold(
    choice: &Choice,
    workspace: &str,
    agent: &Runtime,
    mode: Option<&str>,
    thinking: Option<&str>,
    actor: &str,
) -> Result<(String, String)> {
    let mut filters = json!({"from_users":[actor]});
    let service = match choice.source {
        "github.issue_comment_created" => {
            ensure!(
                (1..=39).contains(&actor.len())
                    && !actor.starts_with('-')
                    && !actor.ends_with('-')
                    && actor
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                "Enter one GitHub username without @"
            );
            filters["repo"] = json!(choice.repo.as_deref().context("No matching repository")?);
            filters["contains"] = json!("@pilsner");
            "github"
        }
        "slack.mention" => {
            ensure!(
                (2..=64).contains(&actor.len())
                    && actor.starts_with(['U', 'W'])
                    && actor
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
                "Enter one Slack member ID"
            );
            "slack"
        }
        "discord.mention" => {
            ensure!(
                actor.bytes().all(|b| b.is_ascii_digit())
                    && actor.parse::<u64>().is_ok_and(|id| id > 0),
                "Enter one Discord user ID"
            );
            "discord"
        }
        _ => bail!("Unsupported starter event"),
    };
    let name = format!("{service}-help");
    let mut settings = json!({"provider": agent.provider, "model": agent.model});
    if let Some(id) = mode {
        settings["mode"] = json!(id);
    }
    if let Some(id) = thinking {
        settings["thinkingOptionId"] = json!(id);
    }
    let trigger = json!({
        "name": name,
        "enabled": true,
        "on": { (choice.source): {"connection": choice.connection,"filters":filters} },
        "run": {
            "target": {"workspace":workspace},
            "agent":settings,
            "prompt":"Review the request in this workspace and report the result.\n\n${{ pilsner.prompt }}",
            "max_runtime":"90m"
        }
    });
    Ok((name, serde_yaml::to_string(&trigger)?))
}

async fn verify(home: &Path, worker: &Registration) -> Result<()> {
    ensure!(
        load(home)?.as_ref() == Some(worker),
        "Worker registration changed; restart setup"
    );
    connection::verify_worker(worker).await
}

pub(super) async fn execute(
    home: &Path,
    origin: Option<String>,
    key: Option<String>,
) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "hub init requires an interactive terminal"
    );
    match setup(home, origin, key).await {
        Err(err) if err.is::<Cancelled>() => {
            println!("Setup cancelled.");
            Ok(())
        }
        result => result,
    }
}

async fn setup(home: &Path, origin: Option<String>, key: Option<String>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let saved = load(home)?;
    println!("Set up Pilsner Hub. Enter q to cancel. Completed steps are saved.");
    let Some(hub) = onboarding::operator(home, origin, key, saved.as_ref()).await? else {
        return Ok(());
    };
    let Some(worker) = onboarding::registration(home, &hub, saved).await? else {
        return Ok(());
    };
    let resources: Value = hub.get("/api/v1/configuration-resources").await?;
    ensure!(
        resources["daemons"].as_array().is_some_and(|list| list
            .iter()
            .any(|d| d["id"] == worker.id.to_string() && d["slug"] == worker.name)),
        "The selected Hub organization does not contain this worker"
    );
    println!("Set up a trigger on {} for {}.", hub.origin, worker.name);
    let (worker, workspace) = if worker.workspaces.is_empty() {
        let Some(granted) = onboarding::first_grant(home, &cwd, &hub, &worker).await? else {
            return Ok(());
        };
        granted
    } else {
        let workspaces: Vec<_> = worker.workspaces.iter().collect();
        let selected = *choose(&workspaces, "Workspace", |id| {
            id.escape_default().to_string()
        })?;
        let id = selected.clone();
        (worker, id)
    };
    let workspace = workspace.as_str();
    let connections = catalog::choices(&resources, &cwd).await?;
    ensure!(
        !connections.is_empty(),
        "No matching GitHub, Slack or Discord connection is configured on this Hub"
    );
    let choice = choose(&connections, "Connection", |c| {
        format!("{} ({})", c.label, c.connection)
    })?;
    let models = runtime::runtimes(home, &cwd, workspace).await?;
    let agent = choose(&models, "Agent", |a| {
        format!("{} / {}", a.provider, a.model)
    })?;
    let mode = optional_setting(&agent.modes, "Mode")?;
    let thinking = optional_setting(&agent.thinking, "Thinking")?;
    for (flag, selection) in [("--allow-mode", mode), ("--allow-thinking", thinking)] {
        if let Some(id) = selection {
            println!(
                "The local connector also requires {flag} {}={id}.",
                agent.provider
            );
        }
    }
    println!(
        "Allow one {} to start runs.",
        match choice.source {
            "slack.mention" => "Slack member ID",
            "discord.mention" => "Discord user ID",
            _ => "GitHub username",
        }
    );
    let (name, yaml) = scaffold(
        choice,
        workspace,
        agent,
        mode,
        thinking,
        &ask("Authorized user")?,
    )?;
    let body = json!({"yaml":yaml});
    let valid: Value = loop {
        match hub
            .post("/api/v1/triggers/validate", &body, StatusCode::OK)
            .await
        {
            Ok(result) => break result,
            Err(error)
                if error
                    .downcast_ref::<super::http::Problem>()
                    .is_some_and(|problem| problem.launch_choices) =>
            {
                println!("Hub has no current connector report for these choices.");
                println!(
                    "In another terminal, start pilsner-hub-connector for workspace {} with --allow-provider {} and the settings above.",
                    workspace.escape_default(),
                    agent.provider
                );
                println!("Add --catalog-only to report choices without taking jobs.");
                if !confirm("Retry validation? [y/N]")? {
                    return Ok(());
                }
                verify(home, &worker).await?;
                ensure!(
                    runtime::runtimes(home, &cwd, workspace)
                        .await?
                        .contains(agent),
                    "The selected provider or workspace changed; restart setup"
                );
            }
            Err(error) => return Err(error),
        }
    };
    ensure!(
        valid["valid"] == true && valid["name"] == name,
        "Hub did not validate this trigger"
    );
    verify(home, &worker).await?;
    let dir = cwd.join(".paseo/triggers");
    println!("Validated .paseo/triggers/{name}.yml.");
    export::write_checked(&dir, &[(name.clone(), yaml.clone())], |dest| {
        println!("{dest} already contains a different trigger.");
        if !confirm("Replace existing file? [y/N]")? {
            return Err(Cancelled.into());
        }
        Ok(())
    })?;
    println!(
        "Saved .paseo/triggers/{name}.yml. Deployment activates this trigger on {}.",
        hub.origin
    );
    if !confirm("Deploy now? [y/N]")? {
        println!("Saved locally. Review the file and run pilsner hub deploy when ready.");
        return Ok(());
    }
    verify(home, &worker).await?;
    ensure!(
        runtime::runtimes(home, &cwd, workspace)
            .await?
            .contains(agent),
        "The selected provider or workspace changed; restart setup"
    );
    super::discover::check_starter(&cwd, &name, &yaml)?;
    let installed: Value = hub
        .install_starter(&body)
        .await
        .context("Deployment unconfirmed; check Hub before retrying. The local file is saved.")?;
    ensure!(
        installed["active"] == true && installed["name"] == name,
        "Hub did not confirm activation of this trigger"
    );
    println!("Deployed {name}.");
    Ok(())
}
