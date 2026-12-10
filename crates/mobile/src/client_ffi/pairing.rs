//! Pairing for the mobile apps (`docs/plans/2026-12-02-device-pairing.md`).
//!
//! A phone has no account: it holds a device identity (`device.json`, mode
//! 0600), shows a six-digit match code the other device types in, and
//! joins the group the code names. Nobody approves it — the code is the
//! permission.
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

/// The file this device's own name is kept in, next to its identity: the
/// name the relay and the other devices see — the one the user set.
const NAME_FILE: &str = "device-name";

/// The file the platform's own name for this device is kept in: its model
/// ("iPhone 15 Pro"), which is the name until the user sets one.
const MODEL_FILE: &str = "device-model";

/// How long a device's name may be (the relay's rule, mirrored).
const NAME_LEN: usize = 64;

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
    /// The six digits (minted before the width changed: eighteen).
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
    /// The current key came from a member that handed it over — not from
    /// this device agreeing one with the pair that opened the group. A
    /// device outside that pair can only get the key this way, so a key
    /// this device agreed itself is the wrong one.
    #[serde(default)]
    key_from_delivery: bool,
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
    // The client reads this file (the group's key) while it runs, so writing
    // the same bytes again would only churn it: leave it alone when nothing
    // changed.
    if std::fs::read(&path).ok().as_deref() == Some(bytes.as_slice()) {
        return Ok(());
    }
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

/// The name other devices see for this one: the one the user set, else the
/// one the platform gave (the phone's model), else the environment's.
fn device_name(identity_dir: &Path) -> String {
    kept_name(identity_dir)
        .or_else(|| model_name(identity_dir))
        .unwrap_or_else(|| nia_env::var("DEVICE_NAME").unwrap_or_else(|| "device".to_owned()))
}

/// The name the user set for this device, if they set one.
fn kept_name(identity_dir: &Path) -> Option<String> {
    std::fs::read_to_string(identity_dir.join(NAME_FILE))
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// The name the platform gave this device (its model), if it said one.
fn model_name(identity_dir: &Path) -> Option<String> {
    std::fs::read_to_string(identity_dir.join(MODEL_FILE))
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// Keep a piece of text beside the identity, owner-readable only.
fn write_private(identity_dir: &Path, file: &str, text: &str) -> CoreResult<()> {
    let path = identity_dir.join(file);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| CoreError::Storage {
            message: format!("could not create the identity directory: {err}"),
        })?;
    }
    std::fs::write(&path, format!("{text}\n")).map_err(|err| CoreError::Storage {
        message: format!("could not write {file}: {err}"),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// The name as the user wrote it, checked against the relay's rules: the
/// same ones the desktop engine applies, so a name that works on one works
/// on the other.
fn checked_name(name: &str) -> CoreResult<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CoreError::InvalidArgument {
            message: "a device needs a name".to_owned(),
        });
    }
    if name.chars().count() > NAME_LEN {
        return Err(CoreError::InvalidArgument {
            message: format!("a device's name is at most {NAME_LEN} characters"),
        });
    }
    if name.chars().any(char::is_control) {
        return Err(CoreError::InvalidArgument {
            message: "a device's name cannot hold control characters".to_owned(),
        });
    }
    Ok(name.to_owned())
}

/// A name the platform offered, made fit to be shown: trimmed, without
/// control characters, and no longer than the relay allows.
///
/// Forgiving on purpose: the model is a default, and a default is not worth
/// failing over.
fn sanitize_name(name: &str) -> Option<String> {
    let name: String = name
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .collect();
    if name.is_empty() {
        return None;
    }
    Some(name.chars().take(NAME_LEN).collect())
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
    state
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
        // The client reads the key from the file at every use, not from this
        // snapshot: a member can hand the key over later, and a device that
        // sealed rows under the old one would send rows the group cannot
        // open.
        group_key: zc::GroupKeyHolder::File(state_path(identity_dir)),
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
        name: device_name(&dir),
        paired: state.group_id.is_some() && state.group_key.is_some(),
        group_id: state.group_id.clone(),
    })
}

/// The name this device goes by until the user sets one: the platform's own
/// name for it (its model), so the other devices see "iPhone 15 Pro" rather
/// than "device".
///
/// It never replaces a name the user set, and it never fails the app over a
/// model it cannot make sense of.
#[uniffi::export]
pub fn pairing_set_default_name(identity_dir: String, name: String) -> CoreResult<()> {
    let dir = PathBuf::from(identity_dir);
    let Some(name) = sanitize_name(&name) else {
        return Ok(());
    };
    // The platform asks on every launch, and the answer only changes when the
    // hardware does: rewriting an unchanged file every time is a write on
    // startup for nothing.
    if model_name(&dir).as_deref() == Some(name.as_str()) {
        return Ok(());
    }
    write_private(&dir, MODEL_FILE, &name)
}

/// The name the other devices see this device by, as the user set it.
///
/// The relay keeps the name it shows, so a rename has to reach it: the other
/// devices read the peers list, not each other. The name is kept beside the
/// identity too, so the next pairing reports it — the model's name is only
/// the default.
#[uniffi::export]
pub async fn pairing_rename_device(
    identity_dir: String,
    relay_url: String,
    name: String,
) -> CoreResult<String> {
    let dir = PathBuf::from(identity_dir);
    let name = checked_name(&name)?;
    let device = device(&dir)?;
    // A device that is in a group has a row at the relay, and that row is
    // what the other devices read: the rename has to reach it.
    if read_state(&dir).group_id.is_some() {
        on_runtime({
            let device = device.clone();
            let relay_url = relay_url.clone();
            let name = name.clone();
            async move {
                match zc::pairing::set_name(&relay_url, &device, &name).await {
                    Ok(()) => Ok(true),
                    // The relay does not know this device (a row it forgot):
                    // the name is still worth keeping — it is reported when
                    // the device pairs again.
                    Err(zc::pairing::PairingError::Relay { status: 404, .. }) => Ok(false),
                    Err(err) => Err(zc::ClientError::Auth(format!(
                        "could not rename the device: {err}"
                    ))),
                }
            }
        })
        .await?;
    }
    write_private(&dir, NAME_FILE, &name)?;
    Ok(name)
}

/// Open a group with a six-digit match code, to read out or type in.
///
/// The code is registered with the relay, which keeps only its stretched
/// verifier — keyed by a secret of its own, so a stolen database cannot be
/// used to check a guess: whoever types the code is let in, and the relay
/// still cannot read the code back out of its own database.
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
    // A later code before anybody joins proposes this same group, not another.
    // Persisted *before* the relay call: a lost answer must not leave the next
    // code opening a second, orphaned group.
    state.opening_group = Some(group_id.clone());
    write_state(&dir, &state)?;
    let name = device_name(&dir);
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
                Some(&name),
            )
            .await
            .map_err(|err| {
                // A lost answer is not a refusal: the relay may have kept
                // the code. Say what actually happened.
                zc::ClientError::Auth(if err.answer_may_be_lost() {
                    format!("the relay did not answer; the code may be registered anyway: {err}")
                } else {
                    format!("the relay refused the code: {err}")
                })
            })
        }
    })
    .await?;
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
    let name = device_name(&dir);
    let receipt = on_runtime({
        let device = device.clone();
        async move {
            zc::pairing::join_group(&relay_url, &parsed, &device, Some(&name))
                .await
                .map_err(|err| {
                    // A lost answer is not a refusal: the join may have
                    // taken effect. Answering the same code again is safe
                    // (the relay replays the receipt to this device).
                    zc::ClientError::Auth(if err.answer_may_be_lost() {
                        format!("the relay did not answer the join; it may have gone through anyway: {err}")
                    } else {
                        format!("the relay refused the code: {err}")
                    })
                })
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

    // The group this device is in, if it knows one: the relay answers with
    // the key pair of the group asked for (the first one otherwise, which is
    // the wrong pair for a device in more than one).
    let known_group = read_state(&dir).group_id;

    let (deliveries, peers) = on_runtime({
        let device = device.clone();
        async move {
        let deliveries = zc::pairing::fetch_keys(&relay_url, &device)
            .await
            .map_err(|err| zc::ClientError::Auth(format!("could not collect keys: {err}")))?;
        let peers = zc::pairing::peers(&relay_url, &device, known_group.as_deref())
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
        state.key_from_delivery = true;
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
                state.awaiting_key = false;
                state.key_from_delivery = false;
            }
        }
    }

    // A key this device agreed ITSELF, on a group it is not part of the pair
    // of, is the wrong key: it opens nothing, and every row this device
    // seals under it is unreadable to the rest of the group. (This is what
    // an earlier version of the agreement did to a device that joined a
    // group which already had one — and to the device it left that way.)
    // Throw it away and wait for a member to hand the real one over.
    if state.group_key.is_some()
        && !state.key_from_delivery
        && !is_pair_member(&peers, &device)
    {
        state.group_key = None;
        state.awaiting_key = true;
    }
    // A device that joined a group which already had a key cannot derive
    // one: a member has to hand it over. Say so, rather than leaving the
    // device merely unpaired (which reads as "not in a group").
    if state.group_key.is_none()
        && state.group_id.is_some()
        && !is_pair_member(&peers, &device)
    {
        state.awaiting_key = true;
    }
    if state.group_id.is_some() {
        write_state(&dir, &state)?;
    }
    Ok(PairingDevice {
        device_id: device.device_id().to_owned(),
        name: device_name(&dir),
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
        zc::pairing::peers(&relay_url, &device, read_state(&dir).group_id.as_deref())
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

/// Leave the group on this device: the relay stops routing to it, and the
/// key and membership are forgotten here.
///
/// The identity stays, so pairing again finds this device's own
/// conversations (the relay keeps a device's rows; leaving is not a delete
/// there). The local copy is the platform's to keep or drop. The relay is
/// told first, but an unreachable one must not keep the user in a group they
/// asked to leave: the local state goes either way.
#[uniffi::export]
pub async fn pairing_leave(identity_dir: String, relay_url: String) -> CoreResult<()> {
    let dir = PathBuf::from(identity_dir);
    let device = device(&dir)?;
    // Best-effort, like the engine's `notify_leave`.
    let _ = on_runtime({
        let device = device.clone();
        async move {
            zc::pairing::leave(&relay_url, &device)
                .await
                .map_err(|err| zc::ClientError::Auth(format!("could not leave the group: {err}")))
        }
    })
    .await;
    write_state(&dir, &PairingFile::default())
}

/// Leave the group: this device keeps its identity and its local data, and
/// is local-only again.
///
/// Local only — [`pairing_leave`] also tells the relay, so the group stops
/// routing here and the other devices see this one gone.
#[uniffi::export]
pub fn pairing_unpair(identity_dir: String) -> CoreResult<()> {
    let dir = PathBuf::from(identity_dir);
    write_state(&dir, &PairingFile::default())
}

/// The device this one agreed the group key with.
///
/// The relay names both ends of the pair: the device that opened the group
/// (the seed) and the device that typed the code (the peer). The group key
/// is X25519 over THAT pair, so only those two can derive it.
///
/// A device that joined the group later is neither of them, and must be
/// handed the key by a member. Deriving against the peer anyway (which is
/// what this used to do for any device that was not the peer) produces a
/// key that opens nothing: the device then seals its rows under a key no
/// other device has, and every row it sends is unopenable to the rest of
/// the group.
fn partner_of(peers: &zc::pairing::Peers, device: &zc::pairing::DeviceIdentity) -> Option<String> {
    let me = device.device_id();
    let seed = peers.key_seed.as_deref();
    let peer = peers.key_peer.as_deref();
    match (seed, peer) {
        (Some(seed), Some(peer)) if seed == me && peer != me => Some(peer.to_owned()),
        (Some(seed), Some(peer)) if peer == me && seed != me => Some(seed.to_owned()),
        _ => None,
    }
}

/// Whether this device is one of the two that opened the group.
///
/// The group key is X25519 over that pair, so a device outside it can only
/// get the key from a member.
fn is_pair_member(peers: &zc::pairing::Peers, device: &zc::pairing::DeviceIdentity) -> bool {
    let me = device.device_id();
    peers.key_seed.as_deref() == Some(me) || peers.key_peer.as_deref() == Some(me)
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

    /// The client reads the group's key from the identity directory, not
    /// from a snapshot taken when it started: a member can hand the key over
    /// later, and a client that kept the old one would seal its rows under a
    /// key the group cannot open.
    #[test]
    fn the_client_credentials_follow_the_key_in_the_identity_directory() {
        let dir = tempfile::tempdir().unwrap();
        let key = [7u8; 32];
        let state = PairingFile {
            group_id: Some("ab".repeat(16)),
            group_key: Some(hex_encode(&key)),
            opening_group: None,
            awaiting_key: false,
            key_delivered: Vec::new(),
            key_from_delivery: true,
        };
        write_state(dir.path(), &state).expect("write the state");

        let credentials = client_credentials(dir.path()).expect("the credentials");
        assert_eq!(credentials.group_key(), Some(key));

        // The key is replaced (a hand-over, a re-key after a revocation).
        let fresh = [8u8; 32];
        let mut next = state.clone();
        next.group_key = Some(hex_encode(&fresh));
        write_state(dir.path(), &next).expect("write the state");
        assert_eq!(
            credentials.group_key(),
            Some(fresh),
            "the running client seals under the key the group has now"
        );
    }

    #[test]
    fn only_the_pair_that_opened_the_group_can_agree_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let device = device(dir.path()).expect("the device");
        let me = device.device_id().to_owned();
        let peers = |seed: &str, peer: &str| zc::pairing::Peers {
            device_id: me.clone(),
            groups: vec!["ab".repeat(16)],
            peers: Vec::new(),
            key_peer: Some(peer.to_owned()),
            key_seed: Some(seed.to_owned()),
            revoked_groups: Vec::new(),
        };

        // The device that opened the group agrees the key with the one that
        // typed the code.
        assert_eq!(
            partner_of(&peers(&me, "peer"), &device).as_deref(),
            Some("peer"),
            "the seed's partner is the peer"
        );
        // The device that typed the code agrees it with the one that opened
        // the group.
        assert_eq!(
            partner_of(&peers("seed", &me), &device).as_deref(),
            Some("seed"),
            "the peer's partner is the seed"
        );
        // A device that joined LATER is neither: the key is X25519 over the
        // pair that opened the group, so it has to be handed the key by a
        // member. Agreeing one against the peer anyway produced a key that
        // opens nothing — and a device that sealed rows under it was
        // unreadable to the whole group.
        assert_eq!(
            partner_of(&peers("seed", "peer"), &device),
            None,
            "a late joiner must not agree a key"
        );
        assert!(!is_pair_member(&peers("seed", "peer"), &device));
        assert!(is_pair_member(&peers(&me, "peer"), &device));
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
            key_from_delivery: true,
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

    /// The platform's name for the phone is the default; a name the user set
    /// is theirs, and no later default may take it back.
    #[test]
    fn the_users_name_outranks_the_models_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().to_string();

        pairing_set_default_name(path.clone(), "iPhone 15 Pro".to_owned())
            .expect("the model's name");
        let device = pairing_device(path.clone(), String::new()).expect("the device");
        assert_eq!(device.name, "iPhone 15 Pro", "the model is the name");

        write_private(dir.path(), NAME_FILE, "小王的 iPhone").expect("the name");
        let device = pairing_device(path.clone(), String::new()).expect("the device");
        assert_eq!(device.name, "小王的 iPhone", "the user set this one");

        // A later default does not take it back.
        pairing_set_default_name(path.clone(), "iPad".to_owned()).expect("the model's name");
        let device = pairing_device(path, String::new()).expect("the device");
        assert_eq!(device.name, "小王的 iPhone", "the user's name stays");
    }

    /// The relay's rules, mirrored: the same name has to work on the phone
    /// and on the desktop.
    #[test]
    fn a_name_has_to_be_something_the_relay_accepts() {
        assert!(checked_name("  Pixel 8 Pro  ").is_ok(), "the name is trimmed");
        assert_eq!(checked_name("  Pixel 8 Pro  ").unwrap(), "Pixel 8 Pro");
        assert!(checked_name("   ").is_err(), "an empty name is no name");
        assert!(checked_name("").is_err(), "an empty name is no name");
        assert!(checked_name(&"x".repeat(NAME_LEN)).is_ok(), "64 characters fit");
        assert!(checked_name(&"x".repeat(NAME_LEN + 1)).is_err(), "65 do not");
        assert!(
            checked_name("Pixel\n8").is_err(),
            "a name cannot hold control characters"
        );
    }

    /// The model's name is a default: it is worth less than the user's, so it
    /// is made to fit rather than refused.
    #[test]
    fn a_models_name_is_made_to_fit() {
        assert_eq!(sanitize_name("  Pixel 8 Pro  ").as_deref(), Some("Pixel 8 Pro"));
        assert_eq!(sanitize_name("Pixel\n8").as_deref(), Some("Pixel8"));
        assert_eq!(sanitize_name("   "), None, "nothing to say");
        let long = sanitize_name(&"x".repeat(NAME_LEN + 10)).expect("a name");
        assert_eq!(long.chars().count(), NAME_LEN, "it is cut to fit");
    }
}
