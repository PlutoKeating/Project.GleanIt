import { ed25519 } from '@noble/curves/ed25519';
import { bytesToHex, hexToBytes } from '@noble/hashes/utils';
import type { RegistryScope } from '../platform';
import type { GroupCall } from '../groups';
import { index, uint, zero } from '../roster';
import { socket } from '../discovery';
import { authorizationProjection, candidateProjection, digest, encode, error, json, receiptProjection, type Actor, type Authorization, type Candidate, type Intent, type Presence, type Receipt, type Target } from './contract';

interface State { authority: string; room: string; version: number; seq: number; head: string; closed: boolean; count: number }
export interface GroupMember { agent: string; owner: string; root: string; role: 'owner' | 'steward' | 'member'; active: boolean; authorization_ref: number; joined_seq: number; ended_seq: number | null; revoked_version: number }
interface ServiceKey { seed: string; public_key: string }
interface Device { key: string; keypackage_digest: string; active: boolean }
interface Invitation { authorization: Authorization; target: Target; role: 'member' | 'steward'; expires_at: number; target_version: number; consumed: boolean; canceled: boolean }
const same = (m: GroupMember, a: Actor) => m.owner === a.owner && m.root === a.root;
const PRESENCE_TTL = 120_000;
const pubkey = (s: State, k: ServiceKey) => ({ authority: s.authority, room: s.room, algorithm: 'Ed25519', public_key: k.public_key });
const signed = (k: ServiceKey, value: unknown) => bytesToHex(ed25519.sign(encode(value), hexToBytes(k.seed)));
const deviceKey = (agent: string, ref: number, device: string) => `device:${agent}:${ref}:${device}`;
const intervalKey = (agent: string, ref: number) => `interval:${agent}:${ref}`;
const manager = (m: GroupMember) => m.role === 'owner' || m.role === 'steward';
const candidateKey = (device: string, op: string) => `candidate-op:${device}:${op}`;
const targetMatches = (t: Target, a: Actor) => t.owner === a.owner && t.agent === a.agent && t.root === a.root && t.device === a.device && t.key === a.key;

/** Only reachable through account-gated internal forwarding, not an HTTP route. */
export async function groupRoom(req: Request, scope: RegistryScope): Promise<Response> {
  const { storage: store, db } = scope;
  const c = await req.json() as GroupCall, a = c.actor, p = c.body;
  let state = await store.get<State>('state');
  let key = await store.get<ServiceKey>('signing-key');
  const member = await store.get<GroupMember>('member:' + a.agent);
  if (member && !same(member, a)) return error('group binding mismatch', 403);
  if (p && 'action' in p && p.action === 'create') {
    const previous = await store.get<Authorization>('intent-op:' + p.operation_id);
    if (previous) return JSON.stringify(previous.intent) === JSON.stringify(p) && previous.actor.owner === a.owner ? json(previous) : error('group operation conflict', 409);
    if (state) return error('group exists', 409);
    if (p.authorization_ref !== 0) return error('stale group authorization', 409);
    const secret = crypto.getRandomValues(new Uint8Array(32));
    key = { seed: bytesToHex(secret), public_key: bytesToHex(ed25519.getPublicKey(secret)) };
    state = { authority: a.authority, room: c.room, version: 1, seq: 0, head: zero, closed: false, count: 1 };
    const m: GroupMember = { agent: a.agent, owner: a.owner, root: a.root, role: 'owner', active: true, authorization_ref: 1, joined_seq: 1, ended_seq: null, revoked_version: 0 };
    const r: Authorization = { authority: a.authority, room: c.room, version: 1, at_seq: 0, intent: p, actor: { owner: a.owner, root: a.root, key: a.key, roster_tip: a.roster_tip }, signature: '' };
    r.signature = signed(key, authorizationProjection(r));
    await store.put({ state, 'signing-key': key, ['member:' + a.agent]: m, [intervalKey(a.agent, 1)]: m, [deviceKey(a.agent, 1, a.device)]: { key: a.key, keypackage_digest: p.keypackage_digest, active: true }, ['intent-op:' + p.operation_id]: r, ['intent:' + index(1)]: r });
    return json(r);
  }
  if (!state || !key) return error('group not found', 404);
  if (state.authority !== a.authority || state.room !== c.room) return error('group binding mismatch', 403);
  // The account still verifies the device. Returning its own completed leave is not a new grant.
  if (p && 'action' in p && p.action === 'leave') {
    const previous = await store.get<Authorization>('intent-op:' + p.operation_id);
    if (previous) return previous.actor.owner === a.owner && previous.actor.root === a.root && JSON.stringify(previous.intent) === JSON.stringify(p) ? json(previous) : error('group operation conflict', 409);
  }
  const device = member && await store.get<Device>(deviceKey(a.agent, member.authorization_ref, a.device));
  const active = member?.active && device?.active && device.key === a.key;
  const params = new URLSearchParams(c.query);
  async function invitation(id: string): Promise<Invitation | Response> {
    const inv = await store.get<Invitation>('invitation:' + id);
    if (!inv) return error('invitation not found', 404);
    // Do not disclose expiration/state to a different account or device.
    if (!active && !targetMatches(inv.target, a)) return error('invitation permission required', 403);
    const issuer = await store.get<GroupMember>('member:' + inv.authorization.intent.author_agent);
    const leaf = issuer && await store.get<Device>(deviceKey(issuer.agent, issuer.authorization_ref, inv.authorization.intent.author_device));
    const target = await store.get<GroupMember>('member:' + inv.target.agent);
    if (state!.closed || inv.canceled || inv.consumed || inv.expires_at <= Date.now() || !issuer?.active || !manager(issuer) || issuer.authorization_ref !== inv.authorization.intent.authorization_ref || !leaf?.active || leaf.key !== inv.authorization.actor.key || (target?.revoked_version ?? 0) !== inv.target_version) return error('invitation inactive', 409);
    if (!db) return error('deletion state unavailable', 503);
    if (await db.prepare('SELECT 1 FROM deleted_subs WHERE sub_hash IN (?,?)').bind(inv.authorization.actor.owner, inv.target.owner).first()) return error('invitation inactive', 409);
    return inv;
  }
  if (!p && c.resource.startsWith('invitations/')) {
    const id = c.resource.slice(12), inv = await invitation(id);
    if (inv instanceof Response) return inv;
    const after = Number(params.get('after') ?? 0), prefix = `invite-candidate:${id}:`;
    const rows = await store.list<Receipt>({ prefix, startAfter: prefix + index(after), limit: 64 });
    const entries = [...rows.values()];
    return json({ invitation: inv.authorization, entries, next: entries.at(-1)?.seq ?? after, key: pubkey(state, key) });
  }
  if (p && 'action' in p && p.action === 'activate') {
    const previous = await store.get<Authorization>('intent-op:' + p.operation_id);
    if (previous) return active && previous.version === member!.authorization_ref && previous.actor.owner === a.owner && JSON.stringify(previous.intent) === JSON.stringify(p) ? json(previous) : error('activation inactive', 409);
    if (p.authorization_ref !== 0) return error('stale group authorization', 409);
    const inv = await invitation(p.invite_id);
    if (inv instanceof Response) return inv;
    if (!targetMatches(inv.target, a)) return error('invitation binding mismatch', 403);
    if (member?.active) return error('already authorized', 409);
    const admission = await store.get<Receipt>('candidate:' + index(p.admission_seq));
    if (!admission || admission.candidate.authorization_ref.intent_id !== p.invite_id) return error('admission candidate required', 409);
    const version = state.version + 1;
    if (!uint(version) || !uint(state.seq + 1)) return error('group capacity reached', 409);
    // The acknowledged admission fixes the historical boundary. HTTP confirmation can arrive
    // after more candidates; excluding that suffix would make the new leaf unable to catch up.
    const m: GroupMember = { agent: a.agent, owner: a.owner, root: a.root, role: inv.role, active: true, authorization_ref: version, joined_seq: admission.seq + 1, ended_seq: null, revoked_version: member?.revoked_version ?? 0 };
    return commitIntent(p, { ...state, version, count: state.count + 1 }, { ['member:' + a.agent]: m, [intervalKey(a.agent, version)]: m, [deviceKey(a.agent, version, a.device)]: { key: a.key, keypackage_digest: inv.target.keypackage_digest, active: true }, ['invitation:' + p.invite_id]: { ...inv, consumed: true } });
  }
  if (!member?.active) return error('group membership required', 403);
  if (!active && !(p && 'action' in p && p.action === 'add_device')) return error('group device required', 403);
  if (state.closed) return error('group closed', 409);
  if (p && 'candidates' in p) {
    if (!active) return error('group device required', 403);
    const now = Date.now();
    if (p.issued_at > now + 2000 || p.issued_at < now - PRESENCE_TTL || !p.candidates.every(socket) || new Set(p.candidates).size !== p.candidates.length) return error('invalid presence', 400);
    await store.put({ ['presence:' + p.device]: { proof: p, expires: now + PRESENCE_TTL } });
    return json(p);
  }
  if (!p && c.resource === 'presence') {
    const now = Date.now(), rows = await store.list<{ proof: Presence; expires: number }>({ prefix: 'presence:', limit: 64 });
    const entries: Presence[] = [];
    for (const value of rows.values()) {
      if (value.expires <= now || value.proof.room !== c.room) continue;
      // A short-lived address is not an authorization. Keep the last verified
      // address for the presence TTL so active members can still fetch a leave
      // proposal authored by a member whose membership just ended. The handler
      // independently re-checks current membership before serving any material.
      const m = await store.get<GroupMember>('member:' + value.proof.agent);
      const d = m && await store.get<Device>(deviceKey(m.agent, m.authorization_ref, value.proof.device));
      if (m && d?.active) entries.push(value.proof);
    }
    return json({ entries, next: null });
  }
  if (p && 'action' in p) {
    if (p.authorization_ref !== member.authorization_ref) return error('stale group authorization', 409);
    const previous = await store.get<Authorization>('intent-op:' + p.operation_id);
    if (previous) {
      if (previous.actor.owner !== a.owner || previous.actor.root !== a.root || JSON.stringify(previous.intent) !== JSON.stringify(p)) return error('group operation conflict', 409);
      if (p.action === 'invite') { const inv = await invitation(p.operation_id); if (inv instanceof Response) return inv; }
      return json(previous);
    }
    const version = state.version + 1;
    if (!uint(version)) return error('group capacity reached', 409);
    const next = { ...state, version }, writes: Record<string, unknown> = {};
    switch (p.action) {
      case 'invite': {
        if (!manager(member)) return error('group management required', 403);
        if (p.expires_at <= Date.now() || p.expires_at > Date.now() + 600000) return error('invalid invitation expiry', 409);
        const old = await store.get<GroupMember>('member:' + p.target.agent);
        if (old && (old.owner !== p.target.owner || old.root !== p.target.root)) return error('group binding mismatch', 403);
        if (old?.active) return error('already authorized', 409);
        if (!old) writes['member:' + p.target.agent] = { agent: p.target.agent, owner: p.target.owner, root: p.target.root, role: p.role, active: false, authorization_ref: 0, joined_seq: 0, ended_seq: null, revoked_version: 0 } satisfies GroupMember;
        const authorization = makeAuthorization(p, next);
        writes['invitation:' + p.operation_id] = { authorization, target: p.target, role: p.role, expires_at: p.expires_at, target_version: old?.revoked_version ?? 0, consumed: false, canceled: false } satisfies Invitation;
        break;
      }
      case 'add_device': {
        const dk = deviceKey(a.agent, member.authorization_ref, a.device);
        if (await store.get(dk)) return error('group device already bound', 409);
        writes[dk] = { key: a.key, keypackage_digest: p.keypackage_digest, active: true } satisfies Device;
        break;
      }
      case 'remove_agent': case 'revoke_steward': case 'leave': {
        const targetAgent = p.action === 'leave' ? a.agent : p.target_agent;
        const target = await store.get<GroupMember>('member:' + targetAgent);
        if (p.action !== 'leave' && (!manager(member) || !target || target.role === 'owner' || target.role !== (p.action === 'revoke_steward' ? 'steward' : 'member'))) return error('group removal forbidden', 403);
        if (!target) return error('group member not found', 404);
        const removed = { ...target, active: false, ended_seq: state.seq, revoked_version: version };
        writes['member:' + targetAgent] = removed;
        if (target.active) {
          writes[intervalKey(targetAgent, target.authorization_ref)] = removed;
          next.count--;
        }
        if (next.count === 0) next.closed = true;
        break;
      }
      case 'revoke_device': {
        const dk = deviceKey(a.agent, member.authorization_ref, p.target_device), target = await store.get<Device>(dk);
        if (!target?.active) return error('group device not found', 409);
        writes[dk] = { ...target, active: false };
        break;
      }
      case 'cancel_invite': {
        if (!manager(member)) return error('group management required', 403);
        const inv = await store.get<Invitation>('invitation:' + p.invite_id);
        if (!inv) return error('invitation not found', 404);
        writes['invitation:' + p.invite_id] = { ...inv, canceled: true };
        break;
      }
    }
    return commitIntent(p, next, writes);
  }
  if (p) return append(p);
  if (!p && c.resource === 'key') return json(pubkey(state, key));
  if (!p && c.resource === 'members') {
    const after = new URLSearchParams(c.query).get('after') ?? '';
    const rows = await store.list<GroupMember>({ prefix: 'member:', startAfter: 'member:' + after, limit: 32 });
    return json({ entries: [...rows.values()], next: rows.size === 32 ? [...rows.values()].at(-1)!.agent : null });
  }
  if (c.resource === 'intents') {
    const after = Number(params.get('after') ?? 0);
    const rows = await store.list<Authorization>({ prefix: 'intent:', startAfter: 'intent:' + index(after), limit: 32 });
    const entries = [...rows.values()];
    return json({ authority: state.authority, room: state.room, version: state.version, entries, next: entries.at(-1)?.version ?? after });
  }
  if (c.resource === 'candidates') {
    if (params.has('device')) {
      const receipt = await store.get<Receipt>(candidateKey(params.get('device')!, params.get('operation_id')!));
      if (!receipt) return error('candidate not found', 404);
      // Exact lookup still requires one of this currently authorized Agent's historical intervals.
      const interval = await intervalAt(receipt.seq);
      return interval ? json(receipt) : error('group history forbidden', 403);
    }
    const ref = Number(params.get('authorization_ref') ?? member.authorization_ref);
    const interval = await store.get<GroupMember>(intervalKey(a.agent, ref));
    if (!interval || !same(interval, a)) return error('group history forbidden', 403);
    const after = Number(params.get('after') ?? interval.joined_seq - 1), through = interval.ended_seq ?? state.seq;
    if (after < interval.joined_seq - 1 || after > through) return error('group history forbidden', 403);
    const rows = after === through ? new Map<string, Receipt>() : await store.list<Receipt>({ prefix: 'candidate:', startAfter: 'candidate:' + index(after), end: 'candidate:' + index(through + 1), limit: 64 });
    const entries = [...rows.values()];
    return json({ authority: state.authority, room: state.room, entries, next: entries.at(-1)?.seq ?? after, head: { seq: state.seq, head: state.head }, authorization_ref: ref, through });
  }
  return error('not found', 404);

  function makeAuthorization(p: Intent, s: State): Authorization {
    const r: Authorization = { authority: a.authority, room: c.room, version: s.version, at_seq: s.seq, intent: p, actor: { owner: a.owner, root: a.root, key: a.key, roster_tip: a.roster_tip }, signature: '' };
    r.signature = signed(key!, authorizationProjection(r)); return r;
  }
  async function commitIntent(p: Intent, s: State, writes: Record<string, unknown>) {
    const r = makeAuthorization(p, s);
    await store.put({ ...writes, state: s, ['intent-op:' + p.operation_id]: r, ['intent:' + index(s.version)]: r });
    return json(r);
  }
  async function append(p: Candidate) {
    const D = digest([candidateProjection(a, p), p.signature]), opkey = candidateKey(p.author_device, p.operation_id);
    const previous = await store.get<Receipt>(opkey);
    if (previous) return previous.candidate_digest === D ? json(previous) : error('group operation conflict', 409);
    if (p.authorization_ref.version !== member!.authorization_ref) return error('stale group authorization', 409);
    const observed = p.observed_log_head;
    const observedReceipt = observed.seq && await store.get<Receipt>('candidate:' + index(observed.seq));
    if (observed.head !== (observed.seq === 0 ? zero : observedReceipt ? observedReceipt.head : null)) return error('unknown observed head', 409);
    const ref = p.authorization_ref.intent_id;
    if (ref) {
      const authorization = await store.get<Authorization>('intent-op:' + ref);
      if (!authorization) return error('authorization intent required', 409);
      if (authorization.intent.action === 'invite') { const inv = await invitation(ref); if (inv instanceof Response) return inv; }
    }
    const seq = state!.seq + 1;
    if (!uint(seq)) return error('group capacity reached', 409);
    const head = digest(['gleanit/group-log/v1', a.authority, c.room, seq, state!.head, D]);
    const r: Receipt = { authority: a.authority, room: c.room, candidate: p, candidate_digest: D, seq, previous_head: state!.head, head, signature: '' };
    r.signature = signed(key!, receiptProjection(r));
    const writes: Record<string, unknown> = { state: { ...state, seq, head }, [opkey]: r, ['candidate:' + index(seq)]: r };
    // Indexed limited invitation reads do not scan or expose unrelated candidate history.
    if (ref && await store.get('invitation:' + ref)) writes[`invite-candidate:${ref}:${index(seq)}`] = r;
    await store.put(writes); return json(r);
  }
  async function intervalAt(seq: number): Promise<boolean> {
    // Exact reads inspect this Agent's intervals in bounded pages; output stays one receipt.
    const prefix = `interval:${a.agent}:`;
    let after: string | undefined;
    for (;;) {
      const rows = await store.list<GroupMember>({ prefix, startAfter: after, limit: 64 });
      for (const m of rows.values()) if (same(m, a) && m.joined_seq <= seq && (m.ended_seq === null || m.ended_seq >= seq)) return true;
      if (rows.size < 64) return false;
      after = [...rows.keys()].at(-1);
    }
  }
}
