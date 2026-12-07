import { ed25519 } from "@noble/curves/ed25519";
import { blake3 } from "@noble/hashes/blake3";
import { sha256 } from "@noble/hashes/sha2";
import { bytesToHex, hexToBytes, utf8ToBytes } from "@noble/hashes/utils";
import type { RegistryStorage } from './platform';
import { MAX_ACTIVE_DEVICES } from './db';

export interface Head { height: number; tip: string; epoch: number; count: number; root: string; commitment: string }
export interface Member { key: string; xwing: string; active: boolean }
export const index = (n: number) => n.toString().padStart(16, '0');
export const emptyHead = (root: string): Head => ({ height: 0, tip: zero, epoch: 1, count: 0, root, commitment: zero });

export async function transition(store: RegistryStorage, owner: string, agent: string, head: Head, body: unknown) {
  const e = verifyEntry(body, owner, agent, head.root);
  const fail = (detail: string, status: number) => Response.json({ detail }, { status });
  if (!e) return fail('invalid signed entry', 400);
  if (e.height !== head.height + 1 || e.parent !== head.tip) return fail('stale or forked checkpoint', 409);
  const prefix = `${agent}:`, add = e.op === 'add_device';
  const writer = head.height === 0 && add && e.writer_device_id === e.device_id
    ? { active: true, key: e.key } : await store.get<Member>(prefix + 'member:' + e.writer_device_id);
  if (!writer?.active || !checkSignature(e.writer_signature, e.writer_message, writer.key)) return fail('active writer proof required', 403);
  if (e.epoch !== head.epoch + (add ? 0 : 1)) return fail('invalid epoch', 409);
  if (head.height && (add ? e.epoch_key_commitment !== head.commitment : !!await store.get(prefix + 'commitment:' + e.epoch_key_commitment))) return fail('invalid epoch commitment', 409);
  if (add && head.count >= MAX_ACTIVE_DEVICES) return fail('device_limit_reached', 409);
  const memberKey = prefix + 'member:' + e.device_id, keyIndex = prefix + 'key:' + e.key;
  const member = await store.get<Member>(memberKey);
  if (add ? member || await store.get(keyIndex) : !member?.active || member.key !== e.key || member.xwing !== e.xwing_pubkey_blake3 || head.count <= 1 || e.writer_device_id === e.device_id) return fail('invalid member transition', 409);
  const next: Head = { root: head.root, height: e.height, epoch: e.epoch, tip: e.tip, count: head.count + (add ? 1 : -1), commitment: e.epoch_key_commitment };
  return { e, writes: {
    [prefix + 'head']: next, [prefix + 'log:' + index(e.height)]: body,
    [memberKey]: { key: e.key, xwing: e.xwing_pubkey_blake3, active: add }, [keyIndex]: true,
    [prefix + 'commitment:' + e.epoch_key_commitment]: e.epoch,
    [prefix + 'epoch:' + e.epoch]: e.epoch_key_commitment,
  } };
}

export const zero = "0".repeat(64);
export const uuid = (s: unknown): s is string =>
  typeof s === "string" && s.length === 36 && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(s);
export const hex = (s: unknown, bytes: number): s is string =>
  typeof s === "string" && s.length === bytes * 2 && !/[^0-9a-f]/.test(s);
export const uint = (n: unknown): n is number => typeof n === "number" && Number.isSafeInteger(n) && n >= 0;
export function fields(v: unknown, ...keys: string[]): v is Record<string, unknown> {
  return (
    typeof v === "object" &&
    v !== null &&
    !Array.isArray(v) &&
    Object.keys(v).length === keys.length &&
    keys.every((k) => Object.hasOwn(v, k))
  );
}
export const bytes = (v: unknown, len: number): v is number[] =>
  Array.isArray(v) && v.length === len && v.every((n) => uint(n) && n <= 255);

export function checkSignature(sig: string, msg: Uint8Array, key: string): boolean {
  return hex(sig, 64) && hex(key, 32) && ed25519.verify(sig, msg, key, { zip215: false });
}

/** Decode the existing Rust serde shape. No extra fields survive this boundary. */
export function parseEntry(raw: unknown) {
  if (!fields(raw, "height", "parent", "signature", "change", "writer_device_id", "epoch_key_commitment", "writer_signature")) return null;
  const { height, parent, signature, change, writer_device_id, epoch_key_commitment, writer_signature } = raw;
  if (
    !uint(height) ||
    height === 0 ||
    !hex(parent, 32) ||
    !hex(signature, 64) ||
    !uuid(writer_device_id) || !hex(epoch_key_commitment, 32) || !hex(writer_signature, 64) ||
    !fields(
      change,
      "agent_id",
      "device_id",
      "ed25519_pubkey",
      "epoch",
      "op",
      "xwing_pubkey_blake3",
      "root_signature",
    )
  )
    return null;
  const { agent_id, device_id, ed25519_pubkey, epoch, op, xwing_pubkey_blake3, root_signature } = change;
  if (
    !uuid(agent_id) ||
    !uuid(device_id) ||
    !uint(epoch) ||
    epoch < 1 ||
    (op !== "add_device" && op !== "revoke_device") ||
    !hex(xwing_pubkey_blake3, 32) ||
    !bytes(ed25519_pubkey, 32) ||
    !bytes(root_signature, 64)
  )
    return null;
  return { height, parent, signature, writer_device_id, epoch_key_commitment, writer_signature,
    agent_id, device_id, ed25519_pubkey, epoch, op, xwing_pubkey_blake3, root_signature };
}

export function verifyEntry(raw: unknown, sub: string, agent: string, root: string) {
  const parsed = parseEntry(raw);
  if (!parsed || parsed.agent_id !== agent) return null;
  const { height, parent, signature, writer_device_id, epoch_key_commitment, writer_signature,
    agent_id, device_id, ed25519_pubkey, epoch, op, xwing_pubkey_blake3, root_signature } = parsed;
  const key = bytesToHex(Uint8Array.from(ed25519_pubkey));
  try {
    if (ed25519.Point.fromHex(key, false).isSmallOrder()) return null;
  } catch {
    return null;
  }
  const sig = bytesToHex(Uint8Array.from(root_signature));
  const canonical = JSON.stringify({
    agent_id,
    device_id,
    ed25519_pubkey: key,
    epoch,
    op,
    xwing_pubkey_blake3,
  });
  const digest = blake3(utf8ToBytes(canonical), { context: "quetzalcoatl/v2/root-membership-v1" });
  if (
    !checkSignature(sig, digest, root) ||
    !checkSignature(
      signature,
      utf8ToBytes(["gleanit/roster/v2", sub, agent, height, parent, sig, writer_device_id, epoch_key_commitment].join(":")),
      root,
    )
  )
    return null;
  return {
    height,
    parent,
    epoch,
    op,
    device_id,
    key,
    xwing_pubkey_blake3,
    writer_device_id, epoch_key_commitment, writer_signature,
    writer_message: utf8ToBytes(JSON.stringify(["gleanit/roster-writer/v1", sub, agent, height, parent, signature])),
    tip: bytesToHex(sha256(hexToBytes(signature))),
  };
}
