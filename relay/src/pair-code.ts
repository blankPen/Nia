// Match codes (docs/plans/2026-12-02-device-pairing.md).
//
// A match code is six digits. It is a *ticket into a group*, not a key: the
// group key is agreed with X25519 between the two devices, so the relay never
// holds it and a code that leaks buys a seat, never the contents.
//
// Six digits are a million guesses — small enough to enumerate — so what
// stops the enumeration is not the width but who can check a guess. The
// relay stores `HMAC(pepper, PBKDF2(code, salt))`: the PBKDF2 is the client's
// half (the client sends it and never learns the pepper), and the pepper is
// the relay's own secret, kept off the database. Whoever holds the database
// alone therefore holds no way to test a candidate — there is no oracle —
// and a leaked relay database buys an attacker nothing. The pepper is the
// one secret this relay has to keep; back it up separately from the
// database, or the database is worth as much as the code it holds.
//
// Codes minted at the previous width (eighteen digits) stay joinable until
// they expire.
//
// The relay's copy of the stretch the Rust client mints
// (crates/client/src/pairing.rs) — the two have to agree exactly, or a typed
// code is never accepted.

import {
  createHash,
  createHmac,
  createPublicKey,
  pbkdf2Sync,
  randomBytes,
  verify,
} from "node:crypto";
import { chmodSync, existsSync, readFileSync, writeFileSync } from "node:fs";

/**
 * Digits in a match code.
 *
 * Six digits are a million possibilities, which is small enough to
 * enumerate — so the width is not what makes this safe. What makes it safe
 * is that the stored verifier is keyed by the relay's pepper, which is not
 * in the database: a database leak gives an attacker no way to test a
 * guess. Codes minted at the previous width stay joinable until they
 * expire.
 */
export const MATCH_CODE_LEN = 6;
/** The old width, still accepted for codes minted before the change. */
export const LEGACY_MATCH_CODE_LEN = 18;
/** How long a match code stays valid. */
export const CODE_TTL_SECS = 600;
export const MATCH_CODE_PBKDF2_ITERS = 120_000;
export const ID_LEN = 16;

/** Bytes in the pepper. */
const PEPPER_LEN = 32;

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
 *
 * This is the client's half of the stored verifier: the device computes it
 * and sends it, so the relay never sees the code itself.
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

/**
 * The relay's half of the stored verifier: HMAC-SHA256 over the client's
 * verifier, keyed by the relay's pepper.
 *
 * The pepper never reaches the database, so the database alone holds no way
 * to test a candidate code: whoever has it cannot enumerate the code space,
 * cannot check a guess, and so cannot pose as the device that opened the
 * group. That is what makes a six-digit code safe here — the width alone
 * would not be.
 */
export function pepperedVerifier(pepper: Uint8Array, verifier: Uint8Array): string {
  return createHmac("sha256", pepper).update(verifier).digest("hex");
}

/**
 * Read a pepper from text: 64 hex characters, or base64.
 *
 * The environment variable is the recommended place for it, because it does
 * not sit in the data directory and so cannot be swept up by a backup of
 * that directory.
 */
export function parsePepper(text: string): Buffer {
  const trimmed = text.trim();
  const bytes = /^[0-9a-fA-F]{64}$/.test(trimmed)
    ? Buffer.from(trimmed, "hex")
    : Buffer.from(trimmed, "base64");
  if (bytes.length !== PEPPER_LEN) {
    throw new Error(
      `the pepper must be ${PEPPER_LEN} bytes (64 hex characters or base64), got ${bytes.length}`,
    );
  }
  return bytes;
}

/**
 * The relay's pepper: its own secret, from the environment, from a file, or
 * freshly made.
 *
 * The pepper is what a stolen database cannot be used without, so where it
 * lives matters as much as what it is. In order of preference:
 *
 *   1. `NIA_RELAY_PEPPER` — 64 hex characters or base64. Outside the data
 *      directory, so it is not in a backup of that directory.
 *   2. A file next to the database (`<database>.pepper`, mode 0600), made on
 *      first run. A backup that includes this file includes the secret, and
 *      is then worth as much as the code it protects.
 *   3. Nothing at all (an in-memory database, or a test): a fresh pepper per
 *      process. Codes then stop being joinable when the relay restarts,
 *      which is the right default for a relay that keeps nothing.
 */
export function loadPepper(options: {
  /** An explicit pepper, from the caller. */
  pepper?: Buffer;
  /** The file to read or write when the environment says nothing. */
  file?: string;
} = {}): { pepper: Buffer; file?: string } {
  if (options.pepper !== undefined) return { pepper: options.pepper };
  const fromEnv = process.env.NIA_RELAY_PEPPER;
  if (fromEnv !== undefined && fromEnv.trim() !== "") {
    return { pepper: parsePepper(fromEnv) };
  }
  if (options.file === undefined) {
    return { pepper: randomBytes(PEPPER_LEN) };
  }
  const file = options.file;
  if (existsSync(file)) {
    const pepper = parsePepper(readFileSync(file, "utf8"));
    return { pepper, file };
  }
  const pepper = randomBytes(PEPPER_LEN);
  try {
    writeFileSync(file, pepper.toString("hex"), { mode: 0o600 });
    chmodSync(file, 0o600);
  } catch (error) {
    // Failing here is better than starting without a pepper: the codes
    // already open would stop verifying, and nobody would know why.
    throw new Error(
      `the relay could not write its match-code pepper to ${file}: ${(error as Error).message}`,
    );
  }
  return { pepper, file };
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
