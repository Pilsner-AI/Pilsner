use crate::{Source, iso};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};

const ITEMS: usize = 32;

pub(crate) fn normalize(source: Source, raw: &Value) -> Value {
    if !raw.is_object() {
        return json!({"status":"error","error":"Usage response must be a JSON object."});
    }
    let mut out = Output::default();
    match source {
        Source::Codex => codex(raw, &mut out),
        Source::Claude => claude(raw, &mut out),
        Source::Copilot => copilot(raw, &mut out),
        Source::Omp | Source::Amp => omp(source, raw, &mut out),
        Source::Cursor => cursor(raw, &mut out),
        Source::Grok => grok(raw, &mut out),
        Source::Kimi => kimi(raw, &mut out),
        Source::Minimax => {
            minimax(raw, &mut out);
            if out.windows.is_empty() {
                // The upstream status message is free text; keep it off the wire.
                return json!({"status":"unavailable","problem":{"kind":"no_quota","detail":"No active coding plan"}});
            }
        }
        Source::Zai => {
            if raw["success"] == false && matches!(raw["code"].as_u64(), Some(401 | 403)) {
                return rejected(&raw["code"]);
            }
            // A missing field gives no evidence of the account's subscription status.
            if raw["data"].as_array().is_some_and(Vec::is_empty) {
                return json!({"status":"unavailable","problem":{"kind":"no_quota","detail":"No active coding plan"}});
            }
            zai(raw, &mut out);
        }
        Source::OpenrouterHost => router(
            raw,
            &mut out,
            raw["data"].get("total_credits").is_some() && raw["data"].get("total_usage").is_some(),
        ),
        Source::OpencodeGo if raw.get("product").is_some() || raw.get("access").is_some() => {
            return go_console(raw);
        }
        Source::OpencodeGo => go(raw, &mut out),
        Source::Muse => muse(raw, &mut out),
        Source::Antigravity => {
            if let Err(report) = antigravity(raw, &mut out) {
                return report;
            }
        }
    }
    out.finish()
}

#[derive(Default)]
struct Output {
    plan: Option<String>,
    observed: Option<String>,
    windows: Vec<Value>,
    balances: Vec<Value>,
    details: Vec<Value>,
}

#[derive(Default)]
struct Window {
    used: Option<f64>,
    resets: Option<String>,
    keep_empty: bool,
    duration: Option<u64>,
    short: Option<String>,
    summary: bool,
    tone: Option<&'static str>,
}

impl Output {
    fn window(&mut self, id: &str, label: &str, data: Window) {
        if data.used.is_none() && data.resets.is_none() && !data.keep_empty {
            return;
        }
        let used = data
            .used
            .filter(|n| n.is_finite())
            .map(|n| n.clamp(0., 100.));
        let mut entry = json!({"id":id,"label":label,"usedPct":used,
            "remainingPct":used.map(|p| 100. - p),"resetsAt":data.resets,
            "tone":data.tone.unwrap_or_else(|| tone(used))});
        if let Some(short) = data.short {
            entry["shortLabel"] = json!(short);
        }
        if let Some(duration) = data.duration {
            entry["durationSeconds"] = json!(duration);
        }
        if data.summary {
            entry["summary"] = json!(true);
        }
        push(&mut self.windows, id, entry);
    }

    fn detail(&mut self, id: &str, label: &str, value: Option<String>) {
        if let Some(value) = value {
            push(
                &mut self.details,
                id,
                json!({"id":id,"label":label,"value":value}),
            );
        }
    }

    fn balance(&mut self, id: &str, label: &str, unit: &str, counts: Counts) {
        if counts.used.is_none() && counts.left.is_none() && counts.limit.is_none() {
            return;
        }
        let mut entry = json!({"id":id,"label":label,"unit":unit});
        for (key, value) in [
            ("used", counts.used),
            ("remaining", counts.left),
            ("limit", counts.limit),
        ] {
            if let Some(value) = value.filter(|v| v.is_finite()) {
                entry[key] = json!(value);
            }
        }
        if let Some(reset) = counts.reset {
            entry["resetsAt"] = json!(reset);
        }
        if let Some(short) = counts.short {
            entry["shortLabel"] = json!(short);
        }
        entry["tone"] = json!(
            counts
                .tone
                .unwrap_or_else(|| tone(percent(counts.used, counts.limit)))
        );
        push(&mut self.balances, id, entry);
    }

    fn finish(self) -> Value {
        if self.windows.is_empty()
            && self.balances.is_empty()
            && self.details.is_empty()
            && self.plan.is_none()
        {
            return json!({"status":"unavailable","problem":{"kind":"no_quota","detail":"No usage or quota was reported."}});
        }
        let mut report = json!({"status":"available","windows":self.windows});
        if let Some(plan) = self.plan {
            report["planLabel"] = json!(plan);
        }
        if let Some(at) = self.observed {
            report["observedAt"] = json!(at);
        }
        if !self.balances.is_empty() {
            report["balances"] = json!(self.balances);
        }
        if !self.details.is_empty() {
            report["details"] = json!(self.details);
        }
        report
    }
}

#[derive(Default)]
struct Counts {
    used: Option<f64>,
    left: Option<f64>,
    limit: Option<f64>,
    reset: Option<String>,
    short: Option<&'static str>,
    tone: Option<&'static str>,
}

fn push(rows: &mut Vec<Value>, id: &str, mut row: Value) {
    if rows.len() >= ITEMS {
        return;
    }
    let mut unique = id.to_owned();
    let mut suffix = 2;
    while rows.iter().any(|old| old["id"] == unique.as_str()) {
        unique = format!("{id}_{suffix}");
        suffix += 1;
    }
    row["id"] = json!(unique);
    rows.push(row);
}

fn rejected(status: &Value) -> Value {
    json!({"status":"unavailable","problem":{"kind":"rejected","status":status}})
}

fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    if text.is_empty() || text.len() > 128 || text.chars().any(char::is_control) {
        return None;
    }
    Some(text.to_owned())
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|n| n.is_finite())
}

fn percent(used: Option<f64>, total: Option<f64>) -> Option<f64> {
    let total = total.filter(|t| *t > 0.)?;
    Some(used? / total * 100.)
}

fn stamp(value: &Value) -> Option<String> {
    let text = value.as_str()?;
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Some(iso(date.to_utc()));
    }
    let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    Some(iso(date.and_hms_opt(0, 0, 0)?.and_utc()))
}

fn epoch(value: &Value, multiplier: f64) -> Option<String> {
    let millis = number(value)? * multiplier;
    if !(1. ..=253_402_300_799_999.).contains(&millis) {
        return None;
    }
    DateTime::<Utc>::from_timestamp_millis(millis.round() as i64).map(iso)
}

fn tone(used: Option<f64>) -> &'static str {
    match used {
        Some(n) if n > 90. => "danger",
        Some(n) if n >= 70. => "warning",
        Some(_) => "ok",
        None => "default",
    }
}

fn slug(value: &str) -> String {
    let mut output = String::new();
    for c in value.bytes().take(96) {
        if c.is_ascii_alphanumeric() {
            output.push(c.to_ascii_lowercase() as char);
        } else if !output.is_empty() && !output.ends_with('_') {
            output.push('_');
        }
    }
    output.trim_end_matches('_').to_string()
}

fn url_component(value: &str) -> String {
    let mut output = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            output.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten().take(ITEMS)
}

fn secs(value: &Value) -> Option<u64> {
    let n = number(value)?;
    (n > 0. && n <= u32::MAX as f64)
        .then(|| n.round() as u64)
        .filter(|n| *n > 0)
}

fn duration(n: u64) -> (String, String, String) {
    if n == 604800 {
        return ("weekly".into(), "Weekly".into(), "wk".into());
    }
    let id = if n == 18000 {
        "five_hour".into()
    } else {
        format!("{n}s")
    };
    for (divisor, unit, short) in [
        (86400, "day", "d"),
        (3600, "hour", "h"),
        (60, "minute", "m"),
        (1, "second", "s"),
    ] {
        if n.is_multiple_of(divisor) {
            let count = n / divisor;
            return (id, format!("{count}-{unit}"), format!("{count}{short}"));
        }
    }
    unreachable!()
}

fn muse(raw: &Value, out: &mut Output) {
    let usage = &raw["usage"];
    if !usage.is_object() {
        return;
    }
    out.plan = text(&usage["tier"]);
    out.observed = epoch(&usage["observedAtMs"], 1.);
    out.detail("observed", "Observed", out.observed.clone());

    let current = &usage["window"];
    let seconds = current["windowDurationMins"]
        .as_f64()
        .map(|mins| mins * 60.)
        .filter(|seconds| (1. ..=u32::MAX as f64).contains(seconds))
        .map(|seconds| seconds.round() as u64);
    let (mut id, label, short) = seconds.map_or_else(
        || ("window".into(), "Current window".into(), String::new()),
        duration,
    );
    if id == "weekly" {
        // A seven-day current window must not take the distinct weekly quota's ID.
        id = "current_weekly".into();
    }
    out.window(
        &id,
        &label,
        Window {
            used: current["usedPercent"].as_f64(),
            resets: epoch(&current["resetsAtMs"], 1.),
            duration: seconds,
            short: Some(short),
            summary: true,
            ..Default::default()
        },
    );

    let weekly = &usage["weekly"];
    out.window(
        "weekly",
        "Weekly",
        Window {
            used: weekly["usedPercent"].as_f64(),
            resets: epoch(&weekly["resetsAtMs"], 1.),
            short: Some("wk".into()),
            summary: true,
            ..Default::default()
        },
    );
}

fn strip_word<'a>(value: &'a str, word: &str) -> &'a str {
    match value.rsplit_once(char::is_whitespace) {
        Some((prefix, suffix)) if suffix.eq_ignore_ascii_case(word) => prefix.trim_end(),
        _ if value.eq_ignore_ascii_case(word) => "",
        _ => value,
    }
}

fn antigravity(raw: &Value, out: &mut Output) -> Result<(), Value> {
    if raw["status"] != "SUCCESS" {
        let message = raw["error"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| raw["response"].as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| raw["status"].as_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        // Classify the billing mode without revealing the exporter error text.
        if message.match_indices("api").any(|(start, _)| {
            let tail = &message[start + 3..];
            tail.strip_prefix([' ', '_', '-'])
                .unwrap_or(tail)
                .starts_with("key")
        }) {
            return Err(json!({"status":"unavailable","problem":{"kind":"no_quota",
                "detail":"Antigravity reports quota only for Google sign-in. API key billing has no subscription quota."}}));
        }
        return Err(
            json!({"status":"error","error":"Antigravity usage export reported a failure."}),
        );
    }
    let command = &raw["command"];
    let groups = &command["data"]["groups"];
    if command["name"] != "usage" || !groups.is_array() {
        return Err(
            json!({"status":"error","error":"Antigravity export did not contain usage data."}),
        );
    }
    let include_group = groups.as_array().is_some_and(|rows| rows.len() > 1);
    for group in items(groups) {
        let name = text(&group["name"]).unwrap_or_default();
        let group_label = strip_word(&name, "models");
        for bucket in items(&group["buckets"]) {
            let Some(id) = text(&bucket["id"]) else {
                continue;
            };
            let disabled = bucket["disabled"] == true;
            let used = if disabled {
                None
            } else {
                let Some(remaining) = bucket["remaining_fraction"]
                    .as_f64()
                    .filter(|n| (0. ..=1.).contains(n))
                else {
                    continue;
                };
                Some((1. - remaining) * 100.)
            };
            let period = text(&bucket["window"]).unwrap_or_default();
            let normalized = period.to_ascii_lowercase();
            let (short, duration) = match normalized.as_str() {
                "5h" => (period.as_str(), Some(18_000)),
                "weekly" => ("wk", Some(604_800)),
                "monthly" => ("mo", None),
                _ => (period.as_str(), None),
            };
            let bucket_name = text(&bucket["name"]).unwrap_or_default();
            let bucket_label = if normalized == "5h" {
                "5h"
            } else {
                let without_remaining = strip_word(&bucket_name, "remaining");
                if without_remaining.is_empty() || without_remaining == bucket_name {
                    &bucket_name
                } else {
                    let without_limit = strip_word(without_remaining, "limit");
                    if without_limit.is_empty() {
                        without_remaining
                    } else {
                        without_limit
                    }
                }
            };
            let label = [
                group_label,
                bucket_label,
                if disabled { "Disabled" } else { "" },
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" \u{00b7} ");
            let short = if include_group && !group_label.is_empty() && !short.is_empty() {
                format!("{group_label} {short}")
            } else {
                short.to_owned()
            };
            let resets = if disabled {
                None
            } else {
                // The CLI uses the Unix epoch for an unset reset time.
                bucket["reset_time"]
                    .as_str()
                    .and_then(|date| DateTime::parse_from_rfc3339(date).ok())
                    .filter(|date| date.timestamp_millis() > 0)
                    .map(|date| iso(date.to_utc()))
            };
            out.window(
                &id,
                if label.is_empty() { "Quota" } else { &label },
                Window {
                    used,
                    resets,
                    duration,
                    short: Some(short),
                    summary: !disabled && period == "weekly",
                    keep_empty: disabled,
                    ..Default::default()
                },
            );
        }
    }
    Ok(())
}

fn codex(raw: &Value, out: &mut Output) {
    out.plan = text(&raw["plan_type"]);
    let mut groups = vec![(None, &raw["rate_limit"])];
    for extra in items(&raw["additional_rate_limits"]) {
        if let Some(label) = text(&extra["limit_name"]).or_else(|| text(&extra["metered_feature"]))
        {
            let label_id = text(&extra["metered_feature"]).unwrap_or_else(|| label.clone());
            groups.push((
                Some((format!("limit:{}", url_component(&label_id)), label)),
                &extra["rate_limit"],
            ));
        }
    }
    groups.push((
        Some(("code_review".into(), "Code review".into())),
        &raw["code_review_rate_limit"],
    ));
    for (scope, group) in groups {
        for (slot, label) in [
            ("primary", "Primary limit"),
            ("secondary", "Secondary limit"),
        ] {
            let window = &group[format!("{slot}_window")];
            let seconds = secs(&window["limit_window_seconds"]);
            let (mut id, mut label, mut short) = seconds
                .map(duration)
                .unwrap_or_else(|| (format!("unknown_{slot}"), label.into(), String::new()));
            if let Some((scope_id, scope_label)) = &scope {
                id = format!("{scope_id}:{id}");
                label = format!("{scope_label} \u{b7} {label}");
                short = if short.is_empty() {
                    scope_label.clone()
                } else {
                    format!("{scope_label} {short}")
                };
            }
            out.window(
                &id,
                &label,
                Window {
                    used: number(&window["used_percent"]),
                    resets: epoch(&window["reset_at"], 1000.),
                    duration: seconds,
                    short: Some(short),
                    summary: scope.is_none(),
                    ..Window::default()
                },
            );
        }
    }
    let spend = &raw["spend_control"]["individual_limit"];
    out.window(
        "individual_limit",
        "Individual spend limit",
        Window {
            used: number(&spend["used_percent"])
                .or_else(|| number(&spend["remaining_percent"]).map(|p| 100. - p)),
            resets: epoch(&spend["reset_at"], 1000.),
            summary: true,
            ..Window::default()
        },
    );
    let unit = spend["unit"]
        .as_str()
        .map(str::trim)
        .map(str::to_ascii_lowercase);
    if let Some(unit @ ("usd" | "credit" | "credits")) = unit.as_deref() {
        let unit = if unit == "credit" { "credits" } else { unit };
        out.balance(
            &format!("individual_limit_{unit}"),
            "Spend limit",
            unit,
            Counts {
                short: Some(if unit == "usd" { "spend" } else { "cr" }),
                used: number(&spend["used"]),
                left: number(&spend["remaining"]),
                limit: number(&spend["limit"]),
                reset: epoch(&spend["reset_at"], 1000.),
                ..Counts::default()
            },
        );
    }
    let left = number(&raw["credits"]["balance"]);
    out.balance(
        "credits",
        "Credits",
        "credits",
        Counts {
            left,
            short: Some("cr"),
            tone: left.map(|n| if n > 0. { "ok" } else { "danger" }),
            ..Counts::default()
        },
    );
}

struct ClaudeScope {
    dimension: &'static str,
    id: Option<String>,
    name: String,
    used: Option<f64>,
    resets: Option<String>,
}

impl ClaudeScope {
    fn from_entry(entry: &Value) -> Option<Self> {
        if entry["kind"] != "weekly_scoped" {
            return None;
        }
        let used = number(&entry["percent"]);
        if !entry["percent"].is_null() && used.is_none() {
            return None;
        }
        let reset = &entry["resets_at"];
        if !reset.is_null() && !reset.is_string() {
            return None;
        }
        ["model", "surface"].into_iter().find_map(|dimension| {
            let scope = &entry["scope"][dimension];
            let id = text(&scope["id"]);
            let name = text(&scope["display_name"]).or_else(|| id.clone())?;
            Some(Self {
                dimension,
                id,
                name,
                used,
                resets: stamp(reset),
            })
        })
    }

    fn same_limit(&self, other: &Self) -> bool {
        self.dimension == other.dimension
            && match (&self.id, &other.id) {
                (Some(a), Some(b)) => a == b,
                _ => slug(&self.name) == slug(&other.name),
            }
    }

    fn render(self, out: &mut Output) {
        let id = self.id.unwrap_or_else(|| slug(&self.name));
        out.window(
            &format!("weekly_{}_{id}", self.dimension),
            &format!("Weekly \u{b7} {}", self.name),
            Window {
                used: self.used,
                resets: self.resets,
                keep_empty: true,
                duration: Some(604800),
                short: Some(format!("wk {}", self.name)),
                ..Window::default()
            },
        );
    }
}

fn claude(raw: &Value, out: &mut Output) {
    out.plan = text(&raw["planLabel"]);
    for (key, id, label, short, seconds) in [
        ("five_hour", "five_hour", "Session", "5h", 18000),
        ("seven_day", "weekly", "Weekly", "wk", 604800),
    ] {
        out.window(
            id,
            label,
            Window {
                used: number(&raw[key]["utilization"]),
                resets: stamp(&raw[key]["resets_at"]),
                duration: Some(seconds),
                short: Some(short.into()),
                summary: true,
                ..Window::default()
            },
        );
    }

    let mut scopes: Vec<ClaudeScope> = Vec::new();
    for (key, label) in [("opus", "Opus"), ("omelette", "Omelette")] {
        let legacy = &raw[format!("seven_day_{key}")];
        let used = number(&legacy["utilization"]);
        let resets = stamp(&legacy["resets_at"]);
        if used.is_some() || resets.is_some() {
            scopes.push(ClaudeScope {
                dimension: "model",
                id: None,
                name: label.into(),
                used,
                resets,
            });
        }
    }
    for mut scope in items(&raw["limits"]).filter_map(ClaudeScope::from_entry) {
        if let Some(previous) = scopes.iter_mut().find(|old| old.same_limit(&scope)) {
            // Keep the newer identity and fill in each measurement it omits.
            scope.used = scope.used.or(previous.used);
            scope.resets = scope.resets.or_else(|| previous.resets.take());
            *previous = scope;
        } else {
            scopes.push(scope);
        }
    }
    for scope in scopes {
        scope.render(out);
    }

    let extra = &raw["extra_usage"];
    let enabled = extra["is_enabled"].as_bool();
    let used = number(&extra["used_credits"]);
    let limit = number(&extra["monthly_limit"]);
    if out.windows.is_empty() && enabled != Some(false) {
        out.window(
            "extra_usage_monthly",
            "Monthly spend",
            Window {
                used: percent(used, limit),
                short: Some("mo".into()),
                summary: true,
                ..Window::default()
            },
        );
    }
    if extra["currency"]
        .as_str()
        .is_some_and(|c| c.eq_ignore_ascii_case("usd"))
    {
        out.balance(
            "extra_usage_monthly",
            "Extra usage",
            "usd",
            Counts {
                used: used.map(|x| x / 100.),
                limit: limit.map(|x| x / 100.),
                short: Some("extra"),
                left: limit.zip(used).map(|(total, n)| (total - n).max(0.) / 100.),
                ..Counts::default()
            },
        );
    }
    out.detail(
        "extra_usage",
        "Extra usage",
        enabled.map(|enabled| if enabled { "Enabled" } else { "Disabled" }.into()),
    );
}

fn copilot(raw: &Value, out: &mut Output) {
    out.plan = text(&raw["copilot_plan"]);
    let premium = &raw["quota_snapshots"]["premium_interactions"];
    if premium["unlimited"] != true {
        let reset = stamp(&raw["quota_reset_date_utc"]).or_else(|| stamp(&raw["quota_reset_date"]));
        if let Some(left) = number(&premium["percent_remaining"]) {
            out.window(
                "premium_interactions",
                "Premium requests",
                Window {
                    used: Some(100. - left),
                    resets: reset,
                    summary: true,
                    ..Window::default()
                },
            );
        }
        out.detail(
            "premium_remaining",
            "Premium requests remaining",
            number(&premium["remaining"])
                .zip(number(&premium["entitlement"]))
                .map(|(left, total)| format!("{} / {total}", left.max(0.))),
        );
    }
    out.detail("reset", "Quota reset", text(&raw["quota_reset_date"]));
}

fn omp_short_label(window: &Value, scope: &Value, seconds: Option<u64>) -> Option<String> {
    let id = text(&window["id"])
        .or_else(|| text(&scope["windowId"]))
        .map(|id| id.to_ascii_lowercase());
    let period = match (id.as_deref(), seconds) {
        (Some("5h"), _) => Some("5h".into()),
        (Some("7d" | "weekly"), _) => Some("wk".into()),
        (Some("monthly" | "30d"), _) => Some("mo".into()),
        (Some("daily" | "1d" | "24h"), _) => Some("1d".into()),
        (_, Some(18_000)) => Some("5h".into()),
        (_, Some(604_800)) => Some("wk".into()),
        (_, Some(n)) if n.is_multiple_of(86_400) => Some(format!("{}d", n / 86_400)),
        (_, Some(n)) if n.is_multiple_of(3600) => Some(format!("{}h", n / 3600)),
        (_, Some(n)) if n.is_multiple_of(60) => Some(format!("{}m", n / 60)),
        _ => id,
    };
    match (period, text(&scope["tier"])) {
        (Some(period), Some(tier)) => Some(format!("{period} {tier}")),
        (period, tier) => period.or(tier),
    }
}

fn omp(source: Source, raw: &Value, out: &mut Output) {
    let raw = if raw["reports"].is_array() {
        let mut reports =
            items(&raw["reports"]).filter(|r| source != Source::Amp || r["provider"] == "amp");
        let Some(first) = reports.next() else { return };
        // Pin one account snapshot per configured key; do not combine unrelated quota pools.
        if reports.next().is_some() {
            return;
        }
        first
    } else {
        raw
    };
    if source == Source::Amp && raw.get("provider").is_some_and(|value| value != "amp") {
        return;
    }
    let metadata = &raw["metadata"];
    out.plan = ["subscriptionPlan", "planType", "plan"]
        .iter()
        .find_map(|k| text(&metadata[*k]));
    out.observed = epoch(&raw["fetchedAt"], 1.);
    let mut fallback = Vec::new();
    for limit in items(&raw["limits"]) {
        let Some(id) = text(&limit["id"]) else {
            continue;
        };
        let w = &limit["window"];
        let scope = &limit["scope"];
        let label = text(&limit["label"])
            .or_else(|| text(&w["label"]))
            .unwrap_or_else(|| id.clone());
        let amount = &limit["amount"];
        let reset = epoch(&w["resetsAt"], 1.);
        let seconds = number(&w["durationMs"])
            .map(|n| (n / 1000.).round())
            .filter(|n| (1. ..=u32::MAX as f64).contains(n))
            .map(|n| n as u64);
        let used = number(&amount["used"]);
        let total = number(&amount["limit"]);
        let explicit_left = number(&amount["remaining"]);
        let unit = amount["unit"].as_str();
        let usage = number(&amount["usedFraction"])
            .map(|n| n * 100.)
            .or_else(|| percent(used, total))
            .or_else(|| unit.filter(|u| *u == "percent").and(used))
            .or_else(|| number(&amount["remainingFraction"]).map(|n| (1. - n).max(0.) * 100.))
            .filter(|n| n.is_finite());
        let status_tone = match limit["status"].as_str() {
            Some("exhausted") => Some("danger"),
            Some("warning") => Some("warning"),
            _ => None,
        };
        let balance = unit
            .filter(|unit| matches!(*unit, "usd" | "credits" | "requests" | "tokens"))
            .filter(|_| used.is_some() || total.is_some() || explicit_left.is_some());
        if let Some(unit) = balance {
            let left = explicit_left
                .or_else(|| total.zip(used).map(|(total, used)| (total - used).max(0.)));
            let tone = if let Some(usage) = usage {
                status_tone.unwrap_or_else(|| tone(Some(usage)))
            } else {
                left.map_or("default", |left| if left > 0. { "ok" } else { "danger" })
            };
            out.balance(
                &id,
                &label,
                unit,
                Counts {
                    used,
                    limit: total,
                    left,
                    reset: reset.clone(),
                    tone: Some(tone),
                    ..Counts::default()
                },
            );
        }
        let Some(usage) = usage else { continue };
        let mut window = Window {
            used: Some(usage),
            resets: reset,
            duration: seconds,
            short: omp_short_label(w, scope, seconds),
            summary: scope["shared"] == true
                && ["modelId", "sharedGroup", "tier"]
                    .iter()
                    .all(|key| scope[*key].is_null()),
            tone: status_tone,
            ..Window::default()
        };
        if w.is_object() || balance.is_none() {
            out.window(&id, &label, window);
        } else {
            window.summary = true;
            fallback.push((id, label, window));
        }
    }
    // Amount-only balances supply summary windows only when the report has no windows of its own.
    if out.windows.is_empty() {
        for (id, label, window) in fallback {
            out.window(&id, &label, window);
        }
    }
    if !out.windows.iter().any(|window| window["summary"] == true) {
        for window in out.windows.iter_mut().take(2) {
            window["summary"] = json!(true);
        }
    }
    if source == Source::Amp && out.windows.is_empty() && out.balances.is_empty() {
        let credit = &raw["credits"];
        let unit = if credit["unit"] == "usd" {
            "usd"
        } else {
            "credits"
        };
        out.balance(
            "credits",
            "Credits",
            unit,
            Counts {
                used: number(&credit["used"]),
                left: number(&credit["remaining"]),
                limit: number(&credit["limit"]),
                ..Counts::default()
            },
        );
    }
}

fn cursor(raw: &Value, out: &mut Output) {
    let reset = stamp(&raw["billingCycleEnd"]).or_else(|| {
        epoch(
            &raw["billingCycleEnd"],
            if number(&raw["billingCycleEnd"]).is_some_and(|n| n.abs() < 10_000_000_000.) {
                1000.
            } else {
                1.
            },
        )
    });
    let plan = &raw["planUsage"];
    for (key, id, label) in [
        ("totalPercentUsed", "plan_usage", "Total"),
        ("autoPercentUsed", "cursor_usage", "Cursor"),
        ("apiPercentUsed", "third_party_usage", "Third Party"),
    ] {
        if let Some(used) = number(&plan[key]) {
            out.window(
                id,
                label,
                Window {
                    used: Some(used),
                    resets: reset.clone(),
                    summary: id == "plan_usage",
                    ..Window::default()
                },
            );
        }
    }
    if out.windows.is_empty() {
        let cents = |key| number(&plan[key]).map(|n| n / 100.);
        out.balance(
            "plan_usage",
            "Plan usage",
            "usd",
            Counts {
                used: cents("totalSpend"),
                left: cents("remaining"),
                limit: cents("limit"),
                reset,
                short: Some(""),
                ..Counts::default()
            },
        );
    }
}

fn grok(raw: &Value, out: &mut Output) {
    let config = &raw["config"];
    let used = number(&config["used"]["val"]).or_else(|| number(&raw["usage"]["creditUsage"]));
    let total = number(&config["monthlyLimit"]["val"]);
    out.balance(
        if total.is_some() {
            "monthly_credits"
        } else {
            "credits"
        },
        "Credits",
        "credits",
        Counts {
            used,
            limit: total,
            left: used.zip(total).map(|(u, t)| (t - u).max(0.)),
            ..Counts::default()
        },
    );
    let period = &config["currentPeriod"];
    let (id, label, short) = match period["type"].as_str() {
        Some("USAGE_PERIOD_TYPE_WEEKLY") => ("weekly", "Weekly", "wk"),
        Some("USAGE_PERIOD_TYPE_MONTHLY") => ("monthly", "Monthly", "mo"),
        _ => ("period:unknown", "Usage window", ""),
    };
    out.window(
        id,
        label,
        Window {
            used: number(&config["creditUsagePercent"]),
            resets: stamp(&period["end"]),
            short: Some(short.into()),
            summary: true,
            ..Window::default()
        },
    );
}

const KIMI_LABEL_FIELDS: [&str; 3] = ["name", "title", "scope"];
const KIMI_RESET_FIELDS: [&str; 4] = ["resetTime", "resetAt", "reset_time", "reset_at"];
const KIMI_PERIOD_FIELDS: [&str; 2] = ["duration", "timeUnit"];

pub(crate) fn kimi_echoes_credential(raw: &Value, token: &str) -> bool {
    // Check provider text before normalization can change or truncate labels and IDs.
    let echoes = |fields: &Value, key| fields[key].as_str().is_some_and(|s| s.contains(token));
    let window_echoes = |fields: &Value| {
        KIMI_LABEL_FIELDS
            .into_iter()
            .chain(KIMI_RESET_FIELDS)
            .chain(KIMI_PERIOD_FIELDS)
            .any(|key| echoes(fields, key))
    };
    window_echoes(&raw["usage"])
        || items(&raw["limits"]).any(|limit| {
            window_echoes(limit)
                || window_echoes(&limit["detail"])
                || KIMI_PERIOD_FIELDS
                    .into_iter()
                    .any(|key| echoes(&limit["window"], key))
        })
}

fn kimi(raw: &Value, out: &mut Output) {
    fn label(value: &Value) -> Option<String> {
        KIMI_LABEL_FIELDS.iter().find_map(|k| text(&value[*k]))
    }
    fn reset(value: &Value) -> Option<String> {
        KIMI_RESET_FIELDS.iter().find_map(|k| stamp(&value[*k]))
    }
    fn usage(value: &Value) -> Option<f64> {
        let total = number(&value["limit"]);
        percent(
            number(&value["used"]).or_else(|| Some(total? - number(&value["remaining"])?)),
            total,
        )
    }
    fn duration(value: &Value) -> Option<f64> {
        number(&value["duration"]).filter(|duration| *duration > 0.)
    }
    fn duration_label(duration: f64, unit: &str) -> Option<String> {
        let unit = unit.to_ascii_lowercase();
        let unit = unit.strip_prefix("time_unit_").unwrap_or(&unit);
        let (duration, unit) = match unit {
            "minute" if duration % 60. == 0. => (duration / 60., "hour"),
            "minute" | "hour" | "day" | "week" | "second" => (duration, unit),
            _ => return None,
        };
        Some(format!("{duration}-{unit} limit"))
    }

    let v = &raw["usage"];
    let name = label(v)
        .or_else(|| duration_label(duration(v)?, &text(&v["timeUnit"])?))
        .unwrap_or_else(|| "Usage limit".into());
    out.window(
        "coding_usage",
        &name,
        Window {
            used: usage(v),
            resets: reset(v),
            summary: true,
            ..Window::default()
        },
    );
    for (index, limit) in items(&raw["limits"]).enumerate() {
        let fields = if limit["detail"].is_object() {
            &limit["detail"]
        } else {
            limit
        };
        let w = &limit["window"];
        let unit = [w, limit, fields]
            .into_iter()
            .find_map(|value| text(&value["timeUnit"]));
        let count = [w, limit, fields].into_iter().find_map(duration);
        let period = count.zip(unit.as_deref());
        let name = label(limit).or_else(|| label(fields));
        let id = if let Some((count, unit)) = period {
            format!("coding_limit_{}_{}", slug(&count.to_string()), slug(unit))
        } else {
            format!(
                "coding_limit_{}",
                name.as_deref()
                    .map(slug)
                    .unwrap_or_else(|| (index + 1).to_string())
            )
        };
        let name = name.or_else(|| {
            let (count, unit) = period?;
            duration_label(count, unit)
        });
        out.window(
            &id,
            &name.unwrap_or_else(|| format!("Limit {}", index + 1)),
            Window {
                used: usage(fields).or_else(|| usage(limit)),
                resets: reset(fields).or_else(|| reset(limit)),
                ..Window::default()
            },
        );
    }
}

fn minimax(raw: &Value, out: &mut Output) {
    if number(&raw["base_resp"]["status_code"]).is_some_and(|n| n != 0.) {
        return;
    }
    for model in items(&raw["model_remains"]) {
        let name = text(&model["model_name"]).unwrap_or_else(|| "token-plan".into());
        for (kind, label, reset) in [
            ("interval", "Interval", "end_time"),
            ("weekly", "Weekly", "weekly_end_time"),
        ] {
            let field = |suffix: &str| number(&model[format!("current_{kind}_{suffix}")]);
            let used = field("remaining_percent")
                .map(|p| 100. - p)
                .or_else(|| percent(field("usage_count"), field("total_count")));
            let Some(used) = used else { continue };
            let tone = match field("status") {
                Some(2.) => "danger",
                Some(3.) => "default",
                _ => "ok",
            };
            out.window(
                &format!("{kind}_{name}"),
                &format!("{name} \u{b7} {label}"),
                Window {
                    used: Some(used),
                    resets: epoch(&model[reset], 1.),
                    tone: Some(tone),
                    ..Window::default()
                },
            );
        }
    }
}

fn zai(raw: &Value, out: &mut Output) {
    let sub = &raw["data"][0];
    out.plan = text(&sub["productName"]);
    for (key, id, label) in [
        ("status", "status", "Status"),
        ("valid", "valid", "Valid"),
        ("purchaseTime", "purchase_time", "Purchased"),
    ] {
        out.detail(id, label, text(&sub[key]));
    }
}

pub(crate) fn router_native(raw: &Value, credits: bool) -> Value {
    let fields: &[&str] = if credits {
        &["total_credits", "total_usage"]
    } else {
        &["usage_daily", "usage_weekly", "usage_monthly"]
    };
    if fields
        .iter()
        .any(|key| raw["data"][*key].as_f64().is_none())
    {
        return json!({"status":"error","error":"OpenRouter returned invalid usage data."});
    }
    let mut output = Output::default();
    router(raw, &mut output, credits);
    output.finish()
}

fn router(raw: &Value, out: &mut Output, credits: bool) {
    let data = &raw["data"];
    if credits {
        let Some((limit, used)) = number(&data["total_credits"]).zip(number(&data["total_usage"]))
        else {
            return;
        };
        let left = limit - used;
        out.balance(
            "credits",
            "Credits",
            "usd",
            Counts {
                left: Some(left),
                short: Some(""),
                tone: Some(if left > 0. { "ok" } else { "danger" }),
                ..Counts::default()
            },
        );
    } else {
        for (key, id, label, short) in [
            ("usage_daily", "spend_daily", "Spent today (UTC)", "today"),
            (
                "usage_weekly",
                "spend_weekly",
                "Spent this week (UTC)",
                "wk",
            ),
            (
                "usage_monthly",
                "spend_monthly",
                "Spent this month (UTC)",
                "mo",
            ),
        ] {
            out.balance(
                id,
                label,
                "usd",
                Counts {
                    used: number(&data[key]),
                    short: Some(short),
                    ..Counts::default()
                },
            );
        }
    }
}

pub(crate) fn go_no_subscription() -> Value {
    json!({"status":"unavailable","problem":{
        "kind":"no_quota","detail":"No active OpenCode Go subscription"
    }})
}

pub(crate) fn go_console(raw: &Value) -> Value {
    if !raw.is_object() {
        return json!({"status":"error","error":"OpenCode Go Console returned invalid usage data."});
    }
    if !matches!(raw["product"].as_str(), Some("go" | "go-plus" | "go-teams"))
        || raw["access"].is_null()
    {
        return go_no_subscription();
    }
    let mut out = Output::default();
    for (field, id, label, short) in [
        ("fiveHour", "rolling", "Rolling", ""),
        ("week", "weekly", "Weekly", "wk"),
        ("month", "monthly", "Monthly", "mo"),
    ] {
        let meter = &raw["access"]["meters"][field];
        let (Some(used), Some(total), Some(reset)) = (
            number(&meter["usedMicroCents"]).filter(|value| *value >= 0.),
            number(&meter["limitMicroCents"]).filter(|value| *value > 0.),
            stamp(&meter["resetsAt"]),
        ) else {
            continue;
        };
        out.window(
            id,
            label,
            Window {
                used: Some((used / total * 100.).min(100.)),
                resets: Some(reset),
                short: Some(short.into()),
                ..Window::default()
            },
        );
    }
    if out.windows.is_empty() {
        return json!({"status":"error","error":"OpenCode Go Console returned no readable meters."});
    }
    out.plan = Some("Go".into());
    out.finish()
}

pub(crate) fn go_usage_native(raw: &Value) -> Value {
    if ["rolling", "weekly", "monthly"].iter().any(|id| {
        let value = &raw["usage"][*id];
        !matches!(value["status"].as_str(), Some("ok" | "rate-limited"))
            || value["percent"].as_f64().is_none()
            || stamp(&value["resetsAt"]).is_none()
    }) {
        return json!({"status":"error","error":"OpenCode Go returned invalid usage data."});
    }
    let mut out = Output::default();
    go(raw, &mut out);
    out.finish()
}

fn go(raw: &Value, out: &mut Output) {
    for (id, label, short) in [
        ("rolling", "Rolling", ""),
        ("weekly", "Weekly", "wk"),
        ("monthly", "Monthly", "mo"),
    ] {
        let value = &raw["usage"][id];
        out.window(
            id,
            label,
            Window {
                used: number(&value["percent"]),
                resets: stamp(&value["resetsAt"]),
                short: Some(short.into()),
                tone: (value["status"] == "rate-limited").then_some("danger"),
                ..Window::default()
            },
        );
    }
    if !out.windows.is_empty() {
        out.plan = Some("Go".into());
    }
}
