//! Local fallback for a new directory workspace with preferred metadata configured.
use serde_json::Value;

const MAX_TITLE: usize = 60;

pub(super) fn from_initial_prompt(request: &Value) -> Option<String> {
    // Leave all explicit titles and malformed title requests to normal validation.
    if !matches!(
        pilsner_storage::normalized_title(&request["title"]),
        Ok(None)
    ) {
        return None;
    }
    let prompt: String = request["agent"]["initialPrompt"]
        .as_str()?
        .chars()
        .take(512)
        .collect();
    let line = prompt.lines().find(|line| !line.trim().is_empty())?;
    let line = line.trim();
    if line.starts_with('`') || line.starts_with("~~~") {
        return None;
    }
    let mut title = String::new();
    for word in line.split_whitespace() {
        if word.chars().any(char::is_control) {
            return None;
        }
        let separator = !title.is_empty();
        if title.len() + usize::from(separator) + word.len() > MAX_TITLE {
            break;
        }
        if separator {
            title.push(' ');
        }
        title.push_str(word);
    }
    (!title.is_empty()).then_some(title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn takes_a_bounded_first_line_only_for_an_untitled_workspace() {
        let mut request = json!({"agent":{"initialPrompt":"\n  Fix  login bug\nDetails here"}});
        assert_eq!(
            from_initial_prompt(&request).as_deref(),
            Some("Fix login bug")
        );
        request["title"] = json!("Owner's title");
        assert_eq!(from_initial_prompt(&request), None);
        request["title"] = Value::Null;
        request["agent"]["initialPrompt"] = json!("a".repeat(2048));
        assert_eq!(from_initial_prompt(&request), None);
        request["agent"]["initialPrompt"] =
            json!(format!("Fix login bug {}", "word ".repeat(1000)));
        let title = from_initial_prompt(&request).unwrap();
        assert!(title.len() <= MAX_TITLE && title.ends_with("word"));
        request["agent"]["initialPrompt"] = json!("```\npasted content");
        assert_eq!(from_initial_prompt(&request), None);
    }
}
