//! Auth: this device's identity, kept by the engine.
//!
//! **Pairing** (`docs/plans/2026-12-02-device-pairing.md`) is the identity:
//! the device's own Ed25519/X25519 key pair, a **group** it pairs into, and a
//! self-signed short-lived relay JWT minted per request — no account, no
//! refresh token, no session file. [`crate::pairing::Pairing`] owns the group
//! and its key; this module owns the state the rest of the engine watches.
//!
//! Without pairing (a test, or `NIA_PAIRING=0` while the last account code
//! is cut) the engine runs a **dev** identity: always signed in as the
//! configured user id, which is also the bearer. It has no organization.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::EngineError;
use nia_rpc::TokenError;

/// How long the pairing status may wait for the relay.
///
/// The relay is asked three times (attest, collect a wrapped key, list the
/// peers) and each call carries its own timeout, so a relay that is down
/// could hold the answer for a minute and a half. Ten seconds is generous
/// for a relay that answers (it takes a few hundred milliseconds) and short
/// enough that the pairing panel never looks stuck.
const PAIRING_STATUS_DEADLINE: Duration = Duration::from_secs(10);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---------------------------------------------------------------------------
// Wire types (feature-inventory §2 AuthRpc)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthUser {
    pub id: String,
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// AuthStatus stream payload (`SignedOut | SignedIn{user, orgId?}`), where
/// `orgId` is the pairing group (or the dev workspace's id). Serializes as the
/// canonical [`nia_proto::AuthState`] wire shape (`{"state": "signedIn", …}`)
/// so every client parses one form.
#[derive(Debug, Clone, PartialEq)]
pub enum AuthState {
    SignedOut,
    SignedIn {
        user: AuthUser,
        org_id: Option<String>,
    },
}

impl AuthState {
    pub fn is_signed_in(&self) -> bool {
        matches!(self, AuthState::SignedIn { .. })
    }

    pub fn org_id(&self) -> Option<&str> {
        match self {
            AuthState::SignedIn { org_id, .. } => org_id.as_deref(),
            _ => None,
        }
    }

    pub fn user(&self) -> Option<&AuthUser> {
        match self {
            AuthState::SignedIn { user, .. } => Some(user),
            AuthState::SignedOut => None,
        }
    }

    /// The proto wire twin — the one shape the engine emits over AuthStatus.
    pub fn to_proto(&self) -> nia_proto::AuthState {
        let profile = |user: &AuthUser| nia_proto::UserProfile {
            id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
        };
        match self {
            AuthState::SignedOut => nia_proto::AuthState::SignedOut,
            AuthState::SignedIn { user, org_id } => nia_proto::AuthState::SignedIn {
                user: profile(user),
                org_id: org_id.clone(),
            },
        }
    }
}

impl Serialize for AuthState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_proto().serialize(serializer)
    }
}

// ---------------------------------------------------------------------------
// Config + construction
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AuthConfig {
    /// Relay base URL (the room and pairing endpoints).
    pub edge_url: String,
    /// Data dir: the device identity (`device.json`) and pairing state
    /// (`pairing.json`) live here.
    pub data_dir: PathBuf,
    /// Dev-mode bearer/user id (mirrors the old `NIA_EDGE_TOKEN` behavior).
    pub dev_user_id: String,
    /// Pairing mode (`docs/plans/2026-12-02-device-pairing.md`): identity is
    /// this device's own key, the bearer is a self-signed relay JWT, and the
    /// group replaces the organization.
    pub pairing: bool,
}

impl AuthConfig {
    pub fn new(edge_url: impl Into<String>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            edge_url: edge_url.into(),
            data_dir: data_dir.into(),
            dev_user_id: "dev-user".into(),
            pairing: false,
        }
    }
}

struct AuthInner {
    config: AuthConfig,
    /// This device's pairing identity; `Some` only in pairing mode that could
    /// load (or create) its key. The bearer is a relay JWT it signs itself.
    pairing: Option<Arc<crate::pairing::Pairing>>,
    state_tx: watch::Sender<AuthState>,
    /// Bumped on every identity change; long-lived dials follow it.
    token_tx: watch::Sender<u64>,
    /// The identity the last announcement carried: the group and the group
    /// key this device held.
    ///
    /// The credential epoch moves only when the identity really changes.
    /// Bumping it on every poll threw away the peer dials' back-off every
    /// few seconds — the peer was dialled again and again, each attempt a
    /// fresh connection to its room, and each failure an error the user saw
    /// for a link that was working all along.
    announced: Mutex<Option<(Option<String>, Option<Vec<u8>>)>>,
    /// The boundary of the runtime this auth serves, recorded when that
    /// runtime was assembled ([`crate::Engine::assemble_runtime`]); `None`
    /// until then.
    ///
    /// Auth can change while a runtime is alive (this device may leave or
    /// join a group), but the boundary cannot — see [`nia_proto::WorkspaceScope`].
    /// It lives here so a service that talks to the relay directly, outside
    /// the (absent) local link, still knows whether it may: see
    /// [`Auth::may_write_to_relay`].
    workspace_scope: Mutex<Option<nia_proto::WorkspaceScope>>,
}

/// The auth service — cheap to clone by `Arc`.
#[derive(Clone)]
pub struct Auth {
    inner: Arc<AuthInner>,
}

impl Auth {
    /// Build from config: pairing when `config.pairing`; otherwise the dev
    /// identity.
    pub fn new(config: AuthConfig) -> Self {
        let pairing = if config.pairing {
            // The identity is created once per data dir. The lock keeps two
            // processes (an engine and the CLI) from minting two identities —
            // and two device ids — for one installation.
            let _identity_lock = crate::identity_lock(&config.data_dir);
            match crate::pairing::Pairing::load(&config.data_dir, &config.edge_url) {
                Ok(pairing) => Some(Arc::new(pairing)),
                Err(err) => {
                    // Never fall back to dev mode here: an installation that
                    // asked for pairing and lost its key must not start
                    // signing in as a synthetic dev user. The RPC surface
                    // reports the error.
                    tracing::error!(error = %err, "pairing identity unavailable");
                    None
                }
            }
        } else {
            None
        };
        let initial = match (&pairing, config.pairing) {
            (Some(pairing), _) => pairing_state(pairing),
            (None, true) => AuthState::SignedOut,
            (None, false) => AuthState::SignedIn {
                user: AuthUser {
                    id: config.dev_user_id.clone(),
                    email: config.dev_user_id.clone(),
                    name: None,
                },
                org_id: None,
            },
        };
        let (state_tx, _) = watch::channel(initial);
        let (token_tx, _) = watch::channel(0);
        Self {
            inner: Arc::new(AuthInner {
                config,
                pairing,
                state_tx,
                token_tx,
                announced: Mutex::new(None),
                workspace_scope: Mutex::new(None),
            }),
        }
    }

    /// The relay this device talks to.
    pub fn edge_url(&self) -> &str {
        &self.inner.config.edge_url
    }

    /// Whether this engine was asked for pairing identity — even if the key
    /// failed to load (then the RPC surface reports it and nothing signs in).
    pub fn pairing_enabled(&self) -> bool {
        self.inner.config.pairing
    }

    /// This device's pairing service, once its key has loaded.
    pub fn pairing(&self) -> Option<&crate::pairing::Pairing> {
        self.inner.pairing.as_deref()
    }

    /// The same service, shared: the sync layer reads the group key from it
    /// on every payload, so it needs a handle that outlives this call.
    pub fn pairing_shared(&self) -> Option<Arc<crate::pairing::Pairing>> {
        self.inner.pairing.clone()
    }

    fn pairing_service(&self) -> Result<&crate::pairing::Pairing, EngineError> {
        self.pairing().ok_or_else(|| {
            EngineError::Other(
                if self.pairing_enabled() {
                    "this device's pairing identity could not be loaded"
                } else {
                    "this engine runs without device pairing"
                }
                .into(),
            )
        })
    }

    /// Re-read the group after a pairing change, so AuthStatus and room dials
    /// follow it (a fresh bearer is minted per dial anyway).
    fn announce_pairing(&self) {
        let Some(pairing) = &self.inner.pairing else {
            return;
        };
        let state = pairing_state(pairing);
        // The credential epoch moves only when the identity really changed:
        // the group this device is in, or the key it holds for that group.
        // A poll that finds nothing new must leave the dials alone — the
        // dials' back-off is there to keep a peer that is down from being
        // dialled over and over, and throwing it away every few seconds
        // turns a quiet peer into a stream of connection attempts (and of
        // the errors that come with them).
        let identity = (
            state.org_id().map(str::to_owned),
            pairing.group_key().map(|key| key.as_bytes().to_vec()),
        );
        let changed = {
            let mut announced = lock(&self.inner.announced);
            if announced.as_ref() == Some(&identity) {
                false
            } else {
                *announced = Some(identity);
                true
            }
        };
        self.inner.state_tx.send_replace(state);
        if changed {
            self.inner
                .token_tx
                .send_modify(|epoch| *epoch = epoch.wrapping_add(1));
        }
    }

    /// Local pairing state, collecting any wrapped key / membership the relay
    /// holds for this device (how a joiner learns it was approved).
    ///
    /// The relay is asked three times (attest, collect a wrapped key, list
    /// the peers) and each call has its own timeout, so a relay that is down
    /// could hold this for a minute and a half — the pairing panel would sit
    /// there doing nothing. This device's own state is worth more than an
    /// error that arrives a minute later, so the wait is bounded and the
    /// local answer is what comes back.
    pub async fn pairing_status(&self) -> Result<crate::pairing::PairingStatus, EngineError> {
        let pairing = self.pairing_service()?;
        let status = match tokio::time::timeout(PAIRING_STATUS_DEADLINE, pairing.sync()).await
        {
            Ok(Ok(status)) => status,
            Ok(Err(error)) => {
                tracing::debug!(%error, "pairing: the relay did not answer; this device's own state is the answer");
                let mut status = pairing.status();
                status.relay_reachable = false;
                status
            }
            Err(_) => {
                tracing::debug!("pairing: the relay did not answer in time; this device's own state is the answer");
                let mut status = pairing.status();
                status.relay_reachable = false;
                status
            }
        };
        self.announce_pairing();
        Ok(status)
    }

    /// Open a group with a six-digit match code, to show on this device.
    pub async fn pairing_new_code(&self) -> Result<crate::pairing::PairingCodeView, EngineError> {
        self.pairing_service()?
            .new_code()
            .await
            .map_err(crate::pairing::engine_error)
    }

    /// Name this device, as the other devices see it.
    pub async fn pairing_set_name(&self, name: &str) -> Result<String, EngineError> {
        let pairing = self.pairing_service()?;
        pairing
            .set_name(name)
            .await
            .map_err(crate::pairing::engine_error)
    }

    /// Type another device's match code and join the group it opens.
    ///
    /// There is nobody to approve it: the code is the permission.
    pub async fn pairing_join(&self, code: &str) -> Result<crate::pairing::JoinView, EngineError> {
        let pairing = self.pairing_service()?;
        let join = pairing
            .join(code)
            .await
            .map_err(crate::pairing::engine_error)?;
        self.announce_pairing();
        Ok(join)
    }

    /// Every device sharing this device's group.
    pub async fn pairing_peers(&self) -> Result<Vec<crate::pairing::PeerView>, EngineError> {
        self.pairing_service()?
            .peers()
            .await
            .map_err(crate::pairing::engine_error)
    }

    /// Revoke a device and re-key everyone who remains.
    pub async fn pairing_revoke(
        &self,
        target: &str,
    ) -> Result<crate::pairing::RevocationView, EngineError> {
        let pairing = self.pairing_service()?;
        let revocation = pairing
            .revoke(target)
            .await
            .map_err(crate::pairing::engine_error)?;
        self.announce_pairing();
        Ok(revocation)
    }

    /// Leave the group on this device (the identity and local data stay).
    ///
    /// Awaits the relay's leave so its peers learn the device is gone; a relay
    /// that is unreachable is not fatal — the local leave still happens. A
    /// local runtime does not write online at all (see
    /// [`Auth::may_write_to_relay`]).
    pub async fn pairing_unpair(&self) -> Result<(), EngineError> {
        let pairing = self.pairing_service()?;
        if self.may_write_to_relay()
            && let Err(error) = pairing.notify_leave().await
        {
            tracing::warn!(%error, "pairing: the relay did not record this device's leave");
        }
        pairing.unpair().map_err(crate::pairing::engine_error)?;
        self.announce_pairing();
        Ok(())
    }

    /// Record the boundary of the runtime this auth serves.
    ///
    /// Called once, when the runtime is assembled from the scope
    /// [`crate::Engine::initial_workspace_scope`] captured; all clones of this
    /// auth share it.
    pub fn set_workspace_scope(&self, scope: nia_proto::WorkspaceScope) {
        *lock(&self.inner.workspace_scope) = Some(scope);
    }

    /// Whether this auth may write to the relay.
    ///
    /// A local runtime may not: it is assembled without a link (every chat
    /// stays on this device) and must behave as offline for *every* relay
    /// write, including the ones a service makes over its own HTTP client
    /// rather than the link. A sign-out that left the group online was
    /// exactly that leak.
    ///
    /// An auth with no recorded boundary is not a captured local runtime —
    /// `nia logout` builds one and leaves the group in a single command — so
    /// it keeps telling the relay.
    fn may_write_to_relay(&self) -> bool {
        !matches!(
            *lock(&self.inner.workspace_scope),
            Some(nia_proto::WorkspaceScope::Local)
        )
    }

    /// Whether this device keeps its chats local while signed in
    /// ([`nia_proto::KEEP_CHATS_LOCAL_FILE`] in the data dir). Only
    /// [`crate::Engine::initial_workspace_scope`] should act on it, once.
    pub fn keeps_chats_local(&self) -> bool {
        nia_proto::keeps_chats_local(&self.inner.config.data_dir)
    }

    /// Whether this device is in a group, whether or not it holds the
    /// group's key yet.
    ///
    /// A device that joined a group which already had a key waits for a
    /// member to hand the key over. It is a member all the same, and the
    /// workspace it opens is that group's — so it opens the group's store
    /// (where its chats are), not this device's empty local one.
    pub fn in_a_group(&self) -> bool {
        self.inner
            .pairing
            .as_ref()
            .is_some_and(|pairing| pairing.member_group_id().is_some())
    }

    /// Live auth status (current value + changes).
    pub fn watch_state(&self) -> watch::Receiver<AuthState> {
        self.inner.state_tx.subscribe()
    }

    pub fn state(&self) -> AuthState {
        self.inner.state_tx.borrow().clone()
    }

    /// The signed-in identity that scopes local storage and rooms: this
    /// device's own fingerprint in pairing mode; the dev user otherwise.
    /// `None` = nothing signed in (a pairing installation whose key failed).
    pub fn user_id(&self) -> Option<String> {
        if let Some(pairing) = &self.inner.pairing {
            return Some(pairing.device_id().to_owned());
        }
        if self.inner.config.pairing {
            return None;
        }
        let dev = &self.inner.config.dev_user_id;
        Some(dev.split('@').next().unwrap_or(dev).to_string())
    }

    /// Current bearer: a self-signed relay JWT in pairing mode (freshly
    /// minted, it never needs refreshing) or the dev id.
    pub async fn access_token(&self) -> Result<String, TokenError> {
        if let Some(pairing) = &self.inner.pairing {
            return Ok(pairing.relay_jwt());
        }
        if self.inner.config.pairing {
            return Err(TokenError::SignedOut);
        }
        Ok(self.inner.config.dev_user_id.clone())
    }

    pub fn sign_out(&self) {
        // Pairing has no session to sign out of: leaving the group is the
        // operation. The identity stays, so re-pairing keeps local data.
        if let Some(pairing) = &self.inner.pairing {
            // Tell the relay the device is leaving before forgetting the
            // group locally: another device then learns it is gone. Best
            // effort — a relay that is down must not stop a sign-out, and the
            // notification needs no group id (the device's own auth is
            // enough), so it's safe to run detached.
            //
            // Only a runtime that may talk to the relay does this. A local
            // runtime has no link to the relay and keeps every byte of the
            // group on this device: it leaves the group locally and stays
            // offline (see `Auth::may_write_to_relay`).
            if self.may_write_to_relay()
                && let Ok(handle) = tokio::runtime::Handle::try_current()
            {
                let pairing = pairing.clone();
                handle.spawn(async move {
                    if let Err(error) = pairing.notify_leave().await {
                        tracing::warn!(
                            %error,
                            "pairing: the relay did not record this device's leave"
                        );
                    }
                });
            }
            if let Err(err) = pairing.unpair() {
                tracing::warn!(error = %err, "pairing: could not clear the group on disk");
            }
            self.inner.state_tx.send_replace(pairing_state(pairing));
            self.inner
                .token_tx
                .send_modify(|epoch| *epoch = epoch.wrapping_add(1));
        }
    }
}

/// A pairing device is signed in from its first run: the identity is local and
/// there is no account to sign into. `org_id` carries the group once the
/// device is paired — a group it has joined but whose key has not arrived yet
/// (`awaiting_key`) is not one it can sync through, so it stays out of
/// `org_id` and the UI keeps waiting (the key arrives on a later
/// [`Auth::pairing_status`] sync, which announces the group).
fn pairing_state(pairing: &crate::pairing::Pairing) -> AuthState {
    let group = pairing.group_id().filter(|_| pairing.group_key().is_some());
    AuthState::SignedIn {
        user: AuthUser {
            id: pairing.device_id().to_owned(),
            // There are no emails any more; the field stays for the wire shape.
            email: String::new(),
            name: Some(pairing.name().to_owned()),
        },
        org_id: group,
    }
}

/// The relay/room token seam: `Auth` IS a [`nia_rpc::TokenSource`], so the host relay
/// and link cache always dial with a fresh bearer.
#[async_trait::async_trait]
impl nia_rpc::TokenSource for Auth {
    async fn token(&self) -> Result<String, TokenError> {
        if self.inner.pairing.is_none() && self.inner.config.pairing {
            return Err(TokenError::SignedOut);
        }
        self.access_token().await
    }

    fn subscribe(&self) -> Option<watch::Receiver<u64>> {
        Some(self.inner.token_tx.subscribe())
    }
}

/// The preview tunnel's token seam (`/preview/{group}/ws`).
#[async_trait::async_trait]
impl nia_preview::signaling::TokenSource for Auth {
    async fn token(&self) -> anyhow::Result<String> {
        Ok(self.access_token().await?)
    }
}
