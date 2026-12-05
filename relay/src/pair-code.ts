// Match codes (docs/plans/2026-12-02-device-pairing.md).
//
// A match code is six digits. It is a *ticket into a group*, not a key: the
// group key is agreed with X25519 between the two devices, so the relay never
// holds it and a code that leaks buys a seat, never the contents.
//
// What the relay stores is the code stretched with PBKDF2. A million
// possibilities are few enough to enumerate, so the stretch has to be slow
// enough that reading it back out of the relay's own database is not cheap.
// The relay checks a typed code against the stored verifier and never learns
// the code itself.
//
// The relay's copy of the stretch the Rust client mints
// (crates/client/src/pairing.rs) — the two have to agree exactly, or a typed
// code is never accepted.

import { createHash, createPublicKey, pbkdf2Sync, verify } from "node:crypto";

export const MATCH_CODE_LEN = 6;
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
 * The six digits of a typed code. Spaces, dashes, and dots are ignored, so a
 * code read aloud is written down as it is spoken.
 */
export function parseMatchCode(text: string): string {
  const digits = text.replace(/[\s\-.]/g, "");
  if (digits.length !== MATCH_CODE_LEN || !/^[0-9]+$/.test(digits)) {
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
