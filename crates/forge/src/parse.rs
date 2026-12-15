use crate::{
    ChangeRequest, Check, CheckStatus, ChecksStatus, Mergeable, Repository, ReviewDecision, State,
};
use anyhow::{Context, Result};
use serde_json::Value;

pub(crate) fn github(item: &Value, repo: &Repository, detailed: bool) -> Result<ChangeRequest> {
    let (url, base, head, sha) = if detailed {
        ("url", "baseRefName", "headRefName", "headRefOid")
    } else {
        ("html_url", "base/ref", "head/ref", "head/sha")
    };
    let native_state = required(item, "state")?;
    let merged = native_state.eq_ignore_ascii_case("merged")
        || item["merged"] == true
        || optional(item, "merged_at").is_some();
    let mut pr = core(item, repo, ["number", url, base, head, sha], merged)?;
    pr.is_draft = item[if detailed { "isDraft" } else { "draft" }] == true;
    pr.mergeable = match item["mergeable"].as_str() {
        Some("MERGEABLE") => Mergeable::Mergeable,
        Some("CONFLICTING") => Mergeable::Conflicting,
        _ => Mergeable::Unknown,
    };
    pr.review_decision = match item["reviewDecision"].as_str() {
        Some("APPROVED") => Some(ReviewDecision::Approved),
        Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
        Some("REVIEW_REQUIRED") => Some(ReviewDecision::Pending),
        _ => None,
    };
    if let Some(checks) = item["statusCheckRollup"].as_array() {
        pr.checks = checks
            .iter()
            .filter_map(|job| {
                let name = optional(job, "name").or_else(|| optional(job, "context"))?;
                let state = optional(job, "conclusion")
                    .or_else(|| optional(job, "state"))
                    .or_else(|| optional(job, "status"))
                    .unwrap_or("");
                Some(check(
                    name,
                    state,
                    optional(job, "detailsUrl").or_else(|| optional(job, "targetUrl")),
                    optional(job, "workflowName"),
                ))
            })
            .collect();
    }
    pr.updated_at =
        optional(item, if detailed { "updatedAt" } else { "updated_at" }).map(str::to_owned);
    pr.finish();
    Ok(pr)
}

pub(crate) fn gitlab(item: &Value, repo: &Repository) -> Result<ChangeRequest> {
    let merged = item["state"] == "merged";
    let mut pr = core(
        item,
        repo,
        ["iid", "web_url", "target_branch", "source_branch", "sha"],
        merged,
    )?;
    pr.is_draft = item["draft"] == true || item["work_in_progress"] == true;
    pr.body = optional(item, "description").map(str::to_owned);
    pr.mergeable = if item["has_conflicts"] == true || item["detailed_merge_status"] == "conflict" {
        Mergeable::Conflicting
    } else if item["merge_status"] == "can_be_merged"
        || item["detailed_merge_status"] == "mergeable"
    {
        Mergeable::Mergeable
    } else {
        Mergeable::Unknown
    };
    pr.updated_at = optional(item, "updated_at").map(str::to_owned);
    let pipeline = &item["head_pipeline"];
    if let Some(status) = optional(pipeline, "status") {
        pr.checks.push(check(
            "Pipeline",
            status,
            optional(pipeline, "web_url"),
            None,
        ));
    }
    pr.finish();
    Ok(pr)
}

pub(crate) fn tea(item: &Value, repo: &Repository) -> Result<ChangeRequest> {
    let merged = item["merged"] == true || optional(item, "merged_at").is_some();
    let mut pr = core(
        item,
        repo,
        ["number", "html_url", "base/ref", "head/ref", "head/sha"],
        merged,
    )?;
    pr.is_draft = item["draft"] == true;
    pr.mergeable = match item["mergeable"].as_bool() {
        Some(true) => Mergeable::Mergeable,
        Some(false) => Mergeable::Conflicting,
        _ => Mergeable::Unknown,
    };
    pr.updated_at = optional(item, "updated_at").map(str::to_owned);
    Ok(pr)
}

fn core(item: &Value, repo: &Repository, paths: [&str; 5], merged: bool) -> Result<ChangeRequest> {
    let [number, url, base, head, sha] = paths;
    let number = item[number]
        .as_u64()
        .filter(|n| *n > 0)
        .context("forge response has no change request number")?;
    let url = web_url(required(item, url)?).context("invalid change request URL")?;
    let state = if merged {
        State::Merged
    } else {
        match required(item, "state")?.to_ascii_lowercase().as_str() {
            "open" | "opened" | "reopened" => State::Open,
            "closed" | "locked" => State::Closed,
            "merged" => State::Merged,
            _ => anyhow::bail!("unsupported change request state"),
        }
    };
    let labels = item["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().or_else(|| v["name"].as_str()).map(str::to_owned))
        .take(100)
        .collect();
    Ok(ChangeRequest {
        forge: repo.forge(),
        project_path: repo.project_path().into(),
        number,
        title: required(item, "title")?.into(),
        url,
        state,
        body: optional(item, "body").map(str::to_owned),
        base_ref_name: required(item, base)?.into(),
        head_ref_name: required(item, head)?.into(),
        head_sha: optional(item, sha)
            .filter(|s| valid_sha(s))
            .map(str::to_owned),
        is_merged: state == State::Merged,
        is_draft: false,
        mergeable: Mergeable::Unknown,
        review_decision: None,
        checks: Vec::new(),
        checks_status: ChecksStatus::None,
        labels,
        updated_at: None,
        warnings: Vec::new(),
    })
}

pub(crate) fn optional<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    if key.contains('/') {
        item.pointer(&format!("/{key}"))?.as_str()
    } else {
        item[key].as_str()
    }
}

pub(crate) fn required<'a>(item: &'a Value, key: &str) -> Result<&'a str> {
    optional(item, key)
        .filter(|s| !s.is_empty())
        .with_context(|| format!("forge response is missing {key}"))
}

pub(crate) fn check(name: &str, state: &str, url: Option<&str>, workflow: Option<&str>) -> Check {
    let status = match state.to_ascii_lowercase().as_str() {
        "success" | "passed" => CheckStatus::Success,
        "failure" | "failed" | "error" | "timed_out" | "action_required" | "startup_failure" => {
            CheckStatus::Failure
        }
        "cancelled" | "canceled" | "stale" => CheckStatus::Cancelled,
        "skipped" | "neutral" | "not_applicable" => CheckStatus::Skipped,
        "queued"
        | "running"
        | "pending"
        | "in_progress"
        | "created"
        | "waiting"
        | "requested"
        | "manual"
        | "scheduled"
        | "waiting_for_resource"
        | "preparing" => CheckStatus::Pending,
        _ => CheckStatus::Unknown,
    };
    Check {
        name: name.to_owned(),
        status,
        url: url.and_then(web_url),
        workflow: workflow.map(str::to_owned),
    }
}

fn web_url(s: &str) -> Option<String> {
    let parsed = url::Url::parse(s).ok()?;
    (matches!(parsed.scheme(), "http" | "https")
        && parsed.host().is_some()
        && parsed.username().is_empty()
        && parsed.password().is_none())
    .then(|| s.to_owned())
}

pub(crate) fn valid_sha(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// tea includes headers to distinguish a 2xx response from error JSON; some
/// releases place headers on stderr instead of stdout.
pub(crate) fn tea_body(stdout: &[u8], stderr: &[u8]) -> Result<(u16, Vec<u8>)> {
    fn parse(bytes: &[u8]) -> Option<(u16, &[u8])> {
        let line = bytes.split(|b| *b == b'\n').next()?;
        let line = std::str::from_utf8(line).ok()?;
        if !line.starts_with("HTTP/") {
            return None;
        }
        let code = line.split_ascii_whitespace().nth(1)?.parse().ok()?;
        let remainder = bytes
            .windows(4)
            .position(|buf| buf == b"\r\n\r\n")
            .map(|i| &bytes[i + 4..])
            .or_else(|| {
                bytes
                    .windows(2)
                    .position(|buf| buf == b"\n\n")
                    .map(|i| &bytes[i + 2..])
            })
            .unwrap_or(&[]);
        Some((code, remainder))
    }
    if let Some((status, body)) = parse(stdout) {
        return Ok((status, body.to_vec()));
    }
    if let Some((status, _)) = stderr
        .split_inclusive(|&byte| byte == b'\n')
        .find_map(parse)
    {
        return Ok((status, stdout.to_vec()));
    }
    anyhow::bail!("tea did not report an HTTP status")
}
