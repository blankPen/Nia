//! Scanning this host's coding-agent session logs for project directories —
//! the "Scan local projects" flow (Settings → Projects, and setup).
//!
//! The agents keep no portable project list, but every session remembers the
//! folder it ran in:
//!
//! - Claude Code: `~/.claude/projects/<encoded cwd>/<session>.jsonl`, whose
//!   folder name can't be decoded reliably; the session's records carry the
//!   real `cwd`.
//! - Codex: `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`, whose first
//!   record's `payload.cwd` (with its timestamp) is the folder.
//! - OpenCode: `~/.local/share/opencode/opencode.db` (or, on older
//!   installs, `storage/…` JSON), whose sessions and projects carry a
//!   `directory` / `worktree`.
//!
//! Two rules converge the hits: a worktree is not a project of its own (its
//! `.git` file points back at `<main>/.git/worktrees/<name>`, so it folds
//! into the main repository), and temporary folders are never projects.
//! Only git repositories survive; duplicates are merged by real path, and the
//! newest session is each candidate's `lastActiveAt`.
//!
//! The walk runs off the async runtime (a dead mount under home must not
//! block anything else) and has a wall-clock ceiling in [`scan`].

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use nia_proto::{ProjectScanResult, ScannedProject};
use rusqlite::OpenFlags;

use crate::EngineError;
use crate::repos::home_dir;

/// How much of a session file is read to find its working folder.
const HEAD_BYTES: usize = 64 * 1024;
/// How many of a Claude project's newest sessions are tried for a `cwd`.
const CLAUDE_FILES_PER_PROJECT: usize = 3;
/// How deep Codex's date folders are walked (`sessions/YYYY/MM/DD`).
const CODEX_WALK_DEPTH: usize = 6;
/// Candidates returned at most; older ones would drown the list.
const MAX_PROJECTS: usize = 200;
/// How long a scan may take before the caller gets it as timed out.
const SCAN_TIMEOUT: Duration = Duration::from_secs(15);

/// The session-log roots a scan looks in, named separately so tests can
/// point them at a fixture instead of the real home.
#[derive(Debug, Clone)]
pub struct ScanRoots {
    pub claude_projects: PathBuf,
    pub codex_home: PathBuf,
    pub opencode_data: PathBuf,
    pub temp_roots: Vec<PathBuf>,
}

impl ScanRoots {
    /// The real roots, honouring each agent's own environment override.
    pub fn from_env() -> Self {
        let home = home_dir();
        let env_path = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        let mut temp_roots: Vec<PathBuf> = [
            "/tmp",
            "/private/tmp",
            "/var/folders",
            "/private/var/folders",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();
        let system_temp = std::env::temp_dir();
        if !temp_roots.contains(&system_temp) {
            temp_roots.push(system_temp);
        }
        Self {
            claude_projects: env_path("CLAUDE_CONFIG_DIR")
                .unwrap_or_else(|| home.join(".claude"))
                .join("projects"),
            codex_home: env_path("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            opencode_data: env_path("XDG_DATA_HOME")
                .unwrap_or_else(|| home.join(".local").join("share"))
                .join("opencode"),
            temp_roots,
        }
    }
}

/// Scan this host's logs, in a thread of its own under a wall-clock ceiling.
pub async fn scan() -> Result<ProjectScanResult, EngineError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("project-scan".into())
        .spawn(move || {
            let _ = tx.send(scan_blocking(&ScanRoots::from_env()));
        })
        .map_err(|error| EngineError::Other(format!("project scan failed: {error}")))?;
    match tokio::time::timeout(SCAN_TIMEOUT, rx).await {
        Ok(Ok(result)) => Ok(result),
        // A scan that panicked still yields an empty list, not an outage.
        Ok(Err(_)) => Ok(ProjectScanResult::default()),
        Err(_) => Err(EngineError::Other("project scan timed out".into())),
    }
}

/// A source hit: a folder a session ran in, and when.
#[derive(Debug, Clone)]
struct Hit {
    path: String,
    /// Unix epoch millis.
    at: u64,
}

/// One merged candidate, before it is made a [`ScannedProject`].
struct Candidate {
    path: PathBuf,
    at: u64,
    sources: HashSet<&'static str>,
}

/// The synchronous scan, at explicit roots (the testable core).
pub fn scan_blocking(roots: &ScanRoots) -> ProjectScanResult {
    let mut collected: Vec<(&'static str, Vec<Hit>)> = Vec::new();
    collected.push(("claude", scan_claude(&roots.claude_projects)));
    collected.push(("codex", scan_codex(&roots.codex_home)));
    collected.push(("opencode", scan_opencode(&roots.opencode_data)));

    let mut merged: HashMap<PathBuf, Candidate> = HashMap::new();
    for (source, hits) in collected {
        for hit in hits {
            let root = resolve_project_root(Path::new(&hit.path));
            if is_temporary(&root, &roots.temp_roots) || !is_git_repo(&root) {
                continue;
            }
            let key = canonical(&root);
            match merged.get_mut(&key) {
                Some(found) => {
                    found.at = found.at.max(hit.at);
                    found.sources.insert(source);
                }
                None => {
                    merged.insert(
                        key.clone(),
                        Candidate {
                            path: root,
                            at: hit.at,
                            sources: HashSet::from([source]),
                        },
                    );
                }
            }
        }
    }

    let mut candidates: Vec<Candidate> = merged.into_values().collect();
    candidates.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.path.cmp(&b.path)));
    let truncated = candidates.len() > MAX_PROJECTS;
    candidates.truncate(MAX_PROJECTS);

    ProjectScanResult {
        projects: candidates
            .into_iter()
            .map(|found| {
                let name = found
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| found.path.to_string_lossy().into_owned());
                ScannedProject {
                    path: found.path.to_string_lossy().into_owned(),
                    name,
                    sources: ordered_sources(&found.sources),
                    last_active_at: rfc3339(found.at),
                }
            })
            .collect(),
        truncated,
    }
}

/// Sources in a stable, useful order rather than a hash set's.
fn ordered_sources(sources: &HashSet<&'static str>) -> Vec<String> {
    ["claude", "codex", "opencode"]
        .into_iter()
        .filter(|source| sources.contains(source))
        .map(str::to_owned)
        .collect()
}

// ── Claude Code ─────────────────────────────────────────────────────────────

fn scan_claude(root: &Path) -> Vec<Hit> {
    let mut hits = Vec::new();
    for entry in read_dir(root) {
        if !is_dir(&entry) {
            continue;
        }
        let dir = entry.path();
        let mut files: Vec<(PathBuf, u64)> = read_dir(&dir)
            .into_iter()
            .filter(|file| is_file(file) && file.file_name().to_string_lossy().ends_with(".jsonl"))
            .filter_map(|file| {
                let path = file.path();
                let at = modified_millis(&path)?;
                Some((path, at))
            })
            .collect();
        if files.is_empty() {
            continue;
        }
        files.sort_by(|a, b| b.1.cmp(&a.1));

        let mut cwd = None;
        let mut at = 0;
        for (file, file_at) in files.iter().take(CLAUDE_FILES_PER_PROJECT) {
            if let Some(found) = read_cwd_from_session(file) {
                cwd = Some(found);
                at = *file_at;
                break;
            }
        }
        if cwd.is_none() {
            // The encoded folder name is only a guess (any `-` may have been
            // a separator, a dot or a space); use it when it names a folder.
            if let Some(guess) = decode_claude_slug(&entry.file_name().to_string_lossy()) {
                if guess.is_dir() {
                    cwd = Some(guess.to_string_lossy().into_owned());
                    at = files[0].1;
                }
            }
        }
        if let Some(path) = cwd {
            hits.push(Hit { path, at });
        }
    }
    hits
}

/// The first record in a Claude session file that carries an absolute `cwd`.
fn read_cwd_from_session(file: &Path) -> Option<String> {
    let head = read_head(file);
    for line in head.lines() {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if let Some(cwd) = record.get("cwd").and_then(serde_json::Value::as_str)
            && Path::new(cwd).is_absolute()
        {
            return Some(cwd.to_owned());
        }
    }
    None
}

/// Claude's project folder names replace non-alphanumeric characters with
/// `-`; decoding is a fallback only, and only names a real folder.
fn decode_claude_slug(slug: &str) -> Option<PathBuf> {
    let path = slug.replace('-', "/");
    let path = PathBuf::from(path);
    path.is_absolute().then_some(path)
}

// ── Codex ──────────────────────────────────────────────────────────────────

fn scan_codex(codex_home: &Path) -> Vec<Hit> {
    let mut files = Vec::new();
    walk_session_files(&codex_home.join("sessions"), CODEX_WALK_DEPTH, &mut files);
    let mut hits = Vec::new();
    for file in files {
        let head = read_head(&file);
        let Some(first) = head.lines().next() else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<serde_json::Value>(first) else {
            continue;
        };
        let payload = record.get("payload").unwrap_or(&record);
        let Some(cwd) = payload
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .filter(|cwd| Path::new(cwd).is_absolute())
        else {
            continue;
        };
        let stamped = payload
            .get("timestamp")
            .and_then(serde_json::Value::as_str)
            .and_then(|stamp| chrono::DateTime::parse_from_rfc3339(stamp).ok())
            .and_then(|stamp| u64::try_from(stamp.timestamp_millis()).ok())
            .unwrap_or(0);
        let at = modified_millis(&file).unwrap_or(0).max(stamped);
        hits.push(Hit {
            path: cwd.to_owned(),
            at,
        });
    }
    hits
}

fn walk_session_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    for entry in read_dir(dir) {
        let path = entry.path();
        if is_dir(&entry) {
            walk_session_files(&path, depth - 1, out);
        } else if is_file(&entry) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("rollout-") && name.ends_with(".jsonl") {
                out.push(path);
            }
        }
    }
}

// ── OpenCode ───────────────────────────────────────────────────────────────

fn scan_opencode(data: &Path) -> Vec<Hit> {
    let database = data.join("opencode.db");
    if database.is_file() {
        if let Some(hits) = scan_opencode_db(&database) {
            return hits;
        }
        // A database that can't be read (locked, or a schema we don't know)
        // falls through to the older storage files.
    }
    scan_opencode_storage(data)
}

fn scan_opencode_db(path: &Path) -> Option<Vec<Hit>> {
    let db = rusqlite::Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let _ = db.busy_timeout(Duration::from_millis(500));
    let mut hits = Vec::new();
    let mut any = false;
    let queries = [
        "select directory as dir, max(time_updated) as at from session \
         where directory is not null and directory != '' group by directory",
        "select worktree as dir, max(time_updated) as at from project \
         where worktree is not null and worktree != '' and worktree != '/' group by worktree",
    ];
    for query in queries {
        let Ok(mut statement) = db.prepare(query) else {
            continue;
        };
        let Ok(rows) = statement.query_map([], |row| {
            let dir: String = row.get(0)?;
            let at: Option<i64> = row.get(1)?;
            Ok((dir, at.unwrap_or(0)))
        }) else {
            continue;
        };
        for row in rows.flatten() {
            any = true;
            hits.push(Hit {
                path: row.0,
                at: u64::try_from(row.1).unwrap_or(0),
            });
        }
    }
    any.then_some(hits)
}

fn scan_opencode_storage(data: &Path) -> Vec<Hit> {
    let mut hits = Vec::new();
    // Projects: each file's `worktree`, updated at `time.updated`.
    for entry in read_dir(&data.join("storage").join("project")) {
        if !is_file(&entry) || !entry.file_name().to_string_lossy().ends_with(".json") {
            continue;
        }
        let Some(record) = read_json_file(&entry.path()) else {
            continue;
        };
        if let Some(worktree) = record.get("worktree").and_then(serde_json::Value::as_str) {
            hits.push(Hit {
                path: worktree.to_owned(),
                at: record_millis(&record),
            });
        }
    }
    // Sessions: each one's `directory`.
    for project_dir in read_dir(&data.join("storage").join("session")) {
        if !is_dir(&project_dir) {
            continue;
        }
        for entry in read_dir(&project_dir.path()) {
            if !is_file(&entry) || !entry.file_name().to_string_lossy().ends_with(".json") {
                continue;
            }
            let Some(record) = read_json_file(&entry.path()) else {
                continue;
            };
            if let Some(directory) = record.get("directory").and_then(serde_json::Value::as_str) {
                hits.push(Hit {
                    path: directory.to_owned(),
                    at: record_millis(&record),
                });
            }
        }
    }
    hits
}

fn record_millis(record: &serde_json::Value) -> u64 {
    record
        .get("time")
        .and_then(|time| time.get("updated"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

// ── Paths ──────────────────────────────────────────────────────────────────

/// A worktree's `.git` is a file pointing at `<main>/.git/worktrees/<name>`;
/// its hits belong to the main repository. A normal checkout (`.git` a
/// directory) is its own root.
fn resolve_project_root(path: &Path) -> PathBuf {
    let dot_git = path.join(".git");
    let Ok(meta) = fs::metadata(&dot_git) else {
        return path.to_path_buf();
    };
    if meta.is_dir() {
        return path.to_path_buf();
    }
    if !meta.is_file() {
        return path.to_path_buf();
    }
    read_gitdir(&dot_git)
        .and_then(|gitdir| main_repo_of(&gitdir))
        .unwrap_or_else(|| path.to_path_buf())
}

fn read_gitdir(dot_git: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dot_git).ok()?;
    let target = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:"))?
        .trim();
    if target.is_empty() {
        return None;
    }
    let path = PathBuf::from(target);
    Some(if path.is_absolute() {
        path
    } else {
        dot_git.parent()?.join(path)
    })
}

/// `<main>/.git/worktrees/<name>` → `<main>`.
fn main_repo_of(gitdir: &Path) -> Option<PathBuf> {
    let components: Vec<_> = gitdir.components().collect();
    components.windows(2).enumerate().find_map(|(index, pair)| {
        if pair[0].as_os_str() == ".git" && pair[1].as_os_str() == "worktrees" {
            let mut main = PathBuf::new();
            for component in &components[..index] {
                main.push(component.as_os_str());
            }
            (!main.as_os_str().is_empty()).then_some(main)
        } else {
            None
        }
    })
}

/// A repository is a folder whose `.git` is a directory (a worktree's file
/// has already been folded into its main repository by this point).
fn is_git_repo(path: &Path) -> bool {
    fs::metadata(path.join(".git")).is_ok_and(|meta| meta.is_dir())
}

fn is_temporary(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

/// The same folder can be spelled with symlinks or a trailing slash; the
/// real path is the dedupe key (and survives a spelling the filesystem
/// doesn't resolve, as long as it names something).
fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn rfc3339(millis: u64) -> String {
    let seconds = i64::try_from(millis / 1000).unwrap_or(0);
    chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, ((millis % 1000) * 1_000_000) as u32)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ── Files ──────────────────────────────────────────────────────────────────

fn read_dir(dir: &Path) -> Vec<fs::DirEntry> {
    fs::read_dir(dir)
        .map(|entries| entries.flatten().collect())
        .unwrap_or_default()
}

fn is_dir(entry: &fs::DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_dir())
}

fn is_file(entry: &fs::DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_file())
}

fn read_head(file: &Path) -> String {
    let Ok(mut handle) = fs::File::open(file) else {
        return String::new();
    };
    let mut buffer = vec![0; HEAD_BYTES];
    match handle.read(&mut buffer) {
        Ok(read) => {
            buffer.truncate(read);
            String::from_utf8_lossy(&buffer).into_owned()
        }
        Err(_) => String::new(),
    }
}

fn read_json_file(file: &Path) -> Option<serde_json::Value> {
    let head = read_head(file);
    serde_json::from_str(&head).ok()
}

fn modified_millis(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                root: tempfile::tempdir().unwrap(),
            }
        }

        fn path(&self, relative: &str) -> PathBuf {
            self.root.path().join(relative)
        }

        fn roots(&self) -> ScanRoots {
            ScanRoots {
                claude_projects: self.path("claude/projects"),
                codex_home: self.path("codex"),
                opencode_data: self.path("opencode"),
                temp_roots: vec![self.path("tmp")],
            }
        }

        fn repo(&self, relative: &str) -> PathBuf {
            let path = self.path(relative);
            fs::create_dir_all(path.join(".git")).unwrap();
            path
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// A path as a JSON string. A Windows path's backslashes are escapes in
    /// JSON, so a path written in by hand makes a file no parser can read —
    /// and the scan then finds nothing, for a reason that has nothing to do
    /// with what the test is about.
    fn json_path(path: &Path) -> String {
        serde_json::Value::String(path.to_string_lossy().into_owned()).to_string()
    }

    #[test]
    fn claude_sessions_name_their_repositories_and_worktrees_fold_in() {
        let fixture = Fixture::new();
        let repo = fixture.repo("work/app");
        write(
            &fixture.path("claude/projects/-work-app/session.jsonl"),
            &format!(r#"{{"cwd":{}}}"#, json_path(&repo)),
        );
        // A linked worktree's `.git` is a file pointing at the main repo.
        let worktree = fixture.path("work/app-feature");
        fs::create_dir_all(&worktree).unwrap();
        write(
            &worktree.join(".git"),
            &format!("gitdir: {}/.git/worktrees/feature\n", repo.display()),
        );
        write(
            &fixture.path("claude/projects/-work-app-feature/session.jsonl"),
            &format!(r#"{{"cwd":{}}}"#, json_path(&worktree)),
        );

        let result = scan_blocking(&fixture.roots());
        assert_eq!(result.projects.len(), 1);
        assert_eq!(result.projects[0].path, repo.to_string_lossy());
        assert_eq!(result.projects[0].name, "app");
        assert_eq!(result.projects[0].sources, ["claude"]);
    }

    #[test]
    fn codex_sessions_are_read_from_their_first_record() {
        let fixture = Fixture::new();
        let repo = fixture.repo("work/tool");
        write(
            &fixture.path("codex/sessions/2026/12/04/rollout-abc.jsonl"),
            &format!(
                r#"{{"timestamp":"2026-12-04T10:00:00Z","payload":{{"cwd":{}}}}}"#,
                json_path(&repo)
            ),
        );

        let result = scan_blocking(&fixture.roots());
        assert_eq!(result.projects.len(), 1);
        assert_eq!(result.projects[0].path, repo.to_string_lossy());
        assert_eq!(result.projects[0].sources, ["codex"]);
    }

    #[test]
    fn non_repositories_and_temporary_folders_are_dropped() {
        let fixture = Fixture::new();
        let plain = fixture.path("work/plain");
        fs::create_dir_all(&plain).unwrap();
        write(
            &fixture.path("claude/projects/plain/session.jsonl"),
            &format!(r#"{{"cwd":{}}}"#, json_path(&plain)),
        );
        let temp = fixture.repo("tmp/scratch");
        write(
            &fixture.path("claude/projects/scratch/session.jsonl"),
            &format!(r#"{{"cwd":{}}}"#, json_path(&temp)),
        );

        let result = scan_blocking(&fixture.roots());
        assert!(result.projects.is_empty());
    }

    #[test]
    fn the_same_repository_from_two_agents_merges_into_one_candidate() {
        let fixture = Fixture::new();
        let repo = fixture.repo("work/shared");
        write(
            &fixture.path("claude/projects/shared/session.jsonl"),
            &format!(r#"{{"cwd":{}}}"#, json_path(&repo)),
        );
        write(
            &fixture.path("codex/sessions/2026/12/04/rollout-x.jsonl"),
            &format!(
                r#"{{"timestamp":"2026-12-04T10:00:00Z","payload":{{"cwd":{}}}}}"#,
                json_path(&repo)
            ),
        );

        let result = scan_blocking(&fixture.roots());
        assert_eq!(result.projects.len(), 1);
        assert_eq!(result.projects[0].sources, ["claude", "codex"]);
    }

    #[test]
    fn opencode_storage_is_read_when_there_is_no_database() {
        let fixture = Fixture::new();
        let repo = fixture.repo("work/opencode");
        write(
            &fixture.path("opencode/storage/project/p1.json"),
            &format!(
                r#"{{"worktree":{},"time":{{"updated":1764838800000}}}}"#,
                json_path(&repo)
            ),
        );

        let result = scan_blocking(&fixture.roots());
        assert_eq!(result.projects.len(), 1);
        assert_eq!(result.projects[0].sources, ["opencode"]);
        assert_eq!(
            result.projects[0].last_active_at,
            "2025-12-04T09:00:00.000Z"
        );
    }

    #[test]
    fn worktree_gitdir_is_found_at_any_depth() {
        let main = PathBuf::from("/Users/me/code/app");
        let gitdir = main.join(".git/worktrees/feature");
        assert_eq!(main_repo_of(&gitdir), Some(main));
        assert_eq!(main_repo_of(Path::new("/elsewhere")), None);
    }
}
