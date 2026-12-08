// Test-only device identities and wire encoders — the same formats the Rust
// client (crates/client/src/pairing.rs) mints.

import { createHash, generateKeyPairSync, sign, type KeyObject } from "node:crypto";
import { fingerprint, hex, kexAttestationMessage, matchCodeVerifier } from "../src/pair-code.ts";

const ED25519_TTL = 600;

function rawPublic(key: KeyObject): Buffer {
  const der = key.export({ format: "der", type: "spki" }) as Buffer;
  return der.subarray(der.length - 32);
}

export interface TestDevice {
  deviceId: string;
  signPub: string;
  kexPub: string;
  /** The Ed25519 signature binding `kexPub` to this device's identity. */
  kexSig: string;
  signKey: KeyObject;
  /**
   * The X25519 key-agreement pair. The public half is on the wire
   * (`kexPub`); the private half never leaves the device — it is what the
   * group key is agreed with.
   */
  kexKey: KeyObject;
  kexPubKey: KeyObject;
}

export function newDevice(): TestDevice {
  const signing = generateKeyPairSync("ed25519");
  const agreement = generateKeyPairSync("x25519");
  const signPub = rawPublic(signing.publicKey);
  const kexPub = rawPublic(agreement.publicKey);
  const kexSig = sign(null, kexAttestationMessage(kexPub), signing.privateKey);
  return {
    deviceId: hex(fingerprint(signPub)),
    signPub: hex(signPub),
    kexPub: hex(kexPub),
    kexSig: hex(kexSig),
    signKey: signing.privateKey,
    kexKey: agreement.privateKey,
    kexPubKey: agreement.publicKey,
  };
}

function base64url(bytes: Buffer): string {
  return bytes.toString("base64").replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function relayJwt(device: TestDevice, audience: string, now: number, ttl = 240): string {
  const header = base64url(Buffer.from(JSON.stringify({ alg: "EdDSA", typ: "JWT" })));
  const claims = base64url(
    Buffer.from(
      JSON.stringify({ sub: device.deviceId, aud: audience, iat: now, exp: now + ttl }),
    ),
  );
  const signature = sign(null, Buffer.from(`${header}.${claims}`), device.signKey);
  return `${header}.${claims}.${base64url(signature)}`;
}

export interface MatchCodeOptions {
  groupId: string;
  now: number;
  /** The match code's digits; defaults to one fixed code. */
  code?: string;
  /** The salt the code is stretched with. */
  salt?: Buffer;
  /** The name the other devices see this one by. */
  name?: string;
}

/** The salt a code is stretched with. Defaults to one fixed salt. */
export function matchSalt(): Buffer {
  return Buffer.from("00112233445566778899aabbccddeeff", "hex");
}

/** What the relay stores for a code: the stretched code, hex. */
export function matchVerifier(code: string, salt: Buffer): string {
  return matchCodeVerifier(code, salt).toString("hex");
}

/** The body a device posts to open a group with a match code. */
export function registerBody(
  device: TestDevice,
  options: MatchCodeOptions,
): Record<string, unknown> {
  const salt = options.salt ?? matchSalt();
  const code = options.code ?? "472913";
  return {
    verifier: matchVerifier(code, salt),
    salt: salt.toString("hex"),
    group_id: options.groupId,
    device_id: device.deviceId,
    sign_pub: device.signPub,
    kex_pub: device.kexPub,
    kex_sig: device.kexSig,
    name: options.name ?? `device-${device.deviceId.slice(0, 4)}`,
  };
}

/**
 * A fresh key-agreement key for `device`, attested by its own signing key:
 * what `POST /pair/attest` publishes.
 */
export function rotateKex(device: TestDevice): { kex_pub: string; kex_sig: string } {
  const agreement = generateKeyPairSync("x25519");
  const kexPub = rawPublic(agreement.publicKey);
  const kexSig = sign(null, kexAttestationMessage(kexPub), device.signKey);
  return { kex_pub: hex(kexPub), kex_sig: hex(kexSig) };
}

/** The body a device posts to join with a typed code. */
export function joinBody(
  device: TestDevice,
  code: string,
  options: { name?: string } = {},
): Record<string, unknown> {
  return {
    code,
    device_id: device.deviceId,
    sign_pub: device.signPub,
    kex_pub: device.kexPub,
    kex_sig: device.kexSig,
    name: options.name ?? `device-${device.deviceId.slice(0, 4)}`,
  };
}

export function sha256(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex");
}
