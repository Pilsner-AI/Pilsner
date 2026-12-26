//! Filter-specific Linear scope transitions, adapted from Paseo Hub
//! hub/src/triggers/linear/{events,match}.ts (FSL-1.1-ALv2).
use super::Filters;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(crate) struct Issue {
    pub(crate) project: Option<String>,
    state: Option<String>,
    assignee: Option<String>,
    labels: BTreeSet<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Scope {
    pub(crate) after: Issue,
    pub(crate) before: Option<Issue>,
}

pub(crate) fn scope_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn id(input: &Value) -> Option<String> {
    input.as_str().filter(|s| scope_id(s)).map(str::to_owned)
}

fn labels(input: &Value) -> Option<BTreeSet<String>> {
    let labels = input.as_array()?;
    if labels.len() > 128 {
        return None;
    }
    labels
        .iter()
        .map(|label| id(label).or_else(|| id(&label["id"])))
        .collect()
}

impl Issue {
    pub(crate) fn read(issue: &Value) -> Option<Self> {
        if !issue.is_object() {
            return None;
        }
        let relation = |direct: &str, expanded: &str| match issue.get(direct) {
            None => Some(id(&issue[expanded]["id"])),
            Some(v) if v.is_null() => Some(None),
            Some(v) => id(v).map(Some),
        };
        let labels = match issue.get("labelIds").or_else(|| issue.get("labels")) {
            None | Some(Value::Null) => BTreeSet::new(),
            Some(value) => labels(value)?,
        };
        Some(Self {
            project: relation("projectId", "project")?,
            state: relation("stateId", "state")?,
            assignee: relation("assigneeId", "assignee")?,
            labels,
        })
    }

    pub(crate) fn earlier(&self, patch: &Value) -> Option<Self> {
        let previous = |key: &str, current: &Option<String>| match patch.get(key) {
            None => Some(current.clone()),
            Some(v) if v.is_null() => Some(None),
            Some(v) => id(v).map(Some),
        };
        let labels = match patch.get("labelIds") {
            None => self.labels.clone(),
            Some(Value::Null) => BTreeSet::new(),
            Some(value) => labels(value)?,
        };
        Some(Self {
            project: previous("projectId", &self.project)?,
            state: previous("stateId", &self.state)?,
            assignee: previous("assigneeId", &self.assignee)?,
            labels,
        })
    }

    pub(crate) fn reassigned(&self, before: &Self) -> bool {
        self.assignee.is_some() && self.assignee != before.assignee
    }

    fn permits(&self, filter: &Filters) -> bool {
        let allows = |set: Option<&[String]>, value: Option<&String>| {
            set.is_none_or(|ids| value.is_some_and(|id| ids.contains(id)))
        };
        filter
            .project
            .as_ref()
            .is_none_or(|id| self.project.as_ref() == Some(id))
            && allows(filter.states.as_deref(), self.state.as_ref())
            && allows(filter.assignees.as_deref(), self.assignee.as_ref())
            && filter.labels.iter().all(|id| self.labels.contains(id))
            && filter
                .exclude_labels
                .iter()
                .all(|id| !self.labels.contains(id))
    }
}

impl Scope {
    pub(crate) fn permits(&self, source: &str, filter: &Filters) -> bool {
        self.after.permits(filter)
            && (source != "linear.issue_entered_scope"
                || self
                    .before
                    .as_ref()
                    .is_none_or(|before| !before.permits(filter)))
    }
}
