use crate::{Forge, ForgeClient, Repository};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};
use url::{Url, form_urlencoded};

const PAGE: usize = 50;

pub(crate) async fn search(
    client: &ForgeClient,
    repo: &Repository,
    cwd: &Path,
    request: &Value,
    legacy: bool,
) -> Result<Vec<Value>> {
    let query = request["query"]
        .as_str()
        .filter(|q| q.len() <= 256 && !q.contains(char::is_control))
        .context("invalid forge search query")?
        .trim();
    let limit = request
        .get("limit")
        .map_or(Some(30), Value::as_u64)
        .filter(|n| (1..=50).contains(n))
        .context("forge search limit must be 1 through 50")? as usize;
    let (issues, prs) = match request.get("kinds") {
        None => (true, true),
        Some(values) => {
            let array = values
                .as_array()
                .filter(|v| v.len() <= 5)
                .context("invalid forge search kinds")?;
            let mut issue = false;
            let mut pr = false;
            for kind in array {
                match kind.as_str() {
                    Some("issue" | "github-issue") => issue = true,
                    Some("change_request" | "github-pr" | "pr") => pr = true,
                    _ => anyhow::bail!("invalid forge search kind"),
                }
            }
            (issue, pr)
        }
    };
    let mut hits = Vec::new();
    match repo.forge() {
        Forge::Github => {
            if let Some(number) = query
                .parse::<u64>()
                .ok()
                .filter(|n| (1..=9_007_199_254_740_991).contains(n))
                .filter(|_| query.bytes().all(|byte| byte.is_ascii_digit()))
            {
                let base = format!("repos/{}", repo.project_path());
                let row = client
                    .get(repo, cwd, &format!("{base}/issues/{number}"))
                    .await?;
                let pull = row["pull_request"].is_object();
                if row["number"].as_u64() == Some(number)
                    && (pull && prs || !pull && issues)
                    && github_hit_in_repo(&row, repo)
                    && let Some(mut hit) = search_hit(repo, &row, pull, legacy)
                {
                    if pull {
                        // The issue representation identifies a PR but omits its heads.
                        if let Ok(details) = client
                            .get(repo, cwd, &format!("{base}/pulls/{number}"))
                            .await
                            && details["number"].as_u64() == Some(number)
                            && details["html_url"] == row["html_url"]
                        {
                            hit["baseRefName"] = json!(details["base"]["ref"].as_str());
                            hit["headRefName"] = json!(details["head"]["ref"].as_str());
                        }
                    }
                    hits.push(hit);
                }
                return Ok(hits);
            }
            // Force repo: to come from registration, not the query. Quoted
            // ordinary words only gives GitHub no user-supplied qualifiers.
            ensure!(
                !query.contains([':', '"', '\\']) && !query.contains(char::is_control),
                "GitHub workspace search does not accept search qualifiers"
            );
            if issues || prs {
                let kind = match (issues, prs) {
                    (true, false) => " is:issue",
                    (false, true) => " is:pr",
                    _ => "",
                };
                let filter = if query.is_empty() {
                    format!("repo:{}{kind}", repo.project_path())
                } else {
                    format!("repo:{}{kind} \"{query}\"", repo.project_path())
                };
                let endpoint = format!(
                    "search/issues?{}",
                    form_urlencoded::Serializer::new(String::new())
                        .append_pair("q", &filter)
                        .append_pair("per_page", &limit.to_string())
                        .finish()
                );
                let data = client.get(repo, cwd, &endpoint).await?;
                let items = data["items"]
                    .as_array()
                    .context("invalid GitHub search results")?;
                for row in items.iter().take(limit) {
                    let pull = row["pull_request"].is_object();
                    if (pull && prs || !pull && issues)
                        && github_hit_in_repo(row, repo)
                        && let Some(hit) = search_hit(repo, row, pull, legacy)
                    {
                        hits.push(hit);
                    }
                }
            }
        }
        Forge::Gitlab => {
            for (execute, pull, kind) in [(issues, false, "issues"), (prs, true, "merge_requests")]
            {
                if !execute {
                    continue;
                }
                let params = form_urlencoded::Serializer::new(String::new())
                    .append_pair("search", query)
                    .append_pair("per_page", &limit.to_string())
                    .finish();
                let endpoint = format!("projects/{}/{kind}?{params}", repo.encoded_path());
                let data = client.get(repo, cwd, &endpoint).await?;
                hits.extend(
                    data.as_array()
                        .context("invalid GitLab search results")?
                        .iter()
                        .take(limit)
                        .filter_map(|item| search_hit(repo, item, pull, legacy)),
                );
            }
        }
        _ => {
            for (execute, pull, kind) in [(issues, false, "issues"), (prs, true, "pulls")] {
                if !execute {
                    continue;
                }
                // Gitea search returns issue-shaped rows for pull requests.
                let params = form_urlencoded::Serializer::new(String::new())
                    .append_pair("q", query)
                    .append_pair("type", kind)
                    .append_pair("limit", &limit.to_string())
                    .finish();
                let endpoint = format!("repos/{}/issues?{params}", repo.project_path());
                let data = client.get(repo, cwd, &endpoint).await?;
                hits.extend(
                    data.as_array()
                        .context("invalid Gitea search results")?
                        .iter()
                        .take(limit)
                        .filter_map(|item| search_hit(repo, item, pull, legacy)),
                );
            }
        }
    }
    hits.sort_by(|a, b| b["updatedAt"].as_str().cmp(&a["updatedAt"].as_str()));
    hits.truncate(limit);
    Ok(hits)
}

fn github_hit_in_repo(item: &Value, repo: &Repository) -> bool {
    let Some(url) = item["html_url"]
        .as_str()
        .and_then(|url| Url::parse(url).ok())
    else {
        return false;
    };
    if url.host_str() != Some(repo.host()) {
        return false;
    }
    url.path()
        .to_ascii_lowercase()
        .starts_with(&format!("/{}/", repo.project_path().to_ascii_lowercase()))
}

fn search_hit(repo: &Repository, row: &Value, pull: bool, legacy: bool) -> Option<Value> {
    let gitlab = repo.forge() == Forge::Gitlab;
    let id = row[if gitlab { "iid" } else { "number" }]
        .as_u64()
        .filter(|n| *n > 0)?;
    let url = check_url(&row[if gitlab { "web_url" } else { "html_url" }])?;
    let title = row["title"].as_str()?;
    let state = row["state"].as_str()?;
    let labels: Vec<&str> = row["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().or_else(|| v["name"].as_str()))
        .take(100)
        .collect();
    let kind = if pull {
        if legacy { "pr" } else { "change_request" }
    } else {
        "issue"
    };
    let mut result = json!({"forge":repo.forge(),"kind":kind,"number":id,"title":title,"url":url,"state":state,
        "body":row[if gitlab{"description"}else{"body"}].as_str(),"labels":labels,"projectPath":repo.project_path()});
    if pull && gitlab {
        result["baseRefName"] = json!(row["target_branch"].as_str());
        result["headRefName"] = json!(row["source_branch"].as_str());
    }
    if let Some(at) = row["updated_at"].as_str() {
        result["updatedAt"] = json!(at);
    }
    Some(result)
}

pub(crate) async fn timeline(
    client: &ForgeClient,
    repo: &Repository,
    cwd: &Path,
    number: u64,
) -> Result<(Vec<Value>, bool)> {
    let path = super::resource(repo, number);
    let mut items = Vec::new();
    let mut truncated = false;
    if repo.forge() == Forge::Gitlab {
        let data = client
            .get(repo, cwd, &format!("{path}/discussions?per_page={PAGE}"))
            .await?;
        let rows = data
            .as_array()
            .context("invalid GitLab discussions response")?;
        truncated = rows.len() >= PAGE;
        'threads: for thread in rows.iter().take(PAGE) {
            let Some(replies) = thread["notes"].as_array() else {
                continue;
            };
            for note in replies {
                if note["system"] == true {
                    continue;
                }
                let Some(mut note_value) = timeline_item(note, false, "author", "created_at")
                else {
                    continue;
                };
                if let Some(thread_id) = thread["id"].as_str() {
                    note_value["threadId"] = json!(thread_id);
                }
                if let Some(value) = note["resolved"].as_bool() {
                    note_value["threadIsResolved"] = json!(value);
                }
                items.push(note_value);
                if items.len() >= PAGE * 2 {
                    truncated = true;
                    break 'threads;
                }
            }
        }
    } else {
        let limit = if repo.forge().tea() {
            "limit"
        } else {
            "per_page"
        };
        let review_url = format!("{path}/reviews?{limit}={PAGE}");
        let issue_url = format!(
            "repos/{}/issues/{number}/comments?{limit}={PAGE}",
            repo.project_path()
        );
        let (comments, reviews) = tokio::join!(
            client.get(repo, cwd, &issue_url),
            client.get(repo, cwd, &review_url)
        );
        if comments.is_err() && reviews.is_err() {
            anyhow::bail!("forge timeline is unavailable");
        }
        for (is_review, response) in [(false, comments), (true, reviews)] {
            let Ok(response) = response else {
                truncated = true;
                continue;
            };
            let Some(rows) = response.as_array() else {
                truncated = true;
                continue;
            };
            truncated |= rows.len() >= PAGE;
            for row in rows.iter().take(PAGE) {
                let primary = if is_review {
                    "submitted_at"
                } else {
                    "created_at"
                };
                if let Some(value) = timeline_item(row, is_review, "user", primary) {
                    items.push(value);
                }
            }
        }
    }
    items.sort_by_key(|item| item["createdAt"].as_i64().unwrap_or_default());
    items.truncate(PAGE * 2);
    Ok((items, truncated))
}

fn timeline_item(item: &Value, is_review: bool, user: &str, date: &str) -> Option<Value> {
    let id = item["id"].as_u64()?.to_string();
    let author = item[user]["login"]
        .as_str()
        .or_else(|| item[user]["username"].as_str())?;
    let body = item["body"].as_str().unwrap_or_default();
    let date = item[date]
        .as_str()
        .or_else(|| item["created_at"].as_str())?;
    let created = chrono::DateTime::parse_from_rfc3339(date)
        .ok()?
        .timestamp_millis();
    let mut out = json!({"id":id,"kind":if is_review {"review"}else{"comment"},"author":author,
        "authorUrl":check_url_any(&item[user],&["html_url","web_url"]),"avatarUrl":check_url(&item[user]["avatar_url"]),
        "body":body,"createdAt":created,"url":check_url_any(item,&["html_url","web_url"]).unwrap_or_default()});
    if is_review {
        let state = match item["state"].as_str()? {
            "APPROVED" => "approved",
            "CHANGES_REQUESTED" | "REQUEST_CHANGES" => "changes_requested",
            "COMMENTED" | "COMMENT" => "commented",
            _ => return None,
        };
        out["reviewState"] = json!(state);
    }
    Some(out)
}

pub(crate) async fn check_details(
    client: &ForgeClient,
    repo: &Repository,
    cwd: &Path,
    request: &Value,
) -> Result<Value> {
    if repo.forge() == Forge::Github {
        let id = request["checkRunId"]
            .as_u64()
            .filter(|n| *n > 0)
            .context("check run ID is required")?;
        let path = format!("repos/{}/check-runs/{id}", repo.project_path());
        let row = client.get(repo, cwd, &path).await?;
        let name = row["name"]
            .as_str()
            .context("invalid GitHub check response")?;
        ensure!(
            row["id"].as_u64() == Some(id),
            "forge returned a different check"
        );
        let annotation_path = format!("{path}/annotations?per_page={PAGE}");
        let annotations = client.get(repo, cwd, &annotation_path).await.ok();
        let mut mapped = Vec::new();
        let mut truncated = annotations.is_none();
        if let Some(list) = annotations.as_ref().and_then(Value::as_array) {
            truncated |= list.len() >= PAGE;
            for a in list.iter().take(PAGE) {
                let mut out = serde_json::Map::new();
                for (k, v) in [
                    ("path", "path"),
                    ("startLine", "start_line"),
                    ("endLine", "end_line"),
                    ("annotationLevel", "annotation_level"),
                    ("message", "message"),
                    ("title", "title"),
                    ("rawDetails", "raw_details"),
                ] {
                    if a[v].is_string() || a[v].is_number() {
                        out.insert(k.into(), a[v].clone());
                    }
                }
                mapped.push(Value::Object(out));
            }
        }
        let output = &row["output"];
        let output = output.is_object().then(|| {
            json!({"title":output["title"].as_str(),
            "summary":output["summary"].as_str(),"text":output["text"].as_str()})
        });
        return Ok(
            json!({"checkRunId":id,"name":name,"status":row["status"].as_str(),"conclusion":row["conclusion"].as_str(),
            "url":check_url(&row["html_url"]),"detailsUrl":check_url(&row["details_url"]),
            "output":output,"annotations":mapped,"failedJobs":[],"truncated":truncated}),
        );
    }
    ensure!(
        repo.forge() == Forge::Gitlab,
        "Check detail is not available for this forge"
    );
    let number = request["changeRequestNumber"]
        .as_u64()
        .filter(|v| *v > 0)
        .context("merge request number is required")?;
    let row = client
        .get(repo, cwd, &super::resource(repo, number))
        .await?;
    ensure!(
        row["iid"].as_u64() == Some(number),
        "forge returned a different merge request"
    );
    let pipeline = &row["head_pipeline"];
    let id = pipeline["id"]
        .as_u64()
        .filter(|n| *n > 0)
        .context("merge request has no head pipeline")?;
    if let Some(expected) = request["workflowRunId"].as_u64() {
        ensure!(expected == id, "change request head pipeline has changed");
    }
    let status = pipeline["status"]
        .as_str()
        .context("invalid head pipeline status")?;
    let jobs_path = format!(
        "projects/{}/pipelines/{id}/jobs?per_page={PAGE}",
        repo.encoded_path()
    );
    let jobs = client.get(repo, cwd, &jobs_path).await?;
    let jobs = jobs.as_array().context("invalid GitLab pipeline jobs")?;
    let mut stages: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for job in jobs.iter().take(PAGE) {
        if let (Some(job_id), Some(name), Some(stage), Some(status)) = (
            job["id"].as_u64(),
            job["name"].as_str(),
            job["stage"].as_str(),
            job["status"].as_str(),
        ) {
            stages.entry(stage.into()).or_default().push(
                json!({"id":job_id,"name":name,"stage":stage,"status":status,
                "url":check_url(&job["web_url"]),"allowFailure":job["allow_failure"]==true,
                "durationSeconds":job["duration"].as_f64()}),
            );
        }
    }
    let stages: Vec<_> = stages
        .into_iter()
        .map(|(name, jobs)| {
            let status = if jobs
                .iter()
                .any(|v| v["status"] == "failed" && v["allowFailure"] != true)
            {
                "failed"
            } else if jobs
                .iter()
                .all(|v| matches!(v["status"].as_str(), Some("success" | "skipped")))
            {
                "success"
            } else {
                "pending"
            };
            json!({"name":name,"status":status,"jobs":jobs})
        })
        .collect();
    Ok(
        json!({"checkRunId":request["checkRunId"].as_u64().unwrap_or(id),"workflowRunId":id,"name":"Pipeline",
        "status":status,"url":check_url(&pipeline["web_url"]),"truncated":jobs.len()>=PAGE,
        "pipeline":{"id":id,"status":status,"url":check_url(&pipeline["web_url"]),
        "ref":pipeline["ref"].as_str(),"sha":pipeline["sha"].as_str(),"stages":stages}}),
    )
}

fn check_url(value: &Value) -> Option<&str> {
    let s = value.as_str()?;
    let parsed = Url::parse(s).ok()?;
    (matches!(parsed.scheme(), "https" | "http")
        && parsed.host().is_some()
        && parsed.username().is_empty()
        && parsed.password().is_none())
    .then_some(s)
}

fn check_url_any<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| check_url(&value[*key]))
}
