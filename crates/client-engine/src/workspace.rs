//! Incremental sidebar and command-center projections. UI objects stay in the host.
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap, HashSet},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    NeedsInput,
    Failed,
    Attention,
    Running,
    Waiting,
    Done,
}

impl Status {
    fn activity_rank(self) -> u8 {
        match self {
            Self::NeedsInput => 0,
            Self::Failed => 1,
            Self::Running => 2,
            Self::Waiting => 3,
            Self::Attention => 4,
            Self::Done => 5,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarRow {
    pub key: String,
    pub project: String,
    pub status: Status,
    pub status_entered: Option<i64>,
    pub created: Option<i64>,
    pub last_prompt: Option<i64>,
    pub background: bool,
    pub labels: Vec<String>,
    // The host computes collation ranks only when names change, using its exact Intl collation.
    pub project_rank: u32,
    pub display_rank: u32,
    pub text_rank: u32,
    pub key_rank: u32,
    pub ordinal: u32,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarMode {
    Project,
    Status,
    None,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SidebarSort {
    Name,
    Created,
    LastPrompt,
    Status,
    StatusChange,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarQuery {
    pub mode: SidebarMode,
    pub sort: SidebarSort,
    pub show_background: bool,
    pub projects: Vec<String>,
    pub labels: Vec<String>,
    pub pinned: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SidebarProjection {
    pub visible: Vec<u32>,
    pub groups: Vec<SidebarGroup>,
    pub project_status: Vec<(String, Status)>,
}

#[derive(Debug, Serialize)]
pub struct SidebarGroup {
    pub status: Option<Status>,
    pub keys: Vec<u32>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Order {
    rank: [i64; 6],
    ordinal: u32,
}

impl SidebarRow {
    fn orders(&self) -> [Order; 5] {
        let key = i64::from(self.key_rank);
        let ordinal = i64::from(self.ordinal);
        let activity = self.status_entered.map_or(i64::MAX, i64::saturating_neg);
        let project = i64::from(self.project_rank);
        let name = i64::from(self.text_rank);
        [
            [i64::from(self.display_rank), key, ordinal, 0, 0, 0],
            [
                self.created.unwrap_or(0).saturating_neg(),
                key,
                ordinal,
                0,
                0,
                0,
            ],
            [
                self.last_prompt
                    .or(self.created)
                    .unwrap_or(0)
                    .saturating_neg(),
                key,
                ordinal,
                0,
                0,
                0,
            ],
            [self.status as i64, activity, project, name, key, ordinal],
            [activity, project, name, key, ordinal, 0],
        ]
        .map(|rank| Order {
            rank,
            ordinal: self.ordinal,
        })
    }
}

#[derive(Default)]
pub struct SidebarIndex {
    rows: HashMap<String, SidebarRow>,
    order: [BTreeSet<Order>; 5],
    input: std::collections::BTreeMap<u32, String>,
}

impl SidebarIndex {
    fn remove(&mut self, key: &str) {
        if let Some(old) = self.rows.remove(key) {
            for (index, order) in old.orders().into_iter().enumerate() {
                self.order[index].remove(&order);
            }
            self.input.remove(&old.ordinal);
        }
    }

    pub fn update(&mut self, removed: Vec<String>, changed: Vec<SidebarRow>) {
        for key in removed {
            self.remove(&key);
        }
        for row in &changed {
            self.remove(&row.key);
        }
        for row in changed {
            for (index, order) in row.orders().into_iter().enumerate() {
                self.order[index].insert(order);
            }
            self.input.insert(row.ordinal, row.key.clone());
            self.rows.insert(row.key.clone(), row);
        }
    }

    pub fn project(&self, query: &SidebarQuery) -> SidebarProjection {
        let projects: HashSet<_> = query.projects.iter().map(String::as_str).collect();
        let labels: HashSet<_> = query.labels.iter().map(String::as_str).collect();
        let pinned: HashSet<_> = query.pinned.iter().map(String::as_str).collect();
        let mut visible = Vec::with_capacity(self.rows.len());
        let mut included = vec![
            None;
            self.input
                .last_key_value()
                .map_or(0, |(last, _)| *last as usize + 1)
        ];
        let mut activity: HashMap<&str, Status> = HashMap::new();
        for (&ordinal, key) in &self.input {
            let row = &self.rows[key];
            if !(query.show_background || !row.background)
                || (!projects.is_empty() && !projects.contains(row.project.as_str()))
                || (!labels.is_empty()
                    && !(row.labels.iter().any(|l| labels.contains(l.as_str()))
                        || (row.labels.is_empty() && labels.contains(""))))
            {
                continue;
            }
            visible.push(ordinal);
            if !pinned.contains(key.as_str()) {
                included[ordinal as usize] = Some(row.status);
                if matches!(query.mode, SidebarMode::Project) {
                    let status = activity.entry(&row.project).or_insert(row.status);
                    if row.status.activity_rank() < status.activity_rank() {
                        *status = row.status;
                    }
                }
            }
        }
        let mut groups: Vec<SidebarGroup> = Vec::new();
        let sort = match query.mode {
            SidebarMode::Project => None,
            SidebarMode::Status => Some(SidebarSort::Status),
            SidebarMode::None => Some(query.sort),
        };
        if let Some(sort) = sort {
            for entry in &self.order[sort as usize] {
                let Some(row_status) = included[entry.ordinal as usize] else {
                    continue;
                };
                let status = matches!(query.mode, SidebarMode::Status).then_some(row_status);
                if groups.last().is_none_or(|group| group.status != status) {
                    groups.push(SidebarGroup {
                        status,
                        keys: Vec::new(),
                    });
                }
                if let Some(group) = groups.last_mut() {
                    group.keys.push(entry.ordinal);
                }
            }
        }
        let mut project_status = activity
            .into_iter()
            .map(|(key, status)| (key.to_owned(), status))
            .collect::<Vec<_>>();
        project_status.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        SidebarProjection {
            visible,
            groups,
            project_status,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRow {
    pub key: usize,
    pub title: String,
    pub subtitle: String,
    pub activity: i64,
    pub agents: Vec<String>,
}

struct SearchRecord {
    key: usize,
    own: [Vec<u16>; 2],
    activity: i64,
    agents: Vec<Vec<u16>>,
}

#[derive(Default)]
pub struct SearchIndex {
    rows: HashMap<usize, SearchRecord>,
}

#[derive(Debug, Serialize)]
pub struct SearchMatch {
    pub key: usize,
    pub agent: Option<usize>,
}

impl SearchIndex {
    pub fn update(&mut self, removed: Vec<usize>, changed: Vec<SearchRow>) {
        for key in removed {
            self.rows.remove(&key);
        }
        for row in changed {
            self.rows.insert(
                row.key,
                SearchRecord {
                    key: row.key,
                    own: [
                        row.title.encode_utf16().collect(),
                        row.subtitle.encode_utf16().collect(),
                    ],
                    activity: row.activity,
                    agents: row
                        .agents
                        .into_iter()
                        .map(|name| name.encode_utf16().collect())
                        .collect(),
                },
            );
        }
    }

    pub fn search(&self, tokens: Vec<String>) -> Vec<SearchMatch> {
        let tokens = tokens
            .iter()
            .map(|t| t.encode_utf16().collect::<Vec<_>>())
            .collect::<Vec<_>>();
        let mut results = Vec::new();
        let mut own = Vec::with_capacity(tokens.len());
        for row in self.rows.values() {
            own.clear();
            own.extend(tokens.iter().map(|t| best_field(t, &row.own)));
            let own_score = aggregate(own.iter().copied());
            let mut best = None;
            if !tokens.is_empty() && own_score.is_none_or(|(class, _)| class > 0) {
                for (index, agent) in row.agents.iter().enumerate() {
                    let scores = tokens
                        .iter()
                        .zip(&own)
                        .map(|(token, base)| combine(*base, score_field(token, agent)));
                    if let Some(score) = aggregate(scores)
                        && best.as_ref().is_none_or(|(old, _)| score < *old)
                    {
                        best = Some((score, index));
                    }
                }
            }
            let via = best.filter(|((class, _), _)| own_score.is_none_or(|(own, _)| *class < own));
            let class = via
                .map(|((class, _), _)| class)
                .or_else(|| own_score.map(|(class, _)| class));
            if let Some(class) = class {
                let match_row = SearchMatch {
                    key: row.key,
                    agent: via.map(|(_, agent)| agent),
                };
                results.push((
                    (class, via.is_some(), Reverse(row.activity), row.key),
                    match_row,
                ));
            }
        }
        results.sort_unstable_by_key(|(rank, _)| *rank);
        results.into_iter().map(|(_, row)| row).collect()
    }
}

type Score = (u8, u8); // matching class and left-edge rank, both lower is better

fn combine(a: Option<Score>, b: Option<Score>) -> Option<Score> {
    match (a, b) {
        (Some((a_class, a_rank)), Some((b_class, b_rank))) => {
            Some((a_class.min(b_class), a_rank.min(b_rank)))
        }
        (a, b) => a.or(b),
    }
}

fn best_field(token: &[u16], fields: &[Vec<u16>]) -> Option<Score> {
    fields
        .iter()
        .fold(None, |best, field| combine(best, score_field(token, field)))
}

fn aggregate(scores: impl IntoIterator<Item = Option<Score>>) -> Option<(u8, usize)> {
    let mut class = 0;
    let mut rank = 0;
    for score in scores {
        let (c, r) = score?;
        class = class.max(c);
        rank += usize::from(r);
    }
    Some((class, rank))
}

fn score_field(token: &[u16], field: &[u16]) -> Option<Score> {
    if token.is_empty() || field.starts_with(token) {
        return Some((0, 0));
    }
    let mut inside = false;
    for (i, window) in field.windows(token.len()).enumerate() {
        if window != token {
            continue;
        }
        let previous = field.get(i.wrapping_sub(1)).copied();
        if previous.is_none_or(|c| c > 127 || !(c as u8).is_ascii_alphanumeric()) {
            return Some((0, 1));
        }
        inside = true;
    }
    if inside {
        return Some((1, 2));
    }
    let mut i = 0;
    for &unit in field {
        if js_space(unit) {
            i = 0;
            continue;
        }
        if token[i] == unit {
            i += 1;
            if i == token.len() {
                return Some((2, 3));
            }
        }
    }
    None
}

fn js_space(c: u16) -> bool {
    matches!(c,9..=13|32|0xA0|0x1680|0x2000..=0x200A|0x2028|0x2029|0x202F|0x205F|0x3000|0xFEFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, ordinal: u32, status: Status) -> SidebarRow {
        SidebarRow {
            key: key.into(),
            project: "orchard".into(),
            status,
            status_entered: None,
            created: None,
            last_prompt: None,
            background: false,
            labels: Vec::new(),
            project_rank: 0,
            display_rank: 0,
            text_rank: 0,
            key_rank: 0,
            ordinal,
        }
    }

    #[test]
    fn sidebar_delta_can_change_input_order_and_project_priority() {
        let mut index = SidebarIndex::default();
        index.update(
            vec![],
            vec![row("a", 0, Status::Attention), row("b", 1, Status::Waiting)],
        );
        let mut query = SidebarQuery {
            mode: SidebarMode::Project,
            sort: SidebarSort::Status,
            show_background: true,
            projects: vec![],
            labels: vec![],
            pinned: vec![],
        };
        assert_eq!(
            index.project(&query).project_status,
            vec![("orchard".into(), Status::Waiting)]
        );
        index.update(
            vec![],
            vec![row("b", 0, Status::Waiting), row("a", 1, Status::Attention)],
        );
        query.mode = SidebarMode::Status;
        let output = index.project(&query);
        assert_eq!(output.visible, [0, 1]);
        assert_eq!(output.groups[0].keys, [1]);
        assert_eq!(output.groups[1].keys, [0]);

        query.pinned.push("b".into());
        query.mode = SidebarMode::Project;
        assert_eq!(
            index.project(&query).project_status,
            vec![("orchard".into(), Status::Attention)]
        );
    }

    #[test]
    fn workspace_search_ranks_a_stronger_agent_match_but_keeps_own_ties() {
        let mut index = SearchIndex::default();
        index.update(
            vec![],
            vec![
                SearchRow {
                    key: 0,
                    title: "catalog".into(),
                    subtitle: "payments".into(),
                    activity: 10,
                    agents: vec!["browser login".into()],
                },
                SearchRow {
                    key: 1,
                    title: "login payments".into(),
                    subtitle: "".into(),
                    activity: 0,
                    agents: vec!["login".into()],
                },
            ],
        );
        let result = index.search(vec!["payments".into(), "login".into()]);
        assert_eq!(
            result.iter().map(|r| (r.key, r.agent)).collect::<Vec<_>>(),
            vec![(1, None), (0, Some(0))]
        );
        index.update(vec![0], vec![]);
        assert_eq!(index.search(vec!["browser".into()]).len(), 0);
    }
}
