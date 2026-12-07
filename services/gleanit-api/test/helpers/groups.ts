import { ed25519 } from '@noble/curves/ed25519';
import { blake3 } from '@noble/hashes/blake3';
import { sha256 } from '@noble/hashes/sha2';
import { bytesToHex, hexToBytes, utf8ToBytes } from '@noble/hashes/utils';
import { ownerOf, seed } from './roster';
import type { Candidate } from '../../src/groups/contract';

export const J = (v: unknown) => JSON.stringify(v);
export const hash = (v: unknown) => bytesToHex(sha256(utf8ToBytes(J(v))));
export const id = () => crypto.randomUUID();
export const zero = '00'.repeat(32);
export function user(sub: string, A: string, agent = id()) {
  const rootSeed = seed(sub + '-root'), root = bytesToHex(ed25519.getPublicKey(rootSeed));
  const makeDevice = (n: number) => {
    const secret = seed(sub + '-device-' + n), key = bytesToHex(ed25519.getPublicKey(secret));
    return { id: id(), key, secret, xwing: Array(1216).fill(n) as number[] };
  };
  const device = makeDevice(1), second = makeDevice(2), owner = ownerOf(sub);
  const sign = (text: string, d = device) => bytesToHex(ed25519.sign(utf8ToBytes(text), d.secret));
  const roster = (d = device, height = 1, parent = zero, revoke = false, writer = device) => {
    const epoch = revoke ? 2 : 1, commitment = (revoke ? 'ac' : 'ab').repeat(32);
    const canonical = { agent_id: agent, device_id: d.id, ed25519_pubkey: d.key, epoch, op: revoke ? 'revoke_device' : 'add_device', xwing_pubkey_blake3: bytesToHex(blake3(Uint8Array.from(d.xwing))) };
    const root_signature = ed25519.sign(blake3(utf8ToBytes(J(canonical)), { context: 'quetzalcoatl/v2/root-membership-v1' }), rootSeed);
    const signature = bytesToHex(ed25519.sign(utf8ToBytes(['gleanit/roster/v2', owner, agent, height, parent, bytesToHex(root_signature), writer.id, commitment].join(':')), rootSeed));
    return { height, parent, signature, change: { ...canonical, ed25519_pubkey: [...hexToBytes(d.key)], root_signature: [...root_signature] }, writer_device_id: writer.id, epoch_key_commitment: commitment, writer_signature: sign(J(['gleanit/roster-writer/v1', owner, agent, height, parent, signature]), writer) };
  };
  const genesis = roster();
  const enrollment = { agent_id: agent, root_key_hex: root, device: { device_id: device.id, ed25519_pubkey: [...hexToBytes(device.key)], xwing_pubkey: device.xwing }, genesis,
    signature: sign(J(['gleanit/enroll/v1', A, owner, agent, root, genesis.signature, [device.id, device.key, bytesToHex(Uint8Array.from(device.xwing))]])) };
  return { sub, A, agent, owner, root, device, second, sign, roster, enrollment };
}
export type User = ReturnType<typeof user>;
export function intent(u: User, room: string, action: string, ref = 1, args: Record<string, unknown> = {}, d = u.device, operation_id = id()) {
  const p = { room, operation_id, author_agent: u.agent, author_device: d.id, authorization_ref: ref, action, ...args, signature: '' };
  const values = Object.values(args).map(v => typeof v === 'object' && v !== null ? Object.values(v) : v);
  p.signature = u.sign(J(['gleanit/group-intent/v1', u.A, u.owner, u.root, room, operation_id, u.agent, d.id, ref, action, values]), d);
  return p;
}
export function candidate(u: User, room: string, version = 1, intent_id: string | null = null, d = u.device, operation_id = id()): Candidate {
  const p = { room, operation_id, author_agent: u.agent, author_device: d.id, observed_log_head: { seq: 0, head: zero }, claimed_base_epoch: 1, original_digest: 'ab'.repeat(32), authorization_ref: { version, intent_id }, signature: '' };
  return resign(u, p, d);
}
export function resign(u: User, p: Candidate, d = u.device) {
  p.signature = u.sign(J(['gleanit/group-candidate/v1', u.A, u.owner, u.root, p.room, p.operation_id, p.author_agent, p.author_device, p.observed_log_head.seq, p.observed_log_head.head, p.claimed_base_epoch, p.original_digest, p.authorization_ref.version, p.authorization_ref.intent_id]), d);
  return p;
}
export const target = (u: User) => ({ owner: u.owner, agent: u.agent, root: u.root, device: u.device.id, key: u.device.key, keypackage_digest: 'cd'.repeat(32) });
export function presence(u: User, room: string, candidates: string[], d = u.device, issued_at = Date.now()) {
  const nonce = id();
  return { room, agent: u.agent, device: d.id, candidates, issued_at, nonce, signature: u.sign(J(['gleanit/group-presence/v1', u.A, room, u.agent, d.id, candidates, issued_at, nonce]), d) };
}
export function readHeaders(u: User, room: string, resource: string, query = '', d = u.device) {
  const issued_at = Date.now(), params = new URLSearchParams(query); params.sort();
  return { 'X-GleanIt-Device': d.id, 'X-GleanIt-Issued-At': String(issued_at), 'X-GleanIt-Signature': u.sign(J(['gleanit/group-read/v1', u.A, u.owner, u.agent, room, d.id, resource, params.toString(), issued_at]), d) };
}
