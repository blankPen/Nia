//! A Bot's own skills.
//!
//! Skills live inside the Bot folder, next to `SOUL.md`:
//!
//! ```text
//! <bot>/.agents/skills/<name>/SKILL.md   # canonical, shared convention
//! <bot>/.claude/skills/<name>/SKILL.md   # the copy Claude Code reads
//! ```
//!
//! Each skill is a directory with a `SKILL.md` (YAML frontmatter: `name`,
//! `description`, optional `disable-model-invocation` / `user-invocable`)
//! plus whatever resources it ships alongside. Native frontdesk has no file
//! or shell tools, so it reads the catalog through this module (and the
//! `bot_skill_*` tools) instead of opening the files itself.
//!
//! The layout is the same one harnesses already scan for project skills, so
//! a skill installed here is also visible to a harness-based frontdesk and
//! to workers whose cwd is the Bot folder.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use nia_proto::invocation::valid_skill_command_name;

use crate::files::BotFiles;

/// Largest `SKILL.md` we are willing to read.
pub const MAX_SKILL_FILE_BYTES: usize = 256 * 1024;

pub const MAX_SCAN_DEPTH: usize = 4;
pub const MAX_SCAN_ENTRIES: usize = 512;
const MAX_INSTALL_FILES: usize = 256;
const MAX_INSTALL_BYTES: u64 = 16 * 1024 * 1024;
const MAX_RESOURCES: usize = 50;

/// One skill found in a Bot folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSkill {
    /// Invocation name: what the model passes to `bot_skill_read` and what
    /// the user types after `/`.
    pub name: String,
    pub description: String,
    /// False when the frontmatter sets `disable-model-invocation: true`: the
    /// model must not use it on its own, only when the user calls `/<name>`.
    pub model_invocable: bool,
    /// False when the frontmatter sets `user-invocable: false`.
    pub user_invocable: bool,
    pub dir: PathBuf,
    pub file: PathBuf,
}

impl BotSkill {
    /// The skill instructions with the frontmatter stripped.
    pub fn read_body(&self) -> Result<String, String> {
        let text = read_skill_text(&self.file)?;
        Ok(strip_frontmatter(&text).trim().to_string())
    }

    /// Files shipped next to `SKILL.md`, relative to the skill directory.
    pub fn resources(&self) -> Vec<String> {
        let mut files = Vec::new();
        collect_files(&self.dir, &self.dir, 0, &mut files);
        files.retain(|path| path != "SKILL.md");
        files.sort();
        files.truncate(MAX_RESOURCES);
        files
    }
}

/// A skill name that is also safe as a single directory component.
pub fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && name.chars().count() <= 64
        && valid_skill_command_name(name)
}

/// Parse `<dir>/SKILL.md` into a skill, or `None` if it is missing, too
/// large, not UTF-8 or has an unusable name.
pub fn inspect(dir: &Path) -> Option<BotSkill> {
    let dir = dir.to_path_buf();
    let file = dir.join("SKILL.md");
    if !file.is_file() {
        return None;
    }
    let text = read_skill_text(&file).ok()?;
    let (meta, _) = split_frontmatter(&text);
    if !meta.is_object() {
        return None;
    }
    let fallback = dir.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    let name = meta
        .get("name")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback);
    if !valid_skill_name(name) {
        return None;
    }
    let description = meta
        .get("description")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    let model_invocable = !meta
        .get("disable-model-invocation")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let user_invocable = meta
        .get("user-invocable")
        .and_then(|value| value.as_bool())
        .unwrap_or(true);
    Some(BotSkill {
        name: name.to_string(),
        description,
        model_invocable,
        user_invocable,
        dir,
        file,
    })
}

/// All skills a Bot has, sorted by name. `.agents/skills` wins over the
/// `.claude/skills` mirror when both exist.
pub fn discover(files: &BotFiles) -> Vec<BotSkill> {
    discover_in(&[files.skills_dir(), files.claude_skills_dir()])
}

/// Discover skills under explicit roots, in precedence order (earlier roots
/// win on a name collision).
pub fn discover_in(roots: &[PathBuf]) -> Vec<BotSkill> {
    let mut found: BTreeMap<String, BotSkill> = BTreeMap::new();
    let mut budget = MAX_SCAN_ENTRIES;
    for root in roots {
        let mut seen = HashSet::new();
        scan_root(root, 0, &mut budget, &mut seen, &mut found);
    }
    found.into_values().collect()
}

fn scan_root(
    dir: &Path,
    depth: usize,
    budget: &mut usize,
    seen: &mut HashSet<PathBuf>,
    found: &mut BTreeMap<String, BotSkill>,
) {
    if depth > MAX_SCAN_DEPTH || *budget == 0 {
        return;
    }
    let Ok(canonical) = std::fs::canonicalize(dir) else {
        return;
    };
    if !seen.insert(canonical) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = Vec::new();
    for entry in entries.take(*budget) {
        *budget = budget.saturating_sub(1);
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else { continue };
        let is_dir = if file_type.is_symlink() {
            path.is_dir()
        } else {
            file_type.is_dir()
        };
        if !is_dir {
            continue;
        }
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        children.push(path);
    }
    children.sort();
    for child in children {
        if *budget == 0 {
            break;
        }
        if child.join("SKILL.md").is_file() {
            if let Some(skill) = inspect(&child) {
                found.entry(skill.name.clone()).or_insert(skill);
            }
            // Subdirectories of a skill are its resources, not more skills.
        } else {
            scan_root(&child, depth + 1, budget, seen, found);
        }
    }
}

/// Find one skill by name.
pub fn find(files: &BotFiles, name: &str) -> Option<BotSkill> {
    discover(files).into_iter().find(|skill| skill.name == name)
}

/// The skill the user explicitly invoked in this turn, if any. Only
/// user-invocable skills match, and the name must be the whole first token.
/// Two spellings count as explicit invocation:
///
/// - literal leading `/name` text (`/bro`, `/bro 请简单点`);
/// - the canonical composer link (`[/bro](nia-invoke:…)` / `[$bro](…)`)
///   the desktop writes when the skill is picked from the slash menu.
pub fn parse_invocation(text: &str, skills: &[BotSkill]) -> Option<BotSkill> {
    let name = match typed_invocation_name(text) {
        Some(name) => name.to_string(),
        None => linked_invocation_name(text)?,
    };
    skills
        .iter()
        .find(|skill| skill.user_invocable && skill.name == name)
        .cloned()
}

fn typed_invocation_name(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix('/')?;
    rest.split_whitespace().next()
}

/// Name of a canonical `nia-invoke:` link leading the message. Links picked
/// by completion are the only accepted form; ordinary slash text stays text.
fn linked_invocation_name(text: &str) -> Option<String> {
    let (range, invocation) = nia_proto::invocation::invocation_links(text).into_iter().next()?;
    if !text[..range.start].trim().is_empty() {
        return None;
    }
    Some(invocation.name().to_string())
}

/// Install a skill directory into the Bot folder: the canonical copy under
/// `.agents/skills/<name>/` and the mirror under `.claude/skills/<name>/`.
/// An existing copy of the same skill is replaced.
pub fn install_dir(files: &BotFiles, source_dir: &Path) -> Result<BotSkill, String> {
    if !source_dir.is_dir() {
        return Err(format!("skill 源目录不存在：{}", source_dir.display()));
    }
    let skill = inspect(source_dir)
        .ok_or_else(|| "源目录里没有有效的 SKILL.md（需要 YAML frontmatter 的 name 与 description）".to_string())?;
    let mut installed = None;
    for root in [files.skills_dir(), files.claude_skills_dir()] {
        std::fs::create_dir_all(&root)
            .map_err(|error| format!("无法创建 {}：{error}", root.display()))?;
        let staging = root.join(format!(
            ".installing-{}-{}",
            skill.name,
            crate::new_ulid()
        ));
        if staging.exists() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        let mut copied_files = 0;
        let mut copied_bytes = 0;
        if let Err(error) = copy_tree(
            source_dir,
            &staging,
            0,
            &mut copied_files,
            &mut copied_bytes,
        ) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
        let dest = root.join(&skill.name);
        if let Err(error) = remove_path(&dest) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("无法替换已有 skill {}：{error}", dest.display()));
        }
        if let Err(error) = std::fs::rename(&staging, &dest) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!("无法写入 skill {}：{error}", dest.display()));
        }
        if root == files.skills_dir() {
            installed = inspect(&dest);
        }
    }
    let installed = installed.ok_or_else(|| "安装后无法读取 SKILL.md".to_string())?;
    Ok(installed)
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            std::fs::remove_dir_all(path)
        }
        Ok(_) => std::fs::remove_file(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn copy_tree(
    src: &Path,
    dst: &Path,
    depth: usize,
    files: &mut usize,
    bytes: &mut u64,
) -> Result<(), String> {
    if depth > 8 {
        return Err("skill 目录嵌套过深".into());
    }
    std::fs::create_dir_all(dst).map_err(|error| format!("无法创建 {}：{error}", dst.display()))?;
    let entries = std::fs::read_dir(src).map_err(|error| format!("无法读取 {}：{error}", src.display()))?;
    let mut items: Vec<_> = entries.filter_map(Result::ok).collect();
    items.sort_by_key(|entry| entry.file_name());
    for entry in items {
        let name = entry.file_name();
        if name == ".git" || name == ".DS_Store" {
            continue;
        }
        let path = entry.path();
        let target = dst.join(&name);
        let file_type = entry
            .file_type()
            .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
        if file_type.is_dir() {
            copy_tree(&path, &target, depth + 1, files, bytes)?;
        } else if file_type.is_file() {
            *files += 1;
            if *files > MAX_INSTALL_FILES {
                return Err(format!("skill 文件过多（上限 {MAX_INSTALL_FILES} 个）"));
            }
            let len = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
            *bytes = bytes.saturating_add(len);
            if *bytes > MAX_INSTALL_BYTES {
                return Err("skill 体积过大（上限 16MB）".into());
            }
            std::fs::copy(&path, &target)
                .map_err(|error| format!("无法复制 {}：{error}", path.display()))?;
        }
        // Symlinks and special files are skipped on purpose: a skill must
        // not smuggle links to files outside its own directory.
    }
    Ok(())
}

fn collect_files(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > 4 || out.len() >= MAX_RESOURCES * 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<_> = entries.filter_map(Result::ok).collect();
    items.sort_by_key(|entry| entry.file_name());
    for entry in items {
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else { continue };
        if file_type.is_dir() {
            collect_files(root, &path, depth + 1, out);
        } else if file_type.is_file() {
            if let Ok(relative) = path.strip_prefix(root) {
                out.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

fn read_skill_text(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    if bytes.len() > MAX_SKILL_FILE_BYTES {
        return Err(format!("{} 过大（上限 256KB）", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} 不是 UTF-8 文本", path.display()))
}

/// Split YAML frontmatter from the body. Returns `(metadata, body)`; without
/// a frontmatter block the metadata is `Null` and the body is the full text.
fn split_frontmatter(text: &str) -> (serde_json::Value, &str) {
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some(rest) = trimmed.strip_prefix("---") {
        let rest = rest.trim_start_matches(['\r', '\n']);
        if let Some(end) = find_closing_fence(rest) {
            let (yaml, after) = rest.split_at(end);
            let body = after
                .split_once('\n')
                .map(|(_, body)| body)
                .unwrap_or_default();
            let meta = serde_yaml_ng::from_str::<serde_json::Value>(yaml)
                .unwrap_or(serde_json::Value::Null);
            return (meta, body);
        }
    }
    (serde_json::Value::Null, trimmed)
}

fn find_closing_fence(rest: &str) -> Option<usize> {
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        let stripped = line.trim();
        if stripped == "---" {
            return Some(offset);
        }
        offset += line.len();
    }
    None
}

fn strip_frontmatter(text: &str) -> &str {
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some(rest) = trimmed.strip_prefix("---") {
        let rest = rest.trim_start_matches(['\r', '\n']);
        if let Some(end) = find_closing_fence(rest) {
            let (_, after) = rest.split_at(end);
            return after.split_once('\n').map(|(_, body)| body).unwrap_or_default();
        }
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    fn skill_md(name: &str, extra: &str) -> String {
        format!("---\nname: {name}\ndescription: {name} 的说明\n{extra}---\n\n# {name}\n\n正文。\n")
    }

    #[test]
    fn discovers_skills_in_both_roots_and_prefers_agents_copy() {
        let dir = tempfile::tempdir().unwrap();
        let files = BotFiles::new(dir.path());
        write(
            &files.skills_dir().join("bro/SKILL.md"),
            &skill_md("bro", "disable-model-invocation: true\n"),
        );
        write(&files.claude_skills_dir().join("bro/SKILL.md"), &skill_md("bro", ""));
        write(&files.claude_skills_dir().join("notes/SKILL.md"), &skill_md("notes", ""));
        write(&files.skills_dir().join("nested/deep/SKILL.md"), &skill_md("deep", ""));

        let skills = discover(&files);
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["bro", "deep", "notes"]);
        let bro = skills.iter().find(|s| s.name == "bro").unwrap();
        assert!(!bro.model_invocable);
        assert!(bro.user_invocable);
        assert!(bro.dir.ends_with(".agents/skills/bro"));
        assert_eq!(bro.read_body().unwrap(), "# bro\n\n正文。");
        let notes = skills.iter().find(|s| s.name == "notes").unwrap();
        assert!(notes.model_invocable);
    }

    #[test]
    fn skips_invalid_skill_files_and_lists_resources() {
        let dir = tempfile::tempdir().unwrap();
        let files = BotFiles::new(dir.path());
        write(&files.skills_dir().join("bad/SKILL.md"), "not a skill");
        write(&files.skills_dir().join("traversal/SKILL.md"), &skill_md("../evil", ""));
        write(&files.skills_dir().join("ok/SKILL.md"), &skill_md("ok", ""));
        write(&files.skills_dir().join("ok/scripts/run.sh"), "echo hi");

        let skills = discover(&files);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "ok");
        assert_eq!(skills[0].resources(), vec!["scripts/run.sh"]);
    }

    #[test]
    fn slash_invocation_matches_user_invocable_skill_only() {
        let dir = tempfile::tempdir().unwrap();
        let files = BotFiles::new(dir.path());
        write(
            &files.skills_dir().join("bro/SKILL.md"),
            &skill_md("bro", "disable-model-invocation: true\n"),
        );
        write(
            &files.skills_dir().join("hidden/SKILL.md"),
            &skill_md("hidden", "user-invocable: false\n"),
        );
        let skills = discover(&files);
        assert_eq!(parse_invocation("/bro", &skills).unwrap().name, "bro");
        assert_eq!(parse_invocation("  /bro 请简单点", &skills).unwrap().name, "bro");
        assert!(parse_invocation("/brother", &skills).is_none());
        assert!(parse_invocation("/hidden", &skills).is_none());
        assert!(parse_invocation("hello", &skills).is_none());

        // 桌面端从 `/` 菜单点选 skill 时，消息里写的是规范链接而不是裸 `/bro`。
        let picked_command = nia_proto::invocation::Invocation::Command { name: "bro".into() }.link();
        assert_eq!(parse_invocation(&picked_command, &skills).unwrap().name, "bro");
        let picked_skill = nia_proto::invocation::Invocation::Skill {
            name: "bro".into(),
            path: "/bot/.agents/skills/bro/SKILL.md".into(),
            command: None,
        }
        .link();
        assert_eq!(parse_invocation(&picked_skill, &skills).unwrap().name, "bro");
        assert_eq!(
            parse_invocation(&format!("{picked_command} 换个说法"), &skills).unwrap().name,
            "bro"
        );
        // 链接不在开头只是正文里的引用，不算显式调用。
        assert!(parse_invocation(&format!("请用 {picked_command} 说"), &skills).is_none());
        // user-invocable: false 的 skill 即使用链接点选也不匹配。
        let hidden = nia_proto::invocation::Invocation::Command { name: "hidden".into() }.link();
        assert!(parse_invocation(&hidden, &skills).is_none());
    }

    #[test]
    fn install_copies_directory_into_both_roots_and_replaces_old_copy() {
        let dir = tempfile::tempdir().unwrap();
        let files = BotFiles::new(dir.path());
        let source = dir.path().join("checkout/skills/bro");
        write(&source.join("SKILL.md"), &skill_md("bro", "disable-model-invocation: true\n"));
        write(&source.join("refs/notes.md"), "notes");
        write(&source.join(".git/HEAD"), "ref: refs/heads/main");

        let installed = install_dir(&files, &source).unwrap();
        assert_eq!(installed.name, "bro");
        assert!(files.skills_dir().join("bro/SKILL.md").is_file());
        assert!(files.claude_skills_dir().join("bro/SKILL.md").is_file());
        assert!(files.claude_skills_dir().join("bro/refs/notes.md").is_file());
        assert!(!files.skills_dir().join("bro/.git").exists());

        // Reinstall replaces the old files instead of merging.
        let second = dir.path().join("second");
        write(&second.join("SKILL.md"), &skill_md("bro", ""));
        install_dir(&files, &second).unwrap();
        assert!(!files.skills_dir().join("bro/refs/notes.md").exists());
        assert!(find(&files, "bro").unwrap().model_invocable);
    }
}
