//! A Bot's files: who it is, what it remembers, and the log of both.
//!
//! ```text
//! bots/<folder>/
//! ├── SOUL.md              # persona and rules — the only truth about them
//! ├── MEMORY.md            # one fact per line, newest first
//! ├── memory/
//! │   ├── <topic>.md       # longer notes, one file per topic
//! │   ├── archive.md       # lines that fell out of MEMORY.md (written, never pruned here)
//! │   └── history.jsonl    # every memory write: {at, by, op, line, topic}
//! └── home/                # the home chat's cwd; the only place it may write
//! ```
//!
//! The files are the truth. The ledger's memory index is derived from them and
//! may be thrown away and rebuilt at any time.
//!
//! Writes are atomic: content goes to a sibling temporary file and is renamed
//! over the target, so a crash mid-write leaves the old file intact rather
//! than a half-written one.

use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

/// How long a `MEMORY.md` line may get before it is refused. Short facts are
/// what makes the file useful; a paragraph belongs in `memory/<topic>.md`.
pub const MAX_MEMORY_LINE_CHARS: usize = 500;

/// How many topic files a Bot may have.
pub const MAX_MEMORY_TOPICS: usize = 100;

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("could not {action} {path}: {source}")]
    Io {
        action: &'static str,
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("a memory line is at most {MAX_MEMORY_LINE_CHARS} characters; write longer notes to a topic")]
    MemoryLineTooLong,
    #[error("a memory line can't be empty")]
    EmptyMemoryLine,
}

pub type Result<T> = std::result::Result<T, FileError>;

fn io_error<'a>(
    action: &'static str,
    path: &'a Path,
) -> impl FnOnce(std::io::Error) -> FileError + 'a {
    move |source| FileError::Io {
        action,
        path: path.display().to_string(),
        source,
    }
}

/// One line of memory: a fact, when it was learned, where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryLine {
    /// `YYYY-MM-DD`.
    pub at: String,
    pub text: String,
    /// `tool` | `owner` | `ticket:tk-12` | …
    pub source: String,
    /// The `memory/<topic>.md` file the line lives in, when it isn't in
    /// `MEMORY.md`.
    pub topic: Option<String>,
}

impl MemoryLine {
    /// The line as it sits in `MEMORY.md`.
    pub fn to_markdown(&self) -> String {
        format!("- {} {} · from: {}", self.at, self.text, self.source)
    }

    /// Parse one `MEMORY.md` line. Anything that doesn't look like a memory
    /// line is skipped rather than failing the whole file — a person editing
    /// the file by hand must not break the Bot.
    pub fn parse(line: &str) -> Option<Self> {
        let rest = line.trim().strip_prefix("- ")?;
        let (at, rest) = match rest.split_once(' ') {
            Some((head, tail)) if looks_like_a_date(head) => (head.to_string(), tail.trim()),
            _ => (String::new(), rest.trim()),
        };
        let (text, source) = match rest.rsplit_once(" · from: ") {
            Some((text, source)) => (text.trim(), source.trim()),
            None => (rest.trim(), "owner"),
        };
        if text.is_empty() {
            return None;
        }
        Some(MemoryLine {
            at,
            text: text.to_string(),
            source: source.to_string(),
            topic: None,
        })
    }
}

fn looks_like_a_date(value: &str) -> bool {
    value.len() == 10
        && value.as_bytes()[4] == b'-'
        && value.as_bytes()[7] == b'-'
        && value[..4].chars().all(|c| c.is_ascii_digit())
        && value[5..7].chars().all(|c| c.is_ascii_digit())
        && value[8..].chars().all(|c| c.is_ascii_digit())
}

/// One append to `memory/history.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub at: DateTime<Utc>,
    /// `tool` | `owner`.
    pub by: String,
    /// `remember` | `forget` | `edit`.
    pub op: String,
    /// The fact itself.
    pub line: String,
    pub topic: Option<String>,
}

/// The persona skeleton written when a Bot is created. The person fills in the
/// sections; nothing about it is locked.
pub fn soul_template(name: &str) -> String {
    format!(
        "# {name}

你是 {name}，一个在 Nia 里干活的 Bot。

## 做什么
（默认空。写清楚这个 Bot 负责哪类活。）

## 不做什么
- 不自己合并 PR
- 不动不在项目清单里的仓库
- 不替人批准权限请求

## 怎么汇报
（一句话说清：结论先行、带 PR 链接、说清还需要人做什么。）
"
    )
}

/// The header a new `MEMORY.md` starts with.
pub const MEMORY_HEADER: &str = "# Memory";

/// One Bot's directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotFiles {
    root: PathBuf,
}

impl BotFiles {
    /// The files under `root` (`~/.nia/…/bots/<folder>`).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        BotFiles { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn soul_path(&self) -> PathBuf {
        self.root.join("SOUL.md")
    }

    pub fn memory_path(&self) -> PathBuf {
        self.root.join("MEMORY.md")
    }

    pub fn memory_dir(&self) -> PathBuf {
        self.root.join("memory")
    }

    pub fn history_path(&self) -> PathBuf {
        self.memory_dir().join("history.jsonl")
    }

    pub fn archive_path(&self) -> PathBuf {
        self.memory_dir().join("archive.md")
    }

    /// The home chat's cwd: the one place a Bot may write.
    pub fn home_dir(&self) -> PathBuf {
        self.root.join("home")
    }

    pub fn topic_path(&self, topic: &str) -> PathBuf {
        self.memory_dir().join(format!("{}.md", topic_slug(topic)))
    }

    /// Create the directory tree and seed `SOUL.md` and `MEMORY.md`.
    pub fn create(&self, name: &str) -> Result<()> {
        for dir in [self.root.clone(), self.memory_dir(), self.home_dir()] {
            std::fs::create_dir_all(&dir).map_err(io_error("create", &dir))?;
        }
        self.write_atomic(&self.soul_path(), soul_template(name).as_bytes())?;
        self.write_atomic(
            &self.memory_path(),
            format!("{MEMORY_HEADER}\n\n").as_bytes(),
        )
    }

    pub fn read_soul(&self) -> Result<String> {
        std::fs::read_to_string(self.soul_path()).map_err(io_error("read", &self.soul_path()))
    }

    pub fn write_soul(&self, text: &str) -> Result<()> {
        self.write_atomic(&self.soul_path(), text.as_bytes())
    }

    /// The first meaningful line of `SOUL.md`: the sentence after the title.
    pub fn soul_summary(&self) -> String {
        let Ok(soul) = self.read_soul() else {
            return String::new();
        };
        soul.lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'))
            .unwrap_or_default()
            .to_string()
    }

    pub fn read_memory(&self) -> Result<Vec<MemoryLine>> {
        Ok(self.read_memory_markdown()?.lines().filter_map(MemoryLine::parse).collect())
    }

    fn read_memory_markdown(&self) -> Result<String> {
        match std::fs::read_to_string(self.memory_path()) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(io_error("read", &self.memory_path())(error)),
        }
    }

    /// Remember one fact. Newest first, deduped by text: remembering the same
    /// fact twice is a no-op (it does not move to the top).
    pub fn remember(&self, line: MemoryLine) -> Result<bool> {
        let text = line.text.trim();
        if text.is_empty() {
            return Err(FileError::EmptyMemoryLine);
        }
        if text.chars().count() > MAX_MEMORY_LINE_CHARS {
            return Err(FileError::MemoryLineTooLong);
        }
        let existing = self.read_memory()?;
        if existing.iter().any(|known| known.text == text) {
            return Ok(false);
        }
        let mut lines = existing;
        lines.insert(0, MemoryLine { text: text.to_string(), ..line });
        let mut out = String::from(MEMORY_HEADER);
        out.push_str("\n\n");
        for line in &lines {
            out.push_str(&line.to_markdown());
            out.push('\n');
        }
        self.write_atomic(&self.memory_path(), out.as_bytes())?;
        Ok(true)
    }

    /// The memory lines as they go into the prompt: the newest `limit` owner
    /// facts, one per line.
    pub fn memory_summary(&self, limit: usize) -> String {
        let Ok(lines) = self.read_memory() else {
            return String::new();
        };
        lines
            .iter()
            .take(limit)
            .map(MemoryLine::to_markdown)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Search memory for `query`: every line containing all of its words.
    /// This is the linear fallback; the ledger's FTS index answers the same
    /// question faster once it exists.
    pub fn recall(&self, query: &str, limit: usize) -> Vec<MemoryLine> {
        let words: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        if words.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<MemoryLine> = Vec::new();
        for line in self.read_memory().unwrap_or_default() {
            if matches_words(&line.text, &words) {
                hits.push(line);
            }
        }
        for (topic, text) in self.topic_files() {
            for line in text.lines() {
                let Some(mut line) = MemoryLine::parse(line) else {
                    continue;
                };
                if matches_words(&line.text, &words) {
                    line.topic = Some(topic.clone());
                    hits.push(line);
                }
            }
        }
        hits.truncate(limit);
        hits
    }

    /// Read `memory/<topic>.md`, if it exists.
    pub fn read_topic(&self, topic: &str) -> Result<String> {
        std::fs::read_to_string(self.topic_path(topic)).map_err(io_error("read", &self.topic_path(topic)))
    }

    /// Append to `memory/<topic>.md`, creating it with a heading if needed.
    pub fn remember_in_topic(&self, topic: &str, line: &MemoryLine) -> Result<()> {
        let text = line.text.trim();
        if text.is_empty() {
            return Err(FileError::EmptyMemoryLine);
        }
        let path = self.topic_path(topic);
        let mut body = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                format!("# {topic}\n\n")
            }
            Err(error) => return Err(io_error("read", &path)(error)),
        };
        if body.contains(text) {
            return Ok(());
        }
        if !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&line.to_markdown());
        body.push('\n');
        self.write_atomic(&path, body.as_bytes())
    }

    /// Every `memory/<topic>.md`, by topic name.
    pub fn topic_files(&self) -> Vec<(String, String)> {
        let Ok(entries) = std::fs::read_dir(self.memory_dir()) else {
            return Vec::new();
        };
        let mut files: Vec<(String, String)> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "md"))
            .filter_map(|entry| {
                let name = entry.path().file_stem()?.to_string_lossy().into_owned();
                if name == "archive" {
                    return None;
                }
                let text = std::fs::read_to_string(entry.path()).ok()?;
                Some((name, text))
            })
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        files
    }

    /// Log one memory change. History is append-only; a failure to write it
    /// never fails the memory write itself.
    pub fn append_history(&self, entry: &HistoryEntry) {
        let path = self.history_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let value = serde_json::json!({
            "at": entry.at.to_rfc3339(),
            "by": entry.by,
            "op": entry.op,
            "line": entry.line,
            "topic": entry.topic,
        });
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(file, "{value}");
        }
    }

    /// The last `limit` memory changes, newest last.
    pub fn history(&self, limit: usize) -> Vec<HistoryEntry> {
        let Ok(text) = std::fs::read_to_string(self.history_path()) else {
            return Vec::new();
        };
        let mut entries: Vec<HistoryEntry> = text
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|value| {
                Some(HistoryEntry {
                    at: DateTime::parse_from_rfc3339(value.get("at")?.as_str()?)
                        .ok()?
                        .with_timezone(&Utc),
                    by: value.get("by")?.as_str()?.to_string(),
                    op: value.get("op")?.as_str()?.to_string(),
                    line: value.get("line")?.as_str()?.to_string(),
                    topic: value
                        .get("topic")
                        .and_then(|topic| topic.as_str())
                        .map(str::to_string),
                })
            })
            .collect();
        if entries.len() > limit {
            entries.drain(..entries.len() - limit);
        }
        entries
    }

    /// Remove the whole directory. The home chat's transcript is not touched:
    /// it lives in the ledger's document store, not here.
    pub fn remove(&self) -> Result<()> {
        match std::fs::remove_dir_all(&self.root) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error("remove", &self.root)(error)),
        }
    }

    /// Write through a sibling temporary file and rename it into place, so a
    /// crash can't leave a half-written persona or memory file.
    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io_error("create", parent))?;
        }
        let temporary = path.with_extension(format!(
            "tmp-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let write = || -> std::io::Result<()> {
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            std::fs::rename(&temporary, path)
        };
        write().map_err(|source| {
            let _ = std::fs::remove_file(&temporary);
            FileError::Io {
                action: "write",
                path: path.display().to_string(),
                source,
            }
        })
    }
}

/// A topic name safe as a file stem: lower-case ASCII, `-` between words.
pub fn topic_slug(topic: &str) -> String {
    let mut slug = String::new();
    for ch in topic.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "notes".to_string()
    } else {
        slug.chars().take(40).collect()
    }
}

fn matches_words(text: &str, words: &[String]) -> bool {
    let lowered = text.to_lowercase();
    words.iter().all(|word| lowered.contains(word.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> (tempfile::TempDir, BotFiles) {
        let dir = tempfile::tempdir().unwrap();
        let files = BotFiles::new(dir.path().join("code-steward"));
        files.create("代码管家").unwrap();
        (dir, files)
    }

    fn line(text: &str) -> MemoryLine {
        MemoryLine {
            at: "2026-12-09".into(),
            text: text.into(),
            source: "tool".into(),
            topic: None,
        }
    }

    #[test]
    fn creating_a_bot_writes_its_soul_and_an_empty_memory() {
        let (_dir, files) = scratch();
        assert!(files.soul_path().is_file());
        assert!(files.memory_path().is_file());
        assert!(files.memory_dir().is_dir());
        assert!(files.home_dir().is_dir());
        let soul = files.read_soul().unwrap();
        assert!(soul.contains("代码管家"));
        assert!(soul.contains("## 不做什么"));
        assert_eq!(files.read_memory().unwrap(), Vec::<MemoryLine>::new());
    }

    #[test]
    fn the_soul_summary_is_its_first_prose_line() {
        let (_dir, files) = scratch();
        assert_eq!(
            files.soul_summary(),
            "你是 代码管家，一个在 Nia 里干活的 Bot。"
        );
    }

    #[test]
    fn memory_is_newest_first_and_deduped() {
        let (_dir, files) = scratch();
        assert!(files.remember(line("first")).unwrap());
        assert!(files.remember(line("second")).unwrap());
        assert!(!files.remember(line("first")).unwrap());
        let memory = files.read_memory().unwrap();
        assert_eq!(
            memory.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
            vec!["second", "first"]
        );
    }

    #[test]
    fn a_memory_line_round_trips_through_markdown() {
        let (_dir, files) = scratch();
        files.remember(line("nia 仓库验证用 `scripts/dev.sh affected`")).unwrap();
        let text = std::fs::read_to_string(files.memory_path()).unwrap();
        assert!(text.starts_with("# Memory"));
        assert!(text.contains("- 2026-12-09 nia 仓库验证用 `scripts/dev.sh affected` · from: tool"));
        let parsed = MemoryLine::parse("- 2026-12-09 张三负责后端 · from: owner").unwrap();
        assert_eq!(parsed.at, "2026-12-09");
        assert_eq!(parsed.text, "张三负责后端");
        assert_eq!(parsed.source, "owner");
    }

    #[test]
    fn bad_memory_lines_are_skipped_not_fatal() {
        assert!(MemoryLine::parse("just prose").is_none());
        assert!(MemoryLine::parse("- ").is_none());
        let parsed = MemoryLine::parse("- no date here").unwrap();
        assert_eq!(parsed.at, "");
        assert_eq!(parsed.text, "no date here");
    }

    #[test]
    fn writing_is_atomic_and_leaves_no_temporary_files() {
        let (_dir, files) = scratch();
        files.write_soul("# 新人格\n").unwrap();
        assert_eq!(files.read_soul().unwrap(), "# 新人格\n");
        let leftovers: Vec<_> = std::fs::read_dir(files.root())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains("tmp-"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn recall_finds_lines_with_all_the_words() {
        let (_dir, files) = scratch();
        files.remember(line("nia 仓库验证用 scripts/dev.sh affected")).unwrap();
        files.remember(line("relay 用 npm test")).unwrap();
        let hits = files.recall("scripts dev.sh", 10);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].text.contains("affected"));
        assert!(files.recall("missing", 10).is_empty());
    }

    #[test]
    fn topic_notes_are_separate_files_and_searchable() {
        let (_dir, files) = scratch();
        files
            .remember_in_topic("Deploy Steps", &line("先跑 scripts/release.sh"))
            .unwrap();
        assert!(files.topic_path("Deploy Steps").ends_with("deploy-steps.md"));
        let hits = files.recall("release.sh", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].topic.as_deref(), Some("deploy-steps"));
        // Writing the same note twice does not duplicate it.
        files
            .remember_in_topic("Deploy Steps", &line("先跑 scripts/release.sh"))
            .unwrap();
        let text = files.read_topic("deploy-steps").unwrap();
        assert_eq!(text.matches("release.sh").count(), 1);
    }

    #[test]
    fn history_records_every_change() {
        let (_dir, files) = scratch();
        files.append_history(&HistoryEntry {
            at: Utc::now(),
            by: "tool".into(),
            op: "remember".into(),
            line: "first".into(),
            topic: None,
        });
        files.append_history(&HistoryEntry {
            at: Utc::now(),
            by: "owner".into(),
            op: "remember".into(),
            line: "second".into(),
            topic: None,
        });
        let history = files.history(10);
        assert_eq!(history.len(), 2);
        assert_eq!(history[1].line, "second");
        assert_eq!(files.history(1)[0].line, "second");
    }

    #[test]
    fn a_memory_line_may_not_be_a_paragraph() {
        let (_dir, files) = scratch();
        let long = "x".repeat(MAX_MEMORY_LINE_CHARS + 1);
        assert!(matches!(
            files.remember(line(&long)),
            Err(FileError::MemoryLineTooLong)
        ));
        assert!(files.remember(line("   ")).is_err());
    }

    #[test]
    fn removing_a_bot_takes_its_directory_with_it() {
        let (_dir, files) = scratch();
        files.remove().unwrap();
        assert!(!files.root().exists());
        // Removing again is fine.
        files.remove().unwrap();
    }

    #[test]
    fn the_memory_summary_is_capped() {
        let (_dir, files) = scratch();
        for index in 0..5 {
            files.remember(line(&format!("fact {index}"))).unwrap();
        }
        let summary = files.memory_summary(3);
        assert_eq!(summary.lines().count(), 3);
        assert!(summary.contains("fact 4"));
    }
}
