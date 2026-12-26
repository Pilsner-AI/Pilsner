//! Inline prompt context matching Paseo 0.21.3 messages.ts and prompt-attachments.ts.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value, json};
use std::{fmt::Write, io};

const MAX_BYTES: usize = 512 * 1024;
const MAX_ITEMS: usize = 32;
const MAX_METADATA: usize = 8 * 1024;
const MAX_COMMENTS: usize = 128;
const MAX_CONTEXT_LINES: usize = 512;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const SEPARATOR: &str = "\n\n";
type Object = Map<String, Value>;

pub(crate) fn normalize(raw: &Value) -> Result<Vec<Value>> {
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let items = raw.as_array().context("attachments must be an array")?;
    Ok(prepare(items, false)?.normalized)
}

// Call only after validating each uploaded receipt against the private store.
pub(crate) fn normalize_verified_uploads(items: &[Value]) -> Result<Vec<Value>> {
    Ok(prepare(items, true)?.normalized)
}

// Upload receipts here have already passed admission or come from the host queue.
pub(crate) fn render(text: &str, attachments: &[Value]) -> Result<String> {
    if attachments.is_empty() {
        return Ok(text.to_owned());
    }
    let prepared = prepare(attachments, true)?;
    let text = text.trim();
    let mut prompt = String::new();
    for part in prepared
        .history
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(text))
        .chain(prepared.other.iter().map(String::as_str))
        .filter(|part| !part.is_empty())
    {
        if !prompt.is_empty() {
            prompt.push_str(SEPARATOR);
        }
        prompt.push_str(part);
    }
    Ok(prompt)
}

#[derive(Default)]
struct Prepared {
    normalized: Vec<Value>,
    history: Vec<String>,
    other: Vec<String>,
}

fn prepare(items: &[Value], verified_uploads: bool) -> Result<Prepared> {
    ensure!(
        items.len() <= MAX_ITEMS,
        "too many attachments (maximum 32)"
    );
    check_json_size(items).context("attachment input exceeds 512 KiB")?;
    let mut prepared = Prepared::default();
    let mut rendered_bytes = 0;
    for (index, item) in items.iter().enumerate() {
        let item = normalize_item(item, verified_uploads)
            .map_err(|err| anyhow::anyhow!("attachment {} is invalid: {err:#}", index + 1))?;
        let block = render_item(&item);
        if !block.is_empty() {
            // Each attachment can contribute one separator, including next to user text.
            rendered_bytes += block.len() + SEPARATOR.len();
            ensure!(
                rendered_bytes <= MAX_BYTES,
                "rendered attachments exceed 512 KiB"
            );
            if item["contextKind"] == "chat_history" {
                prepared.history.push(block);
            } else {
                prepared.other.push(block);
            }
        }
        prepared.normalized.push(item);
    }
    check_json_size(&prepared.normalized).context("normalized attachments exceed 512 KiB")?;
    Ok(prepared)
}

fn check_json_size(items: &[Value]) -> Result<()> {
    // Count encoded bytes without allocating another copy of the payload.
    struct Budget(usize);
    impl io::Write for Budget {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or_else(|| io::Error::other("byte limit exceeded"))?;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Budget(MAX_BYTES), items)?;
    Ok(())
}

fn normalize_item(raw: &Value, verified_uploads: bool) -> Result<Value> {
    let raw = object(raw)?;
    let kind = string(raw, "type", MAX_METADATA)?;
    if kind == "uploaded_file" && verified_uploads {
        let mime = string(raw, "mimeType", MAX_METADATA)?;
        let image = raw.get("role").is_some_and(|role| role == "image");
        ensure!(
            (image && crate::upload_store::is_image(mime))
                || (!raw.contains_key("role") && crate::upload_store::is_document(mime)),
            "invalid uploaded attachment role or MIME type"
        );
        ensure!(
            raw.len() == 6 + usize::from(image),
            "invalid upload receipt"
        );
        for key in ["id", "fileName", "path"] {
            string(raw, key, MAX_METADATA)?;
        }
        positive(raw, "size")?;
        return Ok(Value::Object(raw.clone()));
    }
    let mime = match kind {
        "text" => "text/plain",
        "forge_issue" => "application/paseo-forge-issue",
        "forge_change_request" => "application/paseo-forge-change-request",
        "github_issue" => "application/github-issue",
        "github_pr" => "application/github-pr",
        "review" => "application/paseo-review",
        "uploaded_file" => bail!("uploaded_file attachments are unsupported"),
        _ => bail!("unknown attachment type"),
    };
    ensure!(
        string(raw, "mimeType", MAX_METADATA)? == mime,
        "attachment MIME does not match its type"
    );
    let mut out = Object::from_iter([
        ("type".into(), kind.into()),
        ("mimeType".into(), mime.into()),
    ]);
    match kind {
        "text" => {
            out.insert("text".into(), string(raw, "text", MAX_BYTES)?.into());
            copy_optional_string(raw, &mut out, "title", MAX_METADATA, true)?;
            if let Some(context) = raw.get("contextKind") {
                // The frozen codec keeps only the recognized chat history marker.
                if bounded_string(context, "contextKind", MAX_METADATA)? == "chat_history" {
                    out.insert("contextKind".into(), "chat_history".into());
                }
            }
            if let Some(resource) = raw.get("externalResource") {
                let resource = object(resource)?;
                let mut metadata = Object::new();
                for key in [
                    "provider",
                    "providerLabel",
                    "resourceType",
                    "id",
                    "identifier",
                    "title",
                    "url",
                ] {
                    metadata.insert(key.into(), string(resource, key, MAX_METADATA)?.into());
                }
                out.insert("externalResource".into(), Value::Object(metadata));
            }
        }
        "review" => {
            out.insert("cwd".into(), string(raw, "cwd", MAX_METADATA)?.into());
            out.insert(
                "mode".into(),
                choice(raw, "mode", &["uncommitted", "base", "all"])?.into(),
            );
            copy_optional_string(raw, &mut out, "baseRef", MAX_METADATA, true)?;
            let comments = array(raw, "comments", MAX_COMMENTS)?;
            out.insert(
                "comments".into(),
                Value::Array(
                    comments
                        .iter()
                        .map(normalize_comment)
                        .collect::<Result<_>>()?,
                ),
            );
        }
        _ => {
            out.insert("number".into(), positive(raw, "number")?.into());
            for key in ["title", "url"] {
                out.insert(key.into(), string(raw, key, MAX_METADATA)?.into());
            }
            copy_optional_string(raw, &mut out, "body", MAX_BYTES, true)?;
            if matches!(kind, "forge_issue" | "forge_change_request") {
                let forge = raw
                    .get("forge")
                    .map(|v| bounded_string(v, "forge", MAX_METADATA))
                    .transpose()?
                    .unwrap_or("github");
                out.insert("forge".into(), forge.into());
                copy_optional_string(raw, &mut out, "projectPath", MAX_METADATA, false)?;
            }
            if matches!(kind, "forge_change_request" | "github_pr") {
                for key in ["baseRefName", "headRefName"] {
                    copy_optional_string(raw, &mut out, key, MAX_METADATA, true)?;
                }
            }
        }
    }
    Ok(Value::Object(out))
}

fn normalize_comment(raw: &Value) -> Result<Value> {
    let raw = object(raw)?;
    let context = object(required(raw, "context")?)?;
    let lines = array(context, "lines", MAX_CONTEXT_LINES)?;
    Ok(json!({
        "filePath": string(raw, "filePath", MAX_METADATA)?,
        "side": choice(raw, "side", &["old", "new"])?,
        "lineNumber": positive(raw, "lineNumber")?,
        "body": string(raw, "body", MAX_BYTES)?,
        "context": {
            "hunkHeader": string(context, "hunkHeader", MAX_METADATA)?,
            "targetLine": normalize_line(required(context, "targetLine")?)?,
            "lines": lines.iter().map(normalize_line).collect::<Result<Vec<_>>>()?,
        }
    }))
}

fn normalize_line(raw: &Value) -> Result<Value> {
    let raw = object(raw)?;
    let line_number = |key| match required(raw, key)? {
        Value::Null => Ok(None),
        _ => positive(raw, key).map(Some),
    };
    Ok(json!({
        "oldLineNumber": line_number("oldLineNumber")?,
        "newLineNumber": line_number("newLineNumber")?,
        "type": choice(raw, "type", &["add", "remove", "context"])?,
        "content": string(raw, "content", MAX_BYTES)?,
    }))
}

fn object(raw: &Value) -> Result<&Object> {
    raw.as_object().context("expected an attachment object")
}

fn required<'a>(raw: &'a Object, key: &str) -> Result<&'a Value> {
    raw.get(key)
        .with_context(|| format!("missing attachment field {key}"))
}

fn string<'a>(raw: &'a Object, key: &str, limit: usize) -> Result<&'a str> {
    bounded_string(required(raw, key)?, key, limit)
}

fn bounded_string<'a>(value: &'a Value, key: &str, limit: usize) -> Result<&'a str> {
    let value = value
        .as_str()
        .with_context(|| format!("attachment field {key} must be a string"))?;
    ensure!(
        value.len() <= limit,
        "attachment field {key} exceeds its byte limit"
    );
    ensure!(
        !value.contains('\0'),
        "attachment field {key} contains a NUL"
    );
    Ok(value)
}

fn array<'a>(raw: &'a Object, key: &str, limit: usize) -> Result<&'a [Value]> {
    let items = required(raw, key)?
        .as_array()
        .with_context(|| format!("attachment field {key} must be an array"))?;
    ensure!(
        items.len() <= limit,
        "attachment field {key} has too many items"
    );
    Ok(items)
}

fn choice<'a>(raw: &'a Object, key: &str, choices: &[&str]) -> Result<&'a str> {
    let value = string(raw, key, MAX_METADATA)?;
    ensure!(choices.contains(&value), "invalid attachment field {key}");
    Ok(value)
}

fn positive(raw: &Object, key: &str) -> Result<u64> {
    let value = required(raw, key)?;
    value
        .as_u64()
        .or_else(|| {
            let number = value.as_f64()?;
            (number.fract() == 0.0 && (1.0..=MAX_SAFE_INTEGER as f64).contains(&number))
                .then_some(number as u64)
        })
        .filter(|n| (1..=MAX_SAFE_INTEGER).contains(n))
        .with_context(|| format!("attachment field {key} must be a positive safe integer"))
}

fn copy_optional_string(
    raw: &Object,
    out: &mut Object,
    key: &str,
    limit: usize,
    nullable: bool,
) -> Result<()> {
    if let Some(value) = raw.get(key) {
        if !(nullable && value.is_null()) {
            bounded_string(value, key, limit)?;
        }
        out.insert(key.into(), value.clone());
    }
    Ok(())
}

fn render_item(item: &Value) -> String {
    match item["type"].as_str() {
        Some("text") => text(item, "text").into(),
        Some("review") => render_review(item),
        Some("uploaded_file") if item["role"] == "image" => String::new(),
        Some("uploaded_file") => format!(
            "Uploaded file: {}\nPath: {}\nMIME: {}\nSize: {} bytes",
            text(item, "fileName"),
            text(item, "path"),
            text(item, "mimeType"),
            item["size"]
        ),
        _ => render_forge(item),
    }
}

fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

fn render_forge(item: &Value) -> String {
    let kind = text(item, "type");
    let forge = item["forge"].as_str().unwrap_or("github");
    let (label, change, marker) = match forge {
        "github" => ("GitHub", "PR", '#'),
        "gitlab" => ("GitLab", "MR", '!'),
        "gitea" => ("Gitea", "PR", '#'),
        "forgejo" => ("Forgejo", "PR", '#'),
        "codeberg" => ("Codeberg", "PR", '#'),
        other => (other, "PR", '#'),
    };
    let (noun, marker) = if matches!(kind, "github_pr" | "forge_change_request") {
        (change, marker)
    } else {
        ("Issue", '#')
    };
    let mut block = format!(
        "{label} {noun} {marker}{}: {}\n{}",
        item["number"],
        text(item, "title"),
        text(item, "url")
    );
    for (key, heading) in [
        ("projectPath", "Project"),
        ("baseRefName", "Base"),
        ("headRefName", "Head"),
    ] {
        let value = text(item, key);
        if !value.is_empty() {
            let _ = write!(block, "\n{heading}: {value}");
        }
    }
    let body = text(item, "body");
    if !body.is_empty() {
        block.push_str(SEPARATOR);
        block.push_str(body);
    }
    block
}

fn render_review(item: &Value) -> String {
    let mut block = format!(
        "Paseo review attachment ({})\nCWD: {}",
        text(item, "mode"),
        text(item, "cwd")
    );
    let base = text(item, "baseRef");
    if !base.is_empty() {
        let _ = write!(block, "\nBase: {base}");
    }
    for (index, comment) in item["comments"]
        .as_array()
        .expect("normalized comments")
        .iter()
        .enumerate()
    {
        let context = &comment["context"];
        let _ = write!(
            block,
            "\n\nComment {}: {}:{}:{}\n{}\n{}",
            index + 1,
            text(comment, "filePath"),
            text(comment, "side"),
            comment["lineNumber"],
            text(comment, "body"),
            text(context, "hunkHeader"),
        );
        let target = &context["targetLine"];
        for line in context["lines"]
            .as_array()
            .expect("normalized context lines")
        {
            let highlight = if line == target { "> " } else { "  " };
            let marker = match text(line, "type") {
                "add" => '+',
                "remove" => '-',
                _ => ' ',
            };
            let number = |key: &str| {
                line[key]
                    .as_u64()
                    .map_or_else(|| "-".into(), |number| number.to_string())
            };
            let _ = write!(
                block,
                "\n{highlight}{:>2} {:>2} {marker}{}",
                number("oldLineNumber"),
                number("newLineNumber"),
                text(line, "content"),
            );
        }
    }
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inline(sentence: &str) -> Value {
        json!({"type":"text","mimeType":"text/plain","text":sentence})
    }

    #[test]
    fn inline_context_preserves_order_and_keeps_plain_text_unchanged() {
        let user = "  Investigate further \n";
        assert!(normalize(&Value::Null).unwrap().is_empty());
        assert_eq!(render(user, &[]).unwrap(), user);
        let items = normalize(&json!([
            {"type":"text","mimeType":"text/plain","contextKind":"browser",
             "title":null,"text":"<element>button</element>","ignored":true},
            {"type":"text","mimeType":"text/plain","contextKind":"chat_history",
             "text":"<chat-history-summary>Earlier work</chat-history-summary>"},
            {"type":"text","mimeType":"text/plain","text":"An issue", "externalResource":{
                "provider":"linear","providerLabel":"Linear","resourceType":"issue","id":"A",
                "identifier":"EX-1","title":"Example","url":"https://example.invalid/ex-1",
                "ignored":1}},
            {"type":"text","mimeType":"text/plain","contextKind":"chat_history",
             "text":"Latest context"}
        ]))
        .unwrap();
        assert!(items[0].get("contextKind").is_none());
        assert!(items[0].get("ignored").is_none());
        assert_eq!(items[0].get("title"), Some(&Value::Null));
        assert!(items[2]["externalResource"].get("ignored").is_none());
        assert_eq!(items[2]["externalResource"]["identifier"], "EX-1");
        assert_eq!(
            render(user, &items).unwrap(),
            "<chat-history-summary>Earlier work</chat-history-summary>\n\nLatest context\n\nInvestigate further\n\n<element>button</element>\n\nAn issue"
        );
        assert_eq!(
            render(" \n ", &[inline("Context only")]).unwrap(),
            "Context only"
        );
    }

    #[test]
    fn forge_labels_and_legacy_headings_follow_the_pinned_presentation() {
        let items = normalize(&json!([
            {"type":"forge_change_request","mimeType":"application/paseo-forge-change-request",
             "forge":"gitlab","number":17,"title":"Fix checks","url":"https://example.invalid/merge/17",
             "projectPath":"team/project","baseRefName":"main","headRefName":"fix/checks","body":"Details"},
            {"type":"github_pr","mimeType":"application/github-pr","number":3.0,"title":"Old PR",
             "url":"https://example.invalid/pull/3","forge":"gitlab"},
            {"type":"forge_issue","mimeType":"application/paseo-forge-issue","number":1,
             "title":"Default forge","url":"https://example.invalid/issue/1"},
            {"type":"forge_issue","mimeType":"application/paseo-forge-issue","number":2,
             "forge":"example-forge","title":"Neutral label","url":"opaque-id"},
            {"type":"github_issue","mimeType":"application/github-issue","number":4,
             "title":"Old issue","url":"https://example.invalid/issue/4","body":null}
        ])).unwrap();
        assert_eq!(items[2]["forge"], "github");
        assert_eq!(render("", &items).unwrap(), [
            "GitLab MR !17: Fix checks\nhttps://example.invalid/merge/17\nProject: team/project\nBase: main\nHead: fix/checks\n\nDetails",
            "GitHub PR #3: Old PR\nhttps://example.invalid/pull/3",
            "GitHub Issue #1: Default forge\nhttps://example.invalid/issue/1",
            "example-forge Issue #2: Neutral label\nopaque-id",
            "GitHub Issue #4: Old issue\nhttps://example.invalid/issue/4",
        ].join(SEPARATOR));
    }

    fn review() -> Value {
        let target = json!({"oldLineNumber":null,"newLineNumber":42,"type":"add","content":"const value = maybeNull.name;"});
        json!({"type":"review","mimeType":"application/paseo-review","cwd":"/example/repo",
               "mode":"base","baseRef":"main","comments":[
            {"filePath":"src/index.ts","side":"new","lineNumber":42,"body":"Guard the nullable value.",
             "context":{"hunkHeader":"@@ -40,3 +40,4 @@","targetLine":target,
                        "lines":[{"oldLineNumber":41,"newLineNumber":41,"type":"context","content":"const before = true;"}, target]}}
        ]})
    }

    #[test]
    fn review_renders_hunks_and_highlights_the_matching_target() {
        let mut review = review();
        review["comments"][0]["context"]["lines"][1]["ignored"] = true.into();
        let items = normalize(&json!([review])).unwrap();
        assert_eq!(
            render("", &items).unwrap(),
            [
                "Paseo review attachment (base)",
                "CWD: /example/repo",
                "Base: main",
                "",
                "Comment 1: src/index.ts:new:42",
                "Guard the nullable value.",
                "@@ -40,3 +40,4 @@",
                "  41 41  const before = true;",
                ">  - 42 +const value = maybeNull.name;",
            ]
            .join("\n")
        );
    }

    #[test]
    fn rejects_malformed_and_unsupported_inputs_instead_of_dropping_them() {
        let mut invalid_review = review();
        invalid_review["comments"][0]["context"]["targetLine"]
            .as_object_mut()
            .unwrap()
            .remove("oldLineNumber");
        let mut invalid_context = inline("text");
        invalid_context["contextKind"] = Value::Null;
        for invalid in [
            json!({"type":"uploaded_file","role":"image","mimeType":"image/png","path":"/example/private"}),
            json!({"type":"unknown","mimeType":"text/plain","text":"unknown"}),
            json!({"type":"text","mimeType":"text/html","text":"mismatch"}),
            json!({"type":"text","mimeType":"text/plain","text":"embedded\0NUL"}),
            json!({"type":"text","mimeType":"text/plain","text":"text","externalResource":{"title":"incomplete"}}),
            json!({"type":"github_issue","mimeType":"application/github-issue","number":0,"title":"Bad number","url":"example"}),
            invalid_review,
            invalid_context,
        ] {
            assert!(normalize(&json!([inline("valid"), invalid])).is_err());
            assert!(render("message", &[invalid]).is_err());
        }
        assert!(normalize(&json!({})).is_err());
    }

    #[test]
    fn enforces_byte_count_and_nested_review_limits() {
        assert!(normalize(&json!(vec![inline("x"); MAX_ITEMS])).is_ok());
        assert!(normalize(&json!(vec![inline("x"); MAX_ITEMS + 1])).is_err());
        let text = "\u{00e9}".repeat(MAX_BYTES / 4);
        assert!(normalize(&json!([inline(&text)])).is_ok());
        assert!(normalize(&json!([inline(&text), inline(&text)])).is_err());
        let mut item = json!({"type":"forge_issue","mimeType":"application/paseo-forge-issue",
                              "number":1,"title":"Issue","url":"opaque","body":""});
        let raw_bytes = serde_json::to_vec(&[&item]).unwrap().len();
        item["body"] = "a".repeat(MAX_BYTES - raw_bytes).into();
        let err = normalize(&json!([item])).unwrap_err();
        assert!(err.to_string().contains("normalized attachments exceed"));
        let mut large = inline("small text");
        large["unexpected"] = "x".repeat(MAX_BYTES).into();
        assert!(normalize(&json!([large])).is_err());
        let mut large = review();
        let target = large["comments"][0]["context"]["targetLine"].clone();
        let lines = vec![target; MAX_CONTEXT_LINES + 1];
        large["comments"][0]["context"]["lines"] = json!(lines);
        assert!(normalize(&json!([large])).is_err());
    }
}
