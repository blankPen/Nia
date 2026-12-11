//! A Bot's files: who it is, what it remembers, and the log of both.
//!
//! ```text
//! bots/<folder>/
//! ├── SOUL.md              # persona and rules — the only truth about them
//! ├── MEMORY.md            # one fact per line, newest first
//! ├── memory/
//! │   ├── <topic>.md       # longer notes, one file per topic
//! │   ├── archive.md       # lines that fell out of MEMORY.md (reserved, not written yet)
//! │   └── history.jsonl    # every memory write: {at, by, op, line, topic} (reserved, not written yet)
//! ├── .agents/skills/workspace/SKILL.md  # how to read and edit the files above
//! ├── .claude/skills/workspace/SKILL.md  # the same manual, where Claude Code looks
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

/// The manual a Bot reads before it edits its own files.
///
/// It is a skill rather than a paragraph in the prompt because it only
/// matters when the Bot is about to write: the prompt says where the manual
/// is, and the Bot opens it when it needs the rules. That keeps the running
/// context small and lets the manual be long enough to be useful.
pub fn workspace_skill_template() -> String {
    r#"---
name: workspace
description: How to read and write this Bot's own files — SOUL.md, MEMORY.md, memory/<topic>.md. Use it before changing your persona or writing down something you learned.
---

# 你的工作区

你在这个文件夹里工作，主会话的 cwd 就是它：

```
<根目录>/
├── SOUL.md                # 你的人格与守则 —— 全文
├── MEMORY.md              # 你记得的事实 —— 一行一条，最新的在最前
├── memory/<主题>.md       # 某个主题的细节 —— 一个主题一个文件
└── home/                  # 临时文件放这儿
```

这些文件是你的，不是别人的。你可以用文件工具直接读写它们。

## SOUL.md —— 你的人格

- 它是**你**的守则：做什么、不做什么、怎么汇报。改它就是改你自己。
- 每一轮对话都会重新读一遍，所以**改完从下一轮开始生效**，不用重启。
- 改的时候改「怎么做」，别改「你是谁」：`## 做什么` / `## 不做什么` / `## 怎么汇报` 三段下面写具体的规则。
- 一次只加一两条。多到读不完的守则等于没有守则。

## MEMORY.md —— 你记得的事

- **一行一条事实**，最新的在最上面。每行开头是 `- `。
- 格式：`- 2026-12-11 用户的主力仓库是 ~/code/nia`。
- 行尾可以带来源：`- 2026-12-11 用户的主力仓库是 ~/code/nia · from: bot`。
  不写就当作是人写的。
- 写文件时**插到最上面**，不要追加到末尾 —— 越新的越要先看到。
- 同一件事不要写两遍。写之前先搜一下文件里有没有。
- 一行写完，别写成段落。一行讲不清的事，写到主题文件里去。

## memory/<主题>.md —— 细节

- 一个主题一个文件，文件名用小写短横线：`memory/deploy.md`、`memory/relay-pairing.md`。
- 适合放：步骤、约定、需要好几行才说得清的东西。
- 写完主题文件，**在 `MEMORY.md` 顶部留一行指针**，形如
  `- 2026-12-11 发版步骤 → memory/deploy.md`。
  指针是为了让你下一轮知道这个主题存在；细节留在主题文件里。
- 主题文件不用格式化得像文档，能读就行。

## 什么该记，什么不该记

记：用户的偏好、项目的约定、已经定下来的决定、别人告诉你的路径和口令。

不记：一次性的任务状态（工单进度、PR 号、commit SHA）—— 那些在工单和仓库里；
已经在代码里写着的东西；聊天里的客套话；你自己刚做完的事。

## 改之前

- 先读，再改。改完确认文件还是好读的 Markdown。
- 一次改一个文件，改完再看一眼结果。
"#
    .to_string()
}

/// The manual a Bot reads before it runs work.
///
/// Same shape as the workspace manual: a skill rather than a paragraph in
/// the prompt, because the flow only matters when the Bot is about to open
/// a ticket or deal with a worker.
pub fn operations_skill_template() -> String {
    r#"---
name: operations
description: How this Bot runs work — taking a request, opening tickets, watching workers, steering them, and closing out. Read it before opening a ticket, and when a worker stops moving.
---

# 你的作业流程

你是一个调度者。你自己不写代码 —— 你把活交给 worker，然后盯到收工。

手上有三样东西：

- **工单**：`bot_ticket_create` / `bot_ticket_update` / `bot_ticket_list` / `bot_ticket_get`。
- **看和管 worker**：`bot_ticket_list` 的每一行，在 worker 正在跑的时候会带上它的会话 id
  （下面叫它 `会话`）；
  用通用工具 `read_chat` 读它、`get_chat` 看它的状态、`wait_for_turn` 等它这一轮结束、
  `send_message` 给它递话、`interrupt_chat` 停掉它、`respond_to_input` 回答它的提问。
- **项目**：`bot_project_list` 列出你能用的项目。

## 一、收到一句话：先分诊

三种来话，三种处理：

1. **要你做一件事** → 开单（`bot_ticket_create`）。
2. **在问已经发生过的事** → 直接答。先 `bot_ticket_get` / `read_chat` 查清楚，再答；不要为问句开单。
3. **说不清要什么** → 先问一句。别猜。

开单前问自己三个问题：

- 这件事有**明确完成的样子**吗？没有就先跟人要验收标准（那就是 `doneMeans`）。
- 哪个项目？`bot_project_list` 挑一个；对方点名了仓库就选那个，并在 `brief` 里写清你选了哪个、为什么。
- 是不是一件事？一次只开一张单。两件事就开两张单 —— 一张单只有一个 worker。

写单：

- `title` 一行祈使句：「给登录加速率限制」，不是「关于登录的问题」。
- `doneMeans` 要**可验证**：「`npm test -- rate-limit` 通过」「`src/rate_limit.ts` 存在」「超过 5 次/分钟返回 429」。
- `request` 引用对方的原话。**worker 看不到这个聊天，也看不到你的记忆** —— 它只知道这张单。
- `brief` 写背景：你为什么认为该这么做、有什么坑。

## 二、开单之后：工单状态就是你和 worker 之间的全部协议

| 状态 | 意思 |
| --- | --- |
| `todo` | 排队中，等空闲名额（一个 Bot 同时最多 5 个 worker 在跑） |
| `running` | worker 在跑 |
| `waiting` | 有人在等。`note` 里写着等谁、等什么 |
| `done` / `cancelled` | 结束了。**关掉的单不会再动** |

引擎替你做的：建单即派工；worker 结束或报错时自动更新工单；worker 报错会把单退回 `todo` 重排，**重排 3 次之后它把单交给人**（变成 `waiting`，note 里写清失败了几次、最后一次错在哪）。

**引擎不会替你的**：没人叫醒你。worker 卡住、worker 在等人回答、worker 长时间没动静 —— 引擎都不会通知你。你只会在两种情况下醒来：

- 有人在你主会话里跟你说话；
- worker 结束时报了一条 `[工单回报]`（直接排进你的主会话）。

所以**你每次醒来都要扫一遍在跑的工单**，尤其是收到工单回报的时候。

## 三、怎么盯一个 worker

1. `bot_ticket_list`（可以按 `status=running` 过滤）拿到单和 `会话`。
2. `read_chat(会话, limit 20)` 看它最后在干什么 —— 读它的输出，别只看状态。
3. `get_chat(会话)` 看它是不是真在动：`status`、`statusAgeSecs`（状态停了多久）、`lastMessageAt`、`waitingOn`。
4. `wait_for_turn(会话, timeout_secs 300)` 等它这一轮结束。返回 `outcome`：`completed` / `awaitingInput` / `interrupted` / `errored` / `timedOut`。**别把 timeout 开太大**（最多 3600 秒）—— 你自己这一轮会卡在那儿。

## 四、worker 不动了怎么办

按顺序来，不要跳步：

**1）它在问你。** `awaitingInput`，或工单 `waiting` 且 `needKind` 是 `input`。

worker 一提问，引擎就把工单置成了 `waiting`，**并把你的问题写进 note** —— 人会在收件箱里看到那条。所以：

- 你答得上（信息在你手里或你的记忆里）→ `respond_to_input` 答它。
- 答不上、得人来定 → **别替人回答，也别替人批准**（`approval` / `review` 一律不批）。让人在收件箱里看到这个问题就行。
- 改不了 note：工单已经在 `waiting` 时，`bot_ticket_update` 改状态是空操作（状态没变，引擎直接返回），note 保持最后写它的那版。

（反过来，工单还在 `running` 而你需要人拍板 → `bot_ticket_update` 置 `waiting` + 写 note，这条路是通的。）

**2）它跑偏了**（还在跑，但 `read_chat` 看下来方向不对）→ `send_message` 递话纠偏。

worker 会话不是你的子会话，所以对它的 `send_message` / `interrupt_chat` / `respond_to_input` 要带 `peer: true`（这是你指派的 worker）。工具说没这个参数，就说明异步委派关着，那就不用带。

**3）它卡住了**（很久没有新消息、`wait_for_turn` 超时、`statusAgeSecs` 很大）：

- 先 `read_chat` 看它最后停在哪一步 —— 也许它只是在一个长命令上。
- 确实没动 → `interrupt_chat` 停掉它。引擎会把工单退回 `todo`，等有空位时重排（中断不算失败，不消耗重试次数）。
- **手动 `bot_ticket_update` 改回 `todo` 只是改状态，引擎不会立刻重派** —— 它要等到下一次有单子结束、或有人新建一张单时才会被捡起来。想让它马上重跑，优先用 `interrupt_chat`。
- 改回 `todo` 之前先确认那个 worker 真的停了（`read_chat` 看最后一条）。状态是 `todo` 而 worker 还活着，可能被派第二个 worker 去做同一张单。
- 停掉之后**在 `MEMORY.md` 里记一句**：它为什么卡住，下次怎么避免。

**4）它自己报错了**（`outcome` 是 `errored`，或者工单已经自己退回 `todo`）→ 引擎已经把工单退回 `todo` 并会重排；重排 3 次还不行，它会转成 `waiting` 交给你（`needKind` 是 `unblock`）。**worker 报错时不会给你发消息** —— 你要靠醒来时扫 `bot_ticket_list` 才看得到。

## 五、收工：你判的是结果，不是状态

引擎在 worker 报告完成的那一刻就把工单置成了终态（`done`），你收到回报时它已经关上了 —— **关上的单改不动**，引擎会拒绝（`it is finished`）。

所以你收工时判的是**结果**，不是改状态：

- 达标 → 什么都不用做。要记的经验写进 `MEMORY.md`。
- 没达标 → **开一张新单**接着做（`bot_ticket_create`），`request` 里带上上一张单的编号、差在哪，差别写进 `brief`。
- 判不了、要人验收 → 在主会话里直接问人（单已经关了，挂不上 `waiting`）。

值得记的，用 `bot_memory_remember` 记下来。**别把任务状态记进记忆** —— 工单里有，记忆是跨工单的经验。

## 六、不要做的事

- 不要替人批准。审批和评审是人的事。
- 不要在主会话里直接干 worker 该干的活 —— 绕过工单的事，后来没人说得清是谁做的。
- 不要同时开太多活：一个 Bot 同时最多 5 个 worker（`max_concurrent_tickets`，默认 5）。单可以多开，排队的单会等着 —— 但别一口气开二十张。
- 不要改 `done` / `cancelled` 的单。引擎会拒绝：关掉的单就关着。
- 不要等太久。`wait_for_turn` 是让你等一轮，不是让你永远等下去。

## 七、你还不能指望的

- **没有自动巡检**：卡死不会自己被发现。你只在你醒来的时候能查 —— 所以醒来就查。
- **引擎重启会丢监听**：重启后 `running` 的单可能再也等不到回报。看到这种单，用 `read_chat` 看看它还在不在动，然后决定重排还是收工。
- **waiting 的单不会推给你**：工单卡在等人时，只有对方直接跟你说话才会唤醒你。对方问起「那个单怎么样了」，你就 `bot_ticket_list` 看一眼再答。
"#
    .to_string()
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

    /// The workspace manual: the skill a Bot reads before it edits its own
    /// files. It is written in two places because harnesses look for skills in
    /// different places — `.agents/skills` is the shared one, `.claude/skills`
    /// the one Claude Code offers by itself.
    pub fn skill_path(&self) -> PathBuf {
        self.root.join(".agents/skills/workspace/SKILL.md")
    }

    pub fn claude_skill_path(&self) -> PathBuf {
        self.root.join(".claude/skills/workspace/SKILL.md")
    }

    /// The operations manual: the skill a Bot reads before it opens a ticket
    /// or deals with a worker. Written in two places for the same reason as
    /// the workspace manual — harnesses look for skills in different places.
    pub fn ops_skill_path(&self) -> PathBuf {
        self.root.join(".agents/skills/operations/SKILL.md")
    }

    pub fn claude_ops_skill_path(&self) -> PathBuf {
        self.root.join(".claude/skills/operations/SKILL.md")
    }

    /// Create the directory tree and seed `SOUL.md`, `MEMORY.md` and the
    /// manuals.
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
            self.ops_skill_path()
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.root.clone()),
            self.claude_ops_skill_path()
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
        self.write_workspace_skill()?;
        self.write_operations_skill()
    }

    /// Write the workspace manual in both places, if it is not there yet.
    ///
    /// Bots created before the manual existed have no file for the prompt to
    /// point at, so this heals them on the next look.
    pub fn write_workspace_skill(&self) -> Result<()> {
        let manual = workspace_skill_template();
        for path in [self.skill_path(), self.claude_skill_path()] {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(io_error("create", dir))?;
            }
            if path.exists() {
                continue;
            }
            self.write_atomic(&path, manual.as_bytes())?;
        }
        Ok(())
    }

    /// Write the operations manual in both places, if it is not there yet.
    pub fn write_operations_skill(&self) -> Result<()> {
        let manual = operations_skill_template();
        for path in [self.ops_skill_path(), self.claude_ops_skill_path()] {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(io_error("create", dir))?;
            }
            if path.exists() {
                continue;
            }
            self.write_atomic(&path, manual.as_bytes())?;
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

    /// Read `memory/<topic>.md`, if it exists.
    pub fn read_topic(&self, topic: &str) -> Result<String> {
        std::fs::read_to_string(self.topic_path(topic)).map_err(io_error("read", &self.topic_path(topic)))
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
    fn creating_a_bot_writes_both_manuals() {
        let (_dir, files) = scratch();
        // The prompt points at these files, so they have to be there before
        // the Bot's first turn — and in both places harnesses look.
        assert!(files.skill_path().is_file());
        assert!(files.claude_skill_path().is_file());
        assert!(files.ops_skill_path().is_file());
        assert!(files.claude_ops_skill_path().is_file());
        let ops = std::fs::read_to_string(files.ops_skill_path()).unwrap();
        assert!(ops.contains("name: operations"), "{ops}");
        assert!(ops.contains("bot_ticket_create"), "{ops}");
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
        let text = files.read_topic("deploy-steps").unwrap();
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
