//! Only compiled first-party instructions have an installable name.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

macro_rules! bundle {
    ($($name:literal),+ $(,)?) => {
        &[$(($name, include_str!(concat!("../../skills/", $name, "/SKILL.md")))),+]
    };
}

pub(super) const BUNDLE: &[(&str, &str)] = bundle!(
    "pilsner",
    "pilsner-advisor",
    "pilsner-committee",
    "pilsner-handoff",
    "pilsner-help",
);

pub(super) type Names = BTreeSet<String>;
pub(super) const RETIRED: &str = "paseo-loop";

pub(super) fn available() -> Names {
    BUNDLE.iter().map(|(name, _)| (*name).into()).collect()
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Selection {
    #[default]
    All,
    Custom {
        skills: Names,
    },
}

impl Selection {
    pub fn desired(&self) -> Result<Names> {
        let all = available();
        if let Self::Custom { skills } = self {
            ensure!(skills.is_subset(&all), "unknown bundled skill");
            return Ok(skills.clone());
        }
        Ok(all)
    }

    pub fn map_legacy_names(self) -> Result<Self> {
        let Self::Custom { skills } = self else {
            return Ok(Self::All);
        };
        let selection = Self::Custom {
            skills: skills
                .into_iter()
                .filter(|name| !matches!(name.as_str(), RETIRED | "paseo-plugin"))
                .map(|name| match name.strip_prefix("paseo") {
                    Some(suffix) if suffix.is_empty() || suffix.starts_with('-') => {
                        format!("pilsner{suffix}")
                    }
                    _ => name,
                })
                .collect(),
        };
        selection.desired()?;
        Ok(selection)
    }
}
