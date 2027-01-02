//! Render the reviewed release-note subset without interpreting raw Markdown HTML.
use std::collections::BTreeSet;
use std::fmt::Write;
use std::io;

#[derive(Default)]
pub struct History {
    versions: BTreeSet<String>,
    links: String,
    articles: String,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid changelog")
}

fn text(line: &str) -> String {
    line.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl History {
    pub fn parse(markdown: &str) -> io::Result<Self> {
        let mut history = Self::default();
        let mut groups = BTreeSet::new();
        let mut previous = None;
        for block in markdown.split("\n## ").skip(1) {
            let (heading, body) = block.split_once('\n').ok_or_else(invalid)?;
            let (tag, date) = heading.split_once(" - ").ok_or_else(invalid)?;
            let [major, minor, _] =
                super::releases::version(tag, tag.contains("-beta.")).ok_or_else(invalid)?;
            if date.len() != 10
                || !date.bytes().enumerate().all(|(i, c)| match i {
                    4 | 7 => c == b'-',
                    _ => c.is_ascii_digit(),
                })
                || !history.versions.insert(tag.to_string())
            {
                return Err(invalid());
            }
            let group = (major, minor);
            if previous != Some(group) {
                if !groups.insert(group) {
                    return Err(invalid());
                }
                write!(
                    history.links,
                    r##"<a href="#release-{major}.{minor}">Pilsner {major}.{minor}</a>"##
                )
                .unwrap();
                write!(
                    history.articles,
                    r#"<article id="release-{major}.{minor}">"#
                )
                .unwrap();
            } else {
                history.articles.push_str("<article>");
            }
            previous = Some(group);
            write!(history.articles, r#"<p class="review-type"><time datetime="{date}">{date}</time></p><h2>Pilsner {tag}</h2>"#).unwrap();
            let mut has_items = false;
            let mut has_heading = false;
            for line in body.lines().filter(|s| !s.trim().is_empty()) {
                if let Some(title) = line.strip_prefix("### ") {
                    if (has_heading && !has_items) || title.trim().is_empty() {
                        return Err(invalid());
                    }
                    if has_items {
                        history.articles.push_str("</ul>");
                    }
                    write!(history.articles, "<h3>{}</h3>", text(title)).unwrap();
                    has_heading = true;
                    has_items = false;
                } else {
                    let item = line
                        .strip_prefix("- ")
                        .filter(|s| !s.is_empty())
                        .ok_or_else(invalid)?;
                    if !has_items {
                        history.articles.push_str("<ul>");
                    }
                    write!(history.articles, "<li>{}</li>", text(item)).unwrap();
                    has_items = true;
                }
            }
            if !has_items {
                return Err(invalid());
            }
            history.articles.push_str("</ul></article>");
        }
        if history.versions.is_empty() {
            return Err(invalid());
        }
        Ok(history)
    }

    pub fn target(&self, tag: &str, [major, minor, _]: [u32; 3]) -> String {
        if self.versions.contains(tag) {
            format!("/changelog#release-{major}.{minor}")
        } else {
            "/changelog".into()
        }
    }

    pub fn render(&self, html: String) -> String {
        html.replace("<!-- release-links -->", &self.links)
            .replace("<!-- release-notes -->", &self.articles)
    }
}
