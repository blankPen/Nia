//! Device identity and pairing crypto — `docs/plans/2026-12-02-device-pairing.md`.
//!
//! No accounts: a device is an Ed25519 signing key plus an X25519 key-agreement
//! key, both generated on first run and kept locally (`device.json`, mode 0600).
//! Its `device_id` is the fingerprint of the signing key, so the relay can name
//! a device without ever holding a secret.
//!
//! Three primitives live here and nothing else does:
//!
//! - [`DeviceIdentity`] — the local key pair, its persistence, and the
//!   short-lived EdDSA relay JWT that authenticates it at the relay.
//! - [`MatchCode`] — the six-digit code device A shows and device B types.
//!   It is a *ticket into a group*, not a key: the group key is agreed with
//!   X25519, so a code that leaks buys a membership, never the contents.
//! - [`GroupKey`] / [`WrappedKey`] — the symmetric end-to-end group key and its
//!   X25519 + AES-256-GCM wrapping to a peer's key-agreement key.
//!
//! Everything here is pure and synchronous; callers wrap it.

use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey as KexPublicKey, StaticSecret};
use zeroize::Zeroizing;

type HmacSha256 = Hmac<Sha256>;

/// How long a match code stays valid (Security model, decided).
pub const CODE_TTL_SECS: i64 = 600;
/// Relay JWTs are short-lived; the plan caps them at five minutes.
pub const RELAY_JWT_TTL_SECS: i64 = 240;
/// The audience a device signs when it opens a group: it has no relay row
/// yet, so it proves itself with a token over the key it presents.
pub const REGISTER_AUDIENCE: &str = "relay-register";

/// Digits in a match code.
///
/// Six digits are a million possibilities — a code space small enough to
/// enumerate. What stops the enumeration is not the width but *who can
/// check a guess*: the relay stores `HMAC(pepper, PBKDF2(code, salt))`,
/// where the pepper lives on the relay host and never in its database. A
/// database on its own therefore holds no way to test a candidate — there
/// is no oracle — so the space being small stops mattering, and a leaked
/// relay database buys an attacker nothing.
///
/// The pepper is the relay's alone. The client still sends
/// `PBKDF2(code, salt)` and never learns the pepper, so the relay still
/// never holds a code and a client cannot forge a verifier.
pub const MATCH_CODE_DIGITS: usize = 6;
/// The width before the change: eighteen digits. Still accepted, so a code
/// minted before the upgrade can still be joined until it expires.
pub const LEGACY_MATCH_CODE_DIGITS: usize = 18;
/// How many times the relay's verifier stretches a match code. The relay
/// must check a typed code, so it can always test a guess; stretching only
/// raises the cost per guess. What makes the search infeasible is the
/// relay's pepper — a database alone cannot test a guess at all — not the
/// iteration count.
pub const MATCH_CODE_PBKDF2_ITERS: u32 = 120_000;

/// Domain separation for the group key's HKDF.
const GROUP_KEY_DOMAIN: &[u8] = b"nia/pair-group/v1";
/// Domain separation for the group-key wrapping KDF and AEAD.
const WRAP_DOMAIN: &[u8] = b"nia/group-key-wrap/v1";

/// Bytes of a device/group id (hex-encoded on the wire).
pub const ID_LEN: usize = 16;

/// Device identity / pairing failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingError {
    /// A code, JWT, or file did not parse as the format it claims to be.
    Malformed(String),
    /// A signature did not verify (forged or corrupt input).
    BadSignature,
    /// The code's `expires_at` is in the past.
    Expired,
    /// The code's embedded `device_id` is not the fingerprint of its key.
    IdMismatch,
    /// An audience/version guard rejected otherwise well-formed input.
    Rejected(String),
    /// The relay answered with a non-success status.
    Relay { status: u16, body: String },
    /// The request to the relay died on the wire. `kind` says whether it can
    /// have reached the relay at all: the two cases point at very different
    /// things (the address vs. an answer that was lost after the relay acted).
    Transport { kind: Transport, detail: String },
    /// Local storage of the device identity failed.
    Io(String),
}

/// Where a request to the relay failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// The connection never came up (DNS, refused, connect timeout). The relay
    /// address is the thing to check.
    Unreachable,
    /// The connection came up, so the request may have been delivered: the
    /// answer was lost, the connection broke mid-flight, or the answer was not
    /// readable. The relay may well have applied the call.
    Lost,
}

impl std::fmt::Display for PairingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(what) => write!(f, "malformed pairing data: {what}"),
            Self::BadSignature => write!(f, "pairing signature did not verify"),
            Self::Expired => write!(f, "pairing code expired"),
            Self::IdMismatch => write!(f, "pairing code device id does not match its key"),
            Self::Rejected(why) => write!(f, "pairing rejected: {why}"),
            Self::Relay { status, body } => write!(f, "relay error {status}: {body}"),
            Self::Transport {
                kind: Transport::Unreachable,
                detail,
            } => write!(f, "relay unreachable: {detail}"),
            Self::Transport {
                kind: Transport::Lost,
                detail,
            } => write!(f, "relay answer lost: {detail}"),
            Self::Io(err) => write!(f, "device identity storage: {err}"),
        }
    }
}

impl PairingError {
    /// Whether the request behind this failure may have reached the relay:
    /// only the answer was lost. Such a call may have taken effect anyway, so
    /// the caller should ask the relay what it knows before reporting failure.
    pub fn answer_may_be_lost(&self) -> bool {
        matches!(
            self,
            Self::Transport {
                kind: Transport::Lost,
                ..
            }
        )
    }
}

impl std::error::Error for PairingError {}

impl From<std::io::Error> for PairingError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, PairingError>;

/// The persisted device key file, relative to the client data directory.
pub const DEVICE_FILE: &str = "device.json";

const DEVICE_FILE_VERSION: u8 = 1;

/// This device's Ed25519 signing key and X25519 key-agreement key.
pub struct DeviceIdentity {
    sign: SigningKey,
    kex: StaticSecret,
    /// Cached fingerprint of `sign`, so ids are borrowed, not re-hashed.
    device_id: String,
}

impl DeviceIdentity {
    /// Generate a fresh identity (first run).
    pub fn generate() -> Self {
        let mut sign_secret = Zeroizing::new([0u8; 32]);
        let mut kex_secret = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(sign_secret.as_mut_slice());
        OsRng.fill_bytes(kex_secret.as_mut_slice());
        let sign = SigningKey::from_bytes(&sign_secret);
        let device_id = hex_encode(&device_fingerprint(&sign.verifying_key().to_bytes()));
        Self {
            sign,
            kex: StaticSecret::from(*kex_secret),
            device_id,
        }
    }

    /// Load `data_dir/device.json`, creating and persisting one if absent.
    pub fn load_or_create(data_dir: &Path) -> Result<Self> {
        if let Some(identity) = Self::load(data_dir)? {
            return Ok(identity);
        }
        let identity = Self::generate();
        identity.save(data_dir)?;
        Ok(identity)
    }

    /// Load an existing identity; `None` when the file is absent.
    pub fn load(data_dir: &Path) -> Result<Option<Self>> {
        let path = device_path(data_dir);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let file: DeviceFile = serde_json::from_slice(&bytes)
            .map_err(|err| PairingError::Malformed(format!("{}: {err}", path.display())))?;
        if file.version != DEVICE_FILE_VERSION {
            return Err(PairingError::Rejected(format!(
                "unsupported device file version {}",
                file.version
            )));
        }
        let sign_secret = fixed::<32>(&base64url_decode(&file.sign_secret)?, "signSecret")?;
        let kex_secret = fixed::<32>(&base64url_decode(&file.kex_secret)?, "kexSecret")?;
        let sign = SigningKey::from_bytes(&sign_secret);
        let identity = Self {
            device_id: hex_encode(&device_fingerprint(&sign.verifying_key().to_bytes())),
            sign,
            kex: StaticSecret::from(kex_secret),
        };
        if identity.device_id() != file.device_id {
            return Err(PairingError::IdMismatch);
        }
        Ok(Some(identity))
    }

    /// Atomically write the identity to `data_dir/device.json` (mode 0600).
    pub fn save(&self, data_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let file = DeviceFile {
            version: DEVICE_FILE_VERSION,
            device_id: self.device_id().to_owned(),
            sign_secret: base64url_encode(self.sign.as_bytes()),
            kex_secret: base64url_encode(&self.kex.to_bytes()),
        };
        let mut bytes = serde_json::to_vec_pretty(&file)
            .map_err(|err| PairingError::Malformed(format!("serialize device identity: {err}")))?;
        bytes.push(b'\n');

        let path = device_path(data_dir);
        let temp_path = data_dir.join(format!(
            ".{DEVICE_FILE}.tmp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let write_result = (|| -> std::io::Result<()> {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut temp = options.open(&temp_path)?;
            std::io::Write::write_all(&mut temp, &bytes)?;
            temp.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&temp_path);
            return Err(err.into());
        }
        if let Err(err) = std::fs::rename(&temp_path, &path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(err.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    /// Hex fingerprint of the signing key — the stable `device_id`.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn sign_pub(&self) -> [u8; 32] {
        self.sign.verifying_key().to_bytes()
    }

    pub fn kex_pub(&self) -> [u8; 32] {
        KexPublicKey::from(&self.kex).to_bytes()
    }

    /// Ed25519 signature over `message`.
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.sign.sign(message).to_bytes()
    }

    /// A short-lived relay JWT: `sub = device_id`, `aud = audience`.
    pub fn relay_jwt(&self, audience: &str, now: i64) -> String {
        let header = base64url_encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
        let claims = serde_json::json!({
            "sub": self.device_id(),
            "aud": audience,
            "iat": now,
            "exp": now + RELAY_JWT_TTL_SECS,
        });
        let payload = base64url_encode(&serde_json::to_vec(&claims).expect("claims serialize"));
        let signing_input = format!("{header}.{payload}");
        let signature = self.sign(signing_input.as_bytes());
        format!("{signing_input}.{}", base64url_encode(&signature))
    }

    /// The device's key-agreement public key, hex.
    pub fn kex_pub_hex(&self) -> String {
        hex_encode(&self.kex_pub())
    }

    /// This device's Ed25519 signature over its X25519 key.
    ///
    /// `device_id` is the fingerprint of the signing key, so this signature
    /// is what ties the key-agreement key to the identity. Without it the
    /// relay, which is the one handing a peer's key over, could hand over a
    /// key of its own and sit in the middle of the group key agreement.
    pub fn kex_attestation(&self) -> [u8; 64] {
        self.sign(&kex_attestation_message(&self.kex_pub()))
    }

    /// The attestation as the wire carries it (hex).
    pub fn kex_attestation_hex(&self) -> String {
        hex_encode(&self.kex_attestation())
    }
}

impl std::fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("device_id", &self.device_id())
            .finish_non_exhaustive()
    }
}

impl Clone for DeviceIdentity {
    fn clone(&self) -> Self {
        Self {
            sign: self.sign.clone(),
            kex: self.kex.clone(),
            device_id: self.device_id.clone(),
        }
    }
}

/// Two identities are equal iff they publish the same keys.
impl PartialEq for DeviceIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.sign_pub() == other.sign_pub() && self.kex_pub() == other.kex_pub()
    }
}

impl Eq for DeviceIdentity {}

fn device_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DEVICE_FILE)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceFile {
    version: u8,
    device_id: String,
    sign_secret: String,
    kex_secret: String,
}

/// A six-digit match code: the ticket device B types to join the group
/// device A is opening.
///
/// The code carries nothing but entropy. It is not a key, and it does not
/// decrypt anything: the group key is agreed separately with X25519, so a code
/// that is seen or guessed buys a seat in the group, never its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchCode(String);

impl MatchCode {
    /// A fresh code: six digits, zero-padded.
    ///
    /// The tail of the 64-bit range that would make the last digits uneven
    /// is rejected rather than taken modulo.
    pub fn generate() -> Self {
        const SPACE: u64 = 10u64.pow(MATCH_CODE_DIGITS as u32);
        let limit = (u64::MAX / SPACE) * SPACE;
        let mut value = OsRng.next_u64();
        while value >= limit {
            value = OsRng.next_u64();
        }
        Self(format!("{:0width$}", value % SPACE, width = MATCH_CODE_DIGITS))
    }

    /// The digits, as they are read and typed.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Parse a typed code. Spaces, dashes, and dots are fine — a code read
    /// aloud is written down in groups. An eighteen-digit code (minted
    /// before the width changed) is still accepted until it expires.
    pub fn parse(text: &str) -> Result<Self> {
        let digits: String = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-' && *c != '.')
            .collect();
        let legacy = digits.len() == LEGACY_MATCH_CODE_DIGITS;
        if (legacy || digits.len() == MATCH_CODE_DIGITS)
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            Ok(Self(digits))
        } else {
            Err(PairingError::Malformed(format!(
                "a match code is {MATCH_CODE_DIGITS} digits"
            )))
        }
    }

    /// What the relay is given: the code stretched with a salt. The relay
    /// keys this with a secret of its own before storing it, so the
    /// database is no oracle — it cannot read the code back out of it, and
    /// neither can whoever steals it.
    pub fn verifier(&self, salt: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        pbkdf2_sha256(self.0.as_bytes(), salt, MATCH_CODE_PBKDF2_ITERS, &mut out);
        out
    }

    /// The salt a device pairs with, so two devices stretch the same code the
    /// same way.
    pub fn new_salt() -> [u8; 16] {
        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        salt
    }
}

/// PBKDF2-HMAC-SHA256 (RFC 8018), one output block.
///
/// Written out rather than pulled in: the relay stretches the same way with
/// `crypto.pbkdf2Sync`, and the two have to agree exactly.
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    let mut block: u32 = 1;
    for chunk in out.chunks_mut(32) {
        let mut salted = salt.to_vec();
        salted.extend_from_slice(&block.to_be_bytes());
        let mut u = <HmacSha256 as Mac>::new_from_slice(password).expect("hmac takes any key length");
        u.update(&salted);
        let mut acc = u.finalize().into_bytes();
        let mut previous = acc;
        for _ in 1..iterations {
            let mut u = <HmacSha256 as Mac>::new_from_slice(password).expect("hmac takes any key length");
            u.update(&previous);
            previous = u.finalize().into_bytes();
            for (a, b) in acc.iter_mut().zip(previous.iter()) {
                *a ^= b;
            }
        }
        chunk.copy_from_slice(&acc[..chunk.len()]);
        block += 1;
    }
}

impl DeviceIdentity {
    /// The group key this device and a peer agree on.
    ///
    /// X25519 over their key-agreement keys, stretched with HKDF. Both sides
    /// reach the same key from what they each hold: this device's private key
    /// and the peer's public key. The relay is never part of this — it cannot
    /// compute the group key, so it cannot read the group's traffic.
    pub fn agree_group_key(&self, peer_kex_pub: &[u8; 32]) -> Result<GroupKey> {
        let peer = KexPublicKey::from(*peer_kex_pub);
        let shared = self.kex.diffie_hellman(&peer);
        let hkdf = Hkdf::<Sha256>::new(Some(GROUP_KEY_DOMAIN), shared.as_bytes());
        let mut key = [0u8; 32];
        hkdf.expand(b"group-key", &mut key)
            .map_err(|_| PairingError::Malformed("the group key did not fit".into()))?;
        Ok(GroupKey(key))
    }
}

/// The symmetric 32-byte key a group's sync payloads are encrypted with.
#[derive(Clone, PartialEq, Eq)]
pub struct GroupKey([u8; 32]);

impl GroupKey {
    /// A fresh random key (the first device in a group makes one).
    pub fn random() -> Self {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        Self(bytes)
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Wrap this key to `recipient_kex_pub` (X25519 + AES-256-GCM).
    pub fn wrap_to(&self, recipient_kex_pub: &[u8; 32]) -> Result<WrappedKey> {
        let mut ephemeral_secret = Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(ephemeral_secret.as_mut_slice());
        let ephemeral = StaticSecret::from(*ephemeral_secret);
        let ephemeral_pub = KexPublicKey::from(&ephemeral);
        let recipient = KexPublicKey::from(*recipient_kex_pub);
        let shared = ephemeral.diffie_hellman(&recipient);

        let key = wrapping_key(shared.as_bytes(), ephemeral_pub.as_bytes(), recipient_kex_pub);
        let mut nonce = [0u8; 12];
        OsRng.fill_bytes(&mut nonce);

        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|_| PairingError::Rejected("invalid wrapping key length".into()))?;
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &self.0,
                    aad: WRAP_DOMAIN,
                },
            )
            .map_err(|_| PairingError::Rejected("group key did not wrap".into()))?;

        Ok(WrappedKey {
            epk: ephemeral_pub.as_bytes().to_vec(),
            nonce: nonce.to_vec(),
            ciphertext,
        })
    }
}

impl std::fmt::Debug for GroupKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GroupKey(<redacted>)")
    }
}

/// A group key encrypted to one recipient's key-agreement key.
///
/// Serialized as hex strings in camelCase JSON, the same shape the relay and
/// every other client see. The relay never inspects it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedKey {
    /// Ephemeral X25519 public key of the wrapper.
    pub epk: Vec<u8>,
    pub nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WrappedKeyWire {
    epk: String,
    nonce: String,
    ciphertext: String,
}

impl Serialize for WrappedKey {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        WrappedKeyWire {
            epk: hex_encode(&self.epk),
            nonce: hex_encode(&self.nonce),
            ciphertext: hex_encode(&self.ciphertext),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WrappedKey {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let wire = WrappedKeyWire::deserialize(deserializer)?;
        let decode = |value: &str, field: &str| {
            hex_decode(value).map_err(|_| serde::de::Error::custom(format!("{field} is not hex")))
        };
        Ok(Self {
            epk: decode(&wire.epk, "epk")?,
            nonce: decode(&wire.nonce, "nonce")?,
            ciphertext: decode(&wire.ciphertext, "ciphertext")?,
        })
    }
}

impl WrappedKey {
    /// Unwrap with the recipient's identity; fails for any other device.
    pub fn unwrap_with(&self, identity: &DeviceIdentity) -> Result<GroupKey> {
        let ephemeral_pub = fixed::<32>(&self.epk, "epk")?;
        let nonce = fixed::<12>(&self.nonce, "nonce")?;
        if self.ciphertext.len() != 32 + 16 {
            return Err(PairingError::Malformed("wrapped key length".into()));
        }

        let shared = identity
            .kex
            .diffie_hellman(&KexPublicKey::from(ephemeral_pub));
        let key = wrapping_key(shared.as_bytes(), &ephemeral_pub, &identity.kex_pub());
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|_| PairingError::Rejected("invalid wrapping key length".into()))?;
        let plaintext = cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &self.ciphertext,
                    aad: WRAP_DOMAIN,
                },
            )
            .map_err(|_| PairingError::BadSignature)?;
        let bytes = fixed::<32>(&plaintext, "group key")?;
        Ok(GroupKey(bytes))
    }
}

/// HKDF-SHA256 over the ECDH secret, bound to the ephemeral and recipient keys.
fn wrapping_key(shared: &[u8; 32], ephemeral_pub: &[u8; 32], recipient_pub: &[u8; 32]) -> [u8; 32] {
    let hkdf = Hkdf::<Sha256>::new(Some(WRAP_DOMAIN), shared);
    let mut info = [0u8; 64];
    info[..32].copy_from_slice(ephemeral_pub);
    info[32..].copy_from_slice(recipient_pub);
    let mut okm = [0u8; 32];
    hkdf.expand(&info, &mut okm)
        .expect("32 bytes is within HKDF-SHA256's limit");
    okm
}

/// Verify a relay JWT and return its `sub` (the device id).
pub fn verify_relay_jwt(
    token: &str,
    sign_pub: &[u8; 32],
    audience: &str,
    now: i64,
) -> Result<String> {
    let mut segments = token.split('.');
    let (Some(header_segment), Some(payload_segment), Some(signature_segment), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return Err(PairingError::Malformed("relay JWT segments".into()));
    };

    let header: serde_json::Value = serde_json::from_slice(&base64url_decode(header_segment)?)
        .map_err(|err| PairingError::Malformed(format!("relay JWT header: {err}")))?;
    if header.get("alg").and_then(|alg| alg.as_str()) != Some("EdDSA") {
        return Err(PairingError::Rejected("relay JWT alg".into()));
    }

    let claims: serde_json::Value = serde_json::from_slice(&base64url_decode(payload_segment)?)
        .map_err(|err| PairingError::Malformed(format!("relay JWT claims: {err}")))?;

    let key = VerifyingKey::from_bytes(sign_pub).map_err(|_| PairingError::BadSignature)?;
    let signature = fixed::<64>(&base64url_decode(signature_segment)?, "relay JWT signature")?;
    let signing_input = format!("{header_segment}.{payload_segment}");
    key.verify(signing_input.as_bytes(), &Signature::from_bytes(&signature))
        .map_err(|_| PairingError::BadSignature)?;

    if claims.get("aud").and_then(|aud| aud.as_str()) != Some(audience) {
        return Err(PairingError::Rejected("relay JWT audience".into()));
    }
    let exp = claims
        .get("exp")
        .and_then(serde_json::Value::as_i64)
        .ok_or_else(|| PairingError::Malformed("relay JWT exp".into()))?;
    if now >= exp {
        return Err(PairingError::Expired);
    }
    claims
        .get("sub")
        .and_then(|sub| sub.as_str())
        .map(str::to_owned)
        .ok_or_else(|| PairingError::Malformed("relay JWT sub".into()))
}

/// `device_id` = hex of the first 16 bytes of `sha256(sign_pub)`.
pub fn device_fingerprint(sign_pub: &[u8; 32]) -> [u8; ID_LEN] {
    let digest = Sha256::digest(sign_pub);
    let mut id = [0u8; ID_LEN];
    id.copy_from_slice(&digest[..ID_LEN]);
    id
}

/// Domain separation for the key-agreement-key attestation the relay's
/// `kex_sig` carries (relay/src/pair-code.ts has the same string).
pub const KEX_ATTESTATION_DOMAIN: &[u8] = b"nia/kex/v1";

/// The message a device signs to vouch for its X25519 key.
pub fn kex_attestation_message(kex_pub: &[u8; 32]) -> Vec<u8> {
    let mut message = Vec::with_capacity(KEX_ATTESTATION_DOMAIN.len() + kex_pub.len());
    message.extend_from_slice(KEX_ATTESTATION_DOMAIN);
    message.extend_from_slice(kex_pub);
    message
}

/// True when `signature` by `sign_pub` attests `kex_pub`, and `sign_pub` is
/// indeed the key `device_id` fingerprints.
///
/// The second half matters as much as the first: the relay serves the
/// signing key too, so a signature is only meaningful once the key that made
/// it hashes to the device id the caller asked about.
pub fn verify_kex_attestation(
    device_id: &str,
    sign_pub: &[u8; 32],
    kex_pub: &[u8; 32],
    signature: &[u8],
) -> bool {
    if !hex_encode(&device_fingerprint(sign_pub)).eq_ignore_ascii_case(device_id) {
        return false;
    }
    let Ok(signature) = <[u8; 64]>::try_from(signature) else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(sign_pub) else {
        return false;
    };
    key.verify(
        &kex_attestation_message(kex_pub),
        &Signature::from_bytes(&signature),
    )
    .is_ok()
}

// --- relay API (`POST /pair/*`, `GET /pair/*`) ----------------------------
//
// The client half of docs/plans/2026-12-02-device-pairing.md's "API". Every
// call authenticates with a fresh short-lived relay JWT; the relay verifies it
// against the device's published signing key.

/// The relay's `aud` claim; both sides hard-code it.
pub const RELAY_AUDIENCE: &str = "relay";

/// The relay URL a pairing request goes to.
///
/// The relay's address is the deployment's own to choose, and a self-hosted
/// relay is often plain `http` behind a tunnel or on a private network, so
/// both schemes are dialled as configured. What that costs — the match code
/// and the device's bearer JWT cross the network in the clear — is said once
/// where the client is built ([`nia_sync::dial::warn_if_plaintext`]).
fn relay_endpoint(relay_url: &str, path: &str) -> Result<String> {
    let parsed = reqwest::Url::parse(relay_url)
        .map_err(|err| PairingError::Malformed(format!("relay url {relay_url:?}: {err}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(PairingError::Rejected(format!(
            "relay address {relay_url:?} is not an http(s) URL"
        )));
    }
    Ok(format!("{}/{path}", relay_url.trim_end_matches('/')))
}

fn relay_now() -> i64 {
    chrono::Utc::now().timestamp()
}

async fn relay_check(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    Err(PairingError::Relay {
        status: status.as_u16(),
        body,
    })
}

/// Classify a failed relay request.
///
/// A failure to connect is about the relay address; anything else happened
/// after the connection came up, so the request may have been delivered and
/// the relay may have acted on it. The URL and the transport cause ride along
/// in the message: the old single "relay unreachable" hid both.
fn relay_net(url: &str, err: reqwest::Error) -> PairingError {
    let kind = if err.is_connect() {
        Transport::Unreachable
    } else {
        Transport::Lost
    };
    PairingError::Transport {
        kind,
        detail: format!("{err} (url {url})"),
    }
}

/// Send a pairing request, retrying once when the first attempt died after it
/// may have been written.
///
/// Every repeatable pairing call is safe to send twice: register upserts its
/// verifier, join answers the same device the same way (see
/// `relay/src/pair-routes.ts`), and the rest are reads or upserts. A revoke is
/// not repeatable (asking twice for a device that is already gone is an
/// error), so it says so. The retry closes the window where a pooled
/// keep-alive connection had already been closed by the relay (Node closes
/// idle sockets after `keepAliveTimeout`) and the reuse failed before the
/// request left the client.
async fn send_pairing(
    request: reqwest::RequestBuilder,
    url: &str,
    repeatable: bool,
) -> Result<reqwest::Response> {
    // (A body built from JSON bytes clones fine; a stream would not retry.)
    let retry = if repeatable { request.try_clone() } else { None };
    match request.send().await {
        Ok(response) => Ok(response),
        // A connect failure means the request never left; repeating it just
        // doubles the wait before `relay unreachable` is reported.
        Err(error) if !error.is_connect() => match retry {
            Some(retry) => retry.send().await.map_err(|error| relay_net(url, error)),
            None => Err(relay_net(url, error)),
        },
        Err(error) => Err(relay_net(url, error)),
    }
}

async fn run_pairing<F, T>(fut: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>> + Send + 'static,
    T: Send + 'static,
{
    match crate::runtime::shared().spawn(fut).await {
        Ok(result) => result,
        Err(err) if err.is_cancelled() => Err(PairingError::Rejected("pairing task cancelled".into())),
        Err(err) => Err(PairingError::Io(format!("pairing task panicked: {err}"))),
    }
}

/// One device sharing a group with the caller.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub device_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub last_seen: Option<i64>,
    /// The device's signing key: the attestation below is checked against
    /// it, and it must hash to `device_id`.
    #[serde(default)]
    pub sign_pub: Option<String>,
    /// The device's key-agreement public key: the group key is agreed with
    /// it, so a device that needs the key needs this.
    #[serde(default)]
    pub kex_pub: Option<String>,
    /// The signing key's signature over `kex_pub`. A peer's key is only used
    /// once this verifies — see [`verify_kex_attestation`].
    #[serde(default)]
    pub kex_sig: Option<String>,
    #[serde(default)]
    pub groups: Vec<String>,
}

impl Peer {
    /// The peer's key-agreement key, but only when the peer's identity
    /// vouches for it. A relay that swapped the key in cannot produce the
    /// attestation, so the substitution stops here instead of becoming the
    /// group key.
    pub fn verified_kex(&self) -> Result<[u8; 32]> {
        let kex_pub = self.kex_pub.as_deref().ok_or_else(|| {
            PairingError::Malformed(format!("peer {} publishes no kex key", self.device_id))
        })?;
        let sign_pub = self.sign_pub.as_deref().ok_or_else(|| {
            PairingError::Malformed(format!("peer {} publishes no signing key", self.device_id))
        })?;
        let kex_sig = self.kex_sig.as_deref().ok_or_else(|| {
            PairingError::Rejected(format!("peer {} does not attest its kex key", self.device_id))
        })?;
        verified_kex(&self.device_id, sign_pub, kex_pub, kex_sig)
    }
}

/// Check `(sign_pub, kex_pub, kex_sig)` against `device_id` and return the
/// key-agreement key on success.
pub fn verified_kex(
    device_id: &str,
    sign_pub_hex: &str,
    kex_pub_hex: &str,
    kex_sig_hex: &str,
) -> Result<[u8; 32]> {
    let sign_pub = fixed::<32>(&hex_decode(sign_pub_hex)?, "sign_pub")?;
    let kex_pub = fixed::<32>(&hex_decode(kex_pub_hex)?, "kex_pub")?;
    let signature = hex_decode(kex_sig_hex)?;
    if !verify_kex_attestation(device_id, &sign_pub, &kex_pub, &signature) {
        return Err(PairingError::BadSignature);
    }
    Ok(kex_pub)
}

/// The caller's membership as the relay sees it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Peers {
    pub device_id: String,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub peers: Vec<Peer>,
    /// The device this one agreed the group key with, when the group was
    /// opened by a match code. The group key is X25519 over that pair, so
    /// both sides need to know who the other one is; the relay says.
    #[serde(default)]
    pub key_peer: Option<String>,
    /// The device that opened the group the match code named.
    #[serde(default)]
    pub key_seed: Option<String>,
    /// The groups this device was removed from.
    ///
    /// A removed device is not a member of the group any more, so it is not
    /// in `groups` — and without this it cannot tell "I was removed" from
    /// "I was never there". It would keep pushing to a room it is not in,
    /// and every answer refuses it.
    #[serde(default)]
    pub revoked_groups: Vec<String>,
}

/// A member the surviving group keeps, with the key material needed to re-wrap.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    pub device_id: String,
    pub kex_pub: String,
    /// The member's signing key signs `kex_pub`: verify before wrapping a key
    /// to it, or a relay could name itself as a member and collect the key.
    #[serde(default)]
    pub sign_pub: Option<String>,
    #[serde(default)]
    pub kex_sig: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

/// The result of approving a claim: the surviving group and its members.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub group_id: String,
    #[serde(default)]
    pub group_ids: Vec<String>,
    #[serde(default)]
    pub members: Vec<GroupMember>,
}

/// The result of revoking a device: everyone the caller must re-key.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Revocation {
    pub revoked: String,
    #[serde(default)]
    pub group_ids: Vec<String>,
    #[serde(default)]
    pub members: Vec<GroupMember>,
}

/// Reads a string the relay may write as `null` (there is no peer to name)
/// as empty. `#[serde(default)]` alone only covers a missing field: a null
/// in a `String` fails to decode, which used to turn a successful join into
/// an error message.
fn string_or_empty<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

/// What the relay answers when a device joins with a match code.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinReceipt {
    /// The group the code opens.
    pub group_id: String,
    /// The other device's key-agreement public key: the joiner agrees the
    /// group key with it, and so does the other side.
    ///
    /// Empty when the group already has a key: the joiner cannot agree it,
    /// so a member hands it over instead.
    #[serde(default, deserialize_with = "string_or_empty")]
    pub peer_kex_pub: String,
    /// The opener's signing key and its signature over `peer_kex_pub`. The
    /// key is only usable when both check out.
    #[serde(default, deserialize_with = "string_or_empty")]
    pub peer_sign_pub: String,
    #[serde(default)]
    pub peer_kex_sig: Option<String>,
    /// The device that showed the code.
    #[serde(default, deserialize_with = "string_or_empty")]
    pub peer_device_id: String,
    /// True when the group already had a key and this joiner has to be given
    /// it by a member.
    #[serde(default)]
    pub needs_key: bool,
    pub expires_at: i64,
}

impl JoinReceipt {
    /// The opener's key-agreement key, accepted only with an attestation
    /// from the opener's own signing key.
    pub fn verified_peer_kex(&self) -> Result<[u8; 32]> {
        let sig = self.peer_kex_sig.as_deref().ok_or_else(|| {
            PairingError::Rejected(format!(
                "peer {} does not attest its kex key",
                self.peer_device_id
            ))
        })?;
        verified_kex(&self.peer_device_id, &self.peer_sign_pub, &self.peer_kex_pub, sig)
    }
}

impl GroupMember {
    /// The member's key-agreement key, accepted only with an attestation
    /// from the member's own signing key. A key is wrapped to this, so an
    /// unverified one would hand the group key to whoever supplied it.
    pub fn verified_kex(&self) -> Result<[u8; 32]> {
        let sign_pub = self
            .sign_pub
            .as_deref()
            .ok_or_else(|| PairingError::Malformed(format!("member {} has no signing key", self.device_id)))?;
        let sig = self.kex_sig.as_deref().ok_or_else(|| {
            PairingError::Rejected(format!("member {} does not attest its kex key", self.device_id))
        })?;
        verified_kex(&self.device_id, sign_pub, &self.kex_pub, sig)
    }
}

/// Device A opens a group with a match code.
///
/// The code is a ticket, not a key: the relay stores only its stretched
/// verifier — keyed by a secret of its own, so the database cannot be used
/// to check a guess — and the group key is agreed later with X25519, so the
/// relay cannot read the group's traffic even if it wants to.
pub async fn register_code(
    relay_url: &str,
    device: &DeviceIdentity,
    code: &MatchCode,
    salt: &[u8; 16],
    group_id: &str,
    name: Option<&str>,
) -> Result<()> {
    let url = relay_endpoint(relay_url, "pair/register")?;
    // A device opening a group has never spoken to the relay, so it has no
    // row to be looked up in: it proves itself with a token over the key it
    // presents instead.
    let token = device.relay_jwt(REGISTER_AUDIENCE, relay_now());
    let body = serde_json::json!({
        "verifier": hex_encode(&code.verifier(salt)),
        "salt": hex_encode(salt),
        "group_id": group_id,
        "device_id": device.device_id(),
        "sign_pub": hex_encode(&device.sign_pub()),
        "kex_pub": hex_encode(&device.kex_pub()),
        "kex_sig": device.kex_attestation_hex(),
        "name": name,
        "expires_at": relay_now() + CODE_TTL_SECS,
    });
    run_pairing(async move {
        let response = send_pairing(
            crate::auth::http_for(&url)
                .post(url.as_str())
                .bearer_auth(token)
                .json(&body),
            &url,
            true,
        )
        .await?;
        relay_check(response).await?;
        Ok(())
    })
    .await
}

/// Publish the attestation of this device's key-agreement key.
///
/// A device's row on the relay carries the Ed25519 signature that binds its
/// `kex_pub` to its identity, so a peer can tell the key it agrees a group
/// key with from one the relay made up. The signature is written when a
/// device registers or joins; a device that paired before attestations
/// existed has none, and a peer that cannot verify a key skips it when a
/// group key is handed out. Minting a match code just to refresh it would
/// open a ten-minute way into the group for nothing — this publishes it with
/// the device's own bearer instead, without opening a code or changing
/// membership.
pub async fn attest(relay_url: &str, device: &DeviceIdentity) -> Result<()> {
    let url = relay_endpoint(relay_url, "pair/attest")?;
    let token = device.relay_jwt(RELAY_AUDIENCE, relay_now());
    let body = serde_json::json!({
        "kex_pub": device.kex_pub_hex(),
        "kex_sig": device.kex_attestation_hex(),
    });
    run_pairing(async move {
        let response = send_pairing(
            crate::auth::http_for(&url)
                .post(url.as_str())
                .bearer_auth(token)
                .json(&body),
            &url,
            true,
        )
        .await?;
        relay_check(response).await?;
        Ok(())
    })
    .await
}

/// Device B types the code and joins the group it opens.
///
/// No approval step: the code is the permission, and the group key is agreed
/// with X25519, so the joiner is in the group but never holds a key the relay
/// could have handed out.
pub async fn join_group(
    relay_url: &str,
    code: &MatchCode,
    device: &DeviceIdentity,
    name: Option<&str>,
) -> Result<JoinReceipt> {
    let url = relay_endpoint(relay_url, "pair/join")?;
    let body = serde_json::json!({
        "code": code.as_str(),
        "device_id": device.device_id(),
        "sign_pub": hex_encode(&device.sign_pub()),
        "kex_pub": hex_encode(&device.kex_pub()),
        "kex_sig": device.kex_attestation_hex(),
        "name": name,
    });
    run_pairing(async move {
        let response = send_pairing(
            crate::auth::http_for(&url).post(url.as_str()).json(&body),
            &url,
            true,
        )
        .await?;
        let response = relay_check(response).await?;
        response
            .json()
            .await
            .map_err(|error| relay_net(&url, error))
    })
    .await
}

/// The name the group's other devices see this device by.
///
/// The relay keeps the name it shows, so a rename has to reach it: the other
/// devices read the peers list, not each other.
pub async fn set_name(relay_url: &str, device: &DeviceIdentity, name: &str) -> Result<()> {
    let url = relay_endpoint(relay_url, "pair/name")?;
    let token = device.relay_jwt(RELAY_AUDIENCE, relay_now());
    let body = serde_json::json!({ "name": name });
    run_pairing(async move {
        let response = send_pairing(
            crate::auth::http_for(&url)
                .post(url.as_str())
                .bearer_auth(token)
                .json(&body),
            &url,
            true,
        )
        .await?;
        relay_check(response).await?;
        Ok(())
    })
    .await
}

/// Every device sharing a group with this one.
///
/// `group` names the group whose key pair the answer carries — the relay
/// answers for the first group otherwise, which is the wrong one for a
/// device that is in more than one.
pub async fn peers(
    relay_url: &str,
    device: &DeviceIdentity,
    group: Option<&str>,
) -> Result<Peers> {
    let mut url = relay_endpoint(relay_url, "pair/peers")?;
    if let Some(group) = group {
        // A group id is hex; anything else is not one, and the relay only
        // answers for a group the caller is in.
        let group = group.trim().to_ascii_lowercase();
        if !group.is_empty() && group.chars().all(|c| c.is_ascii_hexdigit()) {
            url.push('?');
            url.push_str("group=");
            url.push_str(&group);
        }
    }
    let token = device.relay_jwt(RELAY_AUDIENCE, relay_now());
    run_pairing(async move {
        let response = send_pairing(
            crate::auth::http_for(&url).get(url.as_str()).bearer_auth(token),
            &url,
            true,
        )
        .await?;
        relay_check(response)
            .await?
            .json()
            .await
            .map_err(|error| relay_net(&url, error))
    })
    .await
}

/// Remove a device from every shared group.
///
/// The answer names the remaining members: the caller generates a new group key
/// and wraps it to each of them (the relay never holds one).
pub async fn revoke(
    relay_url: &str,
    device: &DeviceIdentity,
    target: &str,
) -> Result<Revocation> {
    let url = relay_endpoint(relay_url, "pair/revoke")?;
    let token = device.relay_jwt(RELAY_AUDIENCE, relay_now());
    let body = serde_json::json!({ "device_id": target });
    run_pairing(async move {
        let response = send_pairing(
            crate::auth::http_for(&url)
                .post(url.as_str())
                .bearer_auth(token)
                .json(&body),
            &url,
            // A revoke is not repeatable: asking again about a device that is
            // already out of the group is an error, not the same answer.
            false,
        )
        .await?;
        relay_check(response)
            .await?
            .json()
            .await
            .map_err(|error| relay_net(&url, error))
    })
    .await
}

/// Remove THIS device from every group it is in — the counterpart of
/// [`revoke`], initiated by the leaver.
///
/// The relay severs membership and keeps the device's rows (leaving is not a
/// delete), so a later re-join finds its own conversations as it left them.
pub async fn leave(relay_url: &str, device: &DeviceIdentity) -> Result<Leave> {
    let url = relay_endpoint(relay_url, "pair/leave")?;
    let token = device.relay_jwt(RELAY_AUDIENCE, relay_now());
    run_pairing(async move {
        let response = send_pairing(
            crate::auth::http_for(&url)
                .post(url.as_str())
                .bearer_auth(token),
            &url,
            // Leaving twice is the same answer (no groups left): repeatable.
            true,
        )
        .await?;
        relay_check(response)
            .await?
            .json()
            .await
            .map_err(|error| relay_net(&url, error))
    })
    .await
}

/// What `/pair/leave` answers: this device and the groups it left.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Leave {
    pub left: String,
    #[serde(default)]
    pub group_ids: Vec<String>,
}

/// A group key another member wrapped for this device.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyDelivery {
    pub group_id: String,
    pub wrapped_key: WrappedKey,
    pub created_at: i64,
}

#[derive(Deserialize)]
struct DeliveriesReply {
    #[serde(default)]
    deliveries: Vec<KeyDelivery>,
}

/// Deliver wrapped group keys to members of a group this device is in.
///
/// The relay stores ciphertext only and hands each delivery over once. The
/// caller wraps a freshly generated key to every remaining member after a
/// pairing or a revocation; no key ever leaves the devices unwrapped.
pub async fn deliver_keys(
    relay_url: &str,
    device: &DeviceIdentity,
    group_id: &str,
    deliveries: &[(String, WrappedKey)],
) -> Result<()> {
    let url = relay_endpoint(relay_url, "pair/key")?;
    let token = device.relay_jwt(RELAY_AUDIENCE, relay_now());
    let entries: Vec<serde_json::Value> = deliveries
        .iter()
        .map(|(target, wrapped)| {
            serde_json::json!({ "device_id": target, "wrapped_key": wrapped })
        })
        .collect();
    let body = serde_json::json!({ "group_id": group_id, "deliveries": entries });
    run_pairing(async move {
        let response = send_pairing(
            crate::auth::http_for(&url)
                .post(url.as_str())
                .bearer_auth(token)
                .json(&body),
            &url,
            true,
        )
        .await?;
        relay_check(response).await?;
        Ok(())
    })
    .await
}

/// Wrapped keys waiting for this device.
///
/// The relay keeps the newest delivery per group until it is replaced or
/// expires, so this can answer with a key the device already collected: a
/// device that was offline when the key was handed over has to be able to
/// pick it up later.
pub async fn fetch_keys(relay_url: &str, device: &DeviceIdentity) -> Result<Vec<KeyDelivery>> {
    let url = relay_endpoint(relay_url, "pair/keys")?;
    let token = device.relay_jwt(RELAY_AUDIENCE, relay_now());
    run_pairing(async move {
        let response = send_pairing(
            crate::auth::http_for(&url).get(url.as_str()).bearer_auth(token),
            &url,
            true,
        )
        .await?;
        let reply: DeliveriesReply = relay_check(response)
            .await?
            .json()
            .await
            .map_err(|error| relay_net(&url, error))?;
        Ok(reply.deliveries)
    })
    .await
}

/// Copy `bytes` into a fixed-size array, or fail as malformed.
fn fixed<const N: usize>(bytes: &[u8], what: &str) -> Result<[u8; N]> {
    let array = <[u8; N]>::try_from(bytes)
        .map_err(|_| PairingError::Malformed(format!("{what} is {} bytes, expected {N}", bytes.len())))?;
    Ok(array)
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)] as char);
        out.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    out
}

pub(crate) fn hex_decode(text: &str) -> Result<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 2 != 0 {
        return Err(PairingError::Malformed(format!(
            "hex string has an odd length ({})",
            bytes.len()
        )));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let high = hex_value(pair[0])
            .ok_or_else(|| PairingError::Malformed("hex digit".into()))?;
        let low = hex_value(pair[1])
            .ok_or_else(|| PairingError::Malformed("hex digit".into()))?;
        out.push((high << 4) | low);
    }
    Ok(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    Some(match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => return None,
    })
}


const BASE64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Unpadded base64url (JWT segments).
pub(crate) fn base64url_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from);
        let b2 = chunk.get(2).copied().map(u32::from);
        out.push(BASE64URL_ALPHABET[(b0 >> 2) as usize] as char);
        out.push(BASE64URL_ALPHABET[(((b0 & 0x03) << 4) | (b1.unwrap_or(0) >> 4)) as usize] as char);
        if let Some(b1) = b1 {
            out.push(BASE64URL_ALPHABET[(((b1 & 0x0f) << 2) | (b2.unwrap_or(0) >> 6)) as usize] as char);
        }
        if let Some(b2) = b2 {
            out.push(BASE64URL_ALPHABET[(b2 & 0x3f) as usize] as char);
        }
    }
    out
}

pub(crate) fn base64url_decode(text: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => {
                return Err(PairingError::Malformed(format!(
                    "base64url digit {:?}",
                    byte as char
                )));
            }
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1u32 << bits) - 1;
        }
    }
    Ok(out)
}

/// The group's key, read from a device's pairing file at every use.
///
/// A key is not something a client holds for ever: a member hands it over
/// (a device that joined a group which already had one), and a revocation
/// re-keys the survivors. Both write the new key to the pairing file, and
/// both have to take effect in a running client — a snapshot would keep
/// sealing rows under a key the group no longer has, and every one of them
/// would be unreadable to the rest of the group.
///
/// The file is written by whoever owns the device's identity (the engine on a
/// desktop, the mobile facade on a phone); only the two fields the sync layer
/// needs are read here.
#[derive(Debug, Clone)]
pub struct PairingFileKeySource {
    path: std::path::PathBuf,
}

impl PairingFileKeySource {
    /// The source for a pairing file at `path`.
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The file's path.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// The pairing state on disk, if it is there and readable.
    fn state(&self) -> Option<PairingFileState> {
        let bytes = std::fs::read(&self.path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

/// The two fields of a pairing file the sync layer reads.
///
/// The pairing file is written in camel case (the engine and the mobile
/// facade agree on that); the snake case names are accepted too, so a file
/// written by an older build still reads.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairingFileState {
    #[serde(default, alias = "group_id")]
    group_id: Option<String>,
    #[serde(default, alias = "group_key")]
    group_key: Option<String>,
}

impl nia_sync::cipher::GroupKeySource for PairingFileKeySource {
    fn group_key(&self) -> Option<[u8; 32]> {
        let hex = self.state()?.group_key?;
        let bytes = hex_decode(&hex).ok()?;
        <[u8; 32]>::try_from(bytes).ok()
    }

    /// A device that is in a group but holds no key yet must fail loudly
    /// rather than send in the clear.
    fn in_group(&self) -> bool {
        self.state()
            .and_then(|state| state.group_id)
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn identity() -> DeviceIdentity {
        DeviceIdentity::generate()
    }

    fn temp_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    // --- encodings -------------------------------------------------------

    // A join into a group that already has a key names no peer: the relay
    // writes null for the fields it has nothing to put in. The join itself
    // took effect, so decoding must not turn it into a failure (it used to:
    // `invalid type: null, expected a string`, shown as a red "pairing
    // failed" that then paired a few seconds later).
    #[test]
    fn a_join_into_a_keyed_group_reads_its_null_peer_as_empty() {
        let body = r#"{
            "groupId": "00112233445566778899aabbccddeeff",
            "peerKexPub": null,
            "peerDeviceId": null,
            "needsKey": true,
            "expiresAt": 1796932800
        }"#;
        let receipt: JoinReceipt = serde_json::from_str(body).unwrap();
        assert!(receipt.needs_key);
        assert_eq!(receipt.peer_kex_pub, "");
        assert_eq!(receipt.peer_sign_pub, "");
        assert_eq!(receipt.peer_device_id, "");
        assert!(receipt.peer_kex_sig.is_none());

        let full = r#"{
            "groupId": "00112233445566778899aabbccddeeff",
            "peerKexPub": "aa",
            "peerSignPub": "bb",
            "peerKexSig": "cc",
            "peerDeviceId": "dd",
            "needsKey": false,
            "expiresAt": 1796932800
        }"#;
        let receipt: JoinReceipt = serde_json::from_str(full).unwrap();
        assert!(!receipt.needs_key);
        assert_eq!(receipt.peer_kex_pub, "aa");
        assert_eq!(receipt.peer_device_id, "dd");
    }

    // A transport failure has two very different meanings, and the engine
    // acts on which one it is: a lost answer may have been applied by the
    // relay, so it must not read as "the relay address is wrong".
    #[test]
    fn a_transport_failure_says_which_side_it_is_on() {
        let unreachable = PairingError::Transport {
            kind: Transport::Unreachable,
            detail: "connection refused (url http://relay.invalid/pair/join)".into(),
        };
        assert!(unreachable.to_string().starts_with("relay unreachable"));
        assert!(!unreachable.answer_may_be_lost());

        let lost = PairingError::Transport {
            kind: Transport::Lost,
            detail: "connection closed before message completed".into(),
        };
        assert!(lost.to_string().starts_with("relay answer lost"));
        assert!(lost.answer_may_be_lost());
    }

    #[test]
    fn hex_round_trips_and_rejects_odd_input() {
        assert_eq!(hex_encode(&[0x00, 0xff, 0x1a]), "00ff1a");
        assert_eq!(hex_decode("00ff1a").unwrap(), vec![0x00, 0xff, 0x1a]);
        assert_eq!(hex_decode("00FF1A").unwrap(), vec![0x00, 0xff, 0x1a]);
        assert!(hex_decode("abc").is_err());
        assert!(hex_decode("zz").is_err());
    }

    // --- the key source ---------------------------------------------------

    /// The group's key is read from the pairing file at every use: a key
    /// that changes while the client runs (a hand-over, a re-key after a
    /// revocation) has to take effect at once, or the client seals rows the
    /// group cannot open.
    #[test]
    fn the_group_key_source_follows_the_pairing_file() {
        use nia_sync::cipher::GroupKeySource as _;

        let dir = temp_dir();
        let path = dir.path().join("pairing.json");
        let source = PairingFileKeySource::new(path.clone());

        assert!(source.group_key().is_none(), "no file, no key");
        assert!(!source.in_group());

        let key = [9u8; 32];
        let write = |key: &[u8; 32]| {
            std::fs::write(
                &path,
                format!(
                    r#"{{"groupId":"{}","groupKey":"{}"}}"#,
                    "ab".repeat(16),
                    hex_encode(key)
                ),
            )
            .unwrap();
        };
        write(&key);
        assert_eq!(source.group_key(), Some(key));
        assert!(source.in_group(), "it is in a group");

        let fresh = [3u8; 32];
        write(&fresh);
        assert_eq!(
            source.group_key(),
            Some(fresh),
            "a new key takes effect without a restart"
        );
    }

    /// The pairing file is written in camel case; an older file in snake
    /// case still reads.
    #[test]
    fn the_group_key_source_reads_both_field_spellings() {
        use nia_sync::cipher::GroupKeySource as _;

        let dir = temp_dir();
        let path = dir.path().join("pairing.json");
        std::fs::write(
            &path,
            format!(r#"{{"group_id":"{}","group_key":"{}"}}"#, "ab".repeat(16), hex_encode(&[1u8; 32])),
        )
        .unwrap();
        let source = PairingFileKeySource::new(path);
        assert_eq!(source.group_key(), Some([1u8; 32]));
        assert!(source.in_group());
    }

    // --- device identity -------------------------------------------------

    #[test]
    fn device_id_is_the_signing_key_fingerprint() {
        let device = identity();
        let expected = hex_encode(&device_fingerprint(&device.sign_pub()));
        assert_eq!(device.device_id(), expected);
        assert_eq!(device.device_id().len(), ID_LEN * 2);
        assert_ne!(identity().device_id(), device.device_id());
    }

    #[test]
    fn identity_round_trips_through_disk_private() {
        let dir = temp_dir();
        let device = identity();
        device.save(dir.path()).unwrap();

        let path = dir.path().join(DEVICE_FILE);
        let loaded = DeviceIdentity::load(dir.path()).unwrap().unwrap();
        assert_eq!(loaded.device_id(), device.device_id());
        assert_eq!(loaded.sign_pub(), device.sign_pub());
        assert_eq!(loaded.kex_pub(), device.kex_pub());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "private key file is 0600");
        }
    }

    #[test]
    fn load_or_create_is_stable_across_calls() {
        let dir = temp_dir();
        let first = DeviceIdentity::load_or_create(dir.path()).unwrap();
        let second = DeviceIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(first.device_id(), second.device_id());
        assert!(dir.path().join(DEVICE_FILE).is_file());
    }

    #[test]
    fn corrupt_device_file_is_an_error_not_a_new_identity() {
        let dir = temp_dir();
        std::fs::write(dir.path().join(DEVICE_FILE), b"{not json").unwrap();
        assert!(DeviceIdentity::load(dir.path()).is_err());
        assert!(DeviceIdentity::load_or_create(dir.path()).is_err());
    }

    #[test]
    fn signing_is_verifiable_by_the_published_key() {
        let device = identity();
        let message = b"hello";
        let signature = device.sign(message);
        let key = VerifyingKey::from_bytes(&device.sign_pub()).unwrap();
        assert!(key.verify(message, &Signature::from_bytes(&signature)).is_ok());
        assert!(key.verify(b"other", &Signature::from_bytes(&signature)).is_err());
    }

    // --- match code ------------------------------------------------------

    #[test]
    fn a_match_code_is_six_digits() {
        let code = MatchCode::generate();
        assert_eq!(code.as_str().len(), MATCH_CODE_DIGITS);
        assert!(code.as_str().bytes().all(|byte| byte.is_ascii_digit()));
    }

    #[test]
    fn a_match_code_is_read_back_the_way_it_was_spoken() {
        let code = MatchCode::parse("472913").unwrap();
        assert_eq!(code.as_str(), "472913");
        assert_eq!(MatchCode::parse(" 472 913 ").unwrap(), code);
        assert_eq!(MatchCode::parse("472-913").unwrap(), code);
        // An eighteen-digit code shown before the width changed still reads
        // back, so a device upgraded mid-pairing can still join.
        let legacy = MatchCode::parse("472913284105736291").unwrap();
        assert_eq!(legacy.as_str(), "472913284105736291");
        assert_eq!(MatchCode::parse(" 472 913 284 105 736 291 ").unwrap(), legacy);
    }

    #[test]
    fn a_match_code_of_another_width_is_malformed() {
        assert!(matches!(MatchCode::parse(""), Err(PairingError::Malformed(_))));
        assert!(matches!(
            MatchCode::parse("12345"),
            Err(PairingError::Malformed(_))
        ));
        assert!(matches!(
            MatchCode::parse("1234567"),
            Err(PairingError::Malformed(_))
        ));
        // Neither the old width nor the new one: a truncated paste.
        assert!(matches!(
            MatchCode::parse("472913284105"),
            Err(PairingError::Malformed(_))
        ));
        assert!(matches!(
            MatchCode::parse("12345a"),
            Err(PairingError::Malformed(_))
        ));
    }

    #[test]
    fn the_verifier_is_stable_and_code_specific() {
        let code = MatchCode::parse("472913").unwrap();
        let salt = MatchCode::new_salt();
        assert_eq!(code.verifier(&salt), code.verifier(&salt));
        assert_ne!(
            code.verifier(&salt),
            MatchCode::parse("472914").unwrap().verifier(&salt)
        );
        assert_ne!(code.verifier(&salt), code.verifier(&MatchCode::new_salt()));
    }

    #[test]
    fn a_verifier_does_not_carry_the_code() {
        let code = MatchCode::parse("472913").unwrap();
        let verifier = hex_encode(&code.verifier(&MatchCode::new_salt()));
        assert!(!verifier.contains("472913"), "the relay cannot read the code back");
    }

    #[test]
    fn pbkdf2_agrees_with_the_relay() {
        // The relay stretches the same way (crypto.pbkdf2Sync). These two
        // vectors are the same ones its own test uses: if either side
        // changes, a typed code stops being accepted.
        let salt = hex_decode("00112233445566778899aabbccddeeff").unwrap();
        let mut out = [0u8; 32];
        pbkdf2_sha256(b"472913", &salt, MATCH_CODE_PBKDF2_ITERS, &mut out);
        assert_eq!(
            hex_encode(&out),
            "e1c28f8d8ddf69329d1b613d8547a0c7b7eaadd438fb7d006d046d6e65313af5"
        );

        let salt = hex_decode("ffeeddccbbaa99887766554433221100").unwrap();
        pbkdf2_sha256(b"000000", &salt, MATCH_CODE_PBKDF2_ITERS, &mut out);
        assert_eq!(
            hex_encode(&out),
            "515f09a87e8f7dcb5f121a78abdcf166e873d1b5a64bb65c5199376138939d13"
        );
    }

    #[test]
    fn two_devices_agree_the_same_group_key() {
        let alice = identity();
        let bob = identity();
        // The pair agrees on X25519: each side reaches the same key from
        // what it holds, and the relay is not part of it.
        let alice_key = alice.agree_group_key(&bob.kex_pub()).unwrap();
        let bob_key = bob.agree_group_key(&alice.kex_pub()).unwrap();
        assert_eq!(alice_key, bob_key);

        // A third device is a different pair.
        let carol = identity();
        assert_ne!(alice_key, alice.agree_group_key(&carol.kex_pub()).unwrap());
    }

    // --- group key wrapping ---------------------------------------------

    #[test]
    fn group_key_wraps_to_a_peer_and_unwraps_there() {
        let alice = identity();
        let bob = identity();
        let key = GroupKey::random();

        let wrapped = key.wrap_to(&bob.kex_pub()).unwrap();
        assert_eq!(wrapped.epk.len(), 32);
        assert_eq!(wrapped.nonce.len(), 12);
        assert_eq!(wrapped.ciphertext.len(), 32 + 16, "key plus GCM tag");

        let unwrapped = wrapped.unwrap_with(&bob).unwrap();
        assert_eq!(unwrapped.as_bytes(), key.as_bytes());
        // Alice wrapping to Bob is not readable by a third device.
        assert!(wrapped.unwrap_with(&alice).is_err());
    }

    #[test]
    fn wrapping_is_randomised() {
        let bob = identity();
        let key = GroupKey::random();
        let first = key.wrap_to(&bob.kex_pub()).unwrap();
        let second = key.wrap_to(&bob.kex_pub()).unwrap();
        assert_ne!(first.epk, second.epk);
        assert_ne!(first.ciphertext, second.ciphertext);
        assert_eq!(
            first.unwrap_with(&bob).unwrap().as_bytes(),
            second.unwrap_with(&bob).unwrap().as_bytes()
        );
    }

    #[test]
    fn a_corrupted_wrapped_key_does_not_unwrap() {
        let bob = identity();
        let key = GroupKey::random();
        let mut wrapped = key.wrap_to(&bob.kex_pub()).unwrap();
        wrapped.ciphertext[0] ^= 0xff;
        assert!(wrapped.unwrap_with(&bob).is_err());

        let mut wrapped = key.wrap_to(&bob.kex_pub()).unwrap();
        wrapped.epk[0] ^= 0x01;
        assert!(wrapped.unwrap_with(&bob).is_err());
    }

    #[test]
    fn wrapped_key_serializes_as_camel_case_json() {
        let bob = identity();
        let wrapped = GroupKey::random().wrap_to(&bob.kex_pub()).unwrap();
        let json: serde_json::Value = serde_json::to_value(&wrapped).unwrap();
        assert!(json.get("ciphertext").is_some());
        assert!(json.get("nonce").is_some());
        assert!(json.get("epk").is_some());
        let back: WrappedKey = serde_json::from_value(json).unwrap();
        assert_eq!(wrapped, back);
    }

    // --- relay JWT -------------------------------------------------------

    #[test]
    fn relay_jwt_verifies_and_names_the_device() {
        let device = identity();
        let token = device.relay_jwt("relay", 1_000);
        assert_eq!(token.split('.').count(), 3);
        let sub = verify_relay_jwt(&token, &device.sign_pub(), "relay", 1_000).unwrap();
        assert_eq!(sub, device.device_id());

        // Wrong audience, wrong key, and expiry are all rejected.
        assert!(verify_relay_jwt(&token, &device.sign_pub(), "other", 1_000).is_err());
        assert!(verify_relay_jwt(&token, &identity().sign_pub(), "relay", 1_000).is_err());
        assert!(verify_relay_jwt(&token, &device.sign_pub(), "relay", 100_000).is_err());
        assert!(verify_relay_jwt("nope", &device.sign_pub(), "relay", 0).is_err());
    }

    #[test]
    fn relay_jwt_is_short_lived_and_tamper_evident() {
        let device = identity();
        let token = device.relay_jwt("relay", 1_000);
        assert!(
            verify_relay_jwt(
                &token,
                &device.sign_pub(),
                "relay",
                1_000 + RELAY_JWT_TTL_SECS - 1
            )
            .is_ok()
        );

        let mut parts: Vec<String> = token.split('.').map(str::to_owned).collect();
        parts[1] = base64url_encode(br#"{"sub":"someone","aud":"relay","exp":9999999999}"#);
        assert!(verify_relay_jwt(&parts.join("."), &device.sign_pub(), "relay", 1_000).is_err());
    }

    // --- relay client -----------------------------------------------------

    #[derive(Debug)]
    struct Recorded {
        method: String,
        path: String,
        body: String,
        authorization: Option<String>,
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    /// A one-response-per-path HTTP mock that records what the client sent.
    async fn mock_relay(
        routes: Vec<(&'static str, u16, &'static str)>,
    ) -> (String, Arc<Mutex<Vec<Recorded>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let log = recorded.clone();
        let routes: Vec<(String, u16, String)> = routes
            .into_iter()
            .map(|(path, status, body)| (path.to_owned(), status, body.to_owned()))
            .collect();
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
                    let (mut method, mut path, mut authorization, mut content_length) =
                        (String::new(), String::new(), None, 0usize);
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
                                match key.trim().to_ascii_lowercase().as_str() {
                                    "content-length" => {
                                        content_length = value.trim().parse().unwrap_or(0)
                                    }
                                    "authorization" => {
                                        authorization = Some(value.trim().to_owned())
                                    }
                                    _ => {}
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
                    crate::lock(&log).push(Recorded {
                        method,
                        path: path.clone(),
                        body,
                        authorization,
                    });
                    let (status, reply) = routes
                        .iter()
                        .find(|(route, _, _)| *route == path)
                        .map(|(_, status, body)| (*status, body.clone()))
                        .unwrap_or((404, r#"{"error":"no route"}"#.to_owned()));
                    if status == 0 {
                        // The server read the request and died before the
                        // answer: the call may have been applied.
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_lost_answer_is_retried_once_and_said_as_lost() {
        let (relay, recorded) = mock_relay(vec![("/pair/join", 0, "")]).await;
        let joiner = identity();
        let code = MatchCode::parse("472913").unwrap();

        let error = join_group(&relay, &code, &joiner, None).await.unwrap_err();

        // (Not "unreachable": the relay was there and may have taken it.)
        assert!(error.answer_may_be_lost(), "{error}");
        assert!(error.to_string().starts_with("relay answer lost"));
        let tries = crate::lock(&recorded)
            .iter()
            .filter(|sent| sent.path == "/pair/join")
            .count();
        assert_eq!(tries, 2, "the request is sent once more");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn register_posts_the_stretched_code_and_this_devices_keys() {
        let (relay, recorded) = mock_relay(vec![("/pair/register", 204, "")]).await;
        let owner = identity();
        let code = MatchCode::parse("472913").unwrap();
        let salt = MatchCode::new_salt();
        let group = hex_encode(&[5u8; ID_LEN]);

        register_code(&relay, &owner, &code, &salt, &group, Some("Ada's Mac"))
            .await
            .unwrap();

        let sent = crate::lock(&recorded).pop().unwrap();
        assert_eq!(sent.method, "POST");
        assert_eq!(sent.path, "/pair/register");
        let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(
            body["verifier"],
            hex_encode(&code.verifier(&salt)),
            "the relay gets the stretched code, not the code"
        );
        assert_eq!(body["salt"], hex_encode(&salt));
        assert_eq!(body["group_id"], group);
        assert_eq!(body["device_id"], owner.device_id());
        assert_eq!(body["sign_pub"], hex_encode(&owner.sign_pub()));
        assert_eq!(body["kex_pub"], hex_encode(&owner.kex_pub()));
        assert_eq!(body["name"], "Ada's Mac");

        // The relay authenticates the device that opens the group: a token
        // over the key it presents, for an audience of its own.
        let header = sent.authorization.unwrap();
        let token = header.strip_prefix("Bearer ").unwrap();
        assert_eq!(
            verify_relay_jwt(token, &owner.sign_pub(), REGISTER_AUDIENCE, relay_now()).unwrap(),
            owner.device_id()
        );
    }

    /// A device that paired before attestations existed publishes one with
    /// its own bearer: no match code is opened for it, and the relay gets
    /// exactly the key and the signature over it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn attest_publishes_the_key_and_its_signature() {
        let (relay, recorded) = mock_relay(vec![("/pair/attest", 200, r#"{"kexPub":"00"}"#)]).await;
        let device = identity();

        attest(&relay, &device).await.unwrap();

        let sent = crate::lock(&recorded).pop().unwrap();
        assert_eq!(sent.method, "POST");
        assert_eq!(sent.path, "/pair/attest");
        let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(body["kex_pub"], hex_encode(&device.kex_pub()));
        assert_eq!(body["kex_sig"], device.kex_attestation_hex());

        // An ordinary relay bearer: the device is already known, so there is
        // no register audience and no code in the body.
        let header = sent.authorization.unwrap();
        let token = header.strip_prefix("Bearer ").unwrap();
        assert_eq!(
            verify_relay_jwt(token, &device.sign_pub(), RELAY_AUDIENCE, relay_now()).unwrap(),
            device.device_id()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn join_posts_the_code_and_answers_with_the_peers_key() {
        let (relay, recorded) = mock_relay(vec![(
            "/pair/join",
            200,
            r#"{"groupId":"2222","peerKexPub":"aabb","peerDeviceId":"d1","expiresAt":1700000600}"#,
        )])
        .await;
        let joiner = identity();
        let code = MatchCode::parse("472913").unwrap();

        let receipt = join_group(&relay, &code, &joiner, Some("Pixel"))
            .await
            .unwrap();
        assert_eq!(receipt.group_id, "2222");
        assert_eq!(receipt.peer_kex_pub, "aabb");
        assert_eq!(receipt.peer_device_id, "d1");
        assert_eq!(receipt.expires_at, 1_700_000_600);

        let sent = crate::lock(&recorded).pop().unwrap();
        assert_eq!(sent.method, "POST");
        assert_eq!(sent.path, "/pair/join");
        let body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(body["code"], "472913");
        assert_eq!(body["device_id"], joiner.device_id());
        assert_eq!(body["sign_pub"], hex_encode(&joiner.sign_pub()));
        assert_eq!(body["kex_pub"], hex_encode(&joiner.kex_pub()));
        assert_eq!(body["kex_sig"], joiner.kex_attestation_hex());
        assert_eq!(body["name"], "Pixel");
    }

    #[test]
    fn a_kex_key_is_only_accepted_with_its_own_attestation() {
        let device = identity();
        let kex = device.kex_pub();
        let sig = device.kex_attestation();
        assert!(verify_kex_attestation(
            device.device_id(),
            &device.sign_pub(),
            &kex,
            &sig
        ));

        // Another device's signature does not vouch for this one's key.
        let other = DeviceIdentity::generate();
        assert!(!verify_kex_attestation(
            device.device_id(),
            &device.sign_pub(),
            &kex,
            &other.kex_attestation(),
        ));

        // A substituted key has no signature to show — the relay's attack.
        let swapped = DeviceIdentity::generate();
        assert!(!verify_kex_attestation(
            device.device_id(),
            &device.sign_pub(),
            &swapped.kex_pub(),
            &sig,
        ));

        // And a signature only counts under the key that hashes to the id: the
        // relay serves the signing key too.
        assert!(!verify_kex_attestation(
            swapped.device_id(),
            &device.sign_pub(),
            &kex,
            &sig,
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn peers_authenticates_with_a_fresh_relay_jwt() {
        let (relay, recorded) = mock_relay(vec![(
            "/pair/peers",
            200,
            r#"{"deviceId":"me","groups":["2222"],"keySeed":"me","keyPeer":"you","peers":[{"deviceId":"you","name":"Mac","lastSeen":7,"kexPub":"aabb","groups":["2222"]}]}"#,
        )])
        .await;
        let device = identity();
        let view = peers(&relay, &device, None).await.unwrap();
        assert_eq!(view.key_peer.as_deref(), Some("you"));
        assert_eq!(view.key_seed.as_deref(), Some("me"));
        assert_eq!(view.peers[0].kex_pub.as_deref(), Some("aabb"));

        let sent = crate::lock(&recorded).pop().unwrap();
        assert_eq!(sent.method, "GET");
        let header = sent.authorization.unwrap();
        let token = header.strip_prefix("Bearer ").unwrap();
        assert_eq!(
            verify_relay_jwt(token, &device.sign_pub(), RELAY_AUDIENCE, relay_now()).unwrap(),
            device.device_id()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn revoke_round_trip() {
        let (relay, recorded) = mock_relay(vec![(
            "/pair/revoke",
            200,
            r#"{"revoked":"a","groupIds":["2222"],"members":[{"deviceId":"b","kexPub":"bb"}]}"#,
        )])
        .await;
        let device = identity();

        let revocation = revoke(&relay, &device, "a").await.unwrap();
        assert_eq!(revocation.revoked, "a");
        assert_eq!(revocation.members[0].kex_pub, "bb");

        let sent = crate::lock(&recorded).pop().unwrap();
        assert_eq!(sent.method, "POST");
        let revoke_body: serde_json::Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(revoke_body["device_id"], "a");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn peers_parses_the_relay_view() {
        let (relay, _recorded) = mock_relay(vec![(
            "/pair/peers",
            200,
            r#"{"deviceId":"me","groups":["2222"],"peers":[{"deviceId":"you","name":"Mac","lastSeen":7,"groups":["2222"]}]}"#,
        )])
        .await;
        let device = identity();
        let view = peers(&relay, &device, None).await.unwrap();
        assert_eq!(view.device_id, "me");
        assert_eq!(view.groups, vec!["2222".to_owned()]);
        assert_eq!(view.peers.len(), 1);
        assert_eq!(view.peers[0].device_id, "you");
        assert_eq!(view.peers[0].name.as_deref(), Some("Mac"));
        assert_eq!(view.peers[0].last_seen, Some(7));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delivers_and_collects_wrapped_keys() {
        let (relay, recorded) = mock_relay(vec![
            ("/pair/key", 204, ""),
            (
                "/pair/keys",
                200,
                r#"{"deliveries":[{"groupId":"2222","wrappedKey":{"epk":"00","nonce":"01","ciphertext":"02"},"createdAt":5}]}"#,
            ),
        ])
        .await;
        let device = identity();
        let peer = identity();
        let wrapped = GroupKey::random().wrap_to(&peer.kex_pub()).unwrap();
        deliver_keys(
            &relay,
            &device,
            "2222",
            &[(peer.device_id().to_owned(), wrapped.clone())],
        )
        .await
        .unwrap();

        let collected = fetch_keys(&relay, &device).await.unwrap();
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].group_id, "2222");
        assert_eq!(collected[0].wrapped_key.nonce, vec![0x01]);
        assert_eq!(collected[0].created_at, 5);

        let sent = crate::lock(&recorded);
        assert_eq!(sent.len(), 2);
        let body: serde_json::Value = serde_json::from_str(&sent[0].body).unwrap();
        assert_eq!(body["group_id"], "2222");
        assert_eq!(body["deliveries"][0]["device_id"], peer.device_id());
        assert_eq!(
            body["deliveries"][0]["wrapped_key"]["nonce"],
            hex_encode(&wrapped.nonce),
            "wrapped keys travel as hex"
        );
        let header = sent[0].authorization.clone().unwrap();
        let token = header.strip_prefix("Bearer ").unwrap();
        assert_eq!(
            verify_relay_jwt(token, &device.sign_pub(), RELAY_AUDIENCE, relay_now()).unwrap(),
            device.device_id()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relay_errors_carry_their_status() {
        let (relay, _recorded) = mock_relay(vec![(
            "/pair/join",
            409,
            r#"{"error":"that match code has already been used"}"#,
        )])
        .await;
        let joiner = identity();
        let code = MatchCode::parse("472913").unwrap();
        let error = join_group(&relay, &code, &joiner, None).await.unwrap_err();
        assert!(matches!(error, PairingError::Relay { status: 409, .. }), "{error:?}");
    }

    // --- cross-language golden vector ------------------------------------

    /// The fixture the Node relay's tests read. Regenerate with
    /// `cargo test -p nia-client --lib print_golden_vector -- --ignored --nocapture`.
    fn golden_device() -> DeviceIdentity {
        let sign = SigningKey::from_bytes(&[0x11u8; 32]);
        DeviceIdentity {
            device_id: hex_encode(&device_fingerprint(&sign.verifying_key().to_bytes())),
            sign,
            kex: StaticSecret::from([0x22u8; 32]),
        }
    }

    /// The salt both sides stretch the golden code with.
    const GOLDEN_SALT: [u8; 16] = [
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0xff,
    ];

    #[test]
    #[ignore = "prints the fixture relay/test/golden.test.ts and this module assert"]
    fn print_golden_vector() {
        let device = golden_device();
        let code = MatchCode::parse("472913").unwrap();
        let vector = serde_json::json!({
            "deviceId": device.device_id(),
            "signPub": hex_encode(&device.sign_pub()),
            "kexPub": hex_encode(&device.kex_pub()),
            "groupId": hex_encode(&[0x33u8; ID_LEN]),
            "expiresAt": 1_700_000_600,
            "matchCode": code.as_str(),
            "matchSalt": hex_encode(&GOLDEN_SALT),
            "matchVerifier": hex_encode(&code.verifier(&GOLDEN_SALT)),
            "relayJwt": device.relay_jwt("relay", 1_700_000_000),
        });
        println!("{}", serde_json::to_string_pretty(&vector).unwrap());
    }

    fn golden_fixture() -> serde_json::Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../relay/fixtures/pairing-code.json");
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        serde_json::from_slice(&bytes).expect("golden fixture is JSON")
    }

    #[test]
    fn golden_vector_matches_the_fixture() {
        let fixture = golden_fixture();
        let device = golden_device();

        assert_eq!(fixture["deviceId"].as_str().unwrap(), device.device_id());
        assert_eq!(
            fixture["signPub"].as_str().unwrap(),
            hex_encode(&device.sign_pub())
        );
        assert_eq!(
            fixture["kexPub"].as_str().unwrap(),
            hex_encode(&device.kex_pub())
        );

        // The code and the salt the relay stretches: the verifier must be
        // the same number on both sides, or a typed code is never accepted.
        let code = MatchCode::parse(fixture["matchCode"].as_str().unwrap()).unwrap();
        let salt: [u8; 16] = hex_decode(fixture["matchSalt"].as_str().unwrap())
            .unwrap()
            .try_into()
            .expect("a sixteen byte salt");
        assert_eq!(salt, GOLDEN_SALT);
        assert_eq!(
            fixture["matchVerifier"].as_str().unwrap(),
            hex_encode(&code.verifier(&salt))
        );

        // The JWT the relay must accept.
        let jwt = fixture["relayJwt"].as_str().unwrap();
        assert_eq!(
            verify_relay_jwt(jwt, &device.sign_pub(), "relay", 1_700_000_000).unwrap(),
            device.device_id()
        );
    }
}
