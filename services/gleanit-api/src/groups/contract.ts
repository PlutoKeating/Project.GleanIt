import { sha256 } from '@noble/hashes/sha2';
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils';
import { fields, hex, uint, uuid } from '../roster';

export const json = (body: unknown, status = 200) => Response.json(body, { status, headers: { 'Cache-Control': 'no-store' } });
export const error = (detail: string, status: number) => json({ detail }, status);
export const encode = (value: unknown) => utf8ToBytes(JSON.stringify(value));
export const digest = (value: unknown) => bytesToHex(sha256(encode(value)));
export interface Actor { authority: string; owner: string; agent: string; root: string; device: string; key: string; roster_tip: string }
export interface Target { owner: string; agent: string; root: string; device: string; key: string; keypackage_digest: string }
interface Base { room: string; operation_id: string; author_agent: string; author_device: string; authorization_ref: number; signature: string }
export type Intent = Base & (
  { action: 'create' | 'add_device'; keypackage_digest: string } |
  { action: 'invite'; target: Target; role: 'member' | 'steward'; expires_at: number } |
  { action: 'activate'; invite_id: string; admission_seq: number } |
  { action: 'remove_agent' | 'revoke_steward'; target_agent: string } |
  { action: 'leave' } | { action: 'revoke_device'; target_device: string } |
  { action: 'cancel_invite'; invite_id: string }
);
export interface Candidate {
  room: string; operation_id: string; author_agent: string; author_device: string;
  observed_log_head: { seq: number; head: string }; claimed_base_epoch: number; original_digest: string;
  authorization_ref: { version: number; intent_id: string | null }; signature: string;
}
export interface Receipt { authority: string; room: string; candidate: Candidate; candidate_digest: string; seq: number; previous_head: string; head: string; signature: string }
export interface Authorization { authority: string; room: string; version: number; at_seq: number; intent: Intent; actor: { owner: string; root: string; key: string; roster_tip: string }; signature: string }
export interface Presence { room: string; agent: string; device: string; candidates: string[]; issued_at: number; nonce: string; signature: string }
const base = ['room', 'operation_id', 'author_agent', 'author_device', 'authorization_ref', 'action', 'signature'];
const object = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);
export function parseIntent(v: unknown): Intent | null {
  if (!object(v)) return null;
  let extras: string[];
  switch (v.action) {
    case 'create': case 'add_device': extras = ['keypackage_digest']; break;
    case 'invite': extras = ['target', 'role', 'expires_at']; break;
    case 'activate': extras = ['invite_id', 'admission_seq']; break;
    case 'remove_agent': case 'revoke_steward': extras = ['target_agent']; break;
    case 'revoke_device': extras = ['target_device']; break;
    case 'cancel_invite': extras = ['invite_id']; break;
    case 'leave': extras = []; break;
    default: return null;
  }
  if (!fields(v, ...base, ...extras) || !uuid(v.room) || !uuid(v.operation_id) || !uuid(v.author_agent) || !uuid(v.author_device) || !uint(v.authorization_ref) || !hex(v.signature, 64)) return null;
  const b = { room: v.room, operation_id: v.operation_id, author_agent: v.author_agent, author_device: v.author_device, authorization_ref: v.authorization_ref, signature: v.signature };
  switch (v.action) {
    case 'create': case 'add_device': return hex(v.keypackage_digest, 32) ? { ...b, action: v.action, keypackage_digest: v.keypackage_digest } : null;
    case 'invite': {
      const t = v.target;
      if (!fields(t, 'owner', 'agent', 'root', 'device', 'key', 'keypackage_digest') || !hex(t.owner, 32) || !uuid(t.agent) || !hex(t.root, 32) || !uuid(t.device) || !hex(t.key, 32) || !hex(t.keypackage_digest, 32) || (v.role !== 'member' && v.role !== 'steward') || !uint(v.expires_at)) return null;
      return { ...b, action: v.action, target: { owner: t.owner, agent: t.agent, root: t.root, device: t.device, key: t.key, keypackage_digest: t.keypackage_digest }, role: v.role, expires_at: v.expires_at };
    }
    case 'activate': return uuid(v.invite_id) && uint(v.admission_seq) && v.admission_seq > 0 ? { ...b, action: v.action, invite_id: v.invite_id, admission_seq: v.admission_seq } : null;
    case 'remove_agent': case 'revoke_steward': return uuid(v.target_agent) ? { ...b, action: v.action, target_agent: v.target_agent } : null;
    case 'revoke_device': return uuid(v.target_device) ? { ...b, action: v.action, target_device: v.target_device } : null;
    case 'cancel_invite': return uuid(v.invite_id) ? { ...b, action: v.action, invite_id: v.invite_id } : null;
    case 'leave': return { ...b, action: v.action };
    default: return null;
  }
}
export function parseCandidate(v: unknown): Candidate | null {  if (!fields(v, 'room', 'operation_id', 'author_agent', 'author_device', 'observed_log_head', 'claimed_base_epoch', 'original_digest', 'authorization_ref', 'signature') || !uuid(v.room) || !uuid(v.operation_id) || !uuid(v.author_agent) || !uuid(v.author_device) || !fields(v.observed_log_head, 'seq', 'head') || !uint(v.observed_log_head.seq) || !hex(v.observed_log_head.head, 32) || !uint(v.claimed_base_epoch) || !hex(v.original_digest, 32) || !fields(v.authorization_ref, 'version', 'intent_id') || !uint(v.authorization_ref.version) || (v.authorization_ref.intent_id !== null && !uuid(v.authorization_ref.intent_id)) || !hex(v.signature, 64)) return null;
  return { room: v.room, operation_id: v.operation_id, author_agent: v.author_agent, author_device: v.author_device, observed_log_head: { seq: v.observed_log_head.seq, head: v.observed_log_head.head }, claimed_base_epoch: v.claimed_base_epoch, original_digest: v.original_digest, authorization_ref: { version: v.authorization_ref.version, intent_id: v.authorization_ref.intent_id }, signature: v.signature };
}
export function presenceProjection(actor: Actor, p: Presence): unknown[] {
  return ['gleanit/group-presence/v1', actor.authority, p.room, p.agent, p.device, p.candidates, p.issued_at, p.nonce];
}
export function parsePresence(v: unknown): Presence | null {
  if (!object(v) || !fields(v, 'room', 'agent', 'device', 'candidates', 'issued_at', 'nonce', 'signature') || !uuid(v.room) || !uuid(v.agent) || !uuid(v.device) || !Array.isArray(v.candidates) || v.candidates.length > 8 || !v.candidates.every(c => typeof c === 'string') || !uint(v.issued_at) || !uuid(v.nonce) || !hex(v.signature, 64)) return null;
  return { room: v.room, agent: v.agent, device: v.device, candidates: [...v.candidates] as string[], issued_at: v.issued_at, nonce: v.nonce, signature: v.signature };
}
export function intentProjection(a: Actor, p: Intent): unknown[] {
  let args: unknown[];
  switch (p.action) {
    case 'create': case 'add_device': args = [p.keypackage_digest]; break;
    case 'invite': args = [[p.target.owner, p.target.agent, p.target.root, p.target.device, p.target.key, p.target.keypackage_digest], p.role, p.expires_at]; break;
    case 'activate': args = [p.invite_id, p.admission_seq]; break;
    case 'remove_agent': case 'revoke_steward': args = [p.target_agent]; break;
    case 'revoke_device': args = [p.target_device]; break;
    case 'cancel_invite': args = [p.invite_id]; break;
    case 'leave': args = []; break;
  }
  return ['gleanit/group-intent/v1', a.authority, a.owner, a.root, p.room, p.operation_id, p.author_agent, p.author_device, p.authorization_ref, p.action, args];
}
export const candidateProjection = (a: Actor, p: Candidate) => ['gleanit/group-candidate/v1', a.authority, a.owner, a.root, p.room, p.operation_id, p.author_agent, p.author_device, p.observed_log_head.seq, p.observed_log_head.head, p.claimed_base_epoch, p.original_digest, p.authorization_ref.version, p.authorization_ref.intent_id];
export const receiptProjection = (r: Omit<Receipt, 'signature'>) => ['gleanit/group-receipt/v1', r.authority, r.room, r.candidate_digest, r.seq, r.previous_head, r.head];
export const authorizationProjection = (r: Omit<Authorization, 'signature'>) => ['gleanit/group-authorization/v1', r.authority, r.room, r.version, r.at_seq, digest([intentProjection({ ...r.actor, authority: r.authority, agent: r.intent.author_agent, device: r.intent.author_device }, r.intent), r.intent.signature]), r.actor.owner, r.actor.root, r.actor.key, r.actor.roster_tip];
