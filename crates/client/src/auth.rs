//! The per-client bearer provider.
//!
//! Three live modes, mirroring the engine:
//! - Paired: this device mints a fresh short-lived relay JWT per call — there
//!   is no refresh token and nothing is stored.
//! - Dev (`AUTH_MODE=dev` relay): the bearer IS `userId@orgId`.
//! - Demo: fully offline, no bearer.
//!
//! The hosted account service (the WorkOS exchange, refresh and organizations)
//! is gone: device pairing is the identity
//! (`docs/plans/2026-12-02-device-pairing.md`).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::error::ClientError;
use crate::error::Result;

/// The self-hosted relay's default address: the deployment every build talks
/// to unless it overrides it (`NIA_RELAY_URL`; the engine's config carries
/// it).
pub const DEFAULT_RELAY_URL: &str = "http://49.235.61.172:27641/";

pub(crate) fn http() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        // Keep-alive has to line up with the relay's `keepAliveTimeout`
        // (`relay/src/server.ts`): a pooled connection the relay has already
        // closed fails the next request before it is written, which pairing
        // used to report as "relay unreachable". Drop idle connections here
        // first, and keep the TCP socket itself warm through NAT/proxies.
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(30))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .expect("reqwest client")
    })
}

enum Mode {
    Demo,
    /// A paired device mints a fresh short-lived relay JWT per call; there is
    /// nothing to refresh and nothing stored.
    Paired {
        device: Arc<crate::pairing::DeviceIdentity>,
    },
    Dev {
        bearer: String,
    },
}

/// Per-client bearer source: the device's own relay JWT, or the dev bearer.
pub(crate) struct TokenProvider {
    mode: Mode,
}

impl TokenProvider {
    pub(crate) fn new(credentials: &crate::config::Credentials) -> Self {
        use crate::config::Credentials;
        let mode = match credentials {
            Credentials::Demo(_) => Mode::Demo,
            Credentials::Paired { device, .. } => Mode::Paired {
                device: device.clone(),
            },
            Credentials::Dev { user_id, org_id } => Mode::Dev {
                bearer: if org_id.is_empty() {
                    user_id.clone()
                } else {
                    format!("{user_id}@{org_id}")
                },
            },
        };
        Self { mode }
    }

    /// Current bearer: a freshly signed relay JWT for a paired device, the
    /// configured dev bearer otherwise.
    pub(crate) async fn bearer(&self) -> Result<String> {
        match &self.mode {
            Mode::Demo => Err(ClientError::Auth(
                "demo mode has no relay credentials".into(),
            )),
            Mode::Paired { device } => Ok(device.relay_jwt(
                crate::pairing::RELAY_AUDIENCE,
                chrono::Utc::now().timestamp(),
            )),
            Mode::Dev { bearer } => Ok(bearer.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn paired_bearer_is_a_fresh_relay_jwt() {
        use crate::pairing::{DeviceIdentity, RELAY_AUDIENCE};
        let device = Arc::new(DeviceIdentity::generate());
        let credentials = crate::config::Credentials::Paired {
            device: device.clone(),
            group_id: "11".repeat(16),
            group_key: crate::config::GroupKeyHolder::Fixed(None),
        };
        let tokens = TokenProvider::new(&credentials);
        let bearer = tokens.bearer().await.unwrap();
        let sub = crate::pairing::verify_relay_jwt(
            &bearer,
            &device.sign_pub(),
            RELAY_AUDIENCE,
            chrono::Utc::now().timestamp(),
        )
        .unwrap();
        assert_eq!(sub, device.device_id());
        assert_eq!(credentials.group_id(), "11".repeat(16));
        assert_eq!(credentials.user_id(), device.device_id());
    }

    #[tokio::test]
    async fn dev_bearer_is_user_at_org() {
        let credentials = crate::config::Credentials::Dev {
            user_id: "wing".into(),
            org_id: "acme".into(),
        };
        let tokens = TokenProvider::new(&credentials);
        assert_eq!(tokens.bearer().await.unwrap(), "wing@acme");
    }
}
