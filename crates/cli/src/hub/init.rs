//! Guided creation of a single actor-scoped trigger in the current workspace.
mod catalog;
mod runtime;

use super::{connection, export, http::Hub};
use anyhow::{Context, Result, bail, ensure};
use catalog::Choice;
use pilsner_hub_connector::{Registration, load};
use reqwest::StatusCode;
use runtime::Runtime;
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, IsTerminal, Read, Write},
    path::Path,
};

#[derive(Debug)]
struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Setup cancelled.")
    }
}
impl std::error::Error for Cancelled {}

fn ask(prompt: &str) -> Result<String> {
    print!("{prompt}: ");
    io::stdout().flush()?;
    let mut line = String::new();
    let count = io::stdin().lock().take(1025).read_line(&mut line)?;
    ensure!(count <= 1024, "Setup input is too long");
    if count == 0 || line.trim().eq_ignore_ascii_case("q") {
        return Err(Cancelled.into());
    }
    Ok(line.trim().to_owned())
}

fn choose<'a, T>(items: &'a [T], name: &str, label: impl Fn(&T) -> String) -> Result<&'a T> {
    ensure!(!items.is_empty(), "No {name} choices are available");
    for (index, item) in items.iter().enumerate() {
        println!("  {}. {}", index + 1, label(item));
    }
    loop {
        if let Ok(index) = ask(name)?.parse::<usize>()
            && let Some(item) = index.checked_sub(1).and_then(|i| items.get(i))
        {
            return Ok(item);
        }
        println!("Enter a number from 1 to {}, or q to cancel.", items.len());
    }
}

fn confirm(prompt: &str) -> Result<bool> {
    loop {
        match ask(prompt)?.to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(true),
            "" | "n" | "no" => return Ok(false),
            _ => println!("Enter y or n."),
        }
    }
}

fn scaffold(
    choice: &Choice,
    workspace: &str,
    agent: &Runtime,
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
    let trigger = json!({
        "name": name,
        "enabled": true,
        "on": { (choice.source): {"connection": choice.connection,"filters":filters} },
        "run": {
            "target": {"workspace":workspace},
            "agent":{"provider":agent.provider,"model":agent.model},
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
    let worker = load(home)?.context("Register this home with pilsner hub connect first")?;
    let hub = Hub::new(home, origin, key)?;
    ensure!(
        worker.origin == hub.origin,
        "Selected Hub differs from the registered worker"
    );
    ensure!(
        !worker.workspaces.is_empty(),
        "Grant a workspace with pilsner hub permissions grant hub.execute first"
    );
    verify(home, &worker).await?;
    let resources: Value = hub.get("/api/v1/configuration-resources").await?;
    ensure!(
        resources["daemons"].as_array().is_some_and(|list| list
            .iter()
            .any(|d| d["id"] == worker.id.to_string() && d["slug"] == worker.name)),
        "The selected Hub organization does not contain this worker"
    );
    println!(
        "Set up a trigger on {} for {}. Enter q to cancel.",
        hub.origin, worker.name
    );
    let workspaces: Vec<_> = worker.workspaces.iter().collect();
    let workspace = *choose(&workspaces, "Workspace", |id| {
        id.escape_default().to_string()
    })?;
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
    println!(
        "Allow one {} to start runs.",
        match choice.source {
            "slack.mention" => "Slack member ID",
            "discord.mention" => "Discord user ID",
            _ => "GitHub username",
        }
    );
    let (name, yaml) = scaffold(choice, workspace, agent, &ask("Authorized user")?)?;
    let body = json!({"yaml":yaml});
    let valid: Value = hub
        .post("/api/v1/triggers/validate", &body, StatusCode::OK)
        .await?;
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
