//! Full-text search over local chat transcripts (the palette's session
//! content search). Each chat's saved document is read from the doc store,
//! its message entries decoded, and the text parts matched; a hit carries
//! the message it came from and the line's snippet with byte ranges to
//! highlight (as `WorkspaceContentMatch` does for files).

use nia_doc::{MessagePart, MessageRole, SessionDoc, SessionMessageEntry};
use nia_proto::{SessionContentMatch, SessionContentSearchResult};
use nia_sync::DocsStore;

/// The longest query accepted, in characters.
pub const MAX_QUERY_CHARS: usize = 256;
/// Matches returned when the caller doesn't ask for a count.
pub const DEFAULT_LIMIT: u16 = 50;
/// The most matches a caller may ask for.
pub const MAX_LIMIT: u16 = 200;
/// A snippet's cap in bytes (a whole character's boundary never cut).
const MAX_SNIPPET_BYTES: usize = 240;

/// Whether the query asks for case sensitivity: it has an ASCII uppercase
/// letter (smart case, as the workspace search does).
fn case_sensitive(query: &str) -> bool {
    query.bytes().any(|b| b.is_ascii_uppercase())
}

/// Every non-overlapping occurrence of `needle` in `hay`, as `[start, end)`
/// byte ranges. ASCII case-insensitive when `sensitive` is false; non-ASCII
/// bytes compare exactly (so offsets always land on character boundaries).
fn find_all(hay: &[u8], needle: &[u8], sensitive: bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if needle.is_empty() || needle.len() > hay.len() {
        return out;
    }
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        let hit = if sensitive {
            &hay[i..i + needle.len()] == needle
        } else {
            hay[i..i + needle.len()].eq_ignore_ascii_case(needle)
        };
        if hit {
            out.push((i, i + needle.len()));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// The largest character boundary at or before `at`.
fn floor_boundary(s: &str, mut at: usize) -> usize {
    if at >= s.len() {
        return s.len();
    }
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The snippet (the matched line, trimmed, capped at [`MAX_SNIPPET_BYTES`])
/// and the matches' byte ranges within it, for `text`.
fn snippet_for(text: &str, needle: &str, sensitive: bool) -> Option<(String, Vec<(u32, u32)>)> {
    let hits = find_all(text.as_bytes(), needle.as_bytes(), sensitive);
    let (first_start, _) = *hits.first()?;
    // The line holding the first hit.
    let line_start = text[..first_start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[first_start..]
        .find('\n')
        .map_or(text.len(), |i| first_start + i);
    let line = &text[line_start..line_end];
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lead = line.len() - line.trim_start().len();
    let mut snippet = trimmed;
    if snippet.len() > MAX_SNIPPET_BYTES {
        snippet = &snippet[..floor_boundary(snippet, MAX_SNIPPET_BYTES)];
    }
    let base = line_start + lead;
    let end = base + snippet.len();
    let mut ranges = Vec::new();
    for (a, b) in hits {
        if a < base || a >= end {
            continue;
        }
        let start = a - base;
        let stop = floor_boundary(text, b.min(end)) - base;
        if stop > start {
            ranges.push((start as u32, stop as u32));
        }
    }
    if ranges.is_empty() {
        return None;
    }
    Some((snippet.to_string(), ranges))
}

fn role_name(role: &MessageRole) -> &'static str {
    match role {
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::System => "system",
    }
}

/// The matches in one chat's entries, at most one per entry (its first text
/// part that matches).
pub fn search_entries(
    entries: &[SessionMessageEntry],
    chat_id: &str,
    title: &str,
    query: &str,
) -> Vec<SessionContentMatch> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let sensitive = case_sensitive(query);
    let mut out = Vec::new();
    for entry in entries {
        let mut found = None;
        for part in &entry.parts {
            if let MessagePart::Text { text, .. } = part {
                if let Some((snippet, ranges)) = snippet_for(text, query, sensitive) {
                    found = Some((snippet, ranges));
                    break;
                }
            }
        }
        if let Some((snippet, ranges)) = found {
            out.push(SessionContentMatch {
                chat_id: chat_id.to_string(),
                title: title.to_string(),
                message_id: entry.id.clone(),
                role: role_name(&entry.role).to_string(),
                snippet,
                ranges,
                created_at: entry.created_at,
            });
        }
    }
    out
}

/// Decode one saved chat snapshot and search its entries. A snapshot that
/// can't be decoded (a different generation, a corrupt row) is skipped
/// rather than failing the whole search.
fn search_snapshot(chat_id: &str, title: &str, bytes: &[u8], query: &str) -> Vec<SessionContentMatch> {
    let raw = loro::LoroDoc::new();
    if raw.import(bytes).is_err() {
        return Vec::new();
    }
    let doc = SessionDoc::from_doc(raw);
    match doc.read_entries() {
        Ok(entries) => search_entries(&entries, chat_id, title, query),
        Err(_) => Vec::new(),
    }
}

/// Search the saved transcripts of `chats` (id, title), newest entries first.
/// Chats without a local snapshot are skipped.
pub fn search_chats(
    store: &DocsStore,
    chats: &[(String, String)],
    query: &str,
    limit: usize,
) -> SessionContentSearchResult {
    let mut matches = Vec::new();
    if !query.trim().is_empty() && limit > 0 {
        for (chat_id, title) in chats {
            let bytes = match store.load_snapshot(chat_id) {
                Ok(Some(bytes)) => bytes,
                _ => continue,
            };
            matches.extend(search_snapshot(chat_id, title, &bytes, query));
        }
    }
    matches.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.chat_id.cmp(&b.chat_id))
            .then_with(|| a.message_id.cmp(&b.message_id))
    });
    let truncated = matches.len() > limit;
    matches.truncate(limit);
    SessionContentSearchResult { matches, truncated }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nia_doc::MessageStatus;
    use std::path::PathBuf;

    fn entry(id: &str, role: MessageRole, text: &str, at: i64) -> SessionMessageEntry {
        SessionMessageEntry {
            id: id.to_string(),
            role,
            parts: vec![MessagePart::Text {
                id: format!("{id}-text"),
                text: text.to_string(),
            }],
            created_at: at,
            device_id: "dev".to_string(),
            status: Some(MessageStatus::Complete),
            continuation_of: None,
            duration_ms: None,
        }
    }

    #[test]
    fn finds_text_parts_with_ranges_relative_to_the_snippet() {
        let entries = vec![
            entry("m1", MessageRole::User, "Please fix the build error", 10),
            entry("m2", MessageRole::Assistant, "The build is green now", 20),
        ];
        let found = search_entries(&entries, "chat-1", "Fix build", "build");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].message_id, "m1");
        assert_eq!(found[0].role, "user");
        assert_eq!(found[0].chat_id, "chat-1");
        assert_eq!(found[0].title, "Fix build");
        assert_eq!(found[0].snippet, "Please fix the build error");
        let a = "Please fix the build error".find("build").unwrap() as u32;
        assert_eq!(found[0].ranges, vec![(a, a + 5)]);
        assert_eq!(found[1].message_id, "m2");
        assert_eq!(found[1].role, "assistant");
    }

    #[test]
    fn smart_case_is_sensitive_only_with_an_uppercase_letter() {
        let entries = vec![entry("m1", MessageRole::User, "The Build failed", 1)];
        assert_eq!(search_entries(&entries, "c", "", "build").len(), 1);
        // An uppercase letter in the query: exact case only.
        assert!(search_entries(&entries, "c", "", "Build").len() == 1);
        assert!(search_entries(&entries, "c", "", "build").len() == 1);
        assert!(search_entries(&entries, "c", "", "BUILD").is_empty());
    }

    #[test]
    fn non_ascii_matches_have_byte_ranges_at_whole_characters() {
        let text = "  我们先修复登录问题，再发布";
        let entries = vec![entry("m1", MessageRole::User, text, 5)];
        let found = search_entries(&entries, "chat-zh", "中文会话", "登录");
        assert_eq!(found.len(), 1);
        // Leading whitespace is trimmed in the snippet.
        assert_eq!(found[0].snippet, "我们先修复登录问题，再发布");
        let start = "我们先修复登录问题，再发布".find("登录").unwrap() as u32;
        let end = start + "登录".len() as u32;
        assert_eq!(found[0].ranges, vec![(start, end)]);
        // The range cuts whole characters of the snippet.
        let (a, b) = found[0].ranges[0];
        let snippet = &found[0].snippet;
        assert!(snippet.is_char_boundary(a as usize));
        assert!(snippet.is_char_boundary(b as usize));
        assert_eq!(&snippet[a as usize..b as usize], "登录");
    }

    #[test]
    fn multiple_hits_on_a_line_are_all_ranged_and_other_lines_ignored() {
        let text = "alpha\n  beta and beta again\nbeta third";
        let entries = vec![entry("m1", MessageRole::Assistant, text, 1)];
        let found = search_entries(&entries, "c", "", "beta");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].snippet, "beta and beta again");
        assert_eq!(found[0].ranges, vec![(0, 4), (9, 13)]);
    }

    #[test]
    fn empty_and_missing_queries_find_nothing() {
        let entries = vec![entry("m1", MessageRole::User, "hello", 1)];
        assert!(search_entries(&entries, "c", "", "").is_empty());
        assert!(search_entries(&entries, "c", "", "   ").is_empty());
        assert!(search_entries(&entries, "c", "", "absent").is_empty());
    }

    #[test]
    fn searches_saved_snapshots_and_orders_newest_first() {
        let dir: PathBuf = std::env::temp_dir().join(format!(
            "nia-session-search-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = DocsStore::open(&dir).unwrap();

        let chat_a = SessionDoc::init("chat-a").unwrap();
        chat_a
            .push_message(&entry("a1", MessageRole::User, "first needle", 100))
            .unwrap();
        store
            .save_snapshot("chat-a", &chat_a.export_snapshot().unwrap())
            .unwrap();

        let chat_b = SessionDoc::init("chat-b").unwrap();
        chat_b
            .push_message(&entry("b1", MessageRole::Assistant, "第二个 needle 在这里", 200))
            .unwrap();
        store
            .save_snapshot("chat-b", &chat_b.export_snapshot().unwrap())
            .unwrap();

        let chats = vec![
            ("chat-a".to_string(), "First".to_string()),
            ("chat-b".to_string(), "Second".to_string()),
            ("missing".to_string(), "Missing".to_string()),
        ];
        let result = search_chats(&store, &chats, "needle", 10);
        assert!(!result.truncated);
        assert_eq!(result.matches.len(), 2);
        assert_eq!(result.matches[0].chat_id, "chat-b");
        assert_eq!(result.matches[0].title, "Second");
        assert_eq!(result.matches[0].snippet, "第二个 needle 在这里");
        let start = result.matches[0].snippet.find("needle").unwrap() as u32;
        assert_eq!(result.matches[0].ranges, vec![(start, start + 6)]);
        assert_eq!(result.matches[1].chat_id, "chat-a");

        let limited = search_chats(&store, &chats, "needle", 1);
        assert!(limited.truncated);
        assert_eq!(limited.matches.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
