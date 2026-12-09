//! Device pairing: the engine's half of `docs/plans/2026-12-02-device-pairing.md`.
//!
//! A device is identified by its own Ed25519/X25519 key pair (never an account).
//! Pairing it with another device puts both in a **group**; the group's
//! symmetric key is agreed between the two devices with X25519, and carried
//! by the relay as ciphertext only.
//!
//! Pairing is two steps and no approval: device A shows a six-digit
//! **match code**, device B types it, and the two are in the same group. The code is
//! the permission — whoever types it is let in — but it is not a key: the
//! group key is X25519 over the two devices' key-agreement keys, so the
//! relay never holds it and a code that leaks buys a seat, never the contents.
//!
//! What lives here:
//!
//! - [`Pairing`] — the device identity (from `nia-client`'s `pairing` module,
//!   the same code the mobile SDK uses), the persisted group, and the
//!   `/pair/*` calls the RPC layer exposes.
//! - The one rule the relay cannot enforce: **keys are generated here** (or
//!   agreed here) and handed to the relay already wrapped. A device that
//!   joins a group which already has a key is given it by a member, the same
//!   way a revocation hands the survivors a fresh one.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use nia_client::pairing::{
    DeviceIdentity, GroupKey, KeyDelivery, MatchCode, PairingError, Peers,
    CODE_TTL_SECS, RELAY_AUDIENCE, RELAY_JWT_TTL_SECS,
};

use crate::EngineError;

/// The pairing state file (`{data_dir}/pairing.json`, mode 0600). It holds the
/// group id and the group key — key material, hence the permissions.
pub const PAIRING_FILE: &str = "pairing.json";

/// The file this device's own name is kept in, next to its identity: the
/// name the relay and the other devices see.
const NAME_FILE: &str = "device-name";

/// How long a device's name may be.
const NAME_LEN: usize = 64;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

/// What this device knows about its pairing, safe to show in a UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingStatus {
    pub device_id: String,
    /// `None` until a match code puts this device in a group.
    pub group_id: Option<String>,
    /// Whether this device is in a group *and* holds its key: a device that
    /// joined a group which already had one waits for a member to hand the
    /// key over, and it is not usable until then.
    pub paired: bool,
    /// The group key has not arrived yet.
    pub awaiting_key: bool,
    pub name: String,
    pub relay_url: String,
    /// Whether the relay answered the last question.
    ///
    /// The local state is the truth of what this device knows; the relay
    /// only adds what it holds (a wrapped key, a membership). A relay that
    /// is down does not unpair the device — it only means nothing new
    /// arrived.
    pub relay_reachable: bool,
}

/// A match code this device minted, plus when it stops working.
///
/// Six digits, read out or typed in: there is nothing to scan, so there is no
/// picture either.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCodeView {
    /// The six digits (eighteen, for a code minted before the width changed).
    pub code: String,
    /// The group the code opens.
    pub group_id: String,
    pub expires_at: i64,
}

/// The answer to joining another device's code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinView {
    /// The group the code opened.
    pub group_id: String,
    pub expires_at: i64,
    /// The group already had a key, so this device cannot agree one: a
    /// member has to hand it over.
    pub needs_key: bool,
}

/// A device sharing a group with this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerView {
    pub device_id: String,
    pub name: Option<String>,
    pub last_seen: Option<i64>,
    /// The peer's key-agreement public key: the group key is agreed with it.
    pub kex_pub: Option<String>,
}

/// The answer to a revocation: who was removed and who was re-keyed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RevocationView {
    pub revoked: String,
    pub group_ids: Vec<String>,
    pub delivered: usize,
}

/// Persisted: the group this device is in and its key.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairingFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_id: Option<String>,
    /// Hex of the 32-byte group key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group_key: Option<String>,
    /// The group this device is opening with a match code: the same group
    /// until somebody joins it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opening_group: Option<String>,
    /// The group key has not arrived yet: it comes from a member, not from
    /// an agreement between two devices.
    #[serde(default)]
    awaiting_key: bool,
    /// The peers this device has already handed the group key to. The relay
    /// hands each key over once, so the list keeps the device from sending
    /// the same key again and again.
    #[serde(default)]
    key_delivered: Vec<String>,
    /// The current key came from a member that handed it over — not from
    /// this device agreeing one with the pair that opened the group. A
    /// device outside that pair can only get the key this way, so a key
    /// this device agreed itself is the wrong one (see [`Pairing::sync`]).
    #[serde(default)]
    key_from_delivery: bool,
}

/// The engine's pairing service. One per [`crate::Auth`]; cheap to clone by `Arc`.
pub struct Pairing {
    device: DeviceIdentity,
    relay_url: String,
    /// The name other devices see: the one the user set, else this
    /// machine's name.
    name: Mutex<String>,
    path: PathBuf,
    state: Mutex<PairingFile>,
    /// The group a legacy account tree was moved to
    /// ([`crate::profile::migrate_legacy_orgs`]): a first code proposes it, so
    /// the data this installation already has joins the group it pairs.
    legacy_group: Option<String>,
    /// Injectable for tests; wall clock otherwise.
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Whether the relay took this device's key attestation this run. The
    /// key does not change, so once is enough; a failure is retried on the
    /// next sync (an older relay answers 404).
    attested: AtomicBool,
}

impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing")
            .field("device_id", &self.device_id())
            .field("group_id", &self.group_id())
            .finish_non_exhaustive()
    }
}

/// The pairing state as the sync layer's key source.
///
/// The group key is read fresh at every use, so an approval (a new key for
/// the group) or a revocation (a new key for the survivors) takes effect at
/// once — no restart, no stale ciphertext.
#[derive(Debug, Clone, Default)]
pub struct PairingKeySource {
    pairing: Option<Arc<Pairing>>,
}

impl PairingKeySource {
    /// The source for this device's pairing service (none = unpaired).
    pub fn new(pairing: Option<Arc<Pairing>>) -> Self {
        Self { pairing }
    }
}

impl nia_sync::cipher::GroupKeySource for PairingKeySource {
    fn group_key(&self) -> Option<[u8; 32]> {
        self.pairing
            .as_ref()
            .and_then(|pairing| pairing.group_key())
            .map(|key| *key.as_bytes())
    }

    /// A device in a group without a key must fail loudly: it cannot seal
    /// anything, and it must not fall back to sending in the clear.
    fn in_group(&self) -> bool {
        self.pairing
            .as_ref()
            .and_then(|pairing| pairing.group_id())
            .is_some()
    }

    /// This device's workspace is a group's, so the rows of other devices
    /// are in it — and stop being there the moment the group does.
    ///
    /// A device without a pairing identity (dev mode, a local profile) has
    /// no group: everything in its registry is its own, and nothing of
    /// another device's is ever in it.
    fn group_scoped(&self) -> bool {
        self.pairing.is_some()
    }
}

impl Pairing {
    /// Load this device's identity and group from `data_dir`, creating the
    /// identity on first run (mode 0600).
    pub fn load(data_dir: &Path, relay_url: &str) -> Result<Self, PairingError> {
        let device = DeviceIdentity::load_or_create(data_dir)?;
        let path = data_dir.join(PAIRING_FILE);
        let state = read_state(&path)?;
        // Migration (`docs/plans/2026-12-02-device-pairing.md`): an
        // installation that signed in before has its data in `orgs/`; move it
        // to the group tree once, and let the first code propose that group.
        let legacy_group = if state.group_id.is_none() {
            match crate::profile::migrate_legacy_orgs(data_dir, device.device_id()) {
                Ok(group) => group,
                Err(error) => {
                    tracing::warn!(error = %error, "could not move legacy organizations");
                    None
                }
            }
        } else {
            None
        };
        Ok(Self {
            device,
            relay_url: relay_url.trim_end_matches('/').to_owned(),
            name: Mutex::new(kept_name(data_dir)),
            path,
            state: Mutex::new(state),
            legacy_group,
            now: Arc::new(now_secs),
            attested: AtomicBool::new(false),
        })
    }

    /// Same as [`Pairing::load`], with a pinned clock (tests).
    pub fn with_clock(
        data_dir: &Path,
        relay_url: &str,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Result<Self, PairingError> {
        let mut pairing = Self::load(data_dir, relay_url)?;
        pairing.now = now;
        Ok(pairing)
    }

    pub fn device_id(&self) -> &str {
        self.device.device_id()
    }

    pub fn name(&self) -> String {
        lock(&self.name).clone()
    }

    /// The name this device goes by, as the user set it: kept in the data
    /// dir (`device-name`), so it outlives the app, and pushed to the relay,
    /// which is where the group's other devices read it from.
    pub async fn set_name(&self, name: &str) -> Result<String, PairingError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(PairingError::Rejected("a device needs a name".into()));
        }
        if name.len() > NAME_LEN {
            return Err(PairingError::Rejected(format!(
                "a device's name is at most {NAME_LEN} characters"
            )));
        }
        if name.chars().any(char::is_control) {
            return Err(PairingError::Rejected(
                "a device's name cannot hold control characters".into(),
            ));
        }
        // The relay keeps the name it shows for a device: a rename that stops
        // here would leave the group's other devices with the old one.
        if self.group_id().is_some() {
            nia_client::pairing::set_name(&self.relay_url, &self.device, name).await?;
        }
        let path = self.path.with_file_name(NAME_FILE);
        std::fs::write(&path, format!("{name}\n"))
            .map_err(|error| PairingError::Rejected(format!("could not keep the name: {error}")))?;
        set_private(&path);
        *lock(&self.name) = name.to_owned();
        Ok(name.to_owned())
    }

    pub fn relay_url(&self) -> &str {
        &self.relay_url
    }

    pub fn group_id(&self) -> Option<String> {
        lock(&self.state).group_id.clone()
    }

    /// Whether this device has any reason to look at the relay's pairing
    /// state: it is in a group, or it opened one and is waiting for somebody
    /// to type the code.
    ///
    /// A device that has never paired has nothing to collect and nothing to
    /// hand over, so the periodic check skips it entirely.
    pub fn looks_for_a_group(&self) -> bool {
        let state = lock(&self.state);
        state.group_id.is_some() || state.opening_group.is_some()
    }

    /// The group this device is in, whether or not it holds the group's key.
    ///
    /// A device that joined a group which already had a key is in the group
    /// (the relay says so) but cannot open anything until a member hands the
    /// key over. It is still a member: it belongs to that group's workspace,
    /// and the chats it already has live there.
    pub fn member_group_id(&self) -> Option<String> {
        lock(&self.state).group_id.clone()
    }

    /// The group key, for the sync encryption layer. Never leaves this process.
    pub fn group_key(&self) -> Option<GroupKey> {
        lock(&self.state)
            .group_key
            .as_deref()
            .and_then(|hex| hex32(hex).ok())
            .map(GroupKey::from_bytes)
    }

    pub fn status(&self) -> PairingStatus {
        let state = lock(&self.state);
        PairingStatus {
            device_id: self.device_id().to_owned(),
            paired: state.group_id.is_some() && state.group_key.is_some(),
            group_id: state.group_id.clone(),
            awaiting_key: state.awaiting_key,
            name: self.name(),
            relay_url: self.relay_url.clone(),
            // The local state says nothing about the relay; the caller that
            // asked the relay sets this.
            relay_reachable: true,
        }
    }

    /// A fresh short-lived bearer for the relay (no refresh token, no session).
    pub fn relay_jwt(&self) -> String {
        self.device.relay_jwt(RELAY_AUDIENCE, (self.now)())
    }

    /// This bearer's expiry, for clients that cache it.
    pub fn relay_jwt_expiry(&self) -> i64 {
        (self.now)() + RELAY_JWT_TTL_SECS
    }

    // -- pairing operations ------------------------------------------------

    /// Open a group with a six-digit match code.
    ///
    /// The code is registered with the relay, which keeps only its stretched
    /// verifier — keyed by a secret of its own, so a stolen database cannot
    /// be used to check a guess: whoever types the code is let in, and the
    /// relay still cannot read the code back out of its own database.
    pub async fn new_code(&self) -> Result<PairingCodeView, PairingError> {
        let before = self.group_id();
        let group_id = match before.clone() {
            Some(id) => id,
            None => self
                .opening_group()
                .or_else(|| self.legacy_group.clone())
                .unwrap_or_else(random_group_id),
        };
        let code = MatchCode::generate();
        let salt = MatchCode::new_salt();
        // Remember the group *before* asking the relay. If the answer is lost,
        // the code may still have been registered; without this the next code
        // would propose a different group and leave the first one orphaned.
        {
            let mut state = lock(&self.state);
            state.opening_group = Some(group_id.clone());
        }
        self.persist()?;
        match nia_client::pairing::register_code(
            &self.relay_url,
            &self.device,
            &code,
            &salt,
            &group_id,
            Some(&self.name()),
        )
        .await
        {
            Ok(()) => {}
            Err(error) if error.answer_may_be_lost() && before.is_none() => {
                // The request may have been delivered and only the answer
                // lost. A device that was in no group can tell: the register
                // is what put it in this one.
                if self.relay_has_membership(&group_id).await {
                    tracing::warn!(
                        %error,
                        "pairing: the match code was registered despite a lost answer"
                    );
                } else {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
        Ok(PairingCodeView {
            code: code.as_str().to_owned(),
            group_id,
            expires_at: (self.now)() + CODE_TTL_SECS,
        })
    }

    /// Type another device's match code and join the group it opens.
    ///
    /// There is nobody to approve it: the code is the permission. The two
    /// devices agree the group key with X25519, so the joiner is in the group
    /// and can decrypt it — but the relay never held the key and never saw
    /// anything that could reconstruct it.
    pub async fn join(&self, code_text: &str) -> Result<JoinView, PairingError> {
        let code = MatchCode::parse(code_text)?;
        let before = self.group_id();
        let receipt = match nia_client::pairing::join_group(
            &self.relay_url,
            &code,
            &self.device,
            Some(&self.name()),
        )
        .await
        {
            Ok(receipt) => receipt,
            Err(error) if error.answer_may_be_lost() => {
                // The relay may have taken the join and only the answer was
                // lost. A device that was in no group can tell: see below.
                if let Some(view) = self.joined_after_lost_answer(before.as_deref()).await {
                    return Ok(view);
                }
                self.clear_awaiting_key();
                return Err(error);
            }
            Err(error) => {
                // The join did not take. Whatever this device was waiting
                // for, this attempt did not start it: a leftover "waiting
                // for the group key" must not outlive the attempt, or the
                // interface keeps waiting for a key that nobody is going
                // to deliver.
                self.clear_awaiting_key();
                return Err(error);
            }
        };
        if receipt.needs_key {
            // The group already had a key: a member hands it over.
            {
                let mut state = lock(&self.state);
                state.group_id = Some(receipt.group_id.clone());
                state.awaiting_key = true;
            }
            self.persist()?;
        } else {
            // The opener's key is only accepted with its attestation: the
            // relay hands it over, so an unverified key is a key the relay
            // could have chosen — and it would then know the group key.
            let peer = receipt.verified_peer_kex()?;
            let key = self.device.agree_group_key(&peer)?;
            self.adopt(&receipt.group_id, &key)?;
        }
        Ok(JoinView {
            group_id: receipt.group_id,
            expires_at: receipt.expires_at,
            needs_key: receipt.needs_key,
        })
    }

    /// Every device sharing a group with this one.
    pub async fn peers(&self) -> Result<Vec<PeerView>, PairingError> {
        let group = self.group_id();
        let view = match nia_client::pairing::peers(&self.relay_url, &self.device, group.as_deref())
            .await
        {
            Ok(view) => view,
            Err(error) if relay_forgets(&error) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        Ok(view
            .peers
            .into_iter()
            .map(|peer| PeerView {
                device_id: peer.device_id,
                name: peer.name,
                last_seen: peer.last_seen,
                kex_pub: peer.kex_pub,
            })
            .collect())
    }

    /// Remove a device from every shared group.
    ///
    /// The group's key stays as it is. Everything in the group's rooms is
    /// sealed with that key — the chat log, the titles, the paths — so a
    /// new key does not lock the members out of their own history, it
    /// leaves every row written under the old one unreadable for good. The
    /// removed device is out of the group at the relay, which is what stops
    /// it: it cannot reach the group's rooms, and the relay closes the
    /// sockets it had opened.
    ///
    /// What the removed device keeps is the key itself, and with it the
    /// content it had already read. Rotating the key would take that away,
    /// at the price of the group's own history: every row written under the
    /// old key — every title, every conversation — would be unreadable for
    /// the members that are left, on their own machines. The group's history
    /// is worth more than the old key is worth, so the key stays and the
    /// access control rests on the relay's membership.
    ///
    /// The removed device's own rows leave the group with it — the relay
    /// tombstones them — so the group stops listing the sessions of a
    /// machine that is gone.
    pub async fn revoke(&self, target: &str) -> Result<RevocationView, PairingError> {
        let revocation = nia_client::pairing::revoke(&self.relay_url, &self.device, target).await?;
        Ok(RevocationView {
            revoked: revocation.revoked,
            group_ids: revocation.group_ids,
            delivered: 0,
        })
    }

    /// Collect what the relay knows about this device: a key a member handed
    /// over, the group it is in, and the key agreed with the device that
    /// opened it.
    ///
    /// Three ways to end up with the group's key, in the order they are tried:
    ///
    /// - a member delivered it (a re-key after a revocation, or a joiner that
    ///   joined a group which already had one);
    /// - this device agreed it with the device that opened the group, which is
    ///   what the first pair does;
    /// - nothing yet: the device opened the group and is waiting for somebody
    ///   to type the code.
    pub async fn sync(&self) -> Result<PairingStatus, PairingError> {
        // Publish the signature that binds this device's key-agreement key to
        // its identity. A device that paired before attestations existed
        // carries none on the relay, and a peer that cannot verify a key
        // skips it whenever a group key is handed out (a joiner's first key,
        // a revocation's re-key). Say it once per run, before anyone asks.
        self.attest_key().await;

        let deliveries = match nia_client::pairing::fetch_keys(&self.relay_url, &self.device).await {
            Ok(deliveries) => deliveries,
            Err(error) if relay_forgets(&error) => Vec::new(),
            Err(error) => return Err(error),
        };
        // The group whose key the relay has just handed over. The relay
        // serves a key to the members of that group and to nobody else, so
        // a device that receives one IS in that group — whatever the peers
        // list says a moment later.
        let mut delivered: Option<String> = None;
        for delivery in deliveries {
            if let Some(key) = self.unwrap_delivery(&delivery) {
                self.adopt_from(&delivery.group_id, &key, true)?;
                delivered = Some(delivery.group_id.clone());
            }
        }

        let group = self.group_id();
        let view = match nia_client::pairing::peers(&self.relay_url, &self.device, group.as_deref())
            .await
        {
            Ok(view) => view,
            Err(error) if relay_forgets(&error) => return Ok(self.status()),
            Err(error) => return Err(error),
        };

        // The group this device is in. A merge renames it: the relay folds
        // the groups together and the old id stops existing, so a device that
        // keeps the id it had would keep pushing its registry into a room
        // that is no longer there — and would never learn the group's key
        // from the peers it is now listed under. Follow the relay: it is
        // the one that says which group this device is in.
        match self.group_id() {
            None => {
                if let Some(group) = view.groups.first() {
                    let mut state = lock(&self.state);
                    state.group_id = Some(group.clone());
                    drop(state);
                    self.persist()?;
                }
            }
            Some(current) if !view.groups.contains(&current) => {
                if delivered.as_deref() == Some(current.as_str()) {
                    // The relay has just handed this device the key for this
                    // group, and it hands keys to the group's members only:
                    // the device IS in the group, whatever the peers list
                    // says. Keep the group.
                } else if let Some(group) = view.groups.first() {
                    // The relay folded this device's group into another one.
                    tracing::warn!(
                        "pairing: the group this device was in no longer exists; it was merged into another"
                    );
                    let mut state = lock(&self.state);
                    state.group_id = Some(group.clone());
                    drop(state);
                    self.persist()?;
                } else {
                    // The relay knows this device for no group at all. Either
                    // it was removed from the group it was in, or the group
                    // is a ghost (a relay that lost its database, a group
                    // that was deleted).
                    //
                    // Either way the group is gone as far as the relay is
                    // concerned, and keeping it is worse than forgetting it:
                    // the device would keep pushing to a room it is not in,
                    // every answer would refuse it, and the interface would
                    // show an error that never clears. Forget the group — so
                    // the device says "not paired" and can be paired again.
                    let removed = view.revoked_groups.iter().any(|group| group == &current);
                    if removed {
                        tracing::warn!(
                            "pairing: this device was removed from the group; forgetting it"
                        );
                    } else {
                        tracing::warn!(
                            "pairing: the relay knows this device for no group; forgetting the group it remembered"
                        );
                    }
                    {
                        let mut state = lock(&self.state);
                        state.group_id = None;
                        // The KEY stays, and that is deliberate: the rows
                        // this device wrote are sealed with it, and they are
                        // the device's own work. Forgetting the key with the
                        // membership would turn every one of them into a row
                        // nobody can read — a sidebar full of "New chat" for
                        // the device's own conversations, which is exactly
                        // what it wrote. The group is not rotated when a
                        // device is removed (the relay cannot rotate a key
                        // it never had), so the key it keeps is the group's
                        // own, and it opens nothing it could not open a
                        // moment ago.
                        //
                        // The group id is what says where this device may
                        // push, and that is gone: the device is out.
                        state.awaiting_key = false;
                        state.key_from_delivery = false;
                        state.key_delivered.clear();
                    }
                    self.persist()?;
                }
            }
            Some(_) => {}
        }

        // The key of a group opened with a match code is X25519 over the two
        // devices that opened it, so this device can agree it — as long as it
        // is one of them. A device that joined a group which already had a key
        // waits for a member instead.
        //
        // A device that IS one of the two tries again even when it is already
        // waiting: the key is derivable on its own, so waiting is never the
        // answer for it — it is only the answer when the relay's pointer has
        // moved on and the pair it is named in is not its own any more.
        if self.group_key().is_none() && (!self.awaiting_key() || self.is_pair_member(&view)) {
            if let Some(partner) = self.partner(&view) {
                if let Some(key) = self.agreed_key(&view, &partner) {
                    if let Some(group) = self.group_id() {
                        self.adopt(&group, &key)?;
                    }
                }
            }
        }

        // A key this device agreed ITSELF, on a group it is not part of the
        // pair of, is the wrong key: it opens nothing, and every row this
        // device seals under it is unreadable to the rest of the group.
        // (This is what an earlier version of the agreement did to a device
        // that joined a group which already had one.) Throw it away and
        // wait for a member to hand the real one over.
        if self.holds_a_self_derived_key_for_another_pair(&view) {
            tracing::warn!(
                "pairing: the key this device agreed is not the group's; waiting for a member to hand the right one over"
            );
            {
                let mut state = lock(&self.state);
                state.group_key = None;
                state.awaiting_key = true;
            }
            self.persist()?;
        }

        // A device that joined a group which already had a key cannot derive
        // one: a member has to hand it over. Say so, rather than leaving the
        // device merely unpaired (which reads as "not in a group").
        if self.group_key().is_none()
            && self.group_id().is_some()
            && !self.is_pair_member(&view)
        {
            let mut state = lock(&self.state);
            if !state.awaiting_key {
                state.awaiting_key = true;
                drop(state);
                self.persist()?;
            }
        }

        // A device in the group that cannot agree the key (it joined later)
        // has to be given it.
        if let (Some(group), Some(key)) = (self.group_id(), self.group_key()) {
            self.hand_over(&group, &key, &view).await?;
        }
        Ok(self.status())
    }

    /// Publish this device's key attestation, once per run.
    ///
    /// Best-effort: an older relay has no `/pair/attest` route (404), and
    /// sync must not fail over that — the device keeps working, it just
    /// cannot be verified by a peer that insists on the attestation.
    async fn attest_key(&self) {
        // A device that is in no group has no row worth refreshing (and a
        // relay that never saw it would only answer 404).
        if self.group_id().is_none() || self.attested.load(Ordering::Relaxed) {
            return;
        }
        match nia_client::pairing::attest(&self.relay_url, &self.device).await {
            Ok(()) => self.attested.store(true, Ordering::Relaxed),
            Err(error) => tracing::debug!(
                error = %error,
                "pairing: the relay did not take this device's key attestation"
            ),
        }
    }

    /// Leave the group on this device: forget the key and the membership.
    ///
    /// The identity stays, so re-pairing does not orphan local data. This is
    /// the LOCAL half; [`Self::notify_leave`] tells the relay, so the group
    /// stops routing to this device and its peers see it is gone.
    pub fn unpair(&self) -> Result<(), PairingError> {
        {
            let mut state = lock(&self.state);
            state.group_id = None;
            state.group_key = None;
            state.awaiting_key = false;
            state.key_delivered.clear();
        }
        self.persist()
    }

    /// Tell the relay this device is leaving every group it is in.
    ///
    /// Best-effort: leaving must work offline too. The relay only severs the
    /// membership — it never tombstones this device's rows (stored per device
    /// id), so the data already downloaded here (and there) is kept, and a
    /// later re-join finds it again.
    pub async fn notify_leave(&self) -> Result<(), PairingError> {
        nia_client::pairing::leave(&self.relay_url, &self.device)
            .await
            .map(|_| ())
    }

    // -- internals --------------------------------------------------------

    /// The group this device is opening with a match code.
    fn opening_group(&self) -> Option<String> {
        lock(&self.state).opening_group.clone()
    }

    /// Whether the relay lists this device as a member of `group_id`.
    ///
    /// Used after a lost answer: the membership a register or join writes is
    /// what proves the call took effect even though its answer never arrived.
    async fn relay_has_membership(&self, group_id: &str) -> bool {
        match nia_client::pairing::peers(&self.relay_url, &self.device, Some(group_id)).await {
            Ok(view) => view.groups.iter().any(|group| group == group_id),
            Err(_) => false,
        }
    }

    /// After a join whose answer was lost, ask the relay what happened.
    ///
    /// [`sync`](Self::sync) is the same adoption the periodic check runs: it
    /// takes the group the relay lists, agrees the key with the device that
    /// opened it, and notices a group that already had a key. A device that
    /// was in no group before the call is in one now only if the join took
    /// effect, so that is what proves it; a device that was already in one
    /// cannot tell this way and keeps the error.
    async fn joined_after_lost_answer(&self, before: Option<&str>) -> Option<JoinView> {
        if before.is_some() {
            return None;
        }
        let status = self.sync().await.ok()?;
        let group_id = status.group_id?;
        tracing::warn!("pairing: the join took effect despite a lost answer");
        Some(JoinView {
            group_id,
            // The code was spent by the join; this only feeds the "waiting
            // for the key" countdown, so the code's own lifetime is the
            // right bound.
            expires_at: (self.now)() + CODE_TTL_SECS,
            needs_key: status.awaiting_key,
        })
    }

    /// Whether this device is waiting for a member to hand the group key over.
    fn awaiting_key(&self) -> bool {
        lock(&self.state).awaiting_key
    }

    /// Stop waiting for a group key.
    ///
    /// The wait belongs to the attempt that started it: when that attempt
    /// ends without a key, the wait has to end with it. Keeping it makes a
    /// device look "paired but waiting" for ever — and nothing will ever
    /// come, because the attempt is over.
    fn clear_awaiting_key(&self) {
        let mut state = lock(&self.state);
        if !state.awaiting_key {
            return;
        }
        state.awaiting_key = false;
        drop(state);
        if let Err(error) = self.persist() {
            tracing::warn!(error = %error, "pairing: could not keep the cleared wait");
        }
    }

    /// The device this one agreed the group key with.
    ///
    /// The relay names both ends of the pair: the device that opened the group
    /// (the seed) and the device that typed the code (the peer). The group key
    /// is X25519 over THAT pair, so only those two can derive it.
    ///
    /// A device that joined the group later is neither of them, and has to be
    /// handed the key by a member. Deriving against the peer anyway (which is
    /// what this used to do for any device that was not the peer) produces a
    /// key that opens nothing: the device then seals its rows under a key no
    /// other device has, and every row it sends is unopenable to the rest of
    /// the group.
    fn partner(&self, view: &Peers) -> Option<String> {
        let me = self.device_id();
        let seed = view.key_seed.as_deref();
        let peer = view.key_peer.as_deref();
        match (seed, peer) {
            (Some(seed), Some(peer)) if seed == me && peer != me => Some(peer.to_owned()),
            (Some(seed), Some(peer)) if peer == me && seed != me => Some(seed.to_owned()),
            _ => None,
        }
    }

    /// Whether this device is one of the two that opened the group.
    ///
    /// The group key is X25519 over that pair, so a device outside it can
    /// only get the key from a member.
    fn is_pair_member(&self, view: &Peers) -> bool {
        let me = self.device_id();
        view.key_seed.as_deref() == Some(me) || view.key_peer.as_deref() == Some(me)
    }

    /// Whether the key this device holds is one it agreed ITSELF, on a group
    /// it is not part of the pair of — which means the key is wrong.
    fn holds_a_self_derived_key_for_another_pair(&self, view: &Peers) -> bool {
        let state = lock(&self.state);
        state.group_key.is_some()
            // A device that is in no group keeps the key of the group it was
            // removed from: its own rows are sealed with it, and they are
            // its own work. A key for a group this device is IN, though, and
            // that it did not get from the group, is a key the group cannot
            // open — that one is wrong, and it goes.
            && state.group_id.is_some()
            && !state.key_from_delivery
            && !self.is_pair_member(view)
    }

    /// The group key agreed with `partner`, if that device's key-agreement
    /// public key is known and attested.
    fn agreed_key(&self, view: &Peers, partner: &str) -> Option<GroupKey> {
        let peer = view.peers.iter().find(|peer| peer.device_id == partner)?;
        let kex = peer.verified_kex().ok()?;
        self.device.agree_group_key(&kex).ok()
    }

    /// Hand the group key to the peers that cannot agree it themselves.
    ///
    /// A device that joined a group which already had a key cannot derive it:
    /// the key is X25519 over the two devices that opened the group. A member
    /// wraps it to the joiner's public key and the relay carries it over,
    /// still encrypted.
    ///
    /// The hand-over repeats: the relay keeps the newest delivery per
    /// addressee, so a device that was offline when the key was first handed
    /// over still gets it on the next round. A device that never collects it
    /// would wait for ever, and would seal its rows under a key the rest of
    /// the group cannot open.
    async fn hand_over(
        &self,
        group_id: &str,
        key: &GroupKey,
        view: &Peers,
    ) -> Result<usize, PairingError> {
        let mut targets = Vec::new();
        for peer in &view.peers {
            if peer.device_id == self.device_id() {
                continue;
            }
            // The pair that opened the group agrees the key itself.
            if Some(peer.device_id.as_str()) == view.key_peer.as_deref()
                || Some(peer.device_id.as_str()) == view.key_seed.as_deref()
            {
                continue;
            }
            let Ok(kex) = peer.verified_kex() else {
                continue;
            };
            targets.push((peer.device_id.clone(), key.wrap_to(&kex)?));
        }
        if targets.is_empty() {
            return Ok(0);
        }
        nia_client::pairing::deliver_keys(&self.relay_url, &self.device, group_id, &targets).await?;
        {
            let mut state = lock(&self.state);
            for (device, _) in &targets {
                if !state.key_delivered.iter().any(|known| known == device) {
                    state.key_delivered.push(device.clone());
                }
            }
        }
        self.persist()?;
        Ok(targets.len())
    }

    fn adopt(&self, group_id: &str, key: &GroupKey) -> Result<(), PairingError> {
        self.adopt_from(group_id, key, false)
    }

    /// Take the group's key. `from_delivery` says a member handed it over
    /// (the only way a device outside the pair that opened the group can
    /// get it) — as opposed to this device agreeing one itself.
    fn adopt_from(
        &self,
        group_id: &str,
        key: &GroupKey,
        from_delivery: bool,
    ) -> Result<(), PairingError> {
        {
            let mut state = lock(&self.state);
            state.group_id = Some(group_id.to_owned());
            state.group_key = Some(hex_encode(key.as_bytes()));
            state.awaiting_key = false;
            state.key_from_delivery = from_delivery;
        }
        self.persist()
    }

    fn unwrap_delivery(&self, delivery: &KeyDelivery) -> Option<GroupKey> {
        delivery.wrapped_key.unwrap_with(&self.device).ok()
    }

    fn persist(&self) -> Result<(), PairingError> {
        let bytes = serde_json::to_vec_pretty(&*lock(&self.state))
            .map_err(|err| PairingError::Io(format!("serialize pairing state: {err}")))?;
        write_private(&self.path, &bytes)
    }

    /// This device's identity (tests wrap keys to it).
    #[cfg(test)]
    pub(crate) fn device(&self) -> &DeviceIdentity {
        &self.device
    }
}

/// Read the pairing file; a missing one is an unpaired device.
fn read_state(path: &Path) -> Result<PairingFile, PairingError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|err| PairingError::Io(format!("parse {}: {err}", path.display()))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(PairingFile::default()),
        Err(err) => Err(PairingError::Io(format!("read {}: {err}", path.display()))),
    }
}

/// Publish a file atomically, readable only by its owner (0600 on Unix).
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), PairingError> {
    let dir = path
        .parent()
        .ok_or_else(|| PairingError::Io(format!("{} has no parent", path.display())))?;
    std::fs::create_dir_all(dir).map_err(|err| PairingError::Io(err.to_string()))?;
    let temp = dir.join(format!(
        ".{}.tmp-{}-{}",
        path.file_name().and_then(|name| name.to_str()).unwrap_or(PAIRING_FILE),
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if let Err(err) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(PairingError::Io(format!("write {}: {err}", path.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn random_group_id() -> String {
    // 128 random bits, the relay's 32-hex group id shape.
    uuid::Uuid::new_v4().simple().to_string()
}

/// The relay does not know this device yet.
///
/// A device reaches the relay's tables through a pairing exchange (the claim
/// publishes both sides' keys), so a device that has not paired yet is
/// unknown to the relay. That is not a failure: the device answers from what
/// it knows locally — nothing — instead of refusing to say so.
fn relay_forgets(error: &PairingError) -> bool {
    matches!(
        error,
        PairingError::Relay { status: 401, body } if body.contains("unknown device")
    )
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn hex32(text: &str) -> Result<[u8; 32], PairingError> {
    let bytes = hex_decode(text)?;
    <[u8; 32]>::try_from(bytes.as_slice())
        .map_err(|_| PairingError::Malformed(format!("expected 32 bytes, got {}", bytes.len())))
}

fn hex_decode(text: &str) -> Result<Vec<u8>, PairingError> {
    if text.len() % 2 != 0 {
        return Err(PairingError::Malformed("odd hex length".into()));
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks(2) {
        let high = hex_digit(pair[0])?;
        let low = hex_digit(pair[1])?;
        out.push((high << 4) | low);
    }
    Ok(out)
}

fn hex_digit(byte: u8) -> Result<u8, PairingError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(PairingError::Malformed("hex digit".into())),
    }
}

/// The name this device goes by: the one the user set (kept in the data
/// dir), else this machine's name.
fn kept_name(data_dir: &std::path::Path) -> String {
    std::fs::read_to_string(data_dir.join(NAME_FILE))
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(device_name)
}

/// A file only this user reads.
fn set_private(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
}

/// This machine's name, shown to peers.
fn device_name() -> String {
    gethostname::gethostname()
        .to_string_lossy()
        .trim()
        .to_string()
        .split('.')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("Nia")
        .to_owned()
}

/// Pairing failures as engine errors.
pub fn engine_error(err: PairingError) -> EngineError {
    EngineError::Other(err.to_string())
}


#[cfg(test)]
mod tests {
    use super::*;
    use nia_client::pairing::WrappedKey;
    use std::sync::Mutex;

    #[derive(Debug)]
    struct Recorded {
        method: String,
        path: String,
        body: String,
    }

    fn find(buf: &[u8], needle: &[u8]) -> Option<usize> {
        buf.windows(needle.len()).position(|window| window == needle)
    }

    /// A throwaway relay: routes by path, records what was sent.
    async fn mock_relay(
        routes: Vec<(String, u16, String)>,
    ) -> (String, Arc<Mutex<Vec<Recorded>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let log = recorded.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let log = log.clone();
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut head_end = None;
                    let (mut method, mut path, mut content_length) =
                        (String::new(), String::new(), 0usize);
                    while head_end.is_none() {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                        if let Some(pos) = find(&buf, b"\r\n\r\n") {
                            head_end = Some(pos + 4);
                            let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
                            let mut lines = head.split("\r\n");
                            let mut request = lines.next().unwrap_or_default().split_whitespace();
                            method = request.next().unwrap_or_default().to_owned();
                            path = request.next().unwrap_or_default().to_owned();
                            for line in lines {
                                let Some((key, value)) = line.split_once(':') else {
                                    continue;
                                };
                                if key.trim().eq_ignore_ascii_case("content-length") {
                                    content_length = value.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                    let head_end = head_end.unwrap_or(buf.len());
                    while buf.len() < head_end + content_length {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let end = (head_end + content_length).min(buf.len());
                    let body = String::from_utf8_lossy(&buf[head_end.min(end)..end]).into_owned();
                    log.lock().unwrap().push(Recorded {
                        method,
                        path: path.clone(),
                        body,
                    });
                    // Routes are matched on the path alone: a query string
                    // (the group a caller asks about) is part of the
                    // request, not of the route.
                    let route_path = path.split('?').next().unwrap_or(path.as_str());
                    let (status, reply) = routes
                        .iter()
                        .find(|(route, _, _)| route == route_path)
                        .map(|(_, status, body)| (*status, body.clone()))
                        .unwrap_or((404, r#"{"error":"no route"}"#.to_owned()));
                    if status == 0 {
                        // The relay took the request and then the connection
                        // died before the answer: the request may have taken
                        // effect, and the client cannot tell.
                        let _ = socket.shutdown().await;
                        return;
                    }
                    let response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                        reply.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        (url, recorded)
    }

    fn pairing(dir: &Path, relay: &str, now: i64) -> Pairing {
        Pairing::with_clock(dir, relay, Arc::new(move || now)).unwrap()
    }

    #[test]
    fn the_sync_key_source_follows_the_pairing_state() {
        let dir = tempfile::tempdir().unwrap();
        let pairing = Arc::new(pairing(dir.path(), "http://127.0.0.1:1", 1_700_000_000));
        let source = PairingKeySource::new(Some(pairing.clone()));
        assert_eq!(
            nia_sync::cipher::GroupKeySource::group_key(&source),
            None,
            "an unpaired device has no key to seal with"
        );
        let key = GroupKey::random();
        pairing.adopt(&"aa".repeat(16), &key).unwrap();
        assert_eq!(
            nia_sync::cipher::GroupKeySource::group_key(&source),
            Some(*key.as_bytes()),
            "the group's key is what the sync layer seals with"
        );
    }

    /// A device that was removed from its group keeps the key: the rows it
    /// wrote are sealed with it, and they are its own work.
    ///
    /// Forgetting the key with the membership would leave the device unable
    /// to read a single one of them — a sidebar full of unreadable rows for
    /// the conversations it wrote itself. The group is not rotated when a
    /// device is removed, so the key it keeps is the group's own.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_removed_device_keeps_the_key_of_its_own_rows() {
        let dir = tempfile::tempdir().unwrap();
        let group = "aa".repeat(16);
        let peers = serde_json::json!({
            "deviceId": "dev-a",
            "groups": [],
            "peers": [],
            "revokedGroups": [group],
        })
        .to_string();
        let (relay, _recorded) = mock_relay(vec![
            ("/pair/attest".into(), 204, String::new()),
            ("/pair/keys".into(), 200, "{\"deliveries\":[]}".into()),
            ("/pair/peers".into(), 200, peers),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);
        let key = GroupKey::random();
        pairing.adopt(&group, &key).unwrap();

        let status = pairing.sync().await.unwrap();
        assert_eq!(status.group_id, None, "the group is forgotten");
        assert!(!status.paired, "and the device says it is not paired");
        assert_eq!(
            pairing.group_key().map(|held| *held.as_bytes()),
            Some(*key.as_bytes()),
            "but the key stays: the device's own rows are sealed with it"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_match_code_is_six_digits_and_the_relay_keeps_only_its_verifier() {
        let dir = tempfile::tempdir().unwrap();
        let (relay, recorded) = mock_relay(vec![("/pair/register".into(), 204, String::new())]).await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);

        let view = pairing.new_code().await.unwrap();
        assert_eq!(view.code.len(), 6, "a match code is six digits");
        assert!(view.code.bytes().all(|byte| byte.is_ascii_digit()));
        assert_eq!(view.group_id.len(), 32, "the group id is hex");
        assert_eq!(view.expires_at, 1_700_000_600);
        assert_eq!(pairing.group_id(), None, "a code alone creates no group");
        assert!(pairing.group_key().is_none());

        let sent = lock(&recorded).pop().unwrap();
        assert_eq!((sent.method.as_str(), sent.path.as_str()), ("POST", "/pair/register"));
        let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(body["group_id"], view.group_id);
        assert_eq!(body["device_id"], pairing.device_id());
        assert!(body["verifier"].as_str().is_some(), "the relay gets the verifier");
        assert!(
            !sent.body.contains(&view.code),
            "the code itself never reaches the relay: only its stretched copy"
        );
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The group id in the last register request the mock relay saw.
    fn registered_group(recorded: &Arc<Mutex<Vec<Recorded>>>) -> String {
        let log = lock(recorded);
        let sent = log
            .iter()
            .rev()
            .find(|sent| sent.path == "/pair/register")
            .expect("a register request");
        let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
        body["group_id"].as_str().unwrap().to_owned()
    }

    // A register whose answer never came back may still have taken effect:
    // the relay lists this device in the group. Reporting a failure there is
    // what showed "relay unreachable" while the pairing had already happened.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_lost_register_answer_is_checked_against_the_relay() {
        let dir = tempfile::tempdir().unwrap();
        // A legacy org gives the first code a known group id.
        let legacy = dir.path().join("orgs/acme/user-1");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("chats.sqlite3"), b"rows").unwrap();
        let group = crate::profile::legacy_group_id("acme");
        let peers = serde_json::json!({
            "deviceId": "x",
            "groups": [group],
            "peers": [],
        })
        .to_string();
        let (relay, _recorded) = mock_relay(vec![
            ("/pair/register".into(), 0, String::new()),
            ("/pair/peers".into(), 200, peers),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);

        let view = pairing
            .new_code()
            .await
            .expect("the code was registered despite the lost answer");
        assert_eq!(view.group_id, group);
    }

    // A register that really did not land must fail — but the group it
    // proposed is remembered, or the next code opens a second, orphaned one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_code_that_lost_its_answer_keeps_the_group_it_opened() {
        let dir = tempfile::tempdir().unwrap();
        let (relay, recorded) = mock_relay(vec![
            ("/pair/register".into(), 0, String::new()),
            ("/pair/peers".into(), 401, r#"{"error":"unknown device"}"#.into()),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);

        assert!(pairing.new_code().await.is_err(), "no membership, no code");
        let first = registered_group(&recorded);
        assert!(pairing.new_code().await.is_err());
        assert_eq!(
            registered_group(&recorded),
            first,
            "the next code proposes the same group"
        );
        let saved: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(crate::pairing::PAIRING_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(
            saved["openingGroup"],
            first,
            "the group is on disk before the relay is asked"
        );
    }

    // A join whose answer never came back may still have taken effect. A
    // device that was in no group can tell from the relay, and adopts it
    // (with the key agreed with the device that opened the group).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_lost_join_answer_is_checked_against_the_relay() {
        let dir = tempfile::tempdir().unwrap();
        let early = pairing(dir.path(), "http://127.0.0.1:1", 1_700_000_000);
        let me = early.device_id().to_owned();
        drop(early);
        let seed = DeviceIdentity::generate();
        let seed_id = seed.device_id().to_owned();
        let group = "ab".repeat(16);
        let peers = serde_json::json!({
            "deviceId": me,
            "groups": [group],
            "peers": [{
                "deviceId": seed_id,
                "kexPub": hex(&seed.kex_pub()),
                "signPub": hex(&seed.sign_pub()),
                "kexSig": seed.kex_attestation_hex(),
            }],
            "keyPeer": me,
            "keySeed": seed_id,
        })
        .to_string();
        let (relay, _recorded) = mock_relay(vec![
            ("/pair/join".into(), 0, String::new()),
            ("/pair/keys".into(), 200, r#"{"deliveries":[]}"#.into()),
            ("/pair/peers".into(), 200, peers),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);

        let view = pairing
            .join("472913")
            .await
            .expect("the join took effect despite the lost answer");
        assert_eq!(view.group_id, group);
        assert!(!view.needs_key);
        assert_eq!(pairing.group_id().as_deref(), Some(group.as_str()));
        assert!(
            pairing.group_key().is_some(),
            "the key was agreed with the device that opened the group"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_first_code_proposes_the_group_a_legacy_org_moved_to() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("orgs/acme/user-1");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("chats.sqlite3"), b"rows").unwrap();
        let (relay, _recorded) = mock_relay(vec![("/pair/register".into(), 204, String::new())]).await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);
        let group = crate::profile::legacy_group_id("acme");
        let view = pairing.new_code().await.unwrap();
        assert_eq!(view.group_id, group, "the code proposes the migrated group");
        assert!(
            dir.path()
                .join("groups")
                .join(&group)
                .join(pairing.device_id())
                .join("chats.sqlite3")
                .is_file()
        );
        // Another code before somebody joins proposes that same group, not a new
        // one.
        assert_eq!(pairing.new_code().await.unwrap().group_id, group);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn joining_agrees_the_group_key_with_the_device_that_opened_it() {
        let dir = tempfile::tempdir().unwrap();
        let owner = DeviceIdentity::generate();
        let (relay, _recorded) = mock_relay(vec![(
            "/pair/join".into(),
            200,
            format!(
                r#"{{"groupId":"2222","peerKexPub":"{}","peerSignPub":"{}","peerKexSig":"{}","peerDeviceId":"{}","needsKey":false,"expiresAt":1700000600}}"#,
                hex_encode(&owner.kex_pub()),
                hex_encode(&owner.sign_pub()),
                owner.kex_attestation_hex(),
                owner.device_id(),
            ),
        )])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);

        let join = pairing.join("472913").await.unwrap();
        assert_eq!(join.group_id, "2222");
        assert!(!join.needs_key, "the group had no key yet: the two agree one");
        assert_eq!(pairing.group_id().as_deref(), Some("2222"));
        // The key is X25519 over the two devices: the owner agrees the same
        // one, and the relay never held it.
        assert_eq!(
            pairing.group_key().unwrap().as_bytes(),
            owner.agree_group_key(&pairing.device().kex_pub()).unwrap().as_bytes(),
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_that_opened_the_group_agrees_the_key_with_the_joiner() {
        let dir = tempfile::tempdir().unwrap();
        let joiner = DeviceIdentity::generate();
        // The relay names the pair that opened the group, and this device is
        // the seed of it — so the relay names THIS device as the seed. (A
        // device that joined later is named as neither, and has to be handed
        // the key by a member instead.)
        let probe = pairing(dir.path(), "http://127.0.0.1:1", 1_700_000_000);
        let me = probe.device_id().to_owned();
        let (relay, _recorded) = mock_relay(vec![
            ("/pair/keys".into(), 200, r#"{"deliveries":[]}"#.to_owned()),
            (
                "/pair/peers".into(),
                200,
                format!(
                    r#"{{"deviceId":"{me}","groups":["2222"],"keySeed":"{me}","keyPeer":"{other}",
                         "peers":[{{"deviceId":"{other}","kexPub":"{kex}","signPub":"{sign}","kexSig":"{sig}","groups":["2222"]}}]}}"#,
                    me = me,
                    other = joiner.device_id(),
                    kex = hex_encode(&joiner.kex_pub()),
                    sign = hex_encode(&joiner.sign_pub()),
                    sig = joiner.kex_attestation_hex(),
                ),
            ),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);

        let status = pairing.sync().await.unwrap();
        assert!(status.paired, "the group and its key are both known");
        assert_eq!(
            pairing.group_key().unwrap().as_bytes(),
            joiner.agree_group_key(&pairing.device().kex_pub()).unwrap().as_bytes(),
            "both sides derive the same key"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_that_joined_later_waits_for_the_key_instead_of_agreeing_one() {
        let dir = tempfile::tempdir().unwrap();
        let seed = DeviceIdentity::generate();
        let peer = DeviceIdentity::generate();
        // The relay names the pair that opened the group. This device is
        // neither of them: it joined later, so the key has to be handed to
        // it by a member.
        let probe = pairing(dir.path(), "http://127.0.0.1:1", 1_700_000_000);
        let me = probe.device_id().to_owned();
        let (relay, _recorded) = mock_relay(vec![
            ("/pair/keys".into(), 200, r#"{"deliveries":[]}"#.to_owned()),
            (
                "/pair/peers".into(),
                200,
                format!(
                    r#"{{"deviceId":"{me}","groups":["2222"],"keySeed":"{seed}","keyPeer":"{peer}",
                         "peers":[{{"deviceId":"{seed}","kexPub":"{kex}","signPub":"{sign}","kexSig":"{sig}","groups":["2222"]}}]}}"#,
                    me = me,
                    seed = seed.device_id(),
                    peer = peer.device_id(),
                    kex = hex_encode(&seed.kex_pub()),
                    sign = hex_encode(&seed.sign_pub()),
                    sig = seed.kex_attestation_hex(),
                ),
            ),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);

        let status = pairing.sync().await.unwrap();
        assert!(
            pairing.group_key().is_none(),
            "a late joiner must not agree a key: the one it agreed opens nothing"
        );
        assert!(
            status.awaiting_key,
            "it waits for a member to hand the key over"
        );
        assert!(!status.paired, "and it is not usable until the key arrives");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_joiner_adopts_the_group_from_a_delivered_key() {
        let dir = tempfile::tempdir().unwrap();
        let probe = pairing(dir.path(), "http://127.0.0.1:1", 1_700_000_000);
        let group = "cc".repeat(16);
        let key = GroupKey::random();
        let wrapped = key.wrap_to(&probe.device().kex_pub()).unwrap();
        let (relay, _recorded) = mock_relay(vec![
            (
                "/pair/keys".into(),
                200,
                format!(
                    r#"{{"deliveries":[{{"groupId":"{group}","wrappedKey":{},"createdAt":1}}]}}"#,
                    serde_json::to_string(&wrapped).unwrap()
                ),
            ),
            ("/pair/peers".into(), 200, r#"{"deviceId":"me","groups":[],"peers":[]}"#.to_owned()),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);
        let status = pairing.sync().await.unwrap();
        assert!(status.paired);
        assert_eq!(status.group_id.as_deref(), Some(group.as_str()));
        assert_eq!(
            pairing.group_key().unwrap().as_bytes(),
            key.as_bytes(),
            "the delivered key opens the group"
        );
    }

    /// A device publishes the signature that binds its key-agreement key to
    /// its identity, once per run: a peer cannot verify a device that never
    /// published one, and skips it when the group's key is handed out.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sync_publishes_this_devices_key_attestation_once() {
        let dir = tempfile::tempdir().unwrap();
        let (relay, recorded) = mock_relay(vec![
            ("/pair/attest".into(), 200, r#"{"kexPub":"00"}"#.to_owned()),
            ("/pair/keys".into(), 200, r#"{"deliveries":[]}"#.to_owned()),
            (
                "/pair/peers".into(),
                200,
                r#"{"deviceId":"me","groups":[],"peers":[]}"#.to_owned(),
            ),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);
        // A paired device (the attestation is only worth publishing in a group).
        pairing
            .adopt(&"dd".repeat(16), &GroupKey::random())
            .unwrap();

        pairing.sync().await.unwrap();
        pairing.sync().await.unwrap();
        let attestations = recorded
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.path == "/pair/attest")
            .count();
        assert_eq!(attestations, 1, "the key does not change: one per run");
    }

    /// A member that holds the group's key hands it over to the devices that
    /// cannot agree it themselves — and it keeps handing it over, because a
    /// device that was offline when the key was first offered has to be able
    /// to pick it up on a later round. The relay keeps the newest delivery
    /// per device, so the repeat costs one row, not a pile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_member_hands_the_key_over_again_so_a_late_joiner_still_gets_it() {
        let dir = tempfile::tempdir().unwrap();
        let peer = DeviceIdentity::generate();
        let joiner = DeviceIdentity::generate();
        let probe = pairing(dir.path(), "http://127.0.0.1:1", 1_700_000_000);
        let me = probe.device_id().to_owned();
        let (relay, recorded) = mock_relay(vec![
            ("/pair/keys".into(), 200, r#"{"deliveries":[]}"#.to_owned()),
            ("/pair/key".into(), 204, String::new()),
            (
                "/pair/peers".into(),
                200,
                format!(
                    r#"{{"deviceId":"{me}","groups":["2222"],"keySeed":"{me}","keyPeer":"{peer}",
                         "peers":[{{"deviceId":"{peer}","kexPub":"{kex}","signPub":"{sign}","kexSig":"{sig}","groups":["2222"]}},
                                  {{"deviceId":"{joiner}","kexPub":"{jkex}","signPub":"{jsign}","kexSig":"{jsig}","groups":["2222"]}}]}}"#,
                    me = me,
                    peer = peer.device_id(),
                    kex = hex_encode(&peer.kex_pub()),
                    sign = hex_encode(&peer.sign_pub()),
                    sig = peer.kex_attestation_hex(),
                    joiner = joiner.device_id(),
                    jkex = hex_encode(&joiner.kex_pub()),
                    jsign = hex_encode(&joiner.sign_pub()),
                    jsig = joiner.kex_attestation_hex(),
                ),
            ),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);

        assert!(pairing.sync().await.unwrap().paired);
        let handovers = |log: &Arc<Mutex<Vec<Recorded>>>| {
            log.lock()
                .unwrap()
                .iter()
                .filter(|entry| entry.path == "/pair/key")
                .count()
        };
        assert_eq!(handovers(&recorded), 1, "the joiner is handed the key");
        assert!(
            recorded
                .lock()
                .unwrap()
                .iter()
                .filter(|entry| entry.path == "/pair/key")
                .all(|entry| entry.body.contains(&joiner.device_id())),
            "and it is the joiner that gets it, not the pair"
        );

        // The next round hands it over again: the joiner may have been
        // offline the first time.
        assert!(pairing.sync().await.unwrap().paired);
        assert_eq!(handovers(&recorded), 2, "the hand-over repeats");
    }

    /// A device that typed a code into a group that already had a key is in
    /// that group's membership, but not yet able to sync through it: the key
    /// comes later (`awaiting_key`). The engine's auth status must keep it out
    /// of the group until then — the UI waits on `org_id` to know pairing is
    /// done, and leaving early would stop the polling that collects the key.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_keyless_joiner_is_in_no_group_until_the_key_arrives() {
        let dir = tempfile::tempdir().unwrap();
        // The identity is created first so the relay's delivery can be wrapped
        // to it before the Auth (which loads the same identity) is built.
        let joiner = pairing(dir.path(), "http://127.0.0.1:1", 1_700_000_000);
        let owner = DeviceIdentity::generate();
        let group = "cc".repeat(16);
        let key = GroupKey::random();
        let wrapped = key.wrap_to(&joiner.device().kex_pub()).unwrap();
        let (relay, _recorded) = mock_relay(vec![
            (
                "/pair/join".into(),
                200,
                format!(
                    r#"{{"groupId":"{group}","peerKexPub":"{}","peerDeviceId":"{}","needsKey":true,"expiresAt":1700000600}}"#,
                    hex_encode(&owner.kex_pub()),
                    owner.device_id(),
                ),
            ),
            (
                "/pair/keys".into(),
                200,
                format!(
                    r#"{{"deliveries":[{{"groupId":"{group}","wrappedKey":{},"createdAt":1}}]}}"#,
                    serde_json::to_string(&wrapped).unwrap()
                ),
            ),
            ("/pair/peers".into(), 200, r#"{"deviceId":"me","groups":[],"peers":[]}"#.to_owned()),
        ])
        .await;

        let mut config = crate::auth::AuthConfig::new(relay, dir.path());
        config.pairing = true;
        let auth = crate::auth::Auth::new(config);
        assert_eq!(auth.state().org_id(), None, "no group before joining");

        let join = auth.pairing_join("472913").await.unwrap();
        assert!(join.needs_key, "the group already had a key");
        assert_eq!(
            auth.state().org_id(),
            None,
            "joined, but keyless: not a group it can sync through yet"
        );

        let status = auth.pairing_status().await.unwrap();
        assert!(status.paired, "the delivered key makes it paired");
        assert_eq!(
            auth.state().org_id().as_deref(),
            Some(group.as_str()),
            "the group is announced once the key is in hand"
        );
        assert_eq!(auth.pairing().unwrap().group_key().unwrap().as_bytes(), key.as_bytes());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn revoking_leaves_the_group_key_alone() {
        let dir = tempfile::tempdir().unwrap();
        let remaining = DeviceIdentity::generate();
        let group = "dd".repeat(16);
        let (relay, _recorded) = mock_relay(vec![(
            "/pair/revoke".into(),
            200,
            format!(
                r#"{{"revoked":"gone","groupIds":["{group}"],"members":[
                    {{"deviceId":"{left}","kexPub":"{kex}","signPub":"{sign}","kexSig":"{sig}"}}]}}"#,
                left = remaining.device_id(),
                kex = hex_encode(&remaining.kex_pub()),
                sign = hex_encode(&remaining.sign_pub()),
                sig = remaining.kex_attestation_hex(),
            ),
        )])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);
        pairing.adopt(&group, &GroupKey::random()).unwrap();
        let before = pairing.group_key().unwrap().as_bytes().to_vec();

        let revocation = pairing.revoke("gone").await.unwrap();
        assert_eq!(revocation.revoked, "gone");
        // The key stays: everything in the group's rooms is sealed with it,
        // so a new key would leave every row written under the old one
        // unreadable — the group's history turning into noise.
        assert_eq!(
            pairing.group_key().unwrap().as_bytes(),
            before.as_slice(),
            "revocation does not rotate the group key"
        );
    }

    #[test]
    fn unpairing_forgets_the_group_but_keeps_the_identity() {
        let dir = tempfile::tempdir().unwrap();
        let pairing = pairing(dir.path(), "http://127.0.0.1:1", 1_700_000_000);
        let device = pairing.device_id().to_owned();
        pairing.adopt(&"ee".repeat(16), &GroupKey::random()).unwrap();
        pairing.unpair().unwrap();
        assert_eq!(pairing.status().device_id, device);
        assert_eq!(pairing.group_id(), None);
        assert!(pairing.group_key().is_none());
        let reloaded = Pairing::load(dir.path(), "http://127.0.0.1:1").unwrap();
        assert_eq!(reloaded.device_id(), device, "the key pair is the identity");
    }

    /// A relay that no longer knows this device's group — a relay that lost
    /// its database, a group that was deleted — leaves the group id this
    /// device remembers a ghost. A device that keeps it waits for the key of
    /// a group that no longer exists, for ever, and the interface says
    /// "waiting for the group key" the whole time. Forget the ghost: the
    /// device says "not paired" and can be paired again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_group_the_relay_no_longer_knows_is_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let (relay, _recorded) = mock_relay(vec![
            ("/pair/keys".into(), 200, r#"{"deliveries":[]}"#.into()),
            (
                "/pair/peers".into(),
                200,
                r#"{"deviceId":"x","groups":[],"peers":[]}"#.into(),
            ),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);
        // The state a device is left in when the group it was in is gone:
        // it remembers the group, it holds no key, and it is waiting for one.
        {
            let mut state = lock(&pairing.state);
            state.group_id = Some("ab".repeat(16));
            state.group_key = None;
            state.awaiting_key = true;
        }
        pairing.persist().unwrap();

        let status = pairing.sync().await.unwrap();
        assert_eq!(status.group_id, None, "the ghost group is gone");
        assert!(
            !status.awaiting_key,
            "and the device stops waiting for a key nobody holds"
        );
        assert!(!status.paired);
    }

    /// A join that did not take must not leave the device waiting for a group
    /// key: the wait belonged to the attempt, and keeping it is how a device
    /// ends up waiting for ever over a pairing that never happened.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_join_does_not_leave_the_device_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let (relay, _recorded) = mock_relay(vec![(
            "/pair/join".into(),
            404,
            r#"{"error":"that match code is not one of ours"}"#.into(),
        )])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);
        pairing.adopt(&"ab".repeat(16), &GroupKey::random()).unwrap();
        {
            let mut state = lock(&pairing.state);
            state.awaiting_key = true;
        }
        pairing.persist().unwrap();

        assert!(pairing.join("472913").await.is_err());
        assert!(
            !pairing.awaiting_key(),
            "the wait ended with the attempt that started it"
        );
    }

    /// A device that is one of the two the group's key was agreed with does
    /// not need a hand-over: it can agree that key again with the other end.
    /// A leftover "waiting for the group key" must not stop it from doing
    /// so — that is how a device ends up waiting for a key it could have
    /// derived all along.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_pair_member_agrees_the_key_again_instead_of_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let other = DeviceIdentity::generate();
        let probe = pairing(dir.path(), "http://127.0.0.1:1", 1_700_000_000);
        let me = probe.device_id().to_owned();
        let group = "22".repeat(16);
        let (relay, _recorded) = mock_relay(vec![
            ("/pair/keys".into(), 200, r#"{"deliveries":[]}"#.into()),
            (
                "/pair/peers".into(),
                200,
                format!(
                    r#"{{"deviceId":"{me}","groups":["{group}"],"keySeed":"{me}","keyPeer":"{other}",
                         "peers":[{{"deviceId":"{other}","kexPub":"{kex}","signPub":"{sign}","kexSig":"{sig}"}}]}}"#,
                    other = other.device_id(),
                    kex = hex(&other.kex_pub()),
                    sign = hex(&other.sign_pub()),
                    sig = other.kex_attestation_hex(),
                ),
            ),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);
        // The device is the seed of the pair, it holds no key, and it is
        // waiting for one — as it would be after losing its own copy.
        {
            let mut state = lock(&pairing.state);
            state.group_id = Some(group.clone());
            state.group_key = None;
            state.awaiting_key = true;
        }
        pairing.persist().unwrap();

        let status = pairing.sync().await.unwrap();
        assert!(status.paired, "the key is derivable, so it is derived");
        assert!(
            !status.awaiting_key,
            "a device that can derive the key is not waiting for it"
        );
        assert_eq!(
            pairing.group_key().unwrap().as_bytes(),
            other.agree_group_key(&pairing.device().kex_pub()).unwrap().as_bytes(),
            "and it is the key the pair agreed"
        );
    }

    /// A device the relay has never seen (it reaches the relay's tables
    /// through a pairing exchange) must still answer: it says what it knows
    /// locally — nothing — instead of failing, or Settings hides the pairing
    /// section and the device can never start pairing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_the_relay_does_not_know_answers_from_its_own_state() {
        let dir = tempfile::tempdir().unwrap();
        let unknown = r#"{"error":"unknown device"}"#.to_owned();
        let (relay, _recorded) = mock_relay(vec![
            ("/pair/keys".into(), 401, unknown.clone()),
            ("/pair/peers".into(), 401, unknown),
        ])
        .await;
        let pairing = pairing(dir.path(), &relay, 1_700_000_000);
        let status = pairing.sync().await.unwrap();
        assert!(!status.paired);
        assert!(status.group_id.is_none());
        assert!(pairing.peers().await.unwrap().is_empty());
    }
}
