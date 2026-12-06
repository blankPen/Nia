//! Construction inputs: where the relay is, who this device is, and how it
//! authenticates.

use std::path::PathBuf;
use std::sync::Arc;

use crate::pairing::DeviceIdentity;

/// Static per-install configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    /// Relay base URL, e.g. `https://relay.example` (no trailing slash needed).
    pub edge_url: String,
    /// Writable directory for registry/doc snapshots and caches. Scoped by the
    /// platform to the signed-in identity (sign-out wipes it).
    pub data_dir: PathBuf,
    /// This device's stable id (`ios-xxxxxxxx`) — stamped on every command
    /// and queue row this device writes.
    pub device_id: String,
    /// Human name for presence/attribution ("Wing's iPhone").
    pub device_name: String,
    /// `ios` / `android` — viewer platforms never host sessions.
    pub platform: String,
    /// App version string (diagnostics only).
    pub app_version: String,
    /// Run the relay layer (docs/design/relay-mobile.md): say so to the rooms, and
    /// take relayed chats. Off, every byte on the wire is what a shipped phone sends,
    /// and this device holds its account's chats on stored rows. The room's answer
    /// decides the rest, so a release can turn this on before any edge flag is.
    pub relay_layer: bool,
}

impl ClientConfig {
    pub fn new(edge_url: impl Into<String>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            edge_url: edge_url.into(),
            data_dir: data_dir.into(),
            device_id: format!("ios-{}", &crate::new_id()[..8]),
            device_name: "iPhone".into(),
            platform: "ios".into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            relay_layer: false,
        }
    }

    pub(crate) fn edge_base(&self) -> &str {
        self.edge_url.trim_end_matches('/')
    }
}

/// How this client authenticates against the relay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credentials {
    /// A paired device: its local Ed25519/X25519 identity plus the group it
    /// syncs in (`docs/plans/2026-12-02-device-pairing.md`). Every request
    /// carries a fresh short-lived relay JWT signed by this device — there is
    /// no refresh token, no session, and no account.
    Paired {
        device: Arc<DeviceIdentity>,
        group_id: String,
        /// The group's symmetric key: the sync payloads are sealed with it,
        /// so the relay stores ciphertext only
        /// (`docs/plans/2026-12-02-device-pairing.md`). A source, not a
        /// value: a member can hand the key over later, and a revocation
        /// re-keys the survivors — both have to take effect without a
        /// restart.
        group_key: GroupKeyHolder,
    },
    /// `AUTH_MODE=dev` relay: the bearer is `userId@orgId`.
    Dev { user_id: String, org_id: String },
    /// Fully offline, deterministic dataset with a simulated host.
    Demo(DemoOptions),
}

/// The group's key, and where it is read from.
///
/// A fixed key is enough for a caller that already holds one. A paired
/// device reads it from its pairing file at every use instead: the file is
/// what the pairing service updates when a member hands the key over, and a
/// client that snapshotted the key would keep sealing rows under a key the
/// group no longer has.
#[derive(Debug, Clone)]
pub enum GroupKeyHolder {
    /// A fixed key: the device holds it and nothing changes it.
    Fixed(Option<crate::pairing::GroupKey>),
    /// The pairing file, read fresh at every use.
    File(PathBuf),
}

impl PartialEq for GroupKeyHolder {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (GroupKeyHolder::Fixed(left), GroupKeyHolder::Fixed(right)) => left == right,
            (GroupKeyHolder::File(left), GroupKeyHolder::File(right)) => left == right,
            _ => false,
        }
    }
}

impl Eq for GroupKeyHolder {}

impl GroupKeyHolder {
    /// The key right now, or `None` while this device holds none.
    pub fn key(&self) -> Option<[u8; 32]> {
        match self {
            GroupKeyHolder::Fixed(key) => key.as_ref().map(|key| *key.as_bytes()),
            GroupKeyHolder::File(path) => {
                let source = crate::pairing::PairingFileKeySource::new(path.clone());
                nia_sync::cipher::GroupKeySource::group_key(&source)
            }
        }
    }

    /// A source the sync layer seals with: it reads the key at every use, so
    /// a key that changes takes effect at once.
    pub fn source(&self) -> Arc<dyn nia_sync::cipher::GroupKeySource> {
        match self {
            GroupKeyHolder::Fixed(key) => Arc::new(nia_sync::cipher::StaticGroupKey(
                key.as_ref().map(|key| *key.as_bytes()),
            )),
            GroupKeyHolder::File(path) => {
                Arc::new(crate::pairing::PairingFileKeySource::new(path.clone()))
            }
        }
    }
}

impl Credentials {
    pub fn is_demo(&self) -> bool {
        matches!(self, Credentials::Demo(_))
    }

    /// The namespace every room URL carries: the group for a paired device,
    /// the dev workspace's id for the dev bearer.
    pub fn group_id(&self) -> &str {
        match self {
            Credentials::Paired { group_id, .. } => group_id,
            Credentials::Dev { org_id, .. } => org_id,
            Credentials::Demo(_) => "demo",
        }
    }

    /// The group's key, when this device holds it: the sync layer seals its
    /// payloads with it, so the relay stores ciphertext only.
    pub fn group_key(&self) -> Option<[u8; 32]> {
        match self {
            Credentials::Paired { group_key, .. } => group_key.key(),
            _ => None,
        }
    }

    /// The group's key as a source: read fresh at every use, so a key that
    /// changes while this client runs takes effect at once.
    pub fn group_key_source(&self) -> Option<Arc<dyn nia_sync::cipher::GroupKeySource>> {
        match self {
            Credentials::Paired { group_key, .. } => Some(group_key.source()),
            _ => None,
        }
    }

    /// This device's stable id: the identity fingerprint when paired.
    pub fn user_id(&self) -> &str {
        match self {
            Credentials::Paired { device, .. } => device.device_id(),
            Credentials::Dev { user_id, .. } => user_id,
            Credentials::Demo(_) => "demo",
        }
    }
}

/// Demo-mode knobs (the legacy app's `-demo` launch args).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoOptions {
    pub fixture: DemoFixture,
    /// Size of the flagship chat's transcript (`chat-veil`).
    pub transcript_scale: TranscriptScale,
    pub stream_speed: StreamSpeed,
    /// Repeat the scripted reply 12× (long streaming stress, `-longreply`).
    pub long_reply: bool,
}

impl Default for DemoOptions {
    fn default() -> Self {
        Self {
            fixture: DemoFixture::Standard,
            transcript_scale: TranscriptScale::Normal,
            stream_speed: StreamSpeed::Realistic,
            long_reply: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoFixture {
    /// Devices, projects, pinned + sectioned sessions, PRs in every state.
    Standard,
    /// No projects and no sessions (`-no-projects`): empty-state screens.
    NoProjects,
    /// Only this phone — no execution hosts (`-ios-only`).
    IosOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptScale {
    /// Hand-written fixtures.
    Normal,
    /// 120 synthetic turns (`-big`).
    Big,
    /// 600 synthetic turns (`-huge`).
    Huge,
    /// Arbitrary synthetic size (benchmarks).
    Turns(u32),
}

impl TranscriptScale {
    pub fn turns(self) -> Option<u32> {
        match self {
            TranscriptScale::Normal => None,
            TranscriptScale::Big => Some(120),
            TranscriptScale::Huge => Some(600),
            TranscriptScale::Turns(n) => Some(n),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamSpeed {
    /// Word by word at 30–140ms — what a real harness feels like.
    Realistic,
    /// A word every ~4ms: stresses the per-update path (benchmarks).
    Fast,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A paired device's key comes from its pairing file, and the file is
    /// what the pairing service updates: a key handed over later has to
    /// reach a running client.
    #[test]
    fn a_paired_device_reads_its_key_from_the_pairing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pairing.json");
        let write = |path: &std::path::Path, key: &[u8; 32]| {
            std::fs::write(
                path,
                format!(
                    r#"{{"groupId":"{}","groupKey":"{}"}}"#,
                    "ab".repeat(16),
                    crate::pairing::hex_encode(key)
                ),
            )
            .unwrap();
        };
        write(&path, &[5u8; 32]);

        let credentials = Credentials::Paired {
            device: Arc::new(crate::pairing::DeviceIdentity::generate()),
            group_id: "ab".repeat(16),
            group_key: GroupKeyHolder::File(path.clone()),
        };
        assert_eq!(credentials.group_key(), Some([5u8; 32]));

        // The key changes under the running client (a hand-over, a re-key
        // after a revocation): both the value and the source follow it.
        write(&path, &[6u8; 32]);
        assert_eq!(credentials.group_key(), Some([6u8; 32]));
        let source = credentials.group_key_source().expect("a paired device seals");
        assert_eq!(
            nia_sync::cipher::GroupKeySource::group_key(source.as_ref()),
            Some([6u8; 32])
        );
    }
}
