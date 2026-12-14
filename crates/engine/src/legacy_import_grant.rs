//! Read-only grants left behind by the local→synced profile import.
//!
//! The import itself is gone: a pairing profile reads the installation's one
//! stable workspace (ADR 0003), so there is nothing to carry from a local
//! profile into an account-scoped one. What survives is the *grant* it wrote.
//!
//! Older builds recorded each completed import in `{data_dir}/local-import.json`.
//! Transcripts imported back then embed absolute paths under the local
//! profile's uploads root, so an account-scoped profile that opens them needs
//! that root readable — the same read-only jail root the legacy-uploads
//! adoption uses (`EngineProfile::claim_legacy_uploads_root`).
//!
//! The marker is only ever *read* here now. Nothing writes it, so a machine
//! that never ran an old build simply has no marker and grants nothing.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Marker recording completed imports, at `{data_dir}/local-import.json`.
/// One entry per target (org, user): the same device may sign into several
/// accounts, and each gets its own one-time import.
const MARKER_FILE: &str = "local-import.json";

#[derive(Debug, Default, Deserialize)]
struct Marker {
    #[serde(default)]
    imports: Vec<MarkerEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MarkerEntry {
    org_id: String,
    user_id: String,
}

/// Whether a recorded import grants the scoped profile `(org, user)` the local
/// profile's uploads root as a read-only jail root. `EngineCore::assemble`
/// calls this on every account-scoped boot.
pub fn marker_grants_read_root(data_dir: &Path, org_id: &str, user_id: &str) -> Option<PathBuf> {
    let marker: Marker = std::fs::read_to_string(data_dir.join(MARKER_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())?;
    let hit = marker
        .imports
        .iter()
        .any(|e| e.org_id == org_id && e.user_id == user_id);
    // The local profile's uploads live in the stable workspace (see ADR 0003);
    // `profiles/local` is only its pre-workspace name.
    let uploads = crate::profile::workspace_root(data_dir).join("uploads");
    (hit && uploads.is_dir()).then_some(uploads)
}
