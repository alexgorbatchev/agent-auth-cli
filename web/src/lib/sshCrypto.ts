import type { ISealSshPassphraseParams, ISshSealedEnvelope } from "../types";

const SSH_PROTOCOL_DOMAIN = "agent-auth/ssh/v1";

export function sshPinStorageKey(isHub: boolean, machine: string): string {
  return `agent-auth/ssh/${isHub ? "hub" : "local"}/${machine}`;
}

export function readSshPin(isHub: boolean, machine: string): string {
  try {
    return localStorage.getItem(sshPinStorageKey(isHub, machine)) ?? "";
  } catch {
    return "";
  }
}

export function writeSshPin(isHub: boolean, machine: string, pin: string): void {
  try {
    localStorage.setItem(sshPinStorageKey(isHub, machine), pin);
  } catch {
    // Storage unavailable in restricted browser contexts.
  }
}

export function removeSshPin(isHub: boolean, machine: string): void {
  try {
    localStorage.removeItem(sshPinStorageKey(isHub, machine));
  } catch {
    // Storage unavailable in restricted browser contexts.
  }
}

function decodeBase64(value: string): Uint8Array<ArrayBuffer> {
  const normalized = value.trim().replace(/-/g, "+").replace(/_/g, "/");
  const padded = normalized + "=".repeat((4 - (normalized.length % 4)) % 4);
  const binary = atob(padded);
  const buffer = new ArrayBuffer(binary.length);
  const bytes = new Uint8Array(buffer);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}

function encodeBase64(bytes: Uint8Array): string {
  let binary = "";
  for (let index = 0; index < bytes.length; index += 1) {
    binary += String.fromCharCode(bytes[index] ?? 0);
  }
  return btoa(binary);
}

export async function sealSshPassphrase(params: ISealSshPassphraseParams): Promise<ISshSealedEnvelope> {
  if (!crypto.subtle) {
    throw new Error("Use HTTPS or loopback for SSH unlock.");
  }
  const encoder = new TextEncoder();
  const passphraseBytes = encoder.encode(params.passphrase);
  if (passphraseBytes.length > 1023 || passphraseBytes.includes(0)) {
    throw new Error("Passphrase must be 1023 UTF-8 bytes or fewer without NUL bytes.");
  }

  const infoBytes = encoder.encode(
    [
      SSH_PROTOCOL_DOMAIN,
      params.machine,
      params.fingerprint,
      String(params.seconds),
      params.challenge.id,
      params.challenge.recipient,
    ].join("\n"),
  );

  const verifyKey = await crypto.subtle.importKey("raw", decodeBase64(params.pin), { name: "Ed25519" }, false, [
    "verify",
  ]);
  const isSignatureValid = await crypto.subtle.verify(
    { name: "Ed25519" },
    verifyKey,
    decodeBase64(params.challenge.signature),
    infoBytes,
  );
  if (!isSignatureValid) {
    throw new Error("Machine pin verification failed.");
  }

  const recipientKey = await crypto.subtle.importKey(
    "raw",
    decodeBase64(params.challenge.recipient),
    { name: "ECDH", namedCurve: "P-256" },
    false,
    [],
  );
  const ephemeralPair = await crypto.subtle.generateKey({ name: "ECDH", namedCurve: "P-256" }, true, ["deriveBits"]);
  const sharedBits = await crypto.subtle.deriveBits(
    { name: "ECDH", public: recipientKey },
    ephemeralPair.privateKey,
    256,
  );
  const hkdfKey = await crypto.subtle.importKey("raw", sharedBits, { name: "HKDF" }, false, ["deriveKey"]);
  const aesKey = await crypto.subtle.deriveKey(
    {
      name: "HKDF",
      hash: "SHA-256",
      salt: encoder.encode(SSH_PROTOCOL_DOMAIN),
      info: infoBytes,
    },
    hkdfKey,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt"],
  );

  const iv = new Uint8Array(12);
  const ciphertextBuffer = await crypto.subtle.encrypt(
    { name: "AES-GCM", iv, additionalData: infoBytes },
    aesKey,
    passphraseBytes,
  );
  const senderRaw = new Uint8Array(await crypto.subtle.exportKey("raw", ephemeralPair.publicKey));
  return {
    id: params.challenge.id,
    sender: encodeBase64(senderRaw),
    ciphertext: encodeBase64(new Uint8Array(ciphertextBuffer)),
  };
}
