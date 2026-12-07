//! Composer catalogs: one discovery per agent and workspace, served from
//! memory and disk while a background refresh keeps it current.
//!
//! `/` and `$` used to re-run the provider's discovery on every open — a
//! Claude CLI probe, a Codex app-server, an ACP handshake, an OpenCode server —
//! so the popup's list arrived after that. This keeps the last answer per
//! (harness, workspace): fresh for a short TTL, stale-while-revalidate after
//! it, and across engine restarts from a disk copy. A popup paints the last
//! list at once while the provider is asked again off the visible path.

use std::{
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use nia_proto::{HarnessId, SlashCommand, invocation::Skill};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::task::JoinHandle;

/// The saved catalog's shape. Bumped when its fields change.
const SCHEMA: u32 = 1;
/// How long a catalog answers without asking the provider again.
const TTL: Duration = Duration::from_secs(45);
/// How long a stale catalog waits for its refresh before answering with what
/// it has. The popup already shows that list; this only lets a fast probe land
/// in the same response instead of the next open.
const FRESH_WAIT: Duration = Duration::from_millis(150);

#[derive(Debug, Clone)]
pub struct ComposerCatalog {
    pub commands: Result<Vec<SlashCommand>, String>,
    pub skills: Result<Option<Vec<Skill>>, String>,
}

/// One discovery run: the provider's commands and skills for a workspace.
pub type Discovery = Arc<
    dyn Fn(HarnessId, PathBuf) -> Pin<Box<dyn Future<Output = ComposerCatalog> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone)]
struct Entry {
    fetched: Instant,
    fetched_unix: u64,
    generation: u64,
    commands: Result<Vec<SlashCommand>, String>,
    skills: Result<Option<Vec<Skill>>, String>,
}

impl Entry {
    fn catalog(&self) -> ComposerCatalog {
        ComposerCatalog {
            commands: self.commands.clone(),
            skills: self.skills.clone(),
        }
    }
}

#[derive(Default)]
struct Slot {
    entry: tokio::sync::RwLock<Option<Entry>>,
    gate: tokio::sync::Mutex<()>,
}

pub struct ComposerCatalogs {
    dir: PathBuf,
    discover: Discovery,
    slots: Mutex<HashMap<(HarnessId, PathBuf), Arc<Slot>>>,
    ttl: Duration,
}

impl ComposerCatalogs {
    pub fn new(dir: PathBuf, discover: Discovery) -> Self {
        Self {
            dir,
            discover,
            slots: Mutex::new(HashMap::new()),
            ttl: TTL,
        }
    }

    #[cfg(test)]
    fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// The catalog for `workspace`, asking the provider only when memory and
    /// disk have nothing fresh. A stale entry answers at once (after a short
    /// wait for its refresh), never the other way around.
    pub async fn get(
        &self,
        harness: HarnessId,
        workspace: &Path,
        generation: u64,
        force: bool,
    ) -> ComposerCatalog {
        let slot = self.slot(harness, workspace);
        let requested = Instant::now();

        let cached = {
            let entry = slot.entry.read().await;
            entry.clone()
        };
        if let Some(entry) = cached {
            if force {
                return self.refresh(harness, workspace.to_path_buf(), slot, generation).await;
            }
            if entry.generation == generation
                && requested.saturating_duration_since(entry.fetched) < self.ttl
            {
                return entry.catalog();
            }
            let task =
                self.spawn_refresh(harness, workspace.to_path_buf(), slot.clone(), generation, requested);
            return settle(entry.catalog(), slot, task).await;
        }

        if !force {
            if let Some(entry) = read_disk(&self.dir, harness, workspace, generation) {
                // Both clocks: the saved timestamp catches a copy older than
                // this process's uptime, which `Instant` alone cannot express
                // (it would fall back to "now" and look fresh).
                let fresh = unix_now().saturating_sub(entry.fetched_unix) < self.ttl.as_secs()
                    && requested.saturating_duration_since(entry.fetched) < self.ttl;
                *slot.entry.write().await = Some(entry.clone());
                if fresh {
                    return entry.catalog();
                }
                let task = self.spawn_refresh(
                    harness,
                    workspace.to_path_buf(),
                    slot.clone(),
                    generation,
                    requested,
                );
                return settle(entry.catalog(), slot, task).await;
            }
        }

        self.refresh(harness, workspace.to_path_buf(), slot, generation).await
    }

    fn slot(&self, harness: HarnessId, workspace: &Path) -> Arc<Slot> {
        let key = (harness, workspace.to_path_buf());
        let mut slots = self.slots.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(slot) = slots.get(&key) {
            return slot.clone();
        }
        // Long-lived engines visit many workspaces; drop slots no caller holds
        // once the map is clearly beyond any real set of them.
        if slots.len() > 128 {
            slots.retain(|_, slot| Arc::strong_count(slot) > 1);
        }
        let slot = Arc::new(Slot::default());
        slots.insert(key, slot.clone());
        slot
    }

    fn spawn_refresh(
        &self,
        harness: HarnessId,
        workspace: PathBuf,
        slot: Arc<Slot>,
        generation: u64,
        requested: Instant,
    ) -> JoinHandle<()> {
        let dir = self.dir.clone();
        let discover = self.discover.clone();
        tokio::spawn(async move {
            refresh(dir, discover, harness, workspace, slot, generation, requested).await;
        })
    }

    async fn refresh(
        &self,
        harness: HarnessId,
        workspace: PathBuf,
        slot: Arc<Slot>,
        generation: u64,
    ) -> ComposerCatalog {
        refresh(
            self.dir.clone(),
            self.discover.clone(),
            harness,
            workspace,
            slot,
            generation,
            Instant::now(),
        )
        .await
    }
}

/// Wait for a refresh that is already on its way, but no longer than
/// [`FRESH_WAIT`]: past that, the stale list is the answer (the popup shows
/// it anyway) and the refresh keeps running.
async fn settle(stale: ComposerCatalog, slot: Arc<Slot>, task: JoinHandle<()>) -> ComposerCatalog {
    if tokio::time::timeout(FRESH_WAIT, task).await.is_ok() {
        if let Some(entry) = slot.entry.read().await.clone() {
            return entry.catalog();
        }
    }
    stale
}

async fn refresh(
    dir: PathBuf,
    discover: Discovery,
    harness: HarnessId,
    workspace: PathBuf,
    slot: Arc<Slot>,
    generation: u64,
    requested: Instant,
) -> ComposerCatalog {
    // One run per key at a time: a second open while the first probe is in
    // flight waits here and takes its answer.
    let _gate = slot.gate.lock().await;
    let kept = slot.entry.read().await.clone();
    if let Some(entry) = &kept
        && entry.fetched >= requested
        && entry.generation == generation
    {
        return entry.catalog();
    }
    let catalog = discover(harness, workspace.clone()).await;
    let entry = Entry {
        fetched: Instant::now(),
        fetched_unix: unix_now(),
        generation,
        commands: catalog.commands,
        skills: catalog.skills,
    };
    // A probe that listed neither keeps whatever was there (the last good
    // list, shown meanwhile) and is kept nowhere: the next open asks again,
    // since the agent may be back.
    if entry.commands.is_ok() || entry.skills.is_ok() {
        *slot.entry.write().await = Some(entry.clone());
        // Successful (even partial) answers survive an engine restart.
        if let Err(error) = write_disk(&dir, harness, &workspace, &entry) {
            tracing::debug!(%error, "could not save composer catalog");
        }
        return entry.catalog();
    }
    if let Some(entry) = kept {
        return entry.catalog();
    }
    entry.catalog()
}

#[derive(Serialize, Deserialize)]
struct Saved {
    schema_version: u32,
    fetched_at: u64,
    root: String,
    #[serde(default)]
    commands: Option<Vec<SlashCommand>>,
    #[serde(default)]
    command_error: Option<String>,
    #[serde(default)]
    skills: Option<Vec<Skill>>,
    #[serde(default)]
    skill_error: Option<String>,
    /// `Ok(None)`: the provider lists no skills. `false` without an error is
    /// the same, so an older saved file reads as "lists no skills".
    #[serde(default)]
    skills_listed: bool,
}

fn saved(entry: &Entry, root: &Path) -> Saved {
    Saved {
        schema_version: SCHEMA,
        fetched_at: entry.fetched_unix,
        root: root.to_string_lossy().into_owned(),
        commands: entry.commands.as_ref().ok().cloned(),
        command_error: entry.commands.as_ref().err().cloned(),
        skills: entry.skills.as_ref().ok().cloned().flatten(),
        skill_error: entry.skills.as_ref().err().cloned(),
        skills_listed: entry.skills.is_ok(),
    }
}

fn from_saved(saved: Saved, root: &Path, generation: u64) -> Option<Entry> {
    if saved.schema_version != SCHEMA || saved.root != root.to_string_lossy() {
        return None;
    }
    let commands = match (saved.commands, saved.command_error) {
        (_, Some(error)) => Err(error),
        (Some(commands), None) => Ok(commands),
        (None, None) => Ok(Vec::new()),
    };
    let skills = match (saved.skills, saved.skill_error) {
        (_, Some(error)) => Err(error),
        (skills, None) if saved.skills_listed => Ok(skills),
        (_, None) => Ok(None),
    };
    let age = unix_now().saturating_sub(saved.fetched_at);
    let fetched = Instant::now()
        .checked_sub(Duration::from_secs(age))
        .unwrap_or_else(Instant::now);
    Some(Entry {
        fetched,
        fetched_unix: saved.fetched_at,
        generation,
        commands,
        skills,
    })
}

fn disk_path(dir: &Path, harness: HarnessId, workspace: &Path) -> PathBuf {
    let id = serde_json::to_value(harness).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(workspace.to_string_lossy().as_bytes());
    dir.join("composer-catalogs")
        .join(id.as_str().unwrap_or("agent"))
        .join(format!("{:x}.json", hasher.finalize()))
}

fn read_disk(dir: &Path, harness: HarnessId, workspace: &Path, generation: u64) -> Option<Entry> {
    let bytes = std::fs::read(disk_path(dir, harness, workspace)).ok()?;
    let saved: Saved = serde_json::from_slice(&bytes).ok()?;
    from_saved(saved, workspace, generation)
}

fn write_disk(
    dir: &Path,
    harness: HarnessId,
    workspace: &Path,
    entry: &Entry,
) -> std::io::Result<()> {
    let path = disk_path(dir, harness, workspace);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(&saved(entry, workspace)).map_err(std::io::Error::other)?;
    let staging = path.with_extension(format!("{}.partial", uuid::Uuid::new_v4()));
    let result = (|| {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&staging)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&staging, &path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&staging);
    }
    result
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn fake(calls: Arc<AtomicUsize>, delay: Duration) -> Discovery {
        Arc::new(move |_harness, _root| {
            let calls = calls.clone();
            Box::pin(async move {
                calls.fetch_add(1, Ordering::SeqCst);
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                ComposerCatalog {
                    commands: Ok(vec![SlashCommand {
                        name: "review".into(),
                        description: String::new(),
                        input_hint: None,
                    }]),
                    skills: Ok(None),
                }
            })
        })
    }

    fn cache(dir: &Path, calls: Arc<AtomicUsize>, delay: Duration) -> ComposerCatalogs {
        ComposerCatalogs::new(dir.to_path_buf(), fake(calls, delay))
    }

    #[tokio::test]
    async fn a_fresh_catalog_answers_without_asking_again() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let catalogs = cache(dir.path(), calls.clone(), Duration::ZERO);
        let first = catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        let second = catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(first.commands.unwrap(), second.commands.unwrap());
    }

    #[tokio::test]
    async fn a_stale_catalog_refreshes_once_and_answers() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let catalogs = cache(dir.path(), calls.clone(), Duration::ZERO)
            .with_ttl(Duration::from_millis(20));
        catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        let second = catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        assert_eq!(second.commands.unwrap()[0].name, "review");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_failed_refresh_keeps_the_last_good_list_and_asks_again_next_time() {
        fn catalog(ok: bool) -> ComposerCatalog {
            let why = "agent down".to_string();
            ComposerCatalog {
                commands: if ok {
                    Ok(vec![SlashCommand {
                        name: "review".into(),
                        description: String::new(),
                        input_hint: None,
                    }])
                } else {
                    Err(why.clone())
                },
                skills: if ok { Ok(None) } else { Err(why) },
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let discovery: Discovery = {
            let calls = calls.clone();
            Arc::new(move |_harness, _root| {
                let calls = calls.clone();
                Box::pin(async move {
                    // The first probe lists; every later one fails.
                    catalog(calls.fetch_add(1, Ordering::SeqCst) == 0)
                })
            })
        };
        let catalogs = ComposerCatalogs::new(dir.path().to_path_buf(), discovery)
            .with_ttl(Duration::from_millis(20));
        let first = catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        assert_eq!(first.commands.unwrap()[0].name, "review");
        tokio::time::sleep(Duration::from_millis(40)).await;
        // Stale: the refresh fails, and the last good list answers instead.
        let second = catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        assert_eq!(second.commands.expect("the last good list")[0].name, "review");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // (Not kept: the open after asks again.)
        catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_first_probe_that_lists_nothing_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let discovery: Discovery = {
            let calls = calls.clone();
            Arc::new(move |_harness, _root| {
                let calls = calls.clone();
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    ComposerCatalog {
                        commands: Err("agent down".into()),
                        skills: Err("agent down".into()),
                    }
                })
            })
        };
        let catalogs = ComposerCatalogs::new(dir.path().to_path_buf(), discovery);
        let first = catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        assert!(first.commands.is_err() && first.skills.is_err());
        let second = catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        assert!(second.commands.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn force_asks_again_inside_the_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let catalogs = cache(dir.path(), calls.clone(), Duration::ZERO);
        catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, true).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn concurrent_opens_share_one_probe() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let catalogs = Arc::new(cache(
            dir.path(),
            calls.clone(),
            Duration::from_millis(50),
        ));
        let a = {
            let catalogs = catalogs.clone();
            tokio::spawn(async move {
                catalogs
                    .get(HarnessId::Mock, Path::new("/work/atlas"), 0, false)
                    .await
            })
        };
        let b = {
            let catalogs = catalogs.clone();
            tokio::spawn(async move {
                catalogs
                    .get(HarnessId::Mock, Path::new("/work/atlas"), 0, false)
                    .await
            })
        };
        a.await.unwrap();
        b.await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_saved_catalog_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        {
            let catalogs = cache(dir.path(), calls.clone(), Duration::ZERO);
            catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        }
        // A new engine, its memory empty: the saved copy answers while it is
        // still fresh.
        let after = cache(dir.path(), calls.clone(), Duration::ZERO);
        let kept = after.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        assert_eq!(kept.commands.unwrap()[0].name, "review");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_harness_update_makes_the_memory_entry_stale() {
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let catalogs = cache(dir.path(), calls.clone(), Duration::ZERO);
        catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 0, false).await;
        catalogs.get(HarnessId::Mock, Path::new("/work/atlas"), 1, false).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
