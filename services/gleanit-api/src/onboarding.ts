import type { Context } from 'hono';
import type { AppEnv } from './app';
import { subHash } from './causally';
import { parseStrictJson, readCappedBody } from './http';
import { sha256 } from '@noble/hashes/sha2';
import { blake3 } from '@noble/hashes/blake3';
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils';
import { bytes, checkSignature, emptyHead, fields, hex, parseEntry, transition, uint, uuid, verifyEntry, type Head, type Member } from './roster';
import type { RegistryScope } from './platform';
import { save, socket } from './discovery';

const json = (body: unknown, status = 200) => Response.json(body, { status, headers: { 'Cache-Control': 'no-store' } });
const error = (detail: string, status: number) => json({ detail }, status);
const message = (parts: unknown[]) => utf8ToBytes(JSON.stringify(parts));
export function controlOrigin(raw: string): string {
  const url = new URL(raw);
  if (url.protocol !== 'https:' || url.pathname !== '/' || raw.includes('?') || raw.includes('#') || url.username || url.password || url.port === '0' || (raw !== url.origin && raw !== url.href)) throw new Error('invalid CONTROL_ORIGIN');
  return url.origin;
}
export function authorityBinding(origin: string, issuer: string, client: string): string {
  const hash = sha256.create().update(utf8ToBytes('gleanit/control-plane/authority/v1\0'));
  for (const value of [controlOrigin(origin), issuer, client]) {
    const data = utf8ToBytes(value), size = new Uint8Array(8);
    new DataView(size.buffer).setBigUint64(0, BigInt(data.length));
    hash.update(size).update(data);
  }
  return bytesToHex(hash.digest());
}
export async function onboardingRoute(c: Context<AppEnv>) {
  const { sub, payload } = c.get('auth');
  if (typeof payload.client_id !== 'string' || !payload.client_id) return error('client_id required', 401);
  const owner = await subHash(sub), agent = c.req.param('agent'), pairing = c.req.param('pairing');
  if (agent !== undefined && (!uuid(agent) || !hex(pairing, 32))) return error('invalid pairing address', 400);
  if (!c.env.DEVICE_REGISTRY) return error('registry unavailable', 503);
  if (!c.env.CONTROL_ORIGIN) return error('server misconfigured', 500);
  let A: string;
  try { A = authorityBinding(c.env.CONTROL_ORIGIN, c.env.CAUSALLY_ISSUER!, payload.client_id); }
  catch { return error('server misconfigured', 500); }
  const body = c.req.method === 'POST' ? await readCappedBody(c.req.raw, 16384) : undefined;
  if (body === null) return error('request too large', 413);
  return c.env.DEVICE_REGISTRY.fetch(owner, new Request(`https://registry/${owner}/${agent ? `${agent}/pairings/${pairing}` : 'default'}?authority=${A}`, { method: c.req.method, body }));
}
interface Device { device_id: string; ed25519_pubkey: number[]; xwing_pubkey: number[] }
function device(v: unknown): v is Device {
  return fields(v, 'device_id', 'ed25519_pubkey', 'xwing_pubkey') && uuid(v.device_id) && bytes(v.ed25519_pubkey, 32) && bytes(v.xwing_pubkey, 1216);
}
export const projection = (d: Device) => [d.device_id, bytesToHex(Uint8Array.from(d.ed25519_pubkey)), bytesToHex(Uint8Array.from(d.xwing_pubkey))];
const deviceKey = (d: Device) => bytesToHex(Uint8Array.from(d.ed25519_pubkey));
const xwingHash = (d: Device) => bytesToHex(blake3(Uint8Array.from(d.xwing_pubkey)));
interface Enrollment { state: 'pending' | 'registered'; request: { agent_id: string; root_key_hex: string; device: Device; genesis: unknown; signature: string }; canonical: string; registered_at?: number }
export async function enroll(req: Request, scope: RegistryScope, owner: string, A: string) {
  const { storage, db } = scope;
  const previous = await storage.get<Enrollment>('default');
  const result = async (item: Enrollment) => {
    const head = await storage.get<Head>(item.request.agent_id + ':head');
    return json({ state: item.state, agent_id: item.request.agent_id, root_key_hex: item.request.root_key_hex, checkpoint: { height: head?.height ?? 0, tip: head?.tip ?? '0'.repeat(64) } });
  };
  if (req.method === 'GET') return previous ? result(previous) : json({ state: 'absent' });
  let body: unknown;
  try { body = parseStrictJson(await req.text()); } catch { return error('invalid JSON', 400); }
  if (!fields(body, 'agent_id', 'root_key_hex', 'device', 'genesis', 'signature') || !uuid(body.agent_id) || !hex(body.root_key_hex, 32) || !device(body.device) || !hex(body.signature, 64)) return error('invalid enrollment', 400);
  if (!parseEntry(body.genesis)) return error('invalid enrollment', 400);
  if (previous && (previous.request.agent_id !== body.agent_id || previous.request.root_key_hex !== body.root_key_hex || JSON.stringify(projection(previous.request.device)) !== JSON.stringify(projection(body.device)))) return error('enrollment_conflict', 409);
  const e = verifyEntry(body.genesis, owner, body.agent_id, body.root_key_hex);
  if (!e || e.height !== 1 || e.device_id !== body.device.device_id || e.key !== deviceKey(body.device) || e.xwing_pubkey_blake3 !== xwingHash(body.device) || !checkSignature(body.signature, message(['gleanit/enroll/v1', A, owner, body.agent_id, body.root_key_hex, (body.genesis as { signature: string }).signature, projection(body.device)]), e.key)) return error('invalid enrollment proof', 403);
  // Verified signatures bind every strict public field independently of JSON key order.
  const canonical = JSON.stringify([body.agent_id, body.root_key_hex, projection(body.device), e.tip, e.writer_signature, body.signature]);
  if (previous && previous.canonical !== canonical) return error('enrollment_conflict', 409);
  if (previous?.state === 'registered') return result(previous);
  const change = await transition(storage, owner, body.agent_id, emptyHead(body.root_key_hex), body.genesis);
  if (change instanceof Response) return change;
  const pending: Enrollment = { state: 'pending', request: { agent_id: body.agent_id, root_key_hex: body.root_key_hex, device: body.device, genesis: body.genesis, signature: body.signature }, canonical };
  await storage.put('default', pending);
  await db!.prepare('INSERT OR IGNORE INTO registry_anchors (sub_hash,agent_id,root_key) SELECT ?,?,? WHERE NOT EXISTS(SELECT 1 FROM deleted_subs WHERE sub_hash=?)').bind(owner, body.agent_id, body.root_key_hex, owner).run();
  const pin = await db!.prepare('SELECT root_key FROM registry_anchors WHERE sub_hash=? AND agent_id=? AND NOT EXISTS(SELECT 1 FROM deleted_subs WHERE sub_hash=?)').bind(owner, body.agent_id, owner).first<{ root_key: string }>();
  if (pin?.root_key !== body.root_key_hex) return error('enrollment_conflict', 409);
  const registered = { ...pending, state: 'registered' as const, registered_at: Date.now() };
  await storage.put({ ...change.writes, default: registered });
  return result(registered);
}

interface Start { op: 'start'; issued_at: number; expires_at: number; root_key_hex: string; checkpoint: { height: number; tip: string }; device: Device; candidates: string[]; signature: string }
interface Join { op: 'join'; start_signature: string; issued_at: number; device: Device; candidates: string[]; signature: string }
interface Pair { expires: number; start: Start; join: Join | null; authority: string }
export async function pairings(req: Request, scope: RegistryScope, owner: string, agent: string, id: string, A: string, head: Head) {
  const { storage } = scope, key = `${agent}:pairing:${id}`, now = Date.now();
  if (!hex(id, 32)) return error('invalid pairing address', 400);
  const previous = await storage.get<Pair>(key);
  if (!previous && await storage.get(`${agent}:pairing-used:${id}`)) return error('pairing_expired', 409);
  if (previous && (previous.expires <= now || previous.authority !== A)) return error('pairing_expired', 409);
  const reply = (pair: Pair) => {
    const body = JSON.stringify({ start: pair.start, join: pair.join });
    return utf8ToBytes(body).length <= 32768 ? json(JSON.parse(body)) : error('pairing too large', 413);
  };
  if (req.method === 'GET') return previous ? reply(previous) : error('pairing_not_found', 404);
  let body: unknown;
  try { body = parseStrictJson(await req.text()); } catch { return error('invalid JSON', 400); }
  if (!body || typeof body !== 'object') return error('invalid pairing', 400);
  const start = (body as { op?: unknown }).op === 'start';
  if (!fields(body, 'op', 'issued_at', 'device', 'candidates', 'signature', ...(start ? ['expires_at', 'root_key_hex', 'checkpoint'] : ['start_signature'])) || (!start && body.op !== 'join') || !uint(body.issued_at) || !device(body.device) || !hex(body.signature, 64) || !Array.isArray(body.candidates) || body.candidates.length > 8 || !body.candidates.every(socket) || new Set(body.candidates).size !== body.candidates.length) return error('invalid pairing', 400);
  const { issued_at, candidates, signature } = body;
  const d: Device = { device_id: body.device.device_id, ed25519_pubkey: body.device.ed25519_pubkey, xwing_pubkey: body.device.xwing_pubkey };
  if (start) {
    if (!uint(body.expires_at) || !hex(body.root_key_hex, 32) || !fields(body.checkpoint, 'height', 'tip') || !uint(body.checkpoint.height) || !hex(body.checkpoint.tip, 32)) return error('invalid pairing', 400);
    const next: Start = { op: 'start', issued_at, expires_at: body.expires_at, root_key_hex: body.root_key_hex, checkpoint: { height: body.checkpoint.height, tip: body.checkpoint.tip }, device: d, candidates, signature };
    if (previous) return JSON.stringify(previous.start) === JSON.stringify(next) ? reply(previous) : error('pairing_conflict', 409);
    if (issued_at > now + 2000 || body.expires_at <= now || body.expires_at <= issued_at || body.expires_at - issued_at > 600000) return error('pairing_expired', 409);
    const member = await storage.get<Member>(`${agent}:member:${d.device_id}`);
    if (!member?.active || member.key !== deviceKey(d) || member.xwing !== xwingHash(d) || head.root !== body.root_key_hex || head.height !== body.checkpoint.height || head.tip !== body.checkpoint.tip || !checkSignature(signature, message(['gleanit/pair-start/v1', A, owner, agent, id, issued_at, body.expires_at, body.root_key_hex, head.height, head.tip, projection(d), candidates]), member.key)) return error('invalid pairing proof', 403);
    const pair: Pair = { expires: body.expires_at, start: next, join: null, authority: A };
    await save(storage, key, pair, undefined, { [`${agent}:pairing-used:${id}`]: true });
    return reply(pair);
  }
  if (!hex(body.start_signature, 64)) return error('invalid pairing', 400);
  if (!previous) return error('pairing_not_found', 404);
  const join: Join = { op: 'join', start_signature: body.start_signature, issued_at, device: d, candidates, signature };
  if (previous.join) return JSON.stringify(previous.join) === JSON.stringify(join) ? reply(previous) : error('pairing_conflict', 409);
  if (body.start_signature !== previous.start.signature || issued_at < previous.start.issued_at || issued_at >= previous.expires || issued_at > now + 2000) return error('pairing_conflict', 409);
  if (!checkSignature(signature, message(['gleanit/pair-join/v1', A, owner, agent, id, body.start_signature, issued_at, projection(d), candidates]), deviceKey(d))) return error('invalid pairing proof', 403);
  const pair = { ...previous, join };
  await save(storage, key, pair, previous);
  return reply(pair);
}
