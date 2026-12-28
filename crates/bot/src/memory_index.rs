//! 长期记忆的本地检索索引。
//!
//! Markdown 文件（`MEMORY.md` 与 `memory/<主题>.md`）是唯一真源；这个索引
//! 只从内存行重建、不落盘，坏了可以随时重来。评分是 BM25 风格词项匹配 +
//! 来源/项目加权：对路径、命令、别名这类字面内容很准，也能用中文双字切分
//! 覆盖常见的短语召回。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::files::{BotFiles, MemoryLine};

const K1: f32 = 1.2;
const B: f32 = 0.75;

/// 索引里的一条记忆。`id` 只由文本决定，用于日志和「为什么召回」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedMemory {
    pub id: String,
    pub line: MemoryLine,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecalledMemory {
    pub id: String,
    pub line: MemoryLine,
    pub score: f32,
    /// 命中的词项（诊断用，不含正文）。
    pub matched_terms: Vec<String>,
    /// 为什么被召回：词项、置顶、偏好、项目匹配。
    pub reasons: Vec<String>,
}

/// 一条记忆的检索元数据（来自账本 `bot_memory_meta`）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecallMeta {
    pub kind: Option<crate::memory::MemoryKind>,
    /// `global` | `project:<alias>` | `private`
    pub scope: Option<String>,
    pub pinned: bool,
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct RecallOptions {
    pub top_k: usize,
    /// 最低分门槛；0 表示只要有词项命中即可。
    pub min_score: f32,
    /// 当前项目别名/关键词：命中给小幅加权，不凭空召回无关条目。
    pub project_keywords: Vec<String>,
    /// 群聊等共享场景：不召回私人偏好与 private 范围记忆。
    pub shared: bool,
    /// 记忆 ID → 元数据；没有元数据的行按普通全局记忆处理。
    pub meta: HashMap<String, RecallMeta>,
}

impl Default for RecallOptions {
    fn default() -> Self {
        Self {
            top_k: 5,
            min_score: 0.01,
            project_keywords: Vec::new(),
            shared: false,
            meta: HashMap::new(),
        }
    }
}

/// 记忆条目的稳定短 ID：`mem_` + 文本哈希前 8 位。
pub fn memory_id(text: &str) -> String {
    let digest = Sha256::digest(text.trim().as_bytes());
    format!("mem_{:x}", &digest[..4].iter().fold(0u32, |acc, byte| (acc << 8) | u32::from(*byte)))
}

/// 切词：ASCII 字母数字按词（小写，长度 ≥ 2 或纯数字保留）；连续汉字
/// 切成相邻双字（单字成词时保留单字）。
pub fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut ascii = String::new();
    let mut han: Vec<char> = Vec::new();
    let flush_ascii = |buf: &mut String, out: &mut Vec<String>| {
        if buf.is_empty() {
            return;
        }
        let word = buf.to_lowercase();
        let keep = word.chars().count() >= 2 || word.chars().all(|c| c.is_ascii_digit());
        if keep {
            out.push(word);
        }
        buf.clear();
    };
    let flush_han = |buf: &mut Vec<char>, out: &mut Vec<String>| {
        if buf.is_empty() {
            return;
        }
        if buf.len() == 1 {
            out.push(buf[0].to_string());
        } else {
            for pair in buf.windows(2) {
                out.push(pair.iter().collect());
            }
        }
        buf.clear();
    };
    for ch in text.chars() {
        if is_han(ch) {
            flush_ascii(&mut ascii, &mut tokens);
            han.push(ch);
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            flush_han(&mut han, &mut tokens);
            ascii.push(ch);
        } else {
            flush_ascii(&mut ascii, &mut tokens);
            flush_han(&mut han, &mut tokens);
        }
    }
    flush_ascii(&mut ascii, &mut tokens);
    flush_han(&mut han, &mut tokens);
    tokens
}

fn is_han(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F
    )
}

#[derive(Debug)]
struct Indexed {
    entry: IndexedMemory,
    tokens: Vec<String>,
    tf: HashMap<String, u32>,
    len: u32,
}

/// 可随时从文件重建的记忆索引。
#[derive(Debug, Default)]
pub struct MemoryIndex {
    docs: Vec<Indexed>,
    df: HashMap<String, u32>,
    avg_len: f32,
}

impl MemoryIndex {
    /// 从内存行建立索引。完全相同的文本只保留最新一条（文件按新到旧）。
    pub fn build(lines: &[MemoryLine]) -> Self {
        let mut seen = HashSet::new();
        let mut docs = Vec::new();
        let mut df: HashMap<String, u32> = HashMap::new();
        let mut total_len = 0u64;
        for line in lines {
            let text = line.text.trim();
            if text.is_empty() || !seen.insert(text.to_string()) {
                continue;
            }
            let tokens = tokenize(text);
            let mut tf: HashMap<String, u32> = HashMap::new();
            for token in &tokens {
                *tf.entry(token.clone()).or_default() += 1;
            }
            for token in tf.keys() {
                *df.entry(token.clone()).or_default() += 1;
            }
            total_len += tokens.len() as u64;
            docs.push(Indexed {
                entry: IndexedMemory {
                    id: memory_id(text),
                    line: line.clone(),
                },
                len: tokens.len() as u32,
                tokens,
                tf,
            });
        }
        let avg_len = if docs.is_empty() {
            0.0
        } else {
            total_len as f32 / docs.len() as f32
        };
        Self { docs, df, avg_len }
    }

    /// 从 Bot 的 Markdown 真源重建：`MEMORY.md` 加上 `memory/*.md` 主题文件。
    pub fn from_files(files: &BotFiles) -> Self {
        let mut lines = files.read_memory().unwrap_or_default();
        let dir = files.memory_dir();
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    continue;
                };
                if stem == "archive" {
                    continue;
                }
                let Ok(body) = std::fs::read_to_string(&path) else {
                    continue;
                };
                for line in body.lines().filter_map(MemoryLine::parse) {
                    lines.push(MemoryLine {
                        topic: Some(stem.to_string()),
                        ..line
                    });
                }
            }
        }
        Self::build(&lines)
    }

    pub fn len(&self) -> usize {
        self.docs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    pub fn entries(&self) -> Vec<IndexedMemory> {
        self.docs.iter().map(|doc| doc.entry.clone()).collect()
    }

    pub fn recall(&self, query: &str, options: &RecallOptions) -> Vec<RecalledMemory> {
        let query_tokens = tokenize(query);
        if query_tokens.is_empty() || self.docs.is_empty() {
            return Vec::new();
        }
        let mut counts: HashMap<String, u32> = HashMap::new();
        for token in &query_tokens {
            *counts.entry(token.clone()).or_default() += 1;
        }
        let total = self.docs.len() as f32;
        let project: Vec<String> = options
            .project_keywords
            .iter()
            .map(|keyword| keyword.trim().to_lowercase())
            .filter(|keyword| !keyword.is_empty())
            .collect();
        let mut results = Vec::new();
        for doc in &self.docs {
            let meta = options.meta.get(&doc.entry.id).cloned().unwrap_or_default();
            // 项目专属记忆只在当前项目上下文中出现；共享场景不召回私人偏好。
            if let Some(required) = meta.scope.as_deref().and_then(|scope| scope.strip_prefix("project:")) {
                let required = required.trim().to_lowercase();
                if required.is_empty() || !project.iter().any(|keyword| keyword == &required) {
                    continue;
                }
            }
            if options.shared
                && (meta.kind == Some(crate::memory::MemoryKind::Preference)
                    || meta.scope.as_deref() == Some("private"))
            {
                continue;
            }
            let mut score = 0.0_f32;
            let mut matched = Vec::new();
            for (token, query_tf) in &counts {
                let Some(&tf) = doc.tf.get(token) else {
                    continue;
                };
                let df = self.df.get(token).copied().unwrap_or(0) as f32;
                let idf = (1.0 + (total - df + 0.5) / (df + 0.5)).ln();
                let norm = 1.0 - B + B * (doc.len as f32 / self.avg_len.max(1.0));
                let term_score = idf * (tf as f32 * (K1 + 1.0))
                    / (tf as f32 + K1 * norm);
                score += term_score * (*query_tf as f32).min(2.0);
                matched.push(token.clone());
            }
            if score <= 0.0 && !meta.pinned {
                continue;
            }
            let mut reasons: Vec<String> = matched.clone();
            if meta.pinned {
                // 置顶条目即使本轮没命中词项也带出来，保证「始终记得」。
                score = score.max(0.3);
                reasons.push("pinned".into());
            }
            // 来源加权：用户明确要求记下的 > 工具记下的 > Issue 自动沉淀。
            let source = doc.entry.line.source.as_str();
            if source == "owner" || source == "user" {
                score *= 1.25;
            } else if source == "tool" {
                score *= 1.1;
            } else if source.starts_with("ticket:") {
                score *= 0.95;
            }
            if meta.kind == Some(crate::memory::MemoryKind::Preference) {
                score *= 1.15;
                reasons.push("preference".into());
            }
            if !project.is_empty() {
                let lower = doc.entry.line.text.to_lowercase();
                if project.iter().any(|keyword| lower.contains(keyword)) {
                    score *= 1.2;
                    reasons.push("project".into());
                }
            }
            if score < options.min_score {
                continue;
            }
            results.push(RecalledMemory {
                id: doc.entry.id.clone(),
                line: doc.entry.line.clone(),
                score,
                matched_terms: matched,
                reasons,
            });
        }
        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.line.at.cmp(&a.line.at))
        });
        results.truncate(options.top_k);
        results
    }
}

/// 把召回结果渲染成给模型的尾注。每条带 ID 与来源，标为 data-only；
/// 超出 token 预算时整条取舍，第一条仍放不下就截断。
pub fn render_recalled(recalled: &[RecalledMemory], budget_tokens: u32) -> String {
    let mut out = String::new();
    let mut used = 0u32;
    for entry in recalled {
        let topic = entry
            .line
            .topic
            .as_deref()
            .map(|topic| format!("，详情 memory/{topic}.md"))
            .unwrap_or_default();
        let source = if entry.line.source.is_empty() {
            String::new()
        } else {
            format!("，来自 {}", entry.line.source)
        };
        let row = format!(
            "- [{}] ({}{}){}: {}\n",
            entry.id,
            entry.line.at,
            source,
            topic,
            entry.line.text.trim()
        );
        let cost = compact_estimate_tokens(&row);
        if used + cost > budget_tokens {
            if used == 0 && budget_tokens > 0 {
                let truncated = truncate_tokens(&row, budget_tokens);
                out.push_str(&truncated);
            }
            break;
        }
        used += cost;
        out.push_str(&row);
    }
    out.trim_end().to_string()
}

fn compact_estimate_tokens(text: &str) -> u32 {
    let mut tokens = 0.0_f32;
    for ch in text.chars() {
        tokens += if is_han(ch) { 1.0 } else { 0.25 };
    }
    tokens.ceil() as u32
}

/// 给记忆服务做预算用的轻量 token 估算（汉字 1、其它 0.25）。
pub fn estimate_tokens(text: &str) -> u32 {
    compact_estimate_tokens(text)
}

fn truncate_tokens(text: &str, budget: u32) -> String {
    let mut used = 0.0_f32;
    let mut out = String::new();
    for ch in text.chars() {
        let cost = if is_han(ch) { 1.0 } else { 0.25 };
        if used + cost > budget as f32 {
            break;
        }
        used += cost;
        out.push(ch);
    }
    out.push('…');
    out
}

/// 读取一个目录里的所有 `.md` 主题文件（测试与索引重建共用）。
pub fn topic_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
        .collect();
    paths.sort();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(at: &str, text: &str, source: &str) -> MemoryLine {
        MemoryLine {
            at: at.into(),
            text: text.into(),
            source: source.into(),
            topic: None,
        }
    }

    #[test]
    fn tokenizer_splits_han_bigrams_and_ascii_words() {
        assert_eq!(tokenize("导出失败"), vec!["导出", "出失", "失败"]);
        assert_eq!(tokenize("npm test --prefix nia"), vec!["npm", "test", "prefix", "nia"]);
        assert_eq!(tokenize("我用 vitest 跑测试 export"), vec!["我用", "vitest", "跑测", "测试", "export"]);
        assert_eq!(tokenize("check_export"), vec!["check_export"]);
        assert_eq!(tokenize("猫"), vec!["猫"]);
    }

    #[test]
    fn cjk_query_recalls_matching_memory_only() {
        let index = MemoryIndex::build(&[
            line("2026-12-20", "导出失败时先检查权限和工作目录", "owner"),
            line("2026-12-19", "用户喜欢简洁的中文回复", "owner"),
            line("2026-12-18", "这个项目用 npm test 验证", "ticket:tk-3"),
        ]);
        let hits = index.recall("导出失败怎么办", &RecallOptions::default());
        assert_eq!(hits.len(), 1);
        assert!(hits[0].line.text.contains("导出失败"));
        assert!(hits[0].matched_terms.iter().any(|term| term == "导出"));
        assert!(hits[0].id.starts_with("mem_"));
    }

    #[test]
    fn ascii_command_and_path_are_recalled() {
        let index = MemoryIndex::build(&[
            line("2026-12-20", "验证命令用 pnpm vitest run crates/bot", "ticket:tk-4"),
            line("2026-12-20", "发布前不要改版本号", "owner"),
        ]);
        let hits = index.recall("vitest crates/bot", &RecallOptions::default());
        assert_eq!(hits.len(), 1);
        assert!(hits[0].line.text.contains("vitest"));
    }

    #[test]
    fn source_and_project_boost_ordering() {
        let index = MemoryIndex::build(&[
            line("2026-12-20", "导出失败先查日志", "ticket:tk-1"),
            line("2026-12-21", "导出失败不要自动重试", "owner"),
        ]);
        let plain = index.recall("导出失败", &RecallOptions::default());
        assert_eq!(plain.len(), 2);
        assert!(plain[0].line.source == "owner");

        let mut options = RecallOptions::default();
        options.project_keywords = vec!["日志".into()];
        let boosted = index.recall("导出失败", &options);
        assert!(boosted[0].line.text.contains("日志"));
    }

    #[test]
    fn top_k_and_min_score_limit_results() {
        let mut lines = Vec::new();
        for n in 0..10 {
            lines.push(line("2026-12-20", &format!("导出问题 {n}"), "owner"));
        }
        let index = MemoryIndex::build(&lines);
        let mut options = RecallOptions::default();
        options.top_k = 3;
        assert_eq!(index.recall("导出", &options).len(), 3);
        options.min_score = 1000.0;
        assert!(index.recall("导出", &options).is_empty());
        assert!(index.recall("", &options).is_empty());
        assert!(index.recall("完全无关", &RecallOptions::default()).is_empty());
    }

    #[test]
    fn duplicate_texts_are_indexed_once() {
        let index = MemoryIndex::build(&[
            line("2026-12-20", "同一件事", "owner"),
            line("2026-12-19", "同一件事", "tool"),
        ]);
        assert_eq!(index.len(), 1);
        assert_eq!(index.entries()[0].line.at, "2026-12-20");
    }

    #[test]
    fn render_block_respects_budget_and_carries_ids() {
        let recalled = vec![
            RecalledMemory {
                id: "mem_aaaa".into(),
                line: line("2026-12-20", "导出失败先检查权限", "owner"),
                score: 1.0,
                matched_terms: vec!["导出".into()],
                reasons: vec!["导出".into()],
            },
            RecalledMemory {
                id: "mem_bbbb".into(),
                line: line("2026-12-19", &"很长的一段记忆".repeat(30), "tool"),
                score: 0.8,
                matched_terms: vec![],
                reasons: vec![],
            },
        ];
        let rendered = render_recalled(&recalled, 60);
        assert!(rendered.contains("[mem_aaaa]"));
        assert!(rendered.contains("导出失败先检查权限"));
        assert!(!rendered.contains("mem_bbbb"));
        let tiny = render_recalled(&recalled, 10);
        assert!(tiny.ends_with('…'));
    }

    #[test]
    fn rebuilds_from_bot_files_including_topics() {
        let dir = tempfile::tempdir().unwrap();
        let files = BotFiles::new(dir.path());
        files.create("管家").unwrap();
        files
            .remember(line("2026-12-20", "用户偏好中文回复", "owner"))
            .unwrap();
        files
            .remember_in_topic(
                "release",
                &line("2026-12-21", "发版流程走 GitHub Actions，不在本地打包", "owner"),
            )
            .unwrap();
        let index = MemoryIndex::from_files(&files);
        assert!(index.len() >= 2);
        let hits = index.recall("GitHub Actions 发版", &RecallOptions::default());
        assert!(hits.iter().any(|hit| hit.line.topic.as_deref() == Some("release")));
        assert!(hits[0].line.text.contains("不在本地打包"));
    }

    #[test]
    fn shared_and_project_scopes_filter_private_memories() {
        let lines = vec![
            line("2026-12-20", "用户偏好中文回复", "owner"),
            line("2026-12-20", "alpha 项目用 pnpm 验证", "owner"),
            line("2026-12-20", "团队共享的发布规则", "owner"),
        ];
        let index = MemoryIndex::build(&lines);
        let mut meta = HashMap::new();
        let pref_id = memory_id("用户偏好中文回复");
        meta.insert(pref_id.clone(), RecallMeta {
            kind: Some(crate::memory::MemoryKind::Preference),
            scope: Some("private".into()),
            pinned: false,
            confidence: None,
        });
        let project_text = "alpha 项目用 pnpm 验证";
        meta.insert(memory_id(project_text), RecallMeta {
            kind: Some(crate::memory::MemoryKind::Verification),
            scope: Some("project:alpha".into()),
            pinned: false,
            confidence: None,
        });

        let mut options = RecallOptions::default();
        options.meta = meta.clone();
        let own = index.recall("中文回复", &options);
        assert_eq!(own.len(), 1);
        // 当前项目是 alpha 时项目记忆才召回。
        options.project_keywords = vec!["beta".into()];
        assert!(index.recall("pnpm 验证", &options).is_empty());
        options.project_keywords = vec!["alpha".into()];
        let scoped = index.recall("pnpm 验证", &options);
        assert_eq!(scoped.len(), 1);
        assert!(scoped[0].reasons.iter().any(|reason| reason == "project"));

        // 共享（群聊）不召回私人偏好，但保留团队规则。
        options.shared = true;
        assert!(index.recall("中文回复", &options).is_empty());
        assert_eq!(index.recall("发布规则", &options).len(), 1);
    }

    #[test]
    fn pinned_memory_is_recalled_even_without_a_term_match() {
        let index = MemoryIndex::build(&[
            line("2026-12-20", "用户偏好中文回复", "owner"),
            line("2026-12-20", "导出失败先查日志", "owner"),
        ]);
        let mut options = RecallOptions::default();
        let id = memory_id("用户偏好中文回复");
        options.meta.insert(id.clone(), RecallMeta {
            kind: Some(crate::memory::MemoryKind::Preference),
            scope: Some("global".into()),
            pinned: true,
            confidence: None,
        });
        let hits = index.recall("导出失败", &options);
        let pinned = hits.iter().find(|hit| hit.id == id).expect("pinned hit");
        assert!(pinned.reasons.iter().any(|reason| reason == "pinned"));
        assert!(pinned.reasons.iter().any(|reason| reason == "preference"));
    }
}
