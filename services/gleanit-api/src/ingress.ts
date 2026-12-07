import type { Context } from 'hono';
import type { AppEnv } from './app';
import { subHash } from './causally';
import { parseStrictJson, readCappedBody } from './http';
import { authorityBinding } from './onboarding';
import type { RegistryStorage } from './platform';
import { checkSignature, fields, hex, uint, uuid, type Member } from './roster';

const json = (body: unknown, status = 200) => Response.json(body, { status, headers: { 'Cache-Control': 'no-store' } });
const error = (detail: string, status: number) => json({ detail }, status);
const positive = (n: unknown): n is number => uint(n) && n > 0;
export interface IngressLease { device_id: string; witness_epoch: number; expires_at: number; run_id: number }
export interface CheckpointRef { run_id: number; seq: number; commitment: string }
export interface IngressPublication {
  device_id: string; tip: string; run_id: number; witness_epoch: number;
  seq: number; commitment: string; inherits: CheckpointRef | null; signature: string;
}
export interface IngressReceipt {
  authority: string; owner: string; agent_id: string; source_id: string;
  publication: IngressPublication; accepted_at: number;
}
export interface IngressState {
  run_id: number | null; lease: IngressLease | null; lease_active: boolean;
  floor: CheckpointRef | null; latest: CheckpointRef | null;
}
interface SourceHead { authority: string; floor: CheckpointRef | null; latest: CheckpointRef | null }
type SourceHeads = Record<string, SourceHead>;
const headsKey = (agent: string) => `${agent}:ingress-heads`;
const receiptKey = (agent: string, source: string, run: number, seq: number) => `${agent}:ingress-receipt:${source}:${run}:${seq}`;
const reference = (v: unknown): v is CheckpointRef => fields(v, 'run_id', 'seq', 'commitment') && positive(v.run_id) && positive(v.seq) && hex(v.commitment, 32);
const projectRef = (r: CheckpointRef | null) => r ? [r.run_id, r.seq, r.commitment] : null;
export const ingressMessage = (A: string, owner: string, agent: string, source: string, p: IngressPublication) =>
  new TextEncoder().encode(JSON.stringify(['gleanit/ingress/v1', A, owner, agent, source, p.device_id, p.tip, p.run_id, p.witness_epoch, p.seq, p.commitment, projectRef(p.inherits)]));
const sameRef = (a: CheckpointRef | null, b: CheckpointRef | null) => JSON.stringify(projectRef(a)) === JSON.stringify(projectRef(b));

function receiptQuery(query: URLSearchParams, internal = false): { run: number; seq: number } | null | false {
  if ([...query.keys()].some(k => !['run_id', 'seq', ...(internal ? ['authority'] : [])].includes(k))) return false;
  if (!query.has('run_id') && !query.has('seq')) return null;
  const run = query.get('run_id'), seq = query.get('seq');
  if (query.getAll('run_id').length !== 1 || query.getAll('seq').length !== 1 || !run || !seq || !/^[1-9]\d{0,15}$/.test(run) || !/^[1-9]\d{0,15}$/.test(seq) || !positive(Number(run)) || !positive(Number(seq))) return false;
  return { run: Number(run), seq: Number(seq) };
}

export async function ingressRoute(c: Context<AppEnv>) {
  const agent = c.req.param('agent'), source = c.req.param('source');
  if (!uuid(agent) || !hex(source, 32)) return error('invalid ingress address', 400);
  const query = receiptQuery(new URL(c.req.url).searchParams);
  if (query === false || (query && c.req.method !== 'GET')) return error('invalid ingress query', 400);
  const { sub, payload } = c.get('auth');
  if (typeof payload.client_id !== 'string' || !payload.client_id) return error('client_id required', 401);
  if (!c.env.DEVICE_REGISTRY) return error('registry unavailable', 503);
  if (!c.env.CONTROL_ORIGIN) return error('server misconfigured', 500);
  let A: string;
  try { A = authorityBinding(c.env.CONTROL_ORIGIN, c.env.CAUSALLY_ISSUER!, payload.client_id); }
  catch { return error('server misconfigured', 500); }
  const owner = await subHash(sub);
  const body = c.req.method === 'POST' ? await readCappedBody(c.req.raw, 4096) : undefined;
  if (body === null) return error('request too large', 413);
  const lookup = query ? `&run_id=${query.run}&seq=${query.seq}` : '';
  return c.env.DEVICE_REGISTRY.fetch(owner, new Request(`https://registry/${owner}/${agent}/ingress/${source}?authority=${A}${lookup}`, { method: c.req.method, body }));
}

/** Called inside Registry's account gate; the caller puts these writes WITH the lease. */
export async function sealIngress(store: RegistryStorage, agent: string): Promise<Record<string, unknown>> {
  const heads = await store.get<SourceHeads>(headsKey(agent));
  if (!heads) return {};
  const sealed = Object.fromEntries(Object.entries(heads).map(([source, state]) => [source, { authority: state.authority, floor: state.latest ?? state.floor, latest: null }]));
  return { [headsKey(agent)]: sealed };
}

/** No independent writer: authentication, receipts, lease and floors share Registry.exclusive. */
export async function ingress(req: Request, store: RegistryStorage, owner: string, agent: string, source: string, A: string, tip: string) {
  if (!hex(source, 32)) return error('invalid ingress address', 400);
  const query = receiptQuery(new URL(req.url).searchParams, true);
  if (query === false || (query && req.method !== 'GET')) return error('invalid ingress query', 400);
  const heads = (await store.get<SourceHeads>(headsKey(agent))) ?? {};
  const head = heads[source] ?? { authority: A, floor: null, latest: null };
  if (head.authority !== A) return error('ingress authority mismatch', 403);
  const lease = await store.get<IngressLease>(`${agent}:lease`);
  if (req.method === 'GET') {
    if (query) {
      const receipt = await store.get<IngressReceipt>(receiptKey(agent, source, query.run, query.seq));
      return receipt ? json(receipt) : error('ingress receipt not found', 404);
    }
    const holder = lease && await store.get<Member>(`${agent}:member:${lease.device_id}`);
    const state: IngressState = { run_id: lease?.run_id ?? null, lease: lease ?? null, lease_active: !!holder?.active && lease!.expires_at > Date.now(), floor: head.floor, latest: head.latest };
    return json(state);
  }
  if (req.method !== 'POST') return error('not found', 404);
  const text = await readCappedBody(req, 4096);
  if (text === null) return error('request too large', 413);
  let body: unknown;
  try { body = parseStrictJson(text); } catch { return error('invalid JSON', 400); }
  if (!fields(body, 'device_id', 'tip', 'run_id', 'witness_epoch', 'seq', 'commitment', 'inherits', 'signature') || !uuid(body.device_id) || !hex(body.tip, 32) || !positive(body.run_id) || !positive(body.witness_epoch) || !positive(body.seq) || !hex(body.commitment, 32) || (body.inherits !== null && !reference(body.inherits)) || !hex(body.signature, 64)) return error('invalid ingress proof', 400);
  const p: IngressPublication = { device_id: body.device_id, tip: body.tip, run_id: body.run_id, witness_epoch: body.witness_epoch, seq: body.seq, commitment: body.commitment, inherits: body.inherits === null ? null : { run_id: body.inherits.run_id, seq: body.inherits.seq, commitment: body.inherits.commitment }, signature: body.signature };
  const member = await store.get<Member>(`${agent}:member:${p.device_id}`);
  if (!member?.active || !checkSignature(p.signature, ingressMessage(A, owner, agent, source, p), member.key)) return error('active device proof required', 403);
  const key = receiptKey(agent, source, p.run_id, p.seq);
  const previous = await store.get<IngressReceipt>(key);
  if (previous) return JSON.stringify(previous.publication) === JSON.stringify(p) ? json(previous) : error('ingress sequence conflict', 409);
  const now = Date.now();
  if (!lease || lease.expires_at <= now || lease.device_id !== p.device_id || lease.run_id !== p.run_id || lease.witness_epoch !== p.witness_epoch || p.tip !== tip) return error('stale ingress lease', 409);
  if (!sameRef(p.inherits, head.floor)) return error('ingress inheritance required', 409);
  if (head.latest && p.seq <= head.latest.seq) return error('stale ingress sequence', 409);
  const latest: CheckpointRef = { run_id: p.run_id, seq: p.seq, commitment: p.commitment };
  const receipt: IngressReceipt = { authority: A, owner, agent_id: agent, source_id: source, publication: p, accepted_at: now };
  await store.put({ [headsKey(agent)]: { ...heads, [source]: { ...head, latest } }, [key]: receipt });
  return json(receipt);
}
