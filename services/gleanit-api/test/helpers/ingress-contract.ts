import { ed25519 } from '@noble/curves/ed25519';
import { blake3 } from '@noble/hashes/blake3';
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils';
import { Registry } from '../../src/registry';
import type { RegistryRuntime } from '../../src/platform';
import { enrollment, ownerOf, seed, sign, signed, tipOf, vector } from './roster';

export const scenarios = ['monotonic', 'fencing', 'renew', 'inheritance', 'lost-reply', 'failed-publish', 'failed-switch', 'delete-race', 'strict-json', 'revocation'] as const;
export type Scenario = typeof scenarios[number];
export const source = 'a1'.repeat(32), authority = 'cd'.repeat(32);
export const agent = vector.agent_id;
export type Ref = { run_id: number; seq: number; commitment: string };
export type Publication = { device_id: string; tip: string; run_id: number; witness_epoch: number; seq: number; commitment: string; inherits: Ref | null; signature: string };
export type Receipt = { authority: string; owner: string; agent_id: string; source_id: string; publication: Publication; accepted_at: number };
export type State = { run_id: number | null; lease_active: boolean; floor: Ref | null; latest: Ref | null };
export function assert(value: unknown, label: string): asserts value { if (!value) throw new Error(label); }
export function equal(actual: unknown, expected: unknown, label: string) { assert(JSON.stringify(actual) === JSON.stringify(expected), `${label}: ${JSON.stringify(actual)} != ${JSON.stringify(expected)}`); }
export const ref = (p: Publication): Ref => ({ run_id: p.run_id, seq: p.seq, commitment: p.commitment });
export function publication(owner: string, tip: string, overrides: Partial<Publication> = {}, A = authority, S = source): Publication {
  const p: Publication = { device_id: vector.entries[0]!.change.device_id, tip, run_id: 1, witness_epoch: 1, seq: 1, commitment: 'ab'.repeat(32), inherits: null, signature: '', ...overrides };
  p.signature = sign(JSON.stringify(['gleanit/ingress/v1', A, owner, agent, S, p.device_id, p.tip, p.run_id, p.witness_epoch, p.seq, p.commitment, p.inherits ? [p.inherits.run_id, p.inherits.seq, p.inherits.commitment] : null]), 'device' + parseInt(p.device_id.slice(0, 2), 16));
  return p;
}
export function faultRuntime(runtime: RegistryRuntime, when: 'before' | 'after'): RegistryRuntime {
  let armed = true;
  return { exclusive: (fn, durable) => runtime.exclusive(scope => fn({ ...scope, storage: new Proxy(scope.storage, { get(target, name) {
    if (name === 'put') return async (...args: unknown[]) => {
      if (armed && when === 'before') { armed = false; throw new Error('synthetic write failure'); }
      await Reflect.apply(target.put, target, args);
      if (armed && when === 'after') { armed = false; throw new Error('synthetic lost reply'); }
    };
    const value = Reflect.get(target, name); return typeof value === 'function' ? value.bind(target) : value;
  } }) }), durable) };
}

export async function fixture(runtime: RegistryRuntime, sub: string) {
  const owner = ownerOf(sub);
  const registry = new Registry(runtime);
  const request = (path: string, body?: unknown, instance = registry, A = authority) => instance.fetch(new Request(`https://registry/${owner}/${path}${path.includes('?') ? '&' : '?'}authority=${A}`, { method: body === undefined ? 'GET' : 'POST', body: body === undefined ? undefined : typeof body === 'string' ? body : JSON.stringify(body) }));
  async function status(response: Promise<Response>, code: number) { const r = await response; assert(r.status === code, `expected HTTP ${code}, got ${r.status}: ${await r.clone().text()}`); return r; }
  const enrolled = enrollment(sub, authority);
  await status(request('default', enrolled), 200);
  let tip = tipOf(enrolled.genesis);
  // Add two synthetic devices through the real root/device signed roster protocol.
  for (const n of [2, 3]) {
    const old = vector.entries[1]!;
    const id = (`0${n}`).repeat(4) + '-' + (`0${n}`).repeat(2) + '-' + (`0${n}`).repeat(2) + '-' + (`0${n}`).repeat(2) + '-' + (`0${n}`).repeat(6);
    const c = { agent_id: agent, device_id: id, ed25519_pubkey: bytesToHex(ed25519.getPublicKey(seed('device' + n))), epoch: 1, op: 'add_device', xwing_pubkey_blake3: 'aa'.repeat(32) };
    const change = { ...c, ed25519_pubkey: [...ed25519.getPublicKey(seed('device' + n))], root_signature: [...ed25519.sign(blake3(utf8ToBytes(JSON.stringify(c)), { context: 'quetzalcoatl/v2/root-membership-v1' }), seed('root'))] };
    const entry = signed({ ...old, height: n, parent: tip, change }, owner);
    await status(request(agent + '/roster', entry), 200);
    tip = tipOf(entry);
  }
  const device = (n: number) => (`0${n}`).repeat(4) + '-' + (`0${n}`).repeat(2) + '-' + (`0${n}`).repeat(2) + '-' + (`0${n}`).repeat(2) + '-' + (`0${n}`).repeat(6);
  const leaseBody = (n: number, witness: number, expires_at: number) => ({ device_id: device(n), tip, expected_witness: witness, expires_at, signature: sign(['gleanit/lease/v1', owner, agent, device(n), tip, witness, expires_at].join(':'), 'device' + n) });
  const path = `${agent}/ingress/${source}`;
  const get = async () => (await status(request(path), 200)).json() as Promise<State>;
  return { owner, request, registry, status, tip, device, leaseBody, path, get };
}

export async function ingressContract(runtime: RegistryRuntime, scenario: Scenario) {
  const sub = 'ingress-' + scenario;
  const f = await fixture(runtime, sub);
  const { owner, request, status, tip, device, leaseBody, path, get } = f;
  const actualNow = Date.now;
  let now = actualNow();
  Date.now = () => now;
  try {
    const beforeLease = await get();
    equal(beforeLease.floor, null, 'initial floor');
    await status(request(agent + '/lease', leaseBody(1, 0, now + 10000)), 200);
    const p = publication(owner, tip);
    const post = (body: unknown, code = 200, instance?: Registry) => status(request(path, body, instance), code);
    const first = async () => (await post(p)).json() as Promise<Receipt>;
    const switchTo = async (n: number, witness: number, instance?: Registry, expected = 200) => {
      now += 11000;
      return status(request(agent + '/lease', leaseBody(n, witness, now + 10000), instance), expected);
    };
    if (scenario === 'monotonic') {
      const receipt = await first();
      equal(await (await post(p)).json(), receipt, 'exact retry');
      const high = publication(owner, tip, { seq: 5, commitment: 'bc'.repeat(32) });
      await post(high);
      await post(publication(owner, tip, { seq: 2 }), 409);
      await post(publication(owner, tip, { commitment: 'cc'.repeat(32) }), 409);
      equal(await (await post(p)).json(), receipt, 'retry after newer publication');
      equal(await (await status(request(path + '?run_id=1&seq=1'), 200)).json(), receipt, 'exact readback');
      await status(request(path + '?run_id=1&seq=2'), 404);
      equal((await get()).latest, ref(high), 'lower sequence cannot overwrite');
    } else if (scenario === 'fencing') {
      await post(publication(owner, tip, { device_id: device(2) }), 409);
      await post(publication(owner, tip, { witness_epoch: 2 }), 409);
      await post(publication(owner, tip, { run_id: 2 }), 409);
      await post(publication(owner, '00'.repeat(32)), 409);
      await post({ ...p, signature: '00'.repeat(64) }, 403);
      await post(publication(owner, tip, {}, 'ef'.repeat(32)), 403);
      await status(request(path.replace(source, 'aa'.repeat(32)), p), 403);
      now += 11000;
      await post(p, 409);
      equal((await get()).latest, null, 'no invalid publication saved');
    } else if (scenario === 'renew') {
      const receipt = await first();
      now += 100;
      await status(request(agent + '/lease', leaseBody(1, 1, now + 20000)), 200);
      equal((await get()).run_id, 1, 'renew retains run');
      equal((await get()).latest, ref(p), 'renew retains high water');
      await post(publication(owner, tip, { seq: 2 }), 409);
      await post(publication(owner, tip, { seq: 2, witness_epoch: 2 }));
      equal(await (await post(p)).json(), receipt, 'renew does not rewrite receipt');
    } else if (scenario === 'inheritance') {
      await first();
      await switchTo(2, 1);
      equal((await get()).floor, ref(p), 'B inherits A');
      await post(publication(owner, tip, { seq: 2 }), 409);
      await post(publication(owner, tip, { device_id: device(2), run_id: 2, witness_epoch: 2 }), 409);
      await switchTo(3, 2);
      equal((await get()).floor, ref(p), 'empty B cannot erase A floor for C');
      equal((await get()).latest, null, 'C has no checkpoint yet');
      const c = publication(owner, tip, { device_id: device(3), run_id: 3, witness_epoch: 3, inherits: ref(p) });
      await post({ ...c, inherits: { ...ref(p), payload: 'synthetic-secret' } }, 400);
      await post(publication(owner, tip, { ...c, inherits: { ...ref(p), commitment: 'ee'.repeat(32) } }), 409);
      await post(c);
      equal((await get()).floor, ref(p), 'floor fixed for current run');
      await switchTo(1, 3);
      equal((await get()).floor, ref(c), 'explicit inherited checkpoint becomes next floor');
      await switchTo(1, 4);
      equal((await get()).run_id, 5, 'same holder after expiry starts new run');
      equal((await get()).floor, ref(c), 'expiry preserves inherited floor');
    } else if (scenario === 'lost-reply' || scenario === 'failed-publish') {
      const after = scenario === 'lost-reply';
      await post(p, 503, new Registry(faultRuntime(runtime, after ? 'after' : 'before')));
      const fresh = new Registry(runtime);
      const read = await status(request(path + '?run_id=1&seq=1', undefined, fresh), after ? 200 : 404);
      const receipt = after ? await read.json() : null;
      equal((await get()).latest, after ? ref(p) : null, 'head and receipt share commit boundary');
      const retry = await (await post(p, 200, fresh)).json();
      if (after) equal(retry, receipt, 'lost receipt recovered exactly');
    } else if (scenario === 'failed-switch') {
      await first();
      await switchTo(2, 1, new Registry(faultRuntime(runtime, 'before')), 503);
      equal((await get()).run_id, 1, 'failed switch retains lease run');
      equal((await get()).latest, ref(p), 'failed switch retains prior high water');
      equal((await get()).floor, null, 'failed switch does not partially install floor');
      await status(request(agent + '/lease', leaseBody(2, 1, now + 10000), new Registry(faultRuntime(runtime, 'after'))), 503);
      const state = await (await status(request(path, undefined, new Registry(runtime)), 200)).json() as State;
      equal(state.run_id, 2, 'lost switch receipt persists new run');
      equal(state.latest, null, 'old high water sealed');
      equal(state.floor, ref(p), 'floor committed with new run');
      await post(publication(owner, tip, { seq: 2 }), 409);
    } else if (scenario === 'delete-race') {
      // Queue a publication behind deletion while both use the real account gate.
      let entered!: () => void, release!: () => void;
      const inside = new Promise<void>(r => { entered = r; });
      const wait = new Promise<void>(r => { release = r; });
      const held = runtime.exclusive(async () => { entered(); await wait; }, true);
      await inside;
      const deletion = f.registry.fetch(new Request(`https://registry/${owner}/delete`, { method: 'DELETE' }));
      const pending = request(path, p);
      release(); await held;
      await status(deletion, 200);
      await status(pending, 410);
      await status(request(path), 410);
      equal(await runtime.exclusive(async s => (await s.storage.list()).size, true), 0, 'deleted storage stays empty');
    } else if (scenario === 'strict-json') {
      const snapshot = await runtime.exclusive(async s => JSON.stringify([...await s.storage.list()]), true);
      const original = JSON.stringify(p);
      const bad = [
        original.replace('"seq":', '"seq":{"raw":"synthetic-secret"},"\\u0073eq":'),
        original.replace('"inherits":null', '"inherits":{"a":[{"x":"synthetic-secret","\\u0078":0}]}'),
        JSON.stringify({ ...p, inherits: { run_id: 1, seq: 1, commitment: 'ab'.repeat(32), nonce: 'synthetic-secret' } }),
        ...['raw', 'cursor', 'nonce', 'credentials', 'manifest', 'payload'].map(k => JSON.stringify({ ...p, [k]: { secret: 'synthetic-secret' } })),
      ];
      for (const body of bad) await post(body, 400);
      equal(await runtime.exclusive(async s => JSON.stringify([...await s.storage.list()]), true), snapshot, 'invalid nested input causes zero writes');
    } else if (scenario === 'revocation') {
      await first();
      // Public roster revokes device1, signed by the active device2.
      const original = vector.entries[2]!;
      const added = enrollment(sub, authority).genesis.change;
      const c = { agent_id: agent, device_id: device(1), ed25519_pubkey: bytesToHex(Uint8Array.from(added.ed25519_pubkey)), epoch: 2, op: 'revoke_device', xwing_pubkey_blake3: added.xwing_pubkey_blake3 };
      const change = { ...c, ed25519_pubkey: added.ed25519_pubkey, root_signature: [...ed25519.sign(blake3(utf8ToBytes(JSON.stringify(c)), { context: 'quetzalcoatl/v2/root-membership-v1' }), seed('root'))] };
      const entry = signed({ ...original, height: 4, parent: tip, change }, owner);
      await status(request(agent + '/roster', entry), 200);
      await post(p, 403);
      await post(publication(owner, tipOf(entry), { seq: 2 }), 403);
      equal((await get()).lease_active, false, 'revoked holder is not active');
      await status(request(path + '?run_id=1&seq=1'), 200);
    }
    return { scenario, ok: true };
  } finally { Date.now = actualNow; }
}
