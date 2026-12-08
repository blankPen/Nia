// Match codes (docs/plans/2026-12-02-device-pairing.md).
//
// A match code is eighteen digits. It is a *ticket into a group*, not a key:
// the group key is agreed with X25519 between the two devices, so the relay
// never holds it and a code that leaks buys a seat, never the contents.
//
// What the relay stores is the code stretched with PBKDF2. The stretch is
// slow enough that reading it back out of the relay's own database is not
// cheap — and eighteen digits are 10^18 guesses, so even a cheap stretch
// would not let whoever holds the database find the code. The relay checks a
// typed code against the stored verifier and never learns the code itself.
//
// A six-digit code was a million guesses: a relay operator, or a leak of its
// database, could enumerate them and join as a new device with a code they
// never saw. Codes minted before the change stay joinable until they expire.
//
// The relay's copy of the stretch the Rust client mints
// (crates/client/src/pairing.rs) — the two have to agree exactly, or a typed
// code is never accepted.

import { createHash, createPublicKey, pbkdf2Sync, verify } from "node:crypto";

/**
 * Digits in a match code.
 *
 * Six digits were a million possibilities: this relay stores only a PBKDF2
 * verifier, but whoever holds this database (the operator, a leak) can
 * enumerate a million guesses in minutes, then join as a new device and be
 * handed the group key. Eighteen digits are 10^18 guesses — knowing the
 * verifier no longer means knowing the code. Six-digit codes minted by a
 * build before the change stay joinable until they expire.
 */
export const MATCH_CODE_LEN = 18;
/** The old width, still accepted for codes minted before the change. */
export const LEGACY_MATCH_CODE_LEN = 6;
/** How long a match code stays valid. */
export const CODE_TTL_SECS = 600;
export const MATCH_CODE_PBKDF2_ITERS = 120_000;
export const ID_LEN = 16;

const SPKI_ED25519_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

export class PairingCodeError extends Error {
  readonly kind: "malformed" | "bad_signature" | "expired" | "id_mismatch" | "rejected";

  constructor(
    kind: "malformed" | "bad_signature" | "expired" | "id_mismatch" | "rejected",
    message: string,
  ) {
    super(message);
    this.name = "PairingCodeError";
    this.kind = kind;
  }
}

export function hex(bytes: Uint8Array): string {
  return Buffer.from(bytes).toString("hex");
}

export function fromHex(text: string): Buffer {
  if (text.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(text)) {
    throw new PairingCodeError("malformed", `not a hex string: ${text}`);
  }
  return Buffer.from(text, "hex");
}

/** `device_id` = first 16 bytes of sha256(sign_pub), hex on the wire. */
export function fingerprint(signPub: Uint8Array): Buffer {
  return createHash("sha256").update(Buffer.from(signPub)).digest().subarray(0, ID_LEN);
}

/**
 * The digits of a typed code, at either width. Spaces, dashes, and dots are
 * ignored, so a code read aloud is written down as it is spoken.
 */
export function parseMatchCode(text: string): string {
  const digits = text.replace(/[\s\-.]/g, "");
  if (
    (digits.length !== MATCH_CODE_LEN && digits.length !== LEGACY_MATCH_CODE_LEN) ||
    !/^[0-9]+$/.test(digits)
  ) {
    throw new PairingCodeError("malformed", `a match code is ${MATCH_CODE_LEN} digits`);
  }
  return digits;
}

/**
 * What the relay stores for a code: PBKDF2-HMAC-SHA256 over the code and its
 * salt. The salt is not a secret — it only keeps one device's codes from
 * being comparable with another's.
 */
export function matchCodeVerifier(code: string, salt: Uint8Array): Buffer {
  return pbkdf2Sync(
    Buffer.from(code, "utf8"),
    Buffer.from(salt),
    MATCH_CODE_PBKDF2_ITERS,
    32,
    "sha256",
  );
}

/** True when `signature` is a valid Ed25519 signature over `message`. */
export function verifyEd25519(
  signPub: Uint8Array,
  message: Uint8Array,
  signature: Uint8Array,
): boolean {
  try {
    const key = createPublicKey({
      key: Buffer.concat([SPKI_ED25519_PREFIX, Buffer.from(signPub)]),
      format: "der",
      type: "spki",
    });
    return verify(null, Buffer.from(message), key, Buffer.from(signature));
  } catch {
    return false;
  }
}

/** Domain separator for the key-agreement-key attestation. */
export const KEX_ATTESTATION_DOMAIN = "nia/kex/v1";

/**
 * The message a device signs to vouch for its X25519 key.
 *
 * `device_id` is the fingerprint of the Ed25519 key, so binding the
 * key-agreement key to that signature binds it to the device's identity: a
 * relay that substitutes a key of its own has no signature to show, and the
 * two devices can no longer be split apart. Without this, a relay handing a
 * peer's key over is a trusted distributor of the very key the group's
 * secrecy rests on.
 */
export function kexAttestationMessage(kexPub: Uint8Array): Buffer {
  return Buffer.concat([Buffer.from(KEX_ATTESTATION_DOMAIN, "utf8"), Buffer.from(kexPub)]);
}

/** True when `signature` by `signPub` attests `kexPub`. */
export function verifyKexAttestation(
  signPub: Uint8Array,
  kexPub: Uint8Array,
  signature: Uint8Array,
): boolean {
  return verifyEd25519(signPub, kexAttestationMessage(kexPub), signature);
}
