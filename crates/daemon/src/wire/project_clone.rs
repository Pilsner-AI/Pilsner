use super::{Host, project, protocol_error, session_frame};
use crate::{access::Principal, project_clone::Repository};
use anyhow::{Context, Result, ensure};
use pilsner_storage::Project;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

const REQUEST: &str = "project.github.clone.request";

pub(super) fn handles(message: &Value) -> bool {
    message["type"] == REQUEST
        || (message["type"] == "pilsner.request" && message["action"] == "project.clone")
}

fn parse(input: &Value) -> Result<(Repository, PathBuf)> {
    let repo = input["repo"].as_str().context("Missing repository")?;
    let protocol = input
        .get("cloneProtocol")
        .map(|p| p.as_str().context("Invalid clone protocol"))
        .transpose()?;
    let repo = Repository::parse(repo, protocol)?;
    let parent = input["targetDirectory"]
        .as_str()
        .context("Missing checkout directory")?
        .trim();
    ensure!(
        !parent.is_empty() && parent.len() <= 8192 && !parent.chars().any(char::is_control),
        "Invalid checkout directory"
    );
    let parent =
        super::onboarding::absolute(parent).context("Use an absolute checkout directory")?;
    Ok((repo, parent))
}

async fn run(
    host: Arc<Host>,
    principal: Principal,
    key: String,
    repo: Repository,
    parent: PathBuf,
) -> Result<Project> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        // The host owns the admitted task even if the requesting socket closes.
        tokio::spawn(crate::project_clone::execute(
            host, principal, key, repo, parent,
        ))
        .await
        .context("Inspect the destination: clone result is unknown")?
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    {
        let _ = (host, principal, key, repo, parent);
        anyhow::bail!("Project cloning is unavailable on this host")
    }
}

pub(super) async fn reply(host: Arc<Host>, principal: Principal, message: Value) -> Value {
    let graphical = message["type"] == REQUEST;
    let id = &message["requestId"];
    let (input, key) = if graphical {
        (&message, id)
    } else {
        (
            &message["args"],
            message.get("idempotencyKey").unwrap_or(id),
        )
    };
    let Some(key) = key
        .as_str()
        .filter(|k| !k.is_empty() && k.len() <= 256 && !k.chars().any(char::is_control))
    else {
        return protocol_error(id, "Invalid project clone operation key");
    };
    let (repo, parent) = match parse(input) {
        Ok(parts) => parts,
        Err(err) if graphical => {
            // The graphical client awaits its namespaced reply. Never copy a
            // malformed remote (which may contain private fields) into it.
            return session_frame(
                "project.github.clone.response",
                json!({"requestId":id,"repo":"invalid/repository","checkoutPath":null,
                       "project":null,"error":err.to_string()}),
            );
        }
        Err(err) => return protocol_error(id, &err.to_string()),
    };
    let display = repo.display.clone();
    let result = run(host, principal, key.to_owned(), repo, parent).await;
    if graphical {
        let payload = match result {
            Ok(p) => {
                json!({"requestId":id,"repo":display,"checkoutPath":p.root,"project":project(&p),"error":null})
            }
            Err(err) => {
                json!({"requestId":id,"repo":display,"checkoutPath":null,"project":null,"error":err.to_string()})
            }
        };
        session_frame("project.github.clone.response", payload)
    } else {
        match result {
            Ok(p) => session_frame(
                "pilsner.response",
                json!({"requestId":id,"result":{
                    "repo":display,"checkoutPath":p.root,"projectId":p.id,"projectName":p.name
                }}),
            ),
            Err(err) => protocol_error(id, &err.to_string()),
        }
    }
}
