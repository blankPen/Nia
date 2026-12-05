//! Pairing for the mobile apps (`docs/plans/2026-12-02-device-pairing.md`).
//!
//! A phone has no account: it holds a device identity (`device.json`, mode
//! 0600), shows a six-digit match code the other device types in, and joins
//! the group the code names. Nobody approves it — the code is the permission.
//!
//! The code is a ticket, not a key: the group's key is agreed between the two
//! devices with X25519, so the relay never holds it and a code that leaks
//! buys a seat in the group, never its contents.
//!
//! The state the platform keeps is the same file the desktop engine writes
//! (`pairing.json`: the group and its key), so a device that moves between
//! the two keeps its place in the group.
//!
//! ## Where these files live
//!
//! Every function here takes an **identity directory**, not the client's data
//! directory. The identity (`device.json`, the private keys) and the group
//! membership (`pairing.json`, the group key) belong to the *device*, not to
//! an account: switching accounts must not destroy them, and signing out
//! should not either. The platform keeps this directory beside the client's
//! data directory and never hands its path to the account store.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rand_core::RngCore;
use nia_client as zc;

use super::on_runtime;
use super::types::{CoreError, CoreResult};

/// The pairing state file, next to the device identity.
const PAIRING_FILE: &str = "pairing.json";

// ── records ────────────────────────────────────────────────────────────────

/// This device's pairing state.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PairingDevice {
    /// The device id (the fingerprint of its signing key).
    pub device_id: String,
    /// The name other devices see.
    pub name: String,
    /// Whether this device is in a group and holds its key.
    pub paired: bool,
    /// The group it is in, when it is paired.
    pub group_id: Option<String>,
}

/// A match code to read out or type in.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PairingCodeView {
    /// The six digits.
    pub code: String,
    /// The group the code opens.
    pub group_id: String,
    /// When the code stops working (epoch seconds).
    pub expires_at: i64,
}

/// The answer to typing another device's match code.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PairingJoinView {
    /// The group the code opened.
    pub group_id: String,
    /// The group already had a key, so this device cannot agree one: a
    /// member has to hand it over.
    pub needs_key: bool,
    /// When the code stops working (epoch seconds).
    pub expires_at: i64,
}

/// One device sharing a group with this one.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PairingPeerView {
    pub device_id: String,
    pub name: Option<String>,
    /// The groups the two of them share.
    pub groups: Vec<String>,
    /// Whether this is the device itself.
    pub is_self: bool,
}

// ── state ───────────────────────────────────────────────────────────────────

/// The group this device is in and its key — the same shape the desktop
/// engine persists.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairingFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_id: Option<String>,
    /// Hex of the 32-byte group key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_key: Option<String>,
    /// The group this device is opening with a match code: the same group
    /// until somebody joins it (a second code must not open another).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opening_group: Option<String>,
    /// The group key has not arrived yet: a member has to hand it over.
    #[serde(default)]
    awaiting_key: bool,
    /// The peers this device has already handed the group key to.
    #[serde(default)]
    key_delivered: Vec<String>,
}

fn state_path(identity_dir: &Path) -> PathBuf {
    identity_dir.join(PAIRING_FILE)
}

fn read_state(identity_dir: &Path) -> PairingFile {
    std::fs::read_to_string(state_path(identity_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Write the pairing state, owner-readable only: it holds the group's key.
fn write_state(identity_dir: &Path, state: &PairingFile) -> Result<(), CoreError> {
    let path = state_path(identity_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| CoreError::Storage {
            message: format!("could not create the identity directory: {err}"),
        })?;
    }
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|err| CoreError::Internal {
            message: format!("could not serialize the pairing state: {err}"),
        })?;
    std::fs::write(&path, bytes).map_err(|err| CoreError::Storage {
        message: format!("could not write the pairing state: {err}"),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        let pair = &text[index * 2..index * 2 + 2];
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A fresh group id: 16 random bytes, hex.
fn random_group_id() -> String {
    let mut bytes = [0u8; 16];
    rand_core::OsRng.fill_bytes(&mut bytes);
    hex_encode(&bytes)
}

/// The name other devices see for this one.
fn device_name() -> String {
    nia_env::var("DEVICE_NAME").unwrap_or_else(|| "device".to_owned())
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or_default()
}

/// This device's identity, created on first use.
fn device(identity_dir: &Path) -> Result<zc::pairing::DeviceIdentity, CoreError> {
    zc::pairing::DeviceIdentity::load_or_create(identity_dir).map_err(|err| CoreError::Auth {
        message: format!("could not load this device's identity: {err}"),
    })
}

/// The credentials for a device that is already in a group: its own identity,
/// the group it syncs in, and the group's key.
///
/// Nothing here crosses the FFI boundary — the private keys stay in the
/// identity directory, and the platform only ever holds the enum variant.
pub(crate) fn client_credentials(identity_dir: &Path) -> CoreResult<zc::Credentials> {
    let device = device(identity_dir)?;
    let state = read_state(identity_dir);
    let group_id = state.group_id.ok_or(CoreError::Auth {
        message: "this device isn't paired with anything yet".to_owned(),
    })?;
    // The group's key seals every sync payload. Without it the client would
    // hold ciphertext it cannot open, so this is an error, not a warning.
    let group_key = state
        .group_key
        .as_deref()
        .and_then(hex32)
        .map(zc::pairing::GroupKey::from_bytes)
        .ok_or(CoreError::Auth {
            message: "the group key hasn't been collected yet".to_owned(),
        })?;
    Ok(zc::Credentials::Paired {
        device: Arc::new(device),
        group_id,
        group_key: Some(group_key),
    })
}

// ── exported ───────────────────────────────────────────────────────────────

/// This device's pairing state: its id, its name, and the group it is in.
#[uniffi::export]
pub fn pairing_device(identity_dir: String, _relay_url: String) -> CoreResult<PairingDevice> {
    let dir = PathBuf::from(identity_dir);
    let device = device(&dir)?;
    let state = read_state(&dir);
    Ok(PairingDevice {
        device_id: device.device_id().to_owned(),
        name: device_name(),
        paired: state.group_id.is_some() && state.group_key.is_some(),
        group_id: state.group_id.clone(),
    })
}

/// Open a group with a six-digit match code, to read out or type in.
///
/// The code is registered with the relay, which keeps only its stretched
/// verifier: whoever types the code is let in, and the relay still cannot
/// read the code back out of its own database.
#[uniffi::export]
pub async fn pairing_new_code(
    identity_dir: String,
    relay_url: String,
) -> CoreResult<PairingCodeView> {
    let dir = PathBuf::from(identity_dir);
    let device = device(&dir)?;
    let mut state = read_state(&dir);
    let group_id = state
        .group_id
        .clone()
        .or_else(|| state.opening_group.clone())
        .unwrap_or_else(random_group_id);
    let code = zc::pairing::MatchCode::generate();
    let salt = zc::pairing::MatchCode::new_salt();
    on_runtime({
        let device = device.clone();
        let code = code.clone();
        let group_id = group_id.clone();
        async move {
            zc::pairing::register_code(
                &relay_url,
                &device,
                &code,
                &salt,
                &group_id,
                Some(&device_name()),
            )
            .await
            .map_err(|err| zc::ClientError::Auth(format!("the relay refused the code: {err}")))
        }
    })
    .await?;
    // A later code before anybody joins proposes this same group, not another.
    state.opening_group = Some(group_id.clone());
    write_state(&dir, &state)?;
    Ok(PairingCodeView {
        code: code.as_str().to_owned(),
        group_id,
        expires_at: now_secs() + zc::pairing::CODE_TTL_SECS,
    })
}

/// Type another device's match code and join the group it opens.
///
/// Nobody approves it: the code is the permission. The two devices agree the
/// group key with X25519, so the joiner is in the group and can decrypt it —
/// but the relay never held the key and never saw anything that could
/// reconstruct it.
#[uniffi::export]
pub async fn pairing_join(
    identity_dir: String,
    relay_url: String,
    code: String,
) -> CoreResult<PairingJoinView> {
    let dir = PathBuf::from(identity_dir);
    let device = device(&dir)?;
    let parsed = zc::pairing::MatchCode::parse(code.trim()).map_err(|err| {
        CoreError::InvalidArgument {
            message: format!("that is not a match code: {err}"),
        }
    })?;
    let receipt = on_runtime({
        let device = device.clone();
        async move {
            zc::pairing::join_group(&relay_url, &parsed, &device, Some(&device_name()))
                .await
                .map_err(|err| zc::ClientError::Auth(format!("the relay refused the code: {err}")))
        }
    })
    .await?;

    let mut state = read_state(&dir);
    state.group_id = Some(receipt.group_id.clone());
    if receipt.needs_key {
        // The group already had a key: a member hands it over.
        state.awaiting_key = true;
    } else {
        let peer = hex32(&receipt.peer_kex_pub).ok_or(CoreError::Internal {
            message: "the relay did not answer with the other device's key".to_owned(),
        })?;
        let key = device.agree_group_key(&peer).map_err(|err| CoreError::Internal {
            message: format!("could not agree the group key: {err}"),
        })?;
        state.group_key = Some(hex_encode(key.as_bytes()));
        state.awaiting_key = false;
    }
    write_state(&dir, &state)?;

    Ok(PairingJoinView {
        group_id: receipt.group_id,
        needs_key: receipt.needs_key,
        expires_at: receipt.expires_at,
    })
}

/// Collect what the relay knows about this device: a key a member handed
/// over, the group it is in, and the key agreed with the device that opened
/// it.
///
/// A device that is paired once this returns `paired: true`.
#[uniffi::export]
pub async fn pairing_collect(
    identity_dir: String,
    relay_url: String,
) -> CoreResult<PairingDevice> {
    let dir = PathBuf::from(identity_dir);
    let device = device(&dir)?;

    let (deliveries, peers) = on_runtime({
        let device = device.clone();
        async move {
        let deliveries = zc::pairing::fetch_keys(&relay_url, &device)
            .await
            .map_err(|err| zc::ClientError::Auth(format!("could not collect keys: {err}")))?;
        let peers = zc::pairing::peers(&relay_url, &device)
            .await
            .map_err(|err| zc::ClientError::Auth(format!("could not read peers: {err}")))?;
        Ok((deliveries, peers))
        }
    })
    .await?;

    let mut state = read_state(&dir);
    for delivery in deliveries {
        let Ok(key) = delivery.wrapped_key.unwrap_with(&device) else {
            continue;
        };
        state.group_id = Some(delivery.group_id.clone());
        state.group_key = Some(hex_encode(key.as_bytes()));
        state.awaiting_key = false;
    }
    if state.group_id.is_none() {
        // Membership without a key: the device is in the group but has not
        // collected its key yet.
        if let Some(group) = peers.groups.first() {
            state.group_id = Some(group.clone());
        }
    }
    // The key of a group opened with a match code is X25519 over the two
    // devices that opened it, so this device can agree it — as long as it is
    // one of them.
    if state.group_key.is_none() && !state.awaiting_key {
        if let Some(partner) = partner_of(&peers, &device) {
            if let Some(key) = agreed_key(&device, &peers, &partner) {
                state.group_key = Some(hex_encode(key.as_bytes()));
            }
        }
    }
    if state.group_id.is_some() {
        write_state(&dir, &state)?;
    }
    Ok(PairingDevice {
        device_id: device.device_id().to_owned(),
        name: device_name(),
        paired: state.group_id.is_some() && state.group_key.is_some(),
        group_id: state.group_id.clone(),
    })
}

/// Every device sharing a group with this one.
#[uniffi::export]
pub async fn pairing_peers(
    identity_dir: String,
    relay_url: String,
) -> CoreResult<Vec<PairingPeerView>> {
    let dir = PathBuf::from(identity_dir);
    let device = device(&dir)?;
    let peers = on_runtime({
        let device = device.clone();
        async move {
        zc::pairing::peers(&relay_url, &device)
            .await
            .map_err(|err| zc::ClientError::Auth(format!("could not read peers: {err}")))
        }
    })
    .await?;
    Ok(peers
        .peers
        .into_iter()
        .map(|peer| PairingPeerView {
            is_self: peer.device_id == device.device_id(),
            device_id: peer.device_id,
            name: peer.name,
            groups: peer.groups,
        })
        .collect())
}

/// Remove a device from every shared group, then re-key the ones that
/// remain: a new group key, wrapped to each survivor.
#[uniffi::export]
pub async fn pairing_revoke(
    identity_dir: String,
    relay_url: String,
    device_id: String,
) -> CoreResult<()> {
    let dir = PathBuf::from(identity_dir);
    let device = device(&dir)?;
    let state = read_state(&dir);
    let (revocation, members) = on_runtime({
        let relay_url = relay_url.clone();
        let device = device.clone();
        let device_id = device_id.clone();
        async move {
        let revocation = zc::pairing::revoke(&relay_url, &device, &device_id)
            .await
            .map_err(|err| zc::ClientError::Auth(format!("could not revoke: {err}")))?;
        let members = revocation.members.clone();
        Ok((revocation, members))
        }
    })
    .await?;

    // Re-key the group the revoked device was in.
    if let Some(group_id) = state
        .group_id
        .clone()
        .filter(|group| revocation.group_ids.contains(group))
    {
        let key = zc::pairing::GroupKey::random();
        let mut deliveries = Vec::new();
        for member in &members {
            let Some(kex) = hex32(&member.kex_pub) else {
                continue;
            };
            let Ok(wrapped) = key.wrap_to(&kex) else {
                continue;
            };
            deliveries.push((member.device_id.clone(), wrapped));
        }
        let group_for_delivery = group_id.clone();
        on_runtime({
            let relay_url = relay_url.clone();
            let device = device.clone();
            let deliveries = deliveries.clone();
            async move {
                zc::pairing::deliver_keys(&relay_url, &device, &group_for_delivery, &deliveries)
                    .await
                    .map_err(|err| {
                        zc::ClientError::Auth(format!("could not deliver the new key: {err}"))
                    })?;
                Ok(())
            }
        })
        .await?;
        let mut next = state.clone();
        next.group_id = Some(group_id);
        next.group_key = Some(hex_encode(key.as_bytes()));
        next.awaiting_key = false;
        next.key_delivered.clear();
        write_state(&dir, &next)?;
    }
    Ok(())
}

/// Leave the group: this device keeps its identity and its local data, and
/// is local-only again.
#[uniffi::export]
pub fn pairing_unpair(identity_dir: String) -> CoreResult<()> {
    let dir = PathBuf::from(identity_dir);
    write_state(&dir, &PairingFile::default())
}

/// The device this one agreed the group key with.
///
/// The relay names both ends of the pair: the device that opened the group
/// and the device that typed the code. Whichever of the two this device is
/// not, that is the one.
fn partner_of(peers: &zc::pairing::Peers, device: &zc::pairing::DeviceIdentity) -> Option<String> {
    let me = device.device_id();
    match (peers.key_peer.as_deref(), peers.key_seed.as_deref()) {
        (Some(peer), _) if peer != me => Some(peer.to_owned()),
        (_, Some(seed)) if seed != me => Some(seed.to_owned()),
        _ => None,
    }
}

/// The group key agreed with `partner`, if that device's key-agreement
/// public key is known.
fn agreed_key(
    device: &zc::pairing::DeviceIdentity,
    peers: &zc::pairing::Peers,
    partner: &str,
) -> Option<zc::pairing::GroupKey> {
    let kex = peers
        .peers
        .iter()
        .find(|peer| peer.device_id == partner)
        .and_then(|peer| peer.kex_pub.as_deref())?;
    let kex = hex32(kex)?;
    device.agree_group_key(&kex).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_keeps_its_identity_across_calls() {
        let dir = tempfile::tempdir().unwrap();
        let first = pairing_device(dir.path().to_string_lossy().to_string(), String::new())
            .expect("the device");
        assert!(!first.paired, "a fresh device is in no group");
        assert_eq!(first.group_id, None);

        let second = pairing_device(dir.path().to_string_lossy().to_string(), String::new())
            .expect("the device again");
        assert_eq!(
            second.device_id, first.device_id,
            "the identity is the device's, not a fresh one per call"
        );
    }

    #[test]
    fn the_pairing_state_holds_the_group_and_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let state = PairingFile {
            group_id: Some("ab".repeat(16)),
            group_key: Some(hex_encode(&[7u8; 32])),
            opening_group: None,
            awaiting_key: false,
            key_delivered: Vec::new(),
        };
        write_state(dir.path(), &state).expect("write the state");
        assert_eq!(read_state(dir.path()).group_id, state.group_id);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(state_path(dir.path()))
                .expect("the state file")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "the group key is owner-only");
        }

        // Leaving the group forgets it, and keeps the identity.
        pairing_unpair(dir.path().to_string_lossy().to_string()).expect("unpair");
        assert_eq!(read_state(dir.path()).group_id, None);
        let device = pairing_device(dir.path().to_string_lossy().to_string(), String::new())
            .expect("the device");
        assert!(!device.paired);
    }

    #[test]
    fn a_match_code_is_six_digits() {
        let code = zc::pairing::MatchCode::generate();
        assert_eq!(code.as_str().len(), 6, "a match code is six digits");
        assert!(code.as_str().bytes().all(|byte| byte.is_ascii_digit()));
        // A code read aloud is written down as it is spoken.
        let spoken = zc::pairing::MatchCode::parse(&format!(" {} ", code.as_str()))
            .expect("the code parses");
        assert_eq!(spoken, code);
    }
}
