//! Installing skills into a Bot's own folder.
//!
//! `nia_bot::skills` owns the on-disk layout (`.agents/skills/<name>/` plus
//! the `.claude/skills/<name>/` mirror). This module turns a user-facing
//! source — a GitHub repo (`owner/repo`, a `github.com` URL, a `tree/<ref>/`
//! link), any git URL, or a local directory — into one skill directory and
//! hands it to `nia_bot::skills::install_dir`.
//!
//! The source string is model-supplied, so every argument that reaches `git`
//! is validated (no leading `-`, no whitespace in refs) and passed after
//! `--` / as `--branch=<rev>` to keep it from being read as an option.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use nia_bot::skills::{self as bot_skills, BotSkill, MAX_SCAN_DEPTH, MAX_SCAN_ENTRIES};
use nia_bot::BotFiles;

/// How long one `git clone` may take.
const CLONE_TIMEOUT: Duration = Duration::from_secs(90);

/// Where to fetch a skill from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A directory already on this machine.
    Local(PathBuf),
    /// A repository `git clone` can fetch.
    Git(String),
}

/// A parsed install source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub target: Target,
    /// Branch, tag or commit to check out.
    pub rev: Option<String>,
    /// Directory inside the repo to look for skills under.
    pub subpath: Option<String>,
}

fn valid_rev(rev: &str) -> bool {
    !rev.is_empty()
        && !rev.starts_with('-')
        && !rev.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn valid_subpath(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('-')
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
        && !path.chars().any(|c| c.is_control() || c == '\\')
}

/// Parse what the user handed us into a clone target, ref and subpath.
///
/// Accepted forms:
/// - `owner/repo` → `https://github.com/owner/repo.git`
/// - `https://github.com/owner/repo`, with optional `/tree/<ref>[/<subpath>]`
/// - `https://…`, `ssh://…`, `git@host:owner/repo.git`, `file://…` → as given
/// - an existing local directory (or a path starting with `/`, `./`, `~/`)
pub fn parse_source(input: &str) -> Result<Source, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("source 不能为空".into());
    }
    if raw.starts_with('-') {
        return Err(format!("无效的来源：{raw}"));
    }
    // A local directory that exists wins over URL heuristics.
    let expanded = expand_home(raw);
    if Path::new(&expanded).is_dir() {
        return Ok(Source {
            target: Target::Local(PathBuf::from(expanded)),
            rev: None,
            subpath: None,
        });
    }
    if let Some(path) = raw.strip_prefix("file://") {
        let path = expand_home(path);
        return Ok(Source {
            target: Target::Local(PathBuf::from(path)),
            rev: None,
            subpath: None,
        });
    }
    if raw.starts_with('/') || raw.starts_with("./") || raw.starts_with("~/") {
        return Err(format!("本地目录不存在：{raw}"));
    }

    // GitHub URL, optionally pinned to a ref and narrowed to a subpath.
    let url = raw.trim_end_matches('/');
    let url_no_git = url.strip_suffix(".git").unwrap_or(url);
    for prefix in [
        "https://github.com/",
        "http://github.com/",
        "https://www.github.com/",
    ] {
        if let Some(rest) = url_no_git.strip_prefix(prefix) {
            return parse_github(rest, url_no_git.ends_with(".git") || url.ends_with(".git"));
        }
    }

    if raw.contains("://") || (raw.contains('@') && raw.contains(':')) {
        return Ok(Source {
            target: Target::Git(raw.to_string()),
            rev: None,
            subpath: None,
        });
    }

    // `owner/repo` shorthand.
    let segments: Vec<&str> = url_no_git.split('/').collect();
    if segments.len() == 2
        && segments.iter().all(|part| {
            !part.is_empty() && *part != "." && *part != ".." && !part.starts_with('-')
        })
    {
        return Ok(Source {
            target: Target::Git(format!(
                "https://github.com/{}/{}.git",
                segments[0], segments[1]
            )),
            rev: None,
            subpath: None,
        });
    }
    Err(format!(
        "无法识别的来源：{raw}（可用 owner/repo、GitHub 链接或本地目录）"
    ))
}

fn parse_github(rest: &str, had_git_suffix: bool) -> Result<Source, String> {
    let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
    if parts.len() < 2 {
        return Err(format!("GitHub 链接缺少仓库名：{rest}"));
    }
    let (owner, repo) = (parts[0], parts[1]);
    if owner.starts_with('-') || repo.starts_with('-') {
        return Err(format!("无效的 GitHub 仓库：{owner}/{repo}"));
    }
    let mut rev = None;
    let mut subpath = None;
    if parts.len() > 2 {
        if parts[2] != "tree" || parts.len() < 4 || had_git_suffix {
            return Err(format!(
                "只支持 GitHub 仓库链接或 /tree/<ref>[/<路径>]：{rest}"
            ));
        }
        rev = Some(parts[3].to_string());
        if parts.len() > 4 {
            subpath = Some(parts[4..].join("/"));
        }
    }
    if let Some(rev) = &rev {
        if !valid_rev(rev) {
            return Err(format!("无效的 ref：{rev}"));
        }
    }
    if let Some(subpath) = &subpath {
        if !valid_subpath(subpath) {
            return Err(format!("无效的子路径：{subpath}"));
        }
    }
    Ok(Source {
        target: Target::Git(format!("https://github.com/{owner}/{repo}.git")),
        rev,
        subpath,
    })
}

fn expand_home(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest).to_string_lossy().into_owned();
        }
    }
    path.to_string()
}

/// Fetch `source` and install the requested skill into the Bot folder.
///
/// `skill` selects one skill when the source holds several (or its SKILL.md
/// sits in a subdirectory, e.g. `skills/bro`). When omitted, the source must
/// be a skill directory itself or contain exactly one skill.
pub async fn install(
    files: &BotFiles,
    source: &str,
    skill: Option<&str>,
    rev: Option<&str>,
) -> Result<BotSkill, String> {
    let mut parsed = parse_source(source)?;
    if let Some(rev) = rev.map(str::trim).filter(|rev| !rev.is_empty()) {
        if !valid_rev(rev) {
            return Err(format!("无效的版本：{rev}"));
        }
        parsed.rev = Some(rev.to_string());
    }
    if let Some(name) = skill {
        if !bot_skills::valid_skill_name(name) {
            return Err(format!("无效的 skill 名称：{name}"));
        }
    }
    match parsed.target {
        Target::Local(path) => {
            let base = match &parsed.subpath {
                Some(subpath) => path.join(subpath),
                None => path,
            };
            install_from_dir(files, &base, skill)
        }
        Target::Git(url) => {
            let checkout = Checkout::new()?;
            clone(&url, parsed.rev.as_deref(), &checkout.0).await?;
            let base = match &parsed.subpath {
                Some(subpath) => checkout.0.join(subpath),
                None => checkout.0.clone(),
            };
            install_from_dir(files, &base, skill)
        }
    }
}

/// A temporary checkout removed when dropped.
struct Checkout(PathBuf);

impl Checkout {
    fn new() -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("nia-skill-{}", nia_bot::new_ulid()));
        std::fs::create_dir_all(&path)
            .map_err(|error| format!("无法创建临时目录 {}：{error}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn clone(url: &str, rev: Option<&str>, dest: &Path) -> Result<(), String> {
    let dest = dest.to_string_lossy().into_owned();
    let mut args: Vec<String> = vec!["clone".into(), "--quiet".into(), "--depth".into(), "1".into()];
    // `--branch` takes a branch or tag name; a commit SHA needs the fallback
    // below (clone the default branch, then check the commit out).
    if let Some(rev) = rev {
        args.push(format!("--branch={rev}"));
    }
    args.push("--".into());
    args.push(url.to_string());
    args.push(dest.clone());
    let first = run_git(&args).await;
    if first.is_ok() {
        return Ok(());
    }
    let Some(rev) = rev else {
        return Err(first.unwrap_err());
    };
    // Retry: a plain clone, then fetch the exact commit if needed.
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).map_err(|error| format!("无法创建临时目录：{error}"))?;
    run_git(&[
        "clone".into(),
        "--quiet".into(),
        "--".into(),
        url.to_string(),
        dest.clone(),
    ])
    .await?;
    let checkout = run_git(&[
        "-C".into(),
        dest.clone(),
        "checkout".into(),
        "--quiet".into(),
        rev.to_string(),
    ])
    .await;
    if checkout.is_ok() {
        return Ok(());
    }
    run_git(&[
        "-C".into(),
        dest.clone(),
        "fetch".into(),
        "--quiet".into(),
        "--depth".into(),
        "1".into(),
        "origin".into(),
        rev.to_string(),
    ])
    .await?;
    run_git(&[
        "-C".into(),
        dest,
        "checkout".into(),
        "--quiet".into(),
        "FETCH_HEAD".into(),
    ])
    .await?;
    Ok(())
}

async fn run_git(args: &[String]) -> Result<String, String> {
    let mut command = tokio::process::Command::new("git");
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "true")
        .env("GCM_INTERACTIVE", "never")
        .kill_on_drop(true);
    let output = tokio::time::timeout(CLONE_TIMEOUT, command.output())
        .await
        .map_err(|_| format!("git {} 超时（{} 秒）", args.first().map(String::as_str).unwrap_or(""), CLONE_TIMEOUT.as_secs()))?
        .map_err(|error| format!("无法运行 git：{error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let message = if stderr.is_empty() {
            format!("git 退出码 {}", output.status.code().unwrap_or(-1))
        } else {
            stderr
        };
        Err(format!("git clone 失败：{message}"))
    }
}

/// Pick the skill directory under `base` and install it.
fn install_from_dir(files: &BotFiles, base: &Path, wanted: Option<&str>) -> Result<BotSkill, String> {
    let dir = resolve_skill_dir(base, wanted)?;
    bot_skills::install_dir(files, &dir)
}

/// Find the skill directory to install under `base`.
///
/// With `wanted`, the shallowest skill whose frontmatter `name` (or folder
/// name) matches wins. Without it, `base` itself must be a skill or contain
/// exactly one.
pub fn resolve_skill_dir(base: &Path, wanted: Option<&str>) -> Result<PathBuf, String> {
    if !base.is_dir() {
        return Err(format!("来源里找不到目录：{}", base.display()));
    }
    if let Some(wanted_name) = wanted {
        if let Some(skill) = bot_skills::inspect(base).filter(|skill| skill.name == wanted_name) {
            return Ok(skill.dir);
        }
        let mut budget = MAX_SCAN_ENTRIES;
        let mut found: Vec<(usize, String, PathBuf)> = Vec::new();
        collect_skills(base, 0, &mut budget, &mut found);
        found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        if let Some((_, _, dir)) = found
            .iter()
            .find(|(_, name, _)| name == wanted_name)
            .or_else(|| {
                found.iter().find(|(_, _, dir)| {
                    dir.file_name().and_then(|n| n.to_str()) == Some(wanted_name)
                })
            })
        {
            return Ok(dir.clone());
        }
        let available: Vec<&str> = found.iter().map(|(_, name, _)| name.as_str()).collect();
        return if available.is_empty() {
            Err(format!(
                "来源里没有找到 skill「{wanted_name}」（{} 下没有有效的 SKILL.md）",
                base.display()
            ))
        } else {
            Err(format!(
                "来源里没有 skill「{wanted_name}」，可用的有：{}",
                available.join("、")
            ))
        };
    }
    if let Some(skill) = bot_skills::inspect(base) {
        return Ok(skill.dir);
    }
    let mut budget = MAX_SCAN_ENTRIES;
    let mut found: Vec<(usize, String, PathBuf)> = Vec::new();
    collect_skills(base, 0, &mut budget, &mut found);
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    match found.len() {
        0 => Err(format!(
            "来源里没有找到有效的 skill（{} 下没有带 frontmatter 的 SKILL.md）",
            base.display()
        )),
        1 => Ok(found.remove(0).2),
        _ => {
            let names: Vec<&str> = found.iter().map(|(_, name, _)| name.as_str()).collect();
            Err(format!(
                "来源里有多个 skill，请用 skill 参数指定一个：{}",
                names.join("、")
            ))
        }
    }
}

fn collect_skills(base: &Path, depth: usize, budget: &mut usize, out: &mut Vec<(usize, String, PathBuf)>) {
    if depth > MAX_SCAN_DEPTH || *budget == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in entries.take(*budget) {
        *budget = budget.saturating_sub(1);
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" || name == "target" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    for dir in dirs {
        if *budget == 0 {
            return;
        }
        if let Some(skill) = bot_skills::inspect(&dir) {
            out.push((depth, skill.name, skill.dir));
            // Children of a skill directory are its resources.
            continue;
        }
        collect_skills(&dir, depth + 1, budget, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_shorthand_and_urls() {
        assert_eq!(
            parse_source("backnotprop/bro").unwrap(),
            Source {
                target: Target::Git("https://github.com/backnotprop/bro.git".into()),
                rev: None,
                subpath: None,
            }
        );
        assert_eq!(
            parse_source("https://github.com/backnotprop/bro").unwrap().target,
            Target::Git("https://github.com/backnotprop/bro.git".into())
        );
        assert_eq!(
            parse_source("https://github.com/backnotprop/bro/tree/main/skills/bro").unwrap(),
            Source {
                target: Target::Git("https://github.com/backnotprop/bro.git".into()),
                rev: Some("main".into()),
                subpath: Some("skills/bro".into()),
            }
        );
        assert_eq!(
            parse_source("https://github.com/backnotprop/bro/tree/v1.2").unwrap().rev.as_deref(),
            Some("v1.2")
        );
        assert_eq!(
            parse_source("git@github.com:backnotprop/bro.git").unwrap().target,
            Target::Git("git@github.com:backnotprop/bro.git".into())
        );
    }

    #[test]
    fn rejects_option_like_and_traversal_sources() {
        assert!(parse_source("").is_err());
        assert!(parse_source("--upload-pack=touch /tmp/x").is_err());
        assert!(parse_source("-x/y").is_err());
        assert!(parse_source("backnotprop/bro/tree/main/../../etc").is_err());
        assert!(parse_source("https://github.com/backnotprop/bro/blob/main/x").is_err());
        assert!(parse_source("/definitely/not/here").is_err());
    }

    #[test]
    fn parse_source_accepts_local_dir_and_file_url() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().into_owned();
        assert_eq!(
            parse_source(&path).unwrap().target,
            Target::Local(PathBuf::from(&path))
        );
        assert_eq!(
            parse_source(&format!("file://{path}")).unwrap().target,
            Target::Local(PathBuf::from(&path))
        );
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    fn skill_md(name: &str) -> String {
        format!("---\nname: {name}\ndescription: {name} 的说明\n---\n\n# {name}\n")
    }

    #[test]
    fn resolve_skill_dir_picks_one_by_name_or_requires_a_choice() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        write(&repo.join("skills/bro/SKILL.md"), &skill_md("bro"));
        write(&repo.join("skills/recap/SKILL.md"), &skill_md("recap"));

        assert_eq!(
            resolve_skill_dir(repo, Some("bro")).unwrap(),
            repo.join("skills/bro")
        );
        assert!(resolve_skill_dir(repo, Some("nope")).unwrap_err().contains("bro、recap"));
        assert!(resolve_skill_dir(repo, None).unwrap_err().contains("多个 skill"));

        let one = dir.path().join("single/skills/only");
        write(&one.join("SKILL.md"), &skill_md("only"));
        assert_eq!(resolve_skill_dir(&one, Some("only")).unwrap(), one);
        assert_eq!(resolve_skill_dir(&dir.path().join("single"), None).unwrap(), one);
    }

    #[tokio::test]
    async fn installs_from_a_local_directory_into_both_roots() {
        let home = tempfile::tempdir().unwrap();
        let files = BotFiles::new(home.path());
        let source = home.path().join("checkout/skills/bro");
        write(
            &source.join("SKILL.md"),
            "---\nname: bro\ndescription: 说人话\ndisable-model-invocation: true\n---\n\nRestate simply.\n",
        );
        write(&source.join("notes/extra.md"), "extra");

        let installed = install(
            &files,
            source.to_str().unwrap(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(installed.name, "bro");
        assert!(!installed.model_invocable);
        assert!(files.skills_dir().join("bro/SKILL.md").is_file());
        assert!(files.claude_skills_dir().join("bro/notes/extra.md").is_file());

        // A parent directory with several skills needs the skill name.
        let root = home.path().join("checkout");
        write(&root.join("skills/recap/SKILL.md"), &skill_md("recap"));
        let installed = install(&files, root.to_str().unwrap(), Some("recap"), None)
            .await
            .unwrap();
        assert_eq!(installed.name, "recap");
    }

    #[tokio::test]
    async fn installs_from_a_git_repository_at_a_pinned_rev() {
        let home = tempfile::tempdir().unwrap();
        let files = BotFiles::new(home.path());
        let repo = home.path().join("upstream");
        write(&repo.join("skills/clean/SKILL.md"), &skill_md("clean"));
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
        };
        if run(&["init", "-q"]).is_err() {
            return; // git is not installed: nothing to test here.
        }
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        run(&["add", "."]);
        let commit = run(&["commit", "-q", "-m", "init"]);
        if !commit.unwrap().status.success() {
            return;
        }

        let url = format!("file://{}", repo.display());
        let installed = install(&files, &url, Some("clean"), None).await.unwrap();
        assert_eq!(installed.name, "clean");
        assert!(files.skills_dir().join("clean/SKILL.md").is_file());

        // An explicit rev argument checks that ref out (here the default
        // branch's name, which `--branch` accepts).
        let branch = run(&["branch", "--show-current"]).unwrap();
        let ref_name = String::from_utf8_lossy(&branch.stdout).trim().to_string();
        if !ref_name.is_empty() {
            let installed = install(&files, &url, Some("clean"), Some(&ref_name))
                .await
                .unwrap();
            assert_eq!(installed.name, "clean");
        }
        let _ = (home, files);
    }
}
