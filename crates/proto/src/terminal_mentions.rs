//! Terminal chips: a reference to one of the person's open terminals in Nia's
//! terminal panel, dropped into a composer from `@`. The draft and the
//! transcript keep the private link; the agent receives a plain description it
//! can act on with Nia's `read_terminal` tool, which accepts the terminal's id.
use std::ops::Range;

use crate::file_mentions::escape_mention_label;

pub const TERMINAL_MENTION_SCHEME: &str = "nia-terminal:";

pub struct TerminalMentionLink {
    pub range: Range<usize>,
    pub label: String,
    pub terminal_id: String,
}

/// Terminal ids are opaque but plain (UUIDs): never a path, query or markup.
fn valid_terminal_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// One line, so the chip and the agent's text read as a single phrase.
fn clean_label(label: &str) -> String {
    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    if label.is_empty() {
        "Terminal".into()
    } else {
        label
    }
}

/// `[label](nia-terminal:<id>)`, or `None` for an id that isn't plain.
pub fn terminal_mention_link(terminal_id: &str, label: &str) -> Option<String> {
    valid_terminal_id(terminal_id).then(|| {
        format!(
            "[{}]({TERMINAL_MENTION_SCHEME}{terminal_id})",
            escape_mention_label(&clean_label(label))
        )
    })
}

/// Only decode canonical chip links, never escaped text or code examples.
pub fn terminal_mention_links(text: &str) -> Vec<TerminalMentionLink> {
    if !text.contains(TERMINAL_MENTION_SCHEME) {
        return Vec::new();
    }
    let mut image_depth = 0;
    let mut open: Option<(Range<usize>, String)> = None;
    let mut label = String::new();
    let mut links = Vec::new();
    for (event, range) in pulldown_cmark::Parser::new(text).into_offset_iter() {
        match &event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Image { .. }) => image_depth += 1,
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Image) => image_depth -= 1,
            _ => {}
        }
        if image_depth > 0 {
            continue;
        }
        match event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { dest_url, .. }) => {
                if let Some(id) = dest_url.strip_prefix(TERMINAL_MENTION_SCHEME)
                    && valid_terminal_id(id)
                {
                    open = Some((range, id.to_owned()));
                    label.clear();
                }
            }
            pulldown_cmark::Event::Text(text) | pulldown_cmark::Event::Code(text)
                if open.is_some() =>
            {
                label.push_str(&text);
            }
            pulldown_cmark::Event::End(pulldown_cmark::TagEnd::Link) => {
                if let Some((range, terminal_id)) = open.take()
                    && terminal_mention_link(&terminal_id, &label).as_deref()
                        == Some(&text[range.clone()])
                {
                    links.push(TerminalMentionLink {
                        range,
                        label: clean_label(&label),
                        terminal_id,
                    });
                }
            }
            _ => {}
        }
    }
    links
}

/// Replace each terminal chip with text any agent can act on. The durable
/// transcript keeps the chip; only outgoing text changes.
pub fn terminal_mention_prompt(text: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    for link in terminal_mention_links(text) {
        out.push_str(&text[at..link.range.start]);
        out.push_str(&format!(
            "the open terminal \"{}\" (terminal id {}; read its output with the Nia read_terminal tool)",
            link.label, link.terminal_id
        ));
        at = link.range.end;
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_round_trip_and_reach_the_agent_as_a_readable_reference() {
        let link = terminal_mention_link("8f3c2a10-9b4e", "zsh  ·  nia\n").unwrap();
        assert_eq!(link, "[zsh · nia](nia-terminal:8f3c2a10-9b4e)");
        let text = format!("Look at {link} first");
        let links = terminal_mention_links(&text);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].terminal_id, "8f3c2a10-9b4e");
        assert_eq!(links[0].label, "zsh · nia");
        assert!(terminal_mention_prompt(&text).contains(
            "the open terminal \"zsh · nia\" (terminal id 8f3c2a10-9b4e; read its output with the Nia read_terminal tool)"
        ));
    }

    #[test]
    fn ids_that_are_not_plain_are_refused() {
        for id in ["../x", "", "a b", "a/b", "a)b"] {
            assert!(terminal_mention_link(id, "t").is_none(), "{id}");
        }
        let literal = "[x](nia-terminal:a b)".to_owned();
        assert!(terminal_mention_links(&literal).is_empty());
        assert_eq!(terminal_mention_prompt(&literal), literal);
    }

    #[test]
    fn only_canonical_links_are_chips() {
        assert_eq!(terminal_mention_links("[](nia-terminal:a1)").len(), 0);
        assert_eq!(terminal_mention_links("`[x](nia-terminal:a1)`").len(), 0);
    }
}
