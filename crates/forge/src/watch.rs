//! Watch reads use the registered repository, never a supplied URL as a network target.
use crate::{
    ChangeRequest, Check, CheckStatus, Forge, ForgeClient, Repository, ReviewDecision, State,
};
use crate::{decode, parse, parse_json, resource, strings, tea_review};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Duration,
};
use tokio::time::timeout;

// Retain at most 900 activity identities, below the daemon's 1024-entry history.
// Each source reads at most three pages sequentially, using the CLI's existing
// output limit. The whole read has one deadline, including parallel sources.
const MAX_PAGES: usize = 3;
const MAX_CHECKS: usize = 100;
const READ_BUDGET: Duration = Duration::from_secs(7);

pub struct WatchAddress {
    host: String,
    project: String,
    kind: &'static str,
    pub number: u64,
}

impl WatchAddress {
    pub fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        ensure!(
            input.len() <= 2048
                && !input
                    .chars()
                    .any(|c: char| c.is_control() || c.is_whitespace()),
            "invalid change request URL"
        );
        let (raw_authority, path) = input
            .split_once("://")
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("https"))
            .and_then(|(_, rest)| rest.split_once('/'))
            .context("an HTTPS change request URL is required")?;
        let host = crate::remote::authority(raw_authority)?;
        let (path, _) = path.split_once(['?', '#']).unwrap_or((path, ""));
        let path = path.strip_suffix('/').unwrap_or(path);
        let (project_and_kind, number) = path
            .rsplit_once('/')
            .context("invalid change request path")?;
        let number = number
            .parse::<u64>()
            .ok()
            .filter(|n| {
                (1..=i32::MAX as u64).contains(n) && number.bytes().all(|b| b.is_ascii_digit())
            })
            .context("invalid change request number")?;
        let (project, kind) = [
            ("pull", "/pull"),
            ("pulls", "/pulls"),
            ("-/merge_requests", "/-/merge_requests"),
        ]
        .into_iter()
        .find_map(|(kind, suffix)| {
            project_and_kind
                .strip_suffix(suffix)
                .map(|project| (project, kind))
        })
        .context("invalid change request path")?;
        let pieces = project.split('/').collect::<Vec<_>>();
        ensure!(
            (2..=16).contains(&pieces.len())
                && (kind == "-/merge_requests" || pieces.len() == 2)
                && pieces.iter().all(|part| crate::remote::piece(part)),
            "invalid change request repository"
        );
        Ok(Self {
            host,
            project: project.to_owned(),
            kind,
            number,
        })
    }

    pub fn in_repository(&self, repo: &Repository) -> Result<String> {
        let kind = match repo.forge() {
            Forge::Github => "pull",
            Forge::Gitlab => "-/merge_requests",
            _ => "pulls",
        };
        let project = if repo.forge() == Forge::Gitlab {
            repo.project_path().to_owned()
        } else {
            repo.project_path().to_ascii_lowercase()
        };
        ensure!(
            kind == self.kind
                && repo.host() == self.host
                && (project == self.project
                    || repo.forge() != Forge::Gitlab
                        && project.eq_ignore_ascii_case(&self.project)),
            "change request is outside the registered forge repository"
        );
        Ok(format!(
            "https://{}/{project}/{kind}/{}",
            self.host, self.number
        ))
    }

    pub fn matches(&self, canonical: &str) -> bool {
        Self::parse(canonical).is_ok_and(|stored| {
            self.host == stored.host
                && self.kind == stored.kind
                && self.number == stored.number
                && (self.project == stored.project
                    || self.kind != "-/merge_requests"
                        && self.project.eq_ignore_ascii_case(&stored.project))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WatchCheckState {
    Pending,
    Failed,
    Passed,
    Neutral,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchCheck {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub state: WatchCheckState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchStatus {
    pub state: State,
    pub head_sha: String,
    pub checks_state: WatchCheckState,
    pub checks: Vec<WatchCheck>,
    pub review_decision: Option<String>,
}

pub struct WatchActivity {
    pub id: String,
    pub kind: &'static str,
    pub url: Option<String>,
    pub at: i64,
}

pub struct WatchSnapshot {
    pub status: WatchStatus,
    pub activity: Vec<WatchActivity>,
}

impl ForgeClient {
    pub(crate) async fn watch_snapshot(
        &self,
        repo: &Repository,
        cwd: &Path,
        number: u64,
    ) -> Result<WatchSnapshot> {
        timeout(READ_BUDGET, self.read_watch_snapshot(repo, cwd, number))
            .await
            .context("forge watch read timed out")?
    }

    async fn read_watch_snapshot(
        &self,
        repo: &Repository,
        cwd: &Path,
        number: u64,
    ) -> Result<WatchSnapshot> {
        let (mut item, (activity, tea_decision)) = tokio::try_join!(
            self.watch_inspect(repo, cwd, number),
            self.watch_activity(repo, cwd, number)
        )?;
        let address = WatchAddress::parse(&item.url)?;
        ensure!(
            address.number == number
                && item.number == number
                && address.in_repository(repo).is_ok(),
            "forge returned a different change request"
        );
        if repo.forge().tea() {
            item.review_decision = tea_decision;
        }
        ensure!(
            item.checks.len() <= MAX_CHECKS,
            "forge watch check limit reached"
        );
        let head_sha = item
            .head_sha
            .context("forge status is missing the head SHA")?;
        let mut ids = HashMap::new();
        let checks: Vec<_> = item
            .checks
            .into_iter()
            .map(|check| {
                // Configured forge CLIs do not consistently expose a check ID. Use
                // the workflow and context, preserving duplicate names in a snapshot.
                let key = (
                    check
                        .workflow
                        .map(|name| name.chars().take(256).collect::<String>()),
                    check.name.chars().take(256).collect::<String>(),
                );
                let occurrence = ids.entry(key.clone()).or_insert(0usize);
                *occurrence += 1;
                let id = serde_json::json!([key.0, key.1, *occurrence]).to_string();
                let state = match check.status {
                    CheckStatus::Pending | CheckStatus::Unknown => WatchCheckState::Pending,
                    CheckStatus::Failure => WatchCheckState::Failed,
                    CheckStatus::Success => WatchCheckState::Passed,
                    _ => WatchCheckState::Neutral,
                };
                WatchCheck {
                    id,
                    name: key.1,
                    url: check.url.filter(|url| url.len() <= 2048),
                    state,
                }
            })
            .collect();
        let checks_state = [
            WatchCheckState::Failed,
            WatchCheckState::Pending,
            WatchCheckState::Passed,
        ]
        .into_iter()
        .find(|&state| checks.iter().any(|check| check.state == state))
        .unwrap_or(WatchCheckState::Neutral);
        let review_decision = item.review_decision.map(|decision| {
            match decision {
                ReviewDecision::Approved => "APPROVED",
                ReviewDecision::ChangesRequested => "CHANGES_REQUESTED",
                ReviewDecision::Pending => "REVIEW_REQUIRED",
            }
            .into()
        });
        Ok(WatchSnapshot {
            status: WatchStatus {
                state: item.state,
                head_sha,
                checks_state,
                checks,
                review_decision,
            },
            activity,
        })
    }
    async fn watch_inspect(
        &self,
        repo: &Repository,
        cwd: &Path,
        number: u64,
    ) -> Result<ChangeRequest> {
        if repo.forge() == Forge::Github {
            let value = self.github_view(repo, cwd, number).await?;
            // gh pr view can return a bounded GraphQL rollup without page info.
            // Treat a full page as ambiguous, rather than declaring it passed.
            match value.get("statusCheckRollup") {
                Some(Value::Null) => (),
                Some(Value::Array(rows)) => {
                    ensure!(rows.len() < MAX_CHECKS, "forge watch check limit reached");
                    ensure!(
                        rows.iter().all(|row| parse::required(row, "name").is_ok()
                            || parse::required(row, "context").is_ok()),
                        "invalid forge check response"
                    );
                }
                _ => anyhow::bail!("forge checks unavailable"),
            }
            return decode(repo, &value, true);
        }

        let base = resource(repo, number);
        let raw = self.get(repo, cwd, &base).await?;
        let mut item = decode(repo, &raw, true)?;
        if repo.forge() == Forge::Gitlab {
            let approvals = format!("{base}/approvals");
            let pipeline = raw["head_pipeline"]["id"].as_u64().filter(|id| *id > 0);
            let (approval, jobs) = tokio::try_join!(self.get(repo, cwd, &approvals), async {
                if let Some(id) = pipeline {
                    self.watch_pages(
                        repo,
                        cwd,
                        &format!("projects/{}/pipelines/{id}/jobs", repo.encoded_path()),
                        "",
                    )
                    .await
                } else {
                    Ok(Vec::new())
                }
            })?;
            ensure!(approval.is_object(), "invalid forge approvals response");
            item.review_decision = if approval["approved"] == true
                || approval["approvals_required"]
                    .as_u64()
                    .is_some_and(|n| n > 0)
                    && approval["approvals_left"].as_u64() == Some(0)
            {
                Some(ReviewDecision::Approved)
            } else if approval["approvals_left"].as_u64().is_some_and(|n| n > 0) {
                Some(ReviewDecision::Pending)
            } else {
                None
            };
            // Keep the pipeline's state: individual jobs can all pass while the
            // pipeline itself is pending or unsuccessful.
            item.checks
                .extend(watch_checks(jobs, "name", "web_url", Some("stage"))?);
        } else {
            let sha = item
                .head_sha
                .as_deref()
                .context("forge status is missing the head SHA")?;
            let endpoint = format!("repos/{}/commits/{sha}/statuses", repo.project_path());
            let statuses = self.watch_pages(repo, cwd, &endpoint, "").await?;
            item.checks = watch_checks(statuses, "context", "target_url", None)?;
        }
        Ok(item)
    }

    async fn watch_activity(
        &self,
        repo: &Repository,
        cwd: &Path,
        number: u64,
    ) -> Result<(Vec<WatchActivity>, Option<ReviewDecision>)> {
        let base = resource(repo, number);
        if repo.forge() == Forge::Gitlab {
            let rows = self
                .watch_pages(
                    repo,
                    cwd,
                    &format!("{base}/notes"),
                    "&sort=desc&order_by=created_at",
                )
                .await?;
            return Ok((activity_rows(&rows, "comment", "created_at")?, None));
        }
        let query = if repo.forge() == Forge::Github {
            "&sort=created&direction=desc"
        } else {
            ""
        };
        let comments_path = format!("repos/{}/issues/{number}/comments", repo.project_path());
        let reviews_path = format!("{base}/reviews");
        let (comments, reviews, inline) = tokio::try_join!(
            self.watch_pages(repo, cwd, &comments_path, query),
            self.watch_pages(repo, cwd, &reviews_path, ""),
            async {
                if repo.forge() == Forge::Github {
                    self.watch_pages(repo, cwd, &format!("{base}/comments"), query)
                        .await
                } else {
                    Ok(Vec::new())
                }
            }
        )?;
        let decision = if repo.forge().tea() {
            tea_review(&reviews)
        } else {
            None
        };
        let mut items = activity_rows(&comments, "comment", "created_at")?;
        items.extend(activity_rows(&reviews, "review", "submitted_at")?);
        items.extend(activity_rows(&inline, "inline comment", "created_at")?);
        Ok((items, decision))
    }

    async fn watch_pages(
        &self,
        repo: &Repository,
        cwd: &Path,
        endpoint: &str,
        query: &str,
    ) -> Result<Vec<Value>> {
        let (limit, size) = if repo.forge().tea() {
            ("limit", 50)
        } else {
            ("per_page", 100)
        };
        let mut items = Vec::new();
        for page in 1..=MAX_PAGES {
            let path = format!("{endpoint}?{limit}={size}&page={page}{query}");
            let args = if repo.forge().tea() {
                self.tea_args(repo, &path)?
            } else {
                strings([
                    "api",
                    "--hostname",
                    repo.host(),
                    "--method",
                    "GET",
                    &path,
                    "-i",
                ])
            };
            let tool = self
                .tool(repo.forge())
                .context("forge CLI is not configured")?;
            let output = self.command(tool, cwd, args, None).await?;
            ensure!(output.status.success(), "forge watch page request failed");
            let (headers, body) =
                page_response(&output.stdout, &output.stderr, repo.forge().tea())?;
            let Value::Array(mut rows) = parse_json(body)? else {
                anyhow::bail!("invalid forge watch page");
            };
            ensure!(
                rows.len() <= size,
                "forge watch page exceeded requested size"
            );
            let more = has_next_page(headers, page, rows.len(), size, items.len())?;
            items.append(&mut rows);
            if !more {
                return Ok(items);
            }
        }
        anyhow::bail!("forge watch page limit reached")
    }
}

// GH and glab put headers in stdout. Some tea versions put them in stderr.
fn page_response<'a>(stdout: &'a [u8], stderr: &'a [u8], tea: bool) -> Result<(&'a str, &'a [u8])> {
    let (response, separate_body) = if stdout.starts_with(b"HTTP/") {
        (stdout, None)
    } else if tea {
        let start = if stderr.starts_with(b"HTTP/") {
            0
        } else {
            stderr
                .windows(6)
                .position(|bytes| bytes == b"\nHTTP/")
                .map(|offset| offset + 1)
                .context("tea did not report an HTTP status")?
        };
        (&stderr[start..], Some(stdout))
    } else {
        // Accept clients that return only JSON. A full page still needs a probe.
        return Ok(("", stdout));
    };
    let mut offset = 0;
    let end = response
        .split_inclusive(|byte| *byte == b'\n')
        .find_map(|line| {
            offset += line.len();
            matches!(line, b"\n" | b"\r\n").then_some(offset)
        });
    let (header, body) = match (separate_body, end) {
        (Some(body), Some(end)) => (&response[..end], body),
        (Some(body), None) => (response, body),
        (None, Some(end)) => (&response[..end], &response[end..]),
        (None, None) => anyhow::bail!("invalid forge watch response headers"),
    };
    let header = std::str::from_utf8(header).context("invalid forge watch response headers")?;
    let code = header
        .split_ascii_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .context("invalid forge watch HTTP status")?;
    ensure!(
        (200..300).contains(&code),
        "forge watch page returned HTTP {code}"
    );
    Ok((header, body))
}

fn has_next_page(
    headers: &str,
    page: usize,
    len: usize,
    size: usize,
    previous: usize,
) -> Result<bool> {
    let mut link = None;
    let mut total = None;
    for (name, value) in headers
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
    {
        let value = value.trim();
        if name.eq_ignore_ascii_case("x-next-page") {
            if value.is_empty() {
                return Ok(false);
            }
            ensure!(
                value.parse::<usize>().ok() == Some(page + 1),
                "invalid forge next page"
            );
            return Ok(true);
        }
        if name.eq_ignore_ascii_case("link") {
            let next = value.split(',').any(|part| {
                part.rsplit_once('>').is_some_and(|(_, parameters)| {
                    parameters
                        .split(';')
                        .map(str::trim)
                        .any(|param| matches!(param, "rel=next" | r#"rel="next""#))
                })
            });
            link = Some(link.unwrap_or(false) || next);
        }
        if name.eq_ignore_ascii_case("x-total-count") || name.eq_ignore_ascii_case("x-total") {
            total = Some(
                value
                    .parse::<usize>()
                    .ok()
                    .context("invalid forge total count")?,
            );
        }
    }
    Ok(link.unwrap_or_else(|| total.map_or(len == size, |total| previous + len < total)))
}

fn watch_checks(
    rows: Vec<Value>,
    name: &str,
    url: &str,
    workflow: Option<&str>,
) -> Result<Vec<Check>> {
    rows.into_iter()
        .map(|row| {
            Ok(parse::check(
                parse::required(&row, name)?,
                parse::required(&row, "status").or_else(|_| parse::required(&row, "state"))?,
                parse::optional(&row, url),
                workflow.and_then(|key| parse::optional(&row, key)),
            ))
        })
        .collect()
}

fn activity_rows(rows: &[Value], kind: &'static str, date: &str) -> Result<Vec<WatchActivity>> {
    let mut activity = Vec::new();
    let mut seen = HashSet::new();
    for row in rows {
        if row["system"] == true
            || row["dismissed"] == true
            || matches!(row["state"].as_str(), Some("PENDING" | "DISMISSED"))
        {
            continue;
        }
        let id = row["id"]
            .as_u64()
            .context("invalid forge activity identity")?;
        if !seen.insert(id) {
            continue;
        }
        let at = row[date]
            .as_str()
            .or_else(|| row["created_at"].as_str())
            .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
            .context("invalid forge activity time")?
            .timestamp_millis();
        let url = ["html_url", "web_url"].iter().find_map(|key| {
            let raw = row[*key].as_str().filter(|s| s.len() <= 2048)?;
            let (base, fragment) = raw.split_once('#')?;
            WatchAddress::parse(base).ok()?;
            [
                "issuecomment-",
                "discussion_r",
                "pullrequestreview-",
                "note_",
            ]
            .iter()
            .any(|prefix| {
                fragment.strip_prefix(prefix).is_some_and(|rest| {
                    rest.bytes().all(|b| b.is_ascii_digit()) && rest.parse::<u64>().ok() == Some(id)
                })
            })
            .then(|| raw.to_owned())
        });
        let activity_kind = if kind == "review" && row["state"] == "APPROVED" {
            "approval"
        } else {
            kind
        };
        activity.push(WatchActivity {
            id: format!("{kind}:{id}"),
            kind: activity_kind,
            url,
            at,
        });
    }
    Ok(activity)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{Hosts, Tools};
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

    fn fixture(root: &Path, name: &str, body: &str) -> PathBuf {
        let path = root.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[tokio::test]
    async fn gitlab_keeps_pending_pipeline_and_reads_notes_after_short_page() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cli = fixture(
            dir.path(),
            "glab",
            r#"
[ "$1 $2 $3 $4 $5" = "api --hostname gitlab.com --method GET" ]
case "$6" in
  "projects/team%2Ffixture/merge_requests/7")
    printf '%s\n' '{"iid":7,"title":"Fixture","web_url":"https://gitlab.com/team/fixture/-/merge_requests/7","state":"opened","target_branch":"main","source_branch":"topic","sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","head_pipeline":{"id":5,"status":"running"}}' ;;
  */approvals) printf '%s\n' '{"approvals_left":1}' ;;
  */jobs\?*)
    printf '%s\n' '[{"name":"verify","status":"success"}]' ;;
  */notes\?per_page=100\&page=1\&sort=desc\&order_by=created_at)
    [ "$7" = "-i" ]
    printf 'HTTP/2 200\r\nX-Next-Page: 2\r\n\r\n%s\n' '[{"id":1,"system":true}]' ;;
  */notes\?per_page=100\&page=2\&sort=desc\&order_by=created_at)
    printf 'HTTP/2 200\r\nX-Next-Page: \r\n\r\n%s\n' '[{"id":2,"created_at":"2025-01-01T00:00:00Z"}]' ;;
  *) exit 1 ;;
esac
"#,
        );
        let client = ForgeClient::new(
            Tools {
                glab: Some(cli),
                ..Tools::default()
            },
            Hosts::default(),
        );
        let repo = client.parse_remote("git@gitlab.com:team/fixture.git")?;
        let snapshot = client.watch_snapshot(&repo, dir.path(), 7).await?;
        assert_eq!(snapshot.status.checks_state, WatchCheckState::Pending);
        assert_eq!(
            snapshot.status.review_decision.as_deref(),
            Some("REVIEW_REQUIRED")
        );
        assert_eq!(snapshot.activity.len(), 1);
        assert_eq!(snapshot.activity[0].id, "comment:2");
        Ok(())
    }

    #[tokio::test]
    async fn tea_reads_review_decision_from_page_two_of_stderr_headers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cli = fixture(
            dir.path(),
            "tea",
            r#"
[ "$1 $2 $3 $4" = "api --login trusted -i" ]
case "$5" in
  "repos/team/fixture/pulls/7")
    printf 'HTTP/2 200\n\n%s\n' '{"number":7,"title":"Fixture","html_url":"https://codeberg.org/team/fixture/pulls/7","state":"open","base":{"ref":"main"},"head":{"ref":"topic","sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}' ;;
  */statuses\?limit=50\&page=1)
    printf 'HTTP/2 200\n\n%s\n' '[{"context":"CI","status":"success"}]' ;;
  */comments\?limit=50\&page=1)
    printf 'HTTP/2 200\n\n[]\n' ;;
  */reviews\?limit=50\&page=1)
    printf 'tea fixture\nHTTP/2 200\nX-Total-Count: 2\n\n' >&2
    printf '%s\n' '[{"id":1,"state":"COMMENTED","submitted_at":"2025-01-01T00:00:00Z","user":{"id":3}}]' ;;
  */reviews\?limit=50\&page=2)
    printf 'tea fixture\nHTTP/2 200\nX-Total-Count: 2\n\n' >&2
    printf '%s\n' '[{"id":2,"state":"APPROVED","submitted_at":"2025-01-01T00:00:00Z","user":{"id":3}}]' ;;
  *) exit 1 ;;
esac
"#,
        );
        let client = ForgeClient::new(
            Tools {
                tea: Some(cli),
                tea_logins: [("codeberg.org".into(), "trusted".into())].into(),
                ..Tools::default()
            },
            Hosts::default(),
        );
        let repo = client.parse_remote("git@codeberg.org:team/fixture.git")?;
        let snapshot = client.watch_snapshot(&repo, dir.path(), 7).await?;
        assert_eq!(snapshot.status.checks_state, WatchCheckState::Passed);
        assert_eq!(snapshot.status.review_decision.as_deref(), Some("APPROVED"));
        assert_eq!(snapshot.activity.len(), 2);
        assert_eq!(snapshot.activity[1].id, "review:2");
        assert_eq!(snapshot.activity[1].kind, "approval");
        Ok(())
    }
}
