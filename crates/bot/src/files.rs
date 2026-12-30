//! A Bot's files: who it is, what it remembers, and the log of both.
//!
//! ```text
//! bots/<folder>/
//! ├── SOUL.md              # persona and rules — the only truth about them
//! ├── MEMORY.md            # one fact per line, newest first
//! ├── AGENTS.md            # what each of these files is for
//! ├── worker.md            # the workflow a worker follows for this Bot's tickets
//! ├── memory/
//! │   ├── <topic>.md       # longer notes, one file per topic
//! │   ├── archive.md       # lines that fell out of MEMORY.md (reserved, not written yet)
//! │   └── history.jsonl    # every memory write: {at, by, op, line, topic} (reserved, not written yet)
//! ├── .agents/skills/bot-guide/SKILL.md  # the tools a Bot has, and when to use them
//! ├── .claude/skills/bot-guide/SKILL.md  # the same guide, where Claude Code looks
//! └── home/                # scratch space; the home chat's cwd is the root
//! ```
//!
//! The files are the truth, and they are readable as they are: a Bot reads
//! `MEMORY.md` for the index of what it knows and opens `memory/<topic>.md`
//! when it needs the detail behind one line. Nothing here is derived, so
//! nothing here can fall out of step with the file it came from.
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

/// How much of `HEARTBEAT.md` is injected into a heartbeat turn. The file is
/// user-edited data; a long one is truncated rather than blowing up the prompt.
pub const MAX_HEARTBEAT_BYTES: usize = 8 * 1024;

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
    #[error("a rule is at most {MAX_MEMORY_LINE_CHARS} characters and one line")]
    RuleInvalid,
    #[error("unknown rule section: {0} (use do, dont or report)")]
    UnknownRuleSection(String),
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
    /// `tool` | `owner` | `ticket:NIA-12` | …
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

/// The guide to a Bot's own workspace: what each file is for and how to
/// write it.
///
/// It sits in `AGENTS.md`, the file harnesses load for themselves, so the
/// Bot gets it without anyone pointing at it.
///
/// The body lives as a plain file — [`include_str!`] bakes it into the binary
/// while keeping it editable and reviewable as Markdown — at
/// `crates/bot/templates/AGENTS.md`.
pub fn agent_guide_template() -> String {
    include_str!("../templates/AGENTS.md").to_string()
}

/// The workflow a worker follows for one of this Bot's tickets: how to talk to
/// the Bot, how to verify work, and what a PR has to contain.
///
/// The dispatch packet points at this file by absolute path instead of
/// inlining it, so a person can adjust the workflow per Bot and a worker
/// reads it only when it starts a ticket.
///
/// The body lives as a plain file — [`include_str!`] bakes it into the binary
/// while keeping it editable and reviewable as Markdown — at
/// `crates/bot/templates/worker.md`.
pub fn worker_guide_template() -> String {
    include_str!("../templates/worker.md").to_string()
}

/// The guide to the tools a Bot has: the Bot-specific ones and the general
/// ones it needs to look after a worker.
///
/// It is a skill rather than a paragraph in the prompt because it only
/// matters when the Bot is about to act: the prompt says where the guide is,
/// and the Bot opens it when it needs the tool list. That keeps the running
/// context small.
///
/// The body lives as a plain file — [`include_str!`] bakes it into the binary
/// while keeping it editable and reviewable as Markdown — at
/// `crates/bot/templates/skills/bot-guide/SKILL.md`.
pub fn bot_guide_template() -> String {
    include_str!("../templates/skills/bot-guide/SKILL.md").to_string()
}

/// The default `HEARTBEAT.md`: what a heartbeat turn should look at and the
/// boundaries it must respect.
///
/// The body lives in `crates/bot/templates/HEARTBEAT.md`.
pub fn heartbeat_template() -> String {
    include_str!("../templates/HEARTBEAT.md").to_string()
}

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

    /// The workspace guide: what each of the Bot's files is for. Harnesses
    /// load `AGENTS.md` themselves, so it sits at the root of the workspace.
    pub fn agent_guide_path(&self) -> PathBuf {
        self.root.join("AGENTS.md")
    }

    /// The workflow guide a worker reads when it is dispatched a ticket.
    pub fn worker_guide_path(&self) -> PathBuf {
        self.root.join("worker.md")
    }

    /// The person-editable checklist injected into heartbeat turns.
    pub fn heartbeat_path(&self) -> PathBuf {
        self.root.join("HEARTBEAT.md")
    }

    /// Append-only heartbeat log (`home/heartbeats.jsonl`).
    pub fn heartbeat_log_path(&self) -> PathBuf {
        self.home_dir().join("heartbeats.jsonl")
    }

    /// Read `HEARTBEAT.md`, capped at [`MAX_HEARTBEAT_BYTES`] on a char
    /// boundary. Missing or unreadable returns an empty string.
    pub fn read_heartbeat(&self) -> String {
        let Ok(bytes) = std::fs::read(self.heartbeat_path()) else {
            return String::new();
        };
        let truncated = bytes.len() > MAX_HEARTBEAT_BYTES;
        let slice = if truncated {
            &bytes[..MAX_HEARTBEAT_BYTES]
        } else {
            bytes.as_slice()
        };
        let mut text = String::from_utf8_lossy(slice).into_owned();
        if truncated {
            while text.ends_with('\u{FFFD}') {
                text.pop();
            }
            text.push_str("\n…（HEARTBEAT.md 过长，已截断）");
        }
        text
    }

    pub fn write_heartbeat(&self, text: &str) -> Result<()> {
        self.write_atomic(&self.heartbeat_path(), text.as_bytes())
    }

    /// Append one JSON line to `home/heartbeats.jsonl`.
    pub fn append_heartbeat_log(&self, entry: &serde_json::Value) -> Result<()> {
        std::fs::create_dir_all(self.home_dir()).map_err(io_error("create", &self.home_dir()))?;
        let path = self.heartbeat_log_path();
        let mut line = serde_json::to_string(entry).unwrap_or_default();
        line.push('\n');
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(io_error("write", &path))?;
        file.write_all(line.as_bytes()).map_err(io_error("write", &path))
    }

    /// The tool guide: the skill a Bot reads when it is about to open a
    /// ticket or look after a worker. It is written in two places because
    /// harnesses look for skills in different places — `.agents/skills` is
    /// the shared one, `.claude/skills` the one Claude Code offers by itself.
    pub fn skill_path(&self) -> PathBuf {
        self.root.join(".agents/skills/bot-guide/SKILL.md")
    }

    pub fn claude_skill_path(&self) -> PathBuf {
        self.root.join(".claude/skills/bot-guide/SKILL.md")
    }

    /// The Bot's own skill catalog: `.agents/skills/<name>/SKILL.md` is the
    /// canonical copy; see [`crate::skills`].
    pub fn skills_dir(&self) -> PathBuf {
        self.root.join(".agents/skills")
    }

    /// The mirror harnesses like Claude Code scan inside the Bot folder.
    pub fn claude_skills_dir(&self) -> PathBuf {
        self.root.join(".claude/skills")
    }

    /// Create the directory tree and seed `SOUL.md`, `MEMORY.md` and the
    /// guides.
    pub fn create(&self, name: &str) -> Result<()> {
        for dir in [
            self.root.clone(),
            self.memory_dir(),
            self.home_dir(),
            self.skill_path()
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.root.clone()),
            self.claude_skill_path()
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.root.clone()),
        ] {
            std::fs::create_dir_all(&dir).map_err(io_error("create", &dir))?;
        }
        self.write_atomic(&self.soul_path(), soul_template(name).as_bytes())?;
        self.write_atomic(
            &self.memory_path(),
            format!("{MEMORY_HEADER}\n\n").as_bytes(),
        )?;
        self.write_atomic(&self.heartbeat_path(), heartbeat_template().as_bytes())?;
        self.write_bot_guide()
    }

    /// Write `AGENTS.md`, `worker.md` and the tool guide, if they are not
    /// there yet, and drop the manuals this one replaced.
    ///
    /// Bots created before the guides existed have no file for the prompt to
    /// point at, so this heals them on the next look.
    pub fn write_bot_guide(&self) -> Result<()> {
        for path in [
            self.agent_guide_path(),
            self.worker_guide_path(),
            self.heartbeat_path(),
            self.skill_path(),
            self.claude_skill_path(),
        ] {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(io_error("create", dir))?;
            }
            if path.exists() {
                // `AGENTS.md` is regenerated so its file table stays current.
                // `worker.md` and the skill are refreshed only while they are
                // byte-for-byte one of the shipped versions; a Bot that
                // customized its manual keeps it.
                use sha2::{Digest, Sha256};
                const SHIPPED_GUIDES: [&str; 5] = [
                    "38115f6747bb8bc7e82ce4925c055ff87613c5b407261711f071d9f27eb3bd38",
                    "f796fedae648d932965cd809dbe7acfcf0da23bce876dc699268ba7d07d0683b",
                    "50131eea81d53b3ae51bcd6bb0c3dce7ad4a832cfa09cb8e821c84ebbbeea98b",
                    "861f0ee8c9da68cd36dac7591f16e6d61b35ef0edf1777ad6aec701f7061ad4f",
                    "166c1c6b7be13c51ed1b4b2b118ae4566a767d3a12fcc828fb4534a39df829ac",
                ];
                let is_shipped = (path == self.skill_path()
                    || path == self.claude_skill_path()
                    || path == self.worker_guide_path())
                    && std::fs::read(&path).is_ok_and(|bytes| {
                        let digest = format!("{:x}", Sha256::digest(bytes));
                        SHIPPED_GUIDES.contains(&digest.as_str())
                    });
                if path != self.agent_guide_path() && !is_shipped {
                    continue;
                }
            }
            let body = if path == self.agent_guide_path() {
                agent_guide_template()
            } else if path == self.worker_guide_path() {
                worker_guide_template()
            } else if path == self.heartbeat_path() {
                heartbeat_template()
            } else {
                bot_guide_template()
            };
            self.write_atomic(&path, body.as_bytes())?;
        }
        self.remove_replaced_manuals()
    }

    /// Remove the two manuals the tool guide replaced. They would still be
    /// discovered as skills, and a Bot reading a superseded manual is worse
    /// than one reading none.
    fn remove_replaced_manuals(&self) -> Result<()> {
        for dir in [
            self.root.join(".agents/skills/workspace"),
            self.root.join(".claude/skills/workspace"),
            self.root.join(".agents/skills/operations"),
            self.root.join(".claude/skills/operations"),
        ] {
            if !dir.exists() {
                continue;
            }
            std::fs::remove_dir_all(&dir).map_err(io_error("remove", &dir))?;
        }
        Ok(())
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
    ///
    /// The file is written by inserting one line into whatever is already
    /// there — a Bot may edit `MEMORY.md` by hand, and a rewrite must not
    /// drop what it wrote.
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
        let raw = self.read_memory_markdown()?;
        let markdown = MemoryLine { text: text.to_string(), ..line }.to_markdown();
        let out = insert_at_top(&raw, &markdown);
        self.write_atomic(&self.memory_path(), out.as_bytes())?;
        Ok(true)
    }

    /// Add one standing rule to `SOUL.md`, the part of the Bot that is read
    /// as instructions every turn. A user's correction belongs here, not
    /// only in `MEMORY.md` (which is data-only background and cannot act as
    /// an instruction).
    ///
    /// `section` is `do` (`## 做什么`), `dont` (`## 不做什么`) or `report`
    /// (`## 怎么汇报`). The rule is appended to the end of that section as a
    /// bullet; the same bullet already present is a no-op. A missing section
    /// is added at the end of the file.
    pub fn remember_rule(&self, section: &str, text: &str) -> Result<bool> {
        let heading = match section.trim() {
            "do" | "做什么" => "## 做什么",
            "dont" | "不做什么" => "## 不做什么",
            "report" | "怎么汇报" => "## 怎么汇报",
            other => return Err(FileError::UnknownRuleSection(other.to_string())),
        };
        let rule = text.trim();
        if rule.is_empty() || rule.contains('\n') || rule.chars().count() > MAX_MEMORY_LINE_CHARS {
            return Err(FileError::RuleInvalid);
        }
        let bullet = format!("- {rule}");
        let soul = self.read_soul().unwrap_or_default();
        let mut lines: Vec<String> = soul.lines().map(str::to_owned).collect();
        if lines.iter().any(|line| line.trim() == bullet) {
            return Ok(false);
        }
        let Some(head) = lines.iter().position(|line| line.trim() == heading) else {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(heading.to_string());
            lines.push(bullet);
            let mut out = lines.join("\n");
            out.push('\n');
            self.write_atomic(&self.soul_path(), out.as_bytes())?;
            return Ok(true);
        };
        let end = lines[head + 1..]
            .iter()
            .position(|line| line.trim_start().starts_with("## "))
            .map(|offset| head + 1 + offset)
            .unwrap_or(lines.len());
        // Insert after the section's last non-empty line so the bullet stays
        // inside this section instead of sliding past a following heading.
        let insert_at = (head + 1..end)
            .rev()
            .find(|&index| !lines[index].trim().is_empty())
            .map(|index| index + 1)
            .unwrap_or(head + 1);
        lines.insert(insert_at, bullet);
        let mut out = lines.join("\n");
        out.push('\n');
        self.write_atomic(&self.soul_path(), out.as_bytes())?;
        Ok(true)
    }

    /// Remove an automatically accepted fact from the active memory and keep
    /// an auditable copy in `memory/archive.md`.  Hand-written facts remain
    /// untouched when their text does not exactly match the candidate.
    pub fn archive_memory_fact(&self, text: &str, at: &str, source: &str) -> Result<bool> {
        let raw = self.read_memory_markdown()?;
        let mut kept = Vec::new();
        let mut removed = Vec::new();
        for line in raw.lines() {
            if MemoryLine::parse(line).is_some_and(|memory| memory.text == text.trim()) {
                removed.push(line.to_owned());
            } else {
                kept.push(line.to_owned());
            }
        }
        if removed.is_empty() {
            return Ok(false);
        }
        let mut next = kept.join("\n");
        if !next.ends_with('\n') { next.push('\n'); }
        self.write_atomic(&self.memory_path(), next.as_bytes())?;
        let archive = self.archive_path();
        let mut archive_text = std::fs::read_to_string(&archive).unwrap_or_else(|_| "# Archived memory\n\n".into());
        if !archive_text.ends_with('\n') { archive_text.push('\n'); }
        for line in removed {
            archive_text.push_str(&format!("- {at} · {source} · {line}\n"));
        }
        self.write_atomic(&archive, archive_text.as_bytes())?;
        Ok(true)
    }

    /// 全部活跃记忆行：`MEMORY.md` 加上 `memory/<topic>.md`（不含 archive）。
    pub fn all_memory_lines(&self) -> Vec<MemoryLine> {
        let mut lines = self.read_memory().unwrap_or_default();
        for (topic, body) in self.topic_files() {
            for line in body.lines().filter_map(MemoryLine::parse) {
                lines.push(MemoryLine {
                    topic: Some(topic.clone()),
                    ..line
                });
            }
        }
        lines
    }

    /// 把某条记忆改写成新文本（`old_text` 精确匹配第一条，可在 MEMORY.md
    /// 或任一 topic 文件里）。保留原来的日期与来源。
    pub fn replace_memory_line(&self, old_text: &str, new_text: &str) -> Result<Option<MemoryLine>> {
        let old_text = old_text.trim();
        let new_text = new_text.trim();
        if new_text.is_empty() {
            return Err(FileError::EmptyMemoryLine);
        }
        if new_text.chars().count() > MAX_MEMORY_LINE_CHARS {
            return Err(FileError::MemoryLineTooLong);
        }
        // 先看 MEMORY.md。
        let raw = self.read_memory_markdown()?;
        if let Some(replaced) = replace_in_raw(&raw, old_text, new_text) {
            let (next, line) = replaced;
            self.write_atomic(&self.memory_path(), next.as_bytes())?;
            return Ok(Some(line));
        }
        // 再看 topic 文件。
        for (topic, body) in self.topic_files() {
            if let Some((next, mut line)) = replace_in_raw(&body, old_text, new_text) {
                let path = self.topic_path(&topic);
                self.write_atomic(&path, next.as_bytes())?;
                line.topic = Some(topic);
                return Ok(Some(line));
            }
        }
        Ok(None)
    }

    /// 忘掉一条记忆：从 MEMORY.md 与 topic 文件移除，并把原文追加到
    /// `memory/archive.md`。topic 清空后同时移除 MEMORY.md 的指针与文件。
    pub fn forget_memory_line(&self, text: &str, at: &str, source: &str) -> Result<Option<MemoryLine>> {
        let text = text.trim();
        if text.is_empty() {
            return Err(FileError::EmptyMemoryLine);
        }
        let mut removed: Vec<(String, MemoryLine)> = Vec::new();
        let mut archive_raw: Vec<String> = Vec::new();
        // MEMORY.md
        let raw = self.read_memory_markdown()?;
        let mut kept: Vec<String> = Vec::new();
        let mut pointers_removed = false;
        let mut emptied_topics: Vec<String> = Vec::new();
        for line in raw.lines() {
            match MemoryLine::parse(line) {
                Some(memory) if memory.text == text => {
                    if memory.source == "topic" {
                        // 直接忘掉一条指针行：算移除，但不额外清文件。
                        pointers_removed = true;
                    }
                    archive_raw.push(line.to_owned());
                    removed.push((String::new(), memory));
                }
                _ => kept.push(line.to_owned()),
            }
        }
        // topic 文件
        for (topic, body) in self.topic_files() {
            let mut kept_body: Vec<String> = Vec::new();
            let mut changed = false;
            for line in body.lines() {
                match MemoryLine::parse(line) {
                    Some(memory) if memory.text == text => {
                        archive_raw.push(line.to_owned());
                        removed.push((topic.clone(), MemoryLine { topic: Some(topic.clone()), ..memory }));
                        changed = true;
                    }
                    _ => kept_body.push(line.to_owned()),
                }
            }
            if !changed {
                continue;
            }
            let remaining = kept_body.iter().filter_map(|line| MemoryLine::parse(line)).count();
            if remaining == 0 {
                emptied_topics.push(topic.clone());
                let _ = std::fs::remove_file(self.topic_path(&topic));
            } else {
                let mut next = kept_body.join("\n");
                if !next.ends_with('\n') {
                    next.push('\n');
                }
                self.write_atomic(&self.topic_path(&topic), next.as_bytes())?;
            }
        }
        if !emptied_topics.is_empty() {
            let before = kept.len();
            kept.retain(|line| {
                let Some(memory) = MemoryLine::parse(line) else {
                    return true;
                };
                if memory.source != "topic" {
                    return true;
                }
                !emptied_topics
                    .iter()
                    .any(|topic| memory.text.contains(&format!("memory/{topic}.md")))
            });
            pointers_removed = pointers_removed || kept.len() != before;
        }
        if removed.is_empty() {
            return Ok(None);
        }
        let mut next = kept.join("\n");
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        self.write_atomic(&self.memory_path(), next.as_bytes())?;
        if pointers_removed || !removed.is_empty() {
            self.append_archive_raw(at, source, &archive_raw)?;
        }
        let _ = pointers_removed;
        Ok(removed.into_iter().next().map(|(_, line)| line))
    }

    /// 整理时的去重：跨 `MEMORY.md` 与 topic 文件保留第一条，后续重复行
    /// 移入 archive；指针对行与普通注释不动。
    pub fn consolidate_duplicates(&self, at: &str) -> Result<Vec<MemoryLine>> {
        use std::collections::HashSet;
        let mut seen: HashSet<String> = HashSet::new();
        let mut removed: Vec<MemoryLine> = Vec::new();
        let mut archive_raw: Vec<String> = Vec::new();
        // MEMORY.md
        let raw = self.read_memory_markdown()?;
        let mut kept: Vec<String> = Vec::new();
        let mut changed = false;
        for line in raw.lines() {
            match MemoryLine::parse(line) {
                Some(memory) if memory.source != "topic" => {
                    let key = normalize_fact(&memory.text);
                    if !key.is_empty() && seen.insert(key) {
                        kept.push(line.to_owned());
                    } else {
                        archive_raw.push(line.to_owned());
                        removed.push(memory);
                        changed = true;
                    }
                }
                _ => kept.push(line.to_owned()),
            }
        }
        if changed {
            let mut next = kept.join("\n");
            if !next.is_empty() && !next.ends_with('\n') {
                next.push('\n');
            }
            self.write_atomic(&self.memory_path(), next.as_bytes())?;
        }
        // topic 文件
        for (topic, body) in self.topic_files() {
            let mut kept_body: Vec<String> = Vec::new();
            let mut topic_changed = false;
            for line in body.lines() {
                match MemoryLine::parse(line) {
                    Some(memory) => {
                        let key = normalize_fact(&memory.text);
                        if !key.is_empty() && seen.insert(key) {
                            kept_body.push(line.to_owned());
                        } else {
                            archive_raw.push(line.to_owned());
                            removed.push(MemoryLine { topic: Some(topic.clone()), ..memory });
                            topic_changed = true;
                        }
                    }
                    None => kept_body.push(line.to_owned()),
                }
            }
            if topic_changed {
                let mut next = kept_body.join("\n");
                if !next.is_empty() && !next.ends_with('\n') {
                    next.push('\n');
                }
                self.write_atomic(&self.topic_path(&topic), next.as_bytes())?;
            }
        }
        if !archive_raw.is_empty() {
            self.append_archive_raw(at, "consolidate", &archive_raw)?;
        }
        Ok(removed)
    }

    fn append_archive_raw(&self, at: &str, source: &str, lines: &[String]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let archive = self.archive_path();
        let mut archive_text = std::fs::read_to_string(&archive).unwrap_or_else(|_| "# Archived memory\n\n".into());
        if !archive_text.ends_with('\n') {
            archive_text.push('\n');
        }
        for line in lines {
            archive_text.push_str(&format!("- {at} · {source} · {line}\n"));
        }
        self.write_atomic(&archive, archive_text.as_bytes())
    }

    /// Append to `memory/<topic>.md`, creating it with a heading if needed.
    ///
    /// A topic is where the detail lives; `MEMORY.md` only points at it. The
    /// pointer is what makes the topic reach the next prompt, so a fact
    /// written with a topic is never invisible.
    pub fn remember_in_topic(&self, topic: &str, line: &MemoryLine) -> Result<bool> {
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
        let slug = topic_slug(topic);
        let pointer = MemoryLine {
            at: line.at.clone(),
            text: format!("{} → memory/{}.md", gist(text), slug),
            source: "topic".into(),
            topic: Some(slug),
        };
        if body.contains(text) {
            // The note is already there, but the index may have lost the
            // pointer (a hand edit, a cleanup); put it back.
            self.remember(pointer)?;
            return Ok(false);
        }
        if !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&line.to_markdown());
        body.push('\n');
        self.write_atomic(&path, body.as_bytes())?;
        self.remember(pointer)?;
        Ok(true)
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

/// 在原始文件里找到第一条文本等于 `old_text` 的记忆行并改写，保留原日期与来源。
fn replace_in_raw(raw: &str, old_text: &str, new_text: &str) -> Option<(String, MemoryLine)> {
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = None;
    for line in raw.lines() {
        if replaced.is_none()
            && let Some(memory) = MemoryLine::parse(line)
            && memory.text == old_text
        {
            let next = MemoryLine {
                text: new_text.to_string(),
                ..memory.clone()
            };
            lines.push(next.to_markdown());
            replaced = Some(memory);
            continue;
        }
        lines.push(line.to_owned());
    }
    let replaced = replaced?;
    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    Some((out, replaced))
}

fn normalize_fact(text: &str) -> String {
    let lower = text.trim().to_lowercase();
    let collapsed = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_end_matches(['。', '.', '!', '！', '?', '？', ';', '；'])
        .to_string()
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

/// Insert `line` at the top of a `MEMORY.md` body, under its header.
///
/// The file is edited in place rather than rewritten: a Bot may have written
/// into it by hand, and a fact arriving must not cost it the rest.
fn insert_at_top(raw: &str, line: &str) -> String {
    let mut lines: Vec<&str> = raw.lines().collect();
    if lines.is_empty() {
        return format!("{MEMORY_HEADER}\n\n{line}\n");
    }
    let mut at = 0;
    if lines[0].trim_start().starts_with('#') {
        at = 1;
        while lines.get(at).is_some_and(|next| next.trim().is_empty()) {
            at += 1;
        }
    }
    lines.insert(at, line);
    let mut out = String::new();
    for entry in lines {
        out.push_str(entry);
        out.push('\n');
    }
    out
}

/// A short summary of a fact — enough to recognise it in an index, not
/// enough to replace the note it points at.
fn gist(text: &str) -> String {
    const MAX_CHARS: usize = 120;
    let text = text.trim();
    if text.chars().count() <= MAX_CHARS {
        return text.to_string();
    }
    let mut out: String = text.chars().take(MAX_CHARS).collect();
    out.push('…');
    out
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
    fn creating_a_bot_writes_its_guides() {
        let (_dir, files) = scratch();
        // The prompt points at these files, so they have to be there before
        // the Bot's first turn — and the skill in both places harnesses look.
        assert!(files.agent_guide_path().is_file());
        assert!(files.worker_guide_path().is_file());
        assert!(files.skill_path().is_file());
        assert!(files.claude_skill_path().is_file());
        let guide = std::fs::read_to_string(files.skill_path()).unwrap();
        assert!(guide.contains("name: bot-guide"), "{guide}");
        assert!(guide.contains("bot_ticket_create"), "{guide}");
        let agents = std::fs::read_to_string(files.agent_guide_path()).unwrap();
        assert!(agents.contains("SOUL.md"), "{agents}");
        assert!(agents.contains("MEMORY.md"), "{agents}");
        assert!(agents.contains("worker.md"), "{agents}");
        let worker = std::fs::read_to_string(files.worker_guide_path()).unwrap();
        assert!(worker.contains("和 Bot 交互"), "{worker}");
        assert!(worker.contains("PR"), "{worker}");
    }

    #[test]
    fn a_personalized_worker_guide_is_preserved_on_refresh() {
        let (_dir, files) = scratch();
        std::fs::write(files.worker_guide_path(), "our custom worker flow").unwrap();
        files.write_bot_guide().unwrap();
        assert_eq!(
            std::fs::read_to_string(files.worker_guide_path()).unwrap(),
            "our custom worker flow"
        );
    }

    #[test]
    fn an_older_bot_gets_a_worker_guide_on_heal() {
        let (_dir, files) = scratch();
        std::fs::remove_file(files.worker_guide_path()).unwrap();
        files.write_bot_guide().unwrap();
        assert!(files.worker_guide_path().is_file());
    }

    #[test]
    fn a_personalized_guide_is_preserved_on_refresh() {
        let (_dir, files) = scratch();
        std::fs::write(files.skill_path(), "my custom rules").unwrap();
        files.write_bot_guide().unwrap();
        assert_eq!(
            std::fs::read_to_string(files.skill_path()).unwrap(),
            "my custom rules"
        );
        assert!(
            std::fs::read_to_string(files.claude_skill_path())
                .unwrap()
                .contains("bot_board")
        );
    }

    #[test]
    fn the_manuals_the_guide_replaced_are_removed() {
        let (_dir, files) = scratch();
        let stale = files.root().join(".agents/skills/workspace");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("SKILL.md"), "old").unwrap();

        files.write_bot_guide().unwrap();

        // A superseded manual would still be discovered as a skill, and a Bot
        // reading one is worse than a Bot reading none.
        assert!(!stale.exists());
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
    fn topic_notes_leave_a_pointer_in_the_index() {
        let (_dir, files) = scratch();
        files
            .remember_in_topic("Deploy Steps", &line("先跑 scripts/release.sh"))
            .unwrap();
        assert!(files.topic_path("Deploy Steps").ends_with("deploy-steps.md"));
        // The detail lives in the topic file; the index points at it, so the
        // fact reaches the next prompt instead of hiding in a file nobody
        // was told to open.
        let memory = files.read_memory().unwrap();
        assert_eq!(memory.len(), 1);
        assert!(memory[0].text.contains("先跑 scripts/release.sh"));
        assert!(memory[0].text.contains("memory/deploy-steps.md"));
        // Writing the same note twice does not duplicate it.
        files
            .remember_in_topic("Deploy Steps", &line("先跑 scripts/release.sh"))
            .unwrap();
        let text = std::fs::read_to_string(files.topic_path("Deploy Steps")).unwrap();
        assert_eq!(text.matches("release.sh").count(), 1);
        assert_eq!(files.read_memory().unwrap().len(), 1);
    }

    #[test]
    fn a_hand_written_memory_line_survives_a_new_fact() {
        let (_dir, files) = scratch();
        let path = files.memory_path();
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("- 2026-12-01 手写的一条 · from: owner\n");
        std::fs::write(&path, text).unwrap();
        files.remember(line("新记的")).unwrap();
        let memory = files.read_memory().unwrap();
        assert_eq!(
            memory.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
            vec!["新记的", "手写的一条"]
        );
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
    fn a_rule_lands_inside_its_soul_section_and_is_deduped() {
        let (_dir, files) = scratch();
        assert!(files.remember_rule("dont", "PR 有冲突时自动派 worker 解决，不等用户开口").unwrap());
        assert!(!files.remember_rule("dont", "PR 有冲突时自动派 worker 解决，不等用户开口").unwrap());
        let soul = files.read_soul().unwrap();
        let dont = soul.find("## 不做什么").unwrap();
        let report = soul.find("## 怎么汇报").unwrap();
        let rule = soul.find("PR 有冲突时自动派 worker 解决").unwrap();
        assert!(dont < rule && rule < report, "{soul}");
        assert!(soul.contains("- 不替人批准权限请求\n- PR 有冲突时自动派 worker 解决"), "{soul}");
    }

    #[test]
    fn a_rule_adds_a_missing_section_and_rejects_bad_input() {
        let (_dir, files) = scratch();
        files.write_soul("# 管家\n只做被要求的事。").unwrap();
        assert!(files.remember_rule("do", "发现异常先查原因").unwrap());
        let soul = files.read_soul().unwrap();
        assert!(soul.ends_with("## 做什么\n- 发现异常先查原因\n"), "{soul}");
        assert!(matches!(
            files.remember_rule("whatever", "x"),
            Err(FileError::UnknownRuleSection(_))
        ));
        assert!(matches!(
            files.remember_rule("do", "两行\n规则"),
            Err(FileError::RuleInvalid)
        ));
        assert!(matches!(files.remember_rule("do", "   "), Err(FileError::RuleInvalid)));
    }

    #[test]
    fn forget_removes_from_index_and_topic_and_archives() {
        let (_dir, files) = scratch();
        files.remember(line("索引里的事实")).unwrap();
        files
            .remember_in_topic("release", &line("发版走 GitHub Actions"))
            .unwrap();
        assert_eq!(files.all_memory_lines().len(), 3); // 含指针行
        let forgotten = files
            .forget_memory_line("发版走 GitHub Actions", "2026-12-25", "owner")
            .unwrap()
            .expect("removed");
        assert_eq!(forgotten.topic.as_deref(), Some("release"));
        assert!(!files.all_memory_lines().iter().any(|l| l.text == "发版走 GitHub Actions"));
        // 指针行随空 topic 一起移除。
        assert!(!files.read_memory().unwrap().iter().any(|l| l.source == "topic"));
        let archive = std::fs::read_to_string(files.archive_path()).unwrap();
        assert!(archive.contains("发版走 GitHub Actions"));
    }

    #[test]
    fn replace_and_dedupe_keep_first_occurrence() {
        let (_dir, files) = scratch();
        // 直接写文件模拟手写重复。
        let raw = format!(
            "{MEMORY_HEADER}\n\n- 2026-12-20 导出失败先查日志 · from: owner\n- 2026-12-19 导出失败先查日志。 · from: tool\n- 2026-12-18 另一条 · from: owner\n"
        );
        std::fs::write(files.memory_path(), raw).unwrap();
        let removed = files.consolidate_duplicates("2026-12-25").unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(files.read_memory().unwrap().len(), 2);

        let replaced = files
            .replace_memory_line("另一条", "改过的一条")
            .unwrap()
            .expect("replaced");
        assert_eq!(replaced.source, "owner");
        assert_eq!(replaced.at, "2026-12-18");
        let texts: Vec<String> = files.read_memory().unwrap().into_iter().map(|l| l.text).collect();
        assert!(texts.contains(&"改过的一条".to_string()));
        assert!(!texts.contains(&"另一条".to_string()));
    }
}
