use super::inputs::{Manual, safe_name};
use crate::hub::triggers::Listing;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use uuid::Uuid;

const MAX_WORKFLOWS: usize = 32;

pub(super) struct Candidate {
    pub name: String,
    pub manual: Manual,
    pub revision: Option<Uuid>,
}

impl Candidate {
    pub(super) fn applies_to(&self, pinned: Option<Uuid>) -> bool {
        pinned.is_none_or(|id| self.revision == Some(id))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectWorkflow {
    name: String,
    revision_id: Uuid,
    inputs: Box<RawValue>,
}

pub(super) fn available(listing: &Listing, requested: Option<&str>) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for row in &listing.triggers {
        if row.enabled
            && requested.is_none_or(|name| name == row.name)
            && safe_name(&row.name)
            && let Some(manual) = Manual::parse(&row.yaml, &row.format)
        {
            candidates.push(Candidate {
                name: row.name.clone(),
                manual,
                revision: row.revision,
            });
        }
    }
    if let Some(workflows) = listing
        .project_workflows
        .as_deref()
        .and_then(project_workflows)
    {
        for (name, workflow) in workflows {
            if requested.is_some_and(|requested| requested != name)
                || listing.triggers.iter().any(|row| row.name == name)
            {
                continue;
            }
            if let Some(workflow) = workflow
                && let Some(manual) = Manual::from_project(&workflow.inputs)
            {
                candidates.push(Candidate {
                    name,
                    manual,
                    revision: Some(workflow.revision_id),
                });
            }
        }
    }
    candidates.sort_by(|a, b| a.name.cmp(&b.name));
    candidates
}

fn project_workflows(raw: &RawValue) -> Option<BTreeMap<String, Option<ProjectWorkflow>>> {
    let rows: Vec<Box<RawValue>> = serde_json::from_str(raw.get()).ok()?;
    if rows.len() > MAX_WORKFLOWS {
        return None;
    }
    let mut workflows = BTreeMap::new();
    for row in rows {
        if let Ok(workflow) = serde_json::from_str::<ProjectWorkflow>(row.get())
            && safe_name(&workflow.name)
        {
            // Repeated names cannot identify a single selection.
            workflows
                .entry(workflow.name.clone())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(workflow));
        }
    }
    Some(workflows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json, value::to_raw_value};

    fn workflow(name: &str, inputs: Value) -> Value {
        json!({
            "name": name, "revisionId": Uuid::from_u128(1), "inputs": inputs,
        })
    }

    fn standalone(name: &str, enabled: bool, event: &str) -> crate::hub::triggers::Trigger {
        serde_json::from_value(json!({
            "id": Uuid::from_u128(2),
            "name": name, "enabled": enabled,
            "format": "single_run", "revisionId": Uuid::from_u128(3),
            "yaml": format!("on: {{{event}: {{}}}}"),
        }))
        .unwrap()
    }

    #[test]
    fn combines_sorted_candidates_and_respects_all_standalone_names() {
        let listing = Listing {
            triggers: vec![
                standalone("same", true, "manual.run"),
                standalone("disabled", false, "manual.run"),
                standalone("schedule", true, "schedule.tick"),
                standalone("middle", true, "manual.run"),
            ],
            project_workflows: Some(
                to_raw_value(&json!([
                    workflow("same", json!({})),
                    workflow("disabled", json!({})),
                    workflow("schedule", json!({})),
                    workflow(
                        "first",
                        json!({"stage": {"type": "string", "choices":["test","production"]}})
                    ),
                ]))
                .unwrap(),
            ),
        };
        let candidates = available(&listing, None);
        let names: Vec<_> = candidates.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["first", "middle", "same"]);
        assert_eq!(candidates[0].revision, Some(Uuid::from_u128(1)));
        assert_eq!(candidates[2].revision, Some(Uuid::from_u128(3)));
        assert!(available(&listing, Some("disabled")).is_empty());
        assert!(available(&listing, Some("schedule")).is_empty());
        assert_eq!(available(&listing, Some("first")).len(), 1);
        assert!(candidates[0].applies_to(Some(Uuid::from_u128(1))));
        assert!(!candidates[0].applies_to(Some(Uuid::from_u128(4))));
    }

    #[test]
    fn ignores_unsafe_or_ambiguous_rows_without_losing_other_workflows() {
        let listing = Listing {
            project_workflows: Some(
                to_raw_value(&json!([
                    workflow("duplicate", json!({})),
                    workflow("invalid-name\x1b", json!({})),
                    workflow(
                        "invalid-choice",
                        json!({"stage":{"type":"string","choices":[1]}})
                    ),
                    workflow("duplicate", json!({})),
                    workflow("usable", json!({"dry":{"type":"boolean","default":false}})),
                ]))
                .unwrap(),
            ),
            ..Listing::default()
        };
        let candidates = available(&listing, None);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].name, "usable");
    }

    #[test]
    fn bounds_workflow_rows() {
        let make_listing = |count| Listing {
            project_workflows: Some(
                to_raw_value(
                    &(0..count)
                        .map(|index| workflow(&format!("flow-{index}"), json!({})))
                        .collect::<Vec<_>>(),
                )
                .unwrap(),
            ),
            ..Listing::default()
        };
        assert_eq!(available(&make_listing(32), None).len(), 32);
        assert!(available(&make_listing(33), None).is_empty());
    }
}
