//! Match assistant Markdown as rendered text. The browser owns exact ranges.
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

const MAX_MARKDOWN_BYTES: usize = 1024 * 1024;

pub(super) fn append_markdown(buffer: &mut Option<String>, text: &str) {
    if let Some(markdown) = buffer {
        if text.len() <= MAX_MARKDOWN_BYTES - markdown.len() {
            markdown.push_str(text);
        } else {
            // Oversized replies remain searchable through the literal matcher.
            *buffer = None;
        }
    }
}

pub(super) struct Pattern {
    text: Vec<char>,
    fail: Vec<usize>,
}

impl Pattern {
    pub(super) fn new(text: Vec<char>) -> Self {
        let mut fail = vec![0; text.len()];
        for i in 1..text.len() {
            let mut j = fail[i - 1];
            while j > 0 && text[i] != text[j] {
                j = fail[j - 1];
            }
            if text[i] == text[j] {
                j += 1;
            }
            fail[i] = j;
        }
        Self { text, fail }
    }

    pub(super) fn count(&self, text: impl Iterator<Item = char>, matched: &mut usize) -> usize {
        let mut count = 0;
        for ch in text.flat_map(char::to_lowercase) {
            while *matched > 0 && self.text[*matched] != ch {
                *matched = self.fail[*matched - 1];
            }
            if self.text[*matched] == ch {
                *matched += 1;
            }
            if *matched == self.text.len() {
                count += 1;
                *matched = 0;
            }
        }
        count
    }
}

pub(super) fn count_visible(markdown: &str, pattern: &Pattern) -> usize {
    let mut count = 0;
    let mut matched = 0;
    let mut whitespace = false;
    let mut image_depth = 0usize;
    let features =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(markdown, features) {
        match event {
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth -= 1,
            _ if image_depth > 0 => {}
            Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::CodeBlock
                | TagEnd::Item
                | TagEnd::TableCell
                | TagEnd::BlockQuote(_)
                | TagEnd::HtmlBlock,
            )
            | Event::Rule => {
                matched = 0;
                whitespace = false;
            }
            Event::SoftBreak | Event::HardBreak => {
                if !whitespace {
                    count += pattern.count(std::iter::once(' '), &mut matched);
                }
                whitespace = true;
            }
            Event::Text(text) | Event::Code(text) => {
                let chars = text.chars().filter_map(|ch| {
                    let previous = whitespace;
                    whitespace = ch.is_whitespace();
                    if whitespace {
                        (!previous).then_some(' ')
                    } else {
                        Some(ch)
                    }
                });
                count += pattern.count(chars, &mut matched);
            }
            _ => {}
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use crate::{Finder, Location};

    fn find(query: &str, kind: &str, chunks: &[&str]) -> Option<Location> {
        let mut finder = Finder::new(query).unwrap();
        for (index, chunk) in chunks.iter().enumerate() {
            assert!(finder.accept(10 + index as i64, kind, chunk).is_none());
        }
        finder.finish()
    }

    #[test]
    fn matches_rendered_occurrences_across_stream_chunks() {
        let chunks = [
            "\u{130}\u{1f600}hello **wor",
            "ld**; hello *world*. Plain hello world.\n\n[hello &amp; world](https://example.com/hidden)",
            "\n\n```ts\nconst a = \"a.b\";\n```",
        ];
        assert_eq!(
            find("hello world", "text_delta", &chunks),
            Some(Location {
                seq: 10,
                role: "assistant",
                count: 3
            }),
        );
        for query in ["hello & world", "a.b", "example.com/hidden", "**world**"] {
            assert_eq!(
                find(query, "text_delta", &chunks).unwrap().count,
                1,
                "{query}"
            );
        }
    }

    #[test]
    fn respects_blocks_and_keeps_plain_user_text_literal() {
        assert!(find("hello world", "assistant_message", &["hello\n\n**world**"]).is_none());
        assert!(find("left right", "assistant_message", &["- left\n- *right*"]).is_none());
        assert_eq!(
            find("hello world", "assistant_message", &["hello\n  **world**"])
                .unwrap()
                .count,
            1,
        );
        assert!(find("hello world", "user_message", &["hello **world**"]).is_none());
        assert_eq!(
            find("hello **world**", "user_message", &["hello **world**"])
                .unwrap()
                .count,
            1,
        );
    }

    #[test]
    fn retains_streamed_literal_matches_after_the_markdown_budget_is_exhausted() {
        let oversized = "a".repeat(super::MAX_MARKDOWN_BYTES);
        assert_eq!(
            find("needle", "text_delta", &[&oversized, " nee", "dle"])
                .unwrap()
                .count,
            1,
        );
    }
}
