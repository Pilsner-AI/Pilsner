//! Watch reads use the registered repository, never a supplied URL as a network target.
use crate::{CheckStatus, Forge, ForgeClient, Repository, ReviewDecision, State};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};
use url::Url;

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
        let (item, activity) = tokio::try_join!(
            self.inspect(repo, cwd, number),
            watch_activity(self, repo, cwd, number)
        )?;
        let address = WatchAddress::parse(&item.url)?;
        ensure!(
            address.number == number && address.in_repository(repo).is_ok(),
            "forge returned a different change request"
        );
        ensure!(
            !item
                .warnings
                .iter()
                .any(|warning| warning.contains("checks unavailable")
                    || warning.contains("reviews unavailable")
                    || warning.contains("approvals unavailable")),
            "forge status is incomplete"
        );
        let head_sha = item
            .head_sha
            .context("forge status is missing the head SHA")?;
        let mut ids = HashMap::new();
        let checks: Vec<_> = item
            .checks
            .into_iter()
            .take(100)
            .map(|check| {
                // Configured forge CLIs do not consistently expose a check ID. Use
                // the workflow and context, preserving duplicate names in a snapshot.
                let key = (
                    check.workflow,
                    check.name.chars().take(256).collect::<String>(),
                );
                let occurrence = ids.entry(key.clone()).or_insert(0usize);
                *occurrence += 1;
                let id = serde_json::json!([key.0, key.1, *occurrence]).to_string();
                let state = match check.status {
                    CheckStatus::Pending => WatchCheckState::Pending,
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
}

async fn watch_activity(
    client: &ForgeClient,
    repo: &Repository,
    cwd: &Path,
    number: u64,
) -> Result<Vec<WatchActivity>> {
    // Read a bounded recent snapshot. The daemon keeps identities across
    // observations and never forwards remote comment text into an agent prompt.
    let base = crate::resource(repo, number);
    let items = if repo.forge() == Forge::Gitlab {
        let data = client
            .get(
                repo,
                cwd,
                &format!("{base}/notes?per_page=100&sort=desc&order_by=created_at"),
            )
            .await?;
        activity_rows(&data, "comment", "created_at")?
    } else {
        let (comments, reviews, inline) = if repo.forge() == Forge::Github {
            (
                "per_page=100&sort=created&direction=desc",
                "per_page=100",
                Some("per_page=100&sort=created&direction=desc"),
            )
        } else {
            ("limit=100", "limit=100", None)
        };
        let comments_path = format!(
            "repos/{}/issues/{number}/comments?{comments}",
            repo.project_path()
        );
        let reviews_path = format!("{base}/reviews?{reviews}");
        let (comments, reviews, inline) = tokio::try_join!(
            client.get(repo, cwd, &comments_path),
            client.get(repo, cwd, &reviews_path),
            async {
                if let Some(query) = inline {
                    client
                        .get(repo, cwd, &format!("{base}/comments?{query}"))
                        .await
                        .map(Some)
                } else {
                    Ok(None)
                }
            }
        )?;
        let mut items = activity_rows(&comments, "comment", "created_at")?;
        items.extend(activity_rows(&reviews, "review", "submitted_at")?);
        if let Some(inline) = inline {
            items.extend(activity_rows(&inline, "inline comment", "created_at")?);
        }
        items
    };
    Ok(items)
}

fn activity_rows(
    data: &serde_json::Value,
    kind: &'static str,
    date: &str,
) -> Result<Vec<WatchActivity>> {
    let rows = data.as_array().context("invalid forge activity response")?;
    Ok(rows
        .iter()
        .take(100)
        .filter_map(|row| {
            if row["system"] == true
                || matches!(row["state"].as_str(), Some("PENDING" | "DISMISSED"))
            {
                return None;
            }
            let id = row["id"].as_u64()?;
            let at = chrono::DateTime::parse_from_rfc3339(
                row[date].as_str().or_else(|| row["created_at"].as_str())?,
            )
            .ok()?
            .timestamp_millis();
            let url = ["html_url", "web_url"].iter().find_map(|key| {
                let raw = row[*key].as_str().filter(|s| s.len() <= 2048)?;
                let url = Url::parse(raw).ok()?;
                (url.scheme() == "https"
                    && url.host().is_some()
                    && url.username().is_empty()
                    && url.password().is_none())
                .then(|| raw.to_owned())
            });
            let activity_kind = if kind == "review" && row["state"] == "APPROVED" {
                "approval"
            } else {
                kind
            };
            Some(WatchActivity {
                id: format!("{kind}:{id}"),
                kind: activity_kind,
                url,
                at,
            })
        })
        .collect())
}
