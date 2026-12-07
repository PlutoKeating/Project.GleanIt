import type { Context } from 'hono';
import type { AppEnv } from './app';
import { subHash } from './causally';
import { parseStrictJson, readCappedBody } from './http';
import { authorityBinding } from './onboarding';
import type { RegistryScope } from './platform';
import { checkSignature, hex, uuid, uint, type Head, type Member } from './roster';
import { candidateProjection, encode, error, intentProjection, parseCandidate, parseIntent, parsePresence, presenceProjection, type Actor, type Candidate, type Intent, type Presence } from './groups/contract';
export { groupRoom } from './groups/room';

export interface GroupCall { actor: Actor; room: string; resource: string; query: string; body: Intent | Candidate | Presence | null }
function queryFor(resource: string, params: URLSearchParams, method: string): string | null {
  const allowed = method === 'POST' ? [] : resource === 'candidates' ? ['after', 'authorization_ref', 'device', 'operation_id'] : resource === 'members' || resource === 'intents' || resource === 'presence' || resource.startsWith('invitations/') ? ['after'] : [];
  for (const [k, v] of params) {
    if (!allowed.includes(k) || params.getAll(k).length !== 1) return null;
    if (k === 'device' || k === 'operation_id' || (resource === 'members' && k === 'after')) { if (!uuid(v)) return null; }
    else if (!/^(0|[1-9]\d{0,15})$/.test(v) || !uint(Number(v))) return null;
  }
  if (params.has('device') !== params.has('operation_id') || (params.has('device') && (params.has('after') || params.has('authorization_ref')))) return null;
  params.sort(); return params.toString();
}

export async function groupsRoute(c: Context<AppEnv>) {
  const agent = c.req.param('agent'), room = c.req.param('room');
  const resource = new URL(c.req.url).pathname.split('/').slice(6).join('/');
  if (!uuid(agent) || !uuid(room) || !['key', 'members', 'intents', 'candidates', 'presence'].includes(resource) && !(resource.startsWith('invitations/') && uuid(resource.slice(12)))) return error('invalid group address', 400);
  const query = queryFor(resource, new URL(c.req.url).searchParams, c.req.method);
  if (query === null) return error('invalid group query', 400);
  const { sub, payload } = c.get('auth');
  if (typeof payload.client_id !== 'string' || !payload.client_id) return error('client_id required', 401);
  if (!c.env.DEVICE_REGISTRY) return error('registry unavailable', 503);
  let authority: string;
  try { authority = authorityBinding(c.env.CONTROL_ORIGIN!, c.env.CAUSALLY_ISSUER!, payload.client_id); }
  catch { return error('server misconfigured', 500); }
  const owner = await subHash(sub);
  const body = c.req.method === 'POST' ? await readCappedBody(c.req.raw, 4096) : undefined;
  if (body === null) return error('request too large', 413);
  const headers = new Headers();
  for (const name of ['X-GleanIt-Device', 'X-GleanIt-Issued-At', 'X-GleanIt-Signature']) { const v = c.req.header(name); if (v) headers.set(name, v); }
  return c.env.DEVICE_REGISTRY.fetch(owner, new Request(`https://registry/${owner}/${agent}/groups/${room}/${resource}?authority=${authority}${query ? '&' + query : ''}`, { method: c.req.method, headers, body }));
}

/** Account gate remains held across the room call. The room never calls back here. */
export async function groupsAccount(req: Request, scope: RegistryScope, owner: string, agent: string, head: Head, authority: string) {
  const url = new URL(req.url), [, , , , room, ...parts] = url.pathname.split('/'), resource = parts.join('/');
  if (!uuid(room) || !hex(authority, 32)) return error('invalid group address', 400);
  url.searchParams.delete('authority');
  const query = queryFor(resource, url.searchParams, req.method);
  if (query === null) return error('invalid group query', 400);
  let body: Intent | Candidate | Presence | null = null, device: string, signature: string, readAt = 0;
  if (req.method === 'POST') {
    const text = await readCappedBody(req, 4096);
    if (text === null) return error('request too large', 413);
    let raw: unknown;
    try { raw = parseStrictJson(text); } catch { return error('invalid JSON', 400); }
    body = resource === 'intents' ? parseIntent(raw) : resource === 'candidates' ? parseCandidate(raw) : resource === 'presence' ? parsePresence(raw) : null;
    if (!body) return error('invalid group proof', 400);
    const bound = 'action' in body || 'author_agent' in body ? body.room === room && body.author_agent === agent : body.room === room && body.agent === agent;
    if (!bound) return error('group binding mismatch', 403);
    device = 'author_device' in body ? body.author_device : body.device; signature = body.signature;
  } else {
    device = req.headers.get('X-GleanIt-Device') ?? ''; signature = req.headers.get('X-GleanIt-Signature') ?? '';
    const time = req.headers.get('X-GleanIt-Issued-At') ?? '';
    if (!uuid(device) || !hex(signature, 64) || !/^(0|[1-9]\d{0,15})$/.test(time) || !uint(Number(time))) return error('invalid group read proof', 400);
    readAt = Number(time);
    if (readAt > Date.now() + 2000 || readAt < Date.now() - 60000) return error('stale group read proof', 409);
  }
  const member = await scope.storage.get<Member>(`${agent}:member:${device}`);
  if (!member?.active || await scope.db!.prepare('SELECT 1 FROM revoked_device_keys WHERE sub_hash=? AND key_fingerprint=?').bind(owner, member.key).first()) return error('active device proof required', 403);
  const actor: Actor = { authority, owner, agent, root: head.root, device, key: member.key, roster_tip: head.tip };
  const projection = body ? ('action' in body ? intentProjection(actor, body) : 'author_agent' in body ? candidateProjection(actor, body) : presenceProjection(actor, body)) : ['gleanit/group-read/v1', authority, owner, agent, room, device, resource, query, readAt];
  if (!checkSignature(signature, encode(projection), member.key)) return error('active device proof required', 403);
  if (body && 'action' in body && body.action === 'revoke_device') {
    const target = await scope.storage.get<Member>(`${agent}:member:${body.target_device}`);
    if (!target || target.active) return error('roster revocation required', 403);
  }
  if (!scope.group) return error('registry unavailable', 503);
  const call: GroupCall = { actor, room, resource, query, body };
  return scope.group(new Request(`https://registry/group/${authority}/${room}`, { method: 'POST', body: JSON.stringify(call) }));
}
