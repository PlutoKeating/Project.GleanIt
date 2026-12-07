import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { URL, fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { Miniflare, convertV4MiniflareOptions } from 'miniflare';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { createNodeService } from '../src/node/server';
import { startFakeIssuer, type FakeIssuer } from './helpers/causally';
import { httpFetch } from './helpers/http';
import { enrollment, ownerOf, sign, tipOf } from './helpers/roster';
import { authorityBinding } from '../src/onboarding';
import { agent, source, publication, type Receipt } from './helpers/ingress-contract';

describe.each(['node', 'workerd'] as const)('%s ingress HTTP and restart', adapter => {
  let fake: FakeIssuer, home: string, A: string;
  let call: (path: string, init?: RequestInit) => Promise<Response>;
  let close: () => Promise<void>, start: () => Promise<void>;
  beforeAll(async () => {
    home = mkdtempSync('/tmp/opencode/gleanit-ingress-http-');
    fake = await startFakeIssuer();
    const env = { DEVICE_METADATA_ENABLED: '1', CONTROL_ORIGIN: 'https://metadata.example', CAUSALLY_ISSUER: fake.issuer, CAUSALLY_CLIENT_IDS: 'gleanit-runtime,gleanit-web', APP_ENV: 'development', ALLOWED_HOSTS: 'metadata.example' };
    A = authorityBinding(env.CONTROL_ORIGIN, fake.issuer, 'gleanit-runtime');
    if (adapter === 'node') {
      start = async () => {
        const service = await createNodeService({ home, env, hostname: '127.0.0.1', port: 0 });
        call = (path, init = {}) => httpFetch(service.origin + path, { ...init, headers: { host: 'metadata.example', ...Object.fromEntries(new Headers(init.headers).entries()) } });
        close = () => service.close();
      };
    } else {
      const bundle = await build({ entryPoints: [fileURLToPath(new URL('../src/index.ts', import.meta.url))], bundle: true, format: 'esm', platform: 'neutral', conditions: ['workerd', 'worker', 'browser'], write: false });
      let migrated = false;
      start = async () => {
        const mf = new Miniflare(convertV4MiniflareOptions({ modules: true, script: bundle.outputFiles![0]!.text, compatibilityDate: '2026-11-01', compatibilityFlags: ['nodejs_compat'], d1Databases: { DB: 'ingress-http' }, durableObjects: { DEVICE_REGISTRY: { className: 'DeviceRegistry', useSQLite: true } }, resourcePersistencePath: home, bindings: env }));
        if (!migrated) {
          const db = await mf.getD1Database('DB');
          for (const name of readdirSync(new URL('../migrations/', import.meta.url)).filter(n => n.endsWith('.sql')).sort()) for (const sql of readFileSync(new URL('../migrations/' + name, import.meta.url), 'utf8').replace(/--.*$/gm, '').split(';').map(s => s.trim()).filter(Boolean)) await db.prepare(sql).run();
          migrated = true;
        }
        const origin = (await mf.ready).origin;
        call = (path, init = {}) => httpFetch(origin + path, { ...init, headers: { host: 'metadata.example', ...Object.fromEntries(new Headers(init.headers).entries()) } });
        close = () => mf.dispose();
      };
    }
    await start();
  }, 60000);
  afterAll(async () => { await close?.(); await fake?.close(); if (home) rmSync(home, { recursive: true, force: true }); });
  async function setup(sub: string) {
    const headers = { Authorization: `Bearer ${await fake.signAccess(sub)}` };
    const post = (path: string, body: unknown, h = headers) => call(path, { method: 'POST', headers: h, body: typeof body === 'string' ? body : JSON.stringify(body) });
    const e = enrollment(sub, A);
    expect((await post('/api/agents/default', e)).status).toBe(200);
    const tip = tipOf(e.genesis), expires_at = Date.now() + 30000;
    const lease = { device_id: e.device.device_id, tip, expected_witness: 0, expires_at, signature: sign(['gleanit/lease/v1', ownerOf(sub), agent, e.device.device_id, tip, 0, expires_at].join(':'), 'device1') };
    const response = await post(`/api/agents/${agent}/lease`, lease);
    expect(response.status).toBe(200);
    const grant = await response.json() as Record<string, unknown>;
    return { headers, post, grant, p: publication(ownerOf(sub), tip, {}, A), path: `/api/agents/${agent}/ingress/${source}` };
  }
  it('preserves exact Rust Grant response keys while ingress exposes a stable run across renewal', async () => {
    const sub = 'ingress-http-lease-grant';
    const { headers, post, grant, p, path } = await setup(sub);
    // registry_witness.rs Grant denies unknown fields: run_id belongs only to ingress.
    const keys = ['device_id', 'expires_at', 'freshness', 'tip', 'witness_at', 'witness_epoch'];
    expect(Object.keys(grant).sort()).toEqual(keys);
    expect(await (await call(path, { headers })).json()).toMatchObject({ run_id: 1, lease: { run_id: 1, witness_epoch: 1 } });
    expect((await post(path, p)).status).toBe(200);
    const expires_at = Date.now() + 30000;
    const lease = { device_id: p.device_id, tip: p.tip, expected_witness: 1, expires_at, signature: sign(['gleanit/lease/v1', ownerOf(sub), agent, p.device_id, p.tip, 1, expires_at].join(':'), 'device1') };
    const renewed = await post(`/api/agents/${agent}/lease`, lease);
    expect(renewed.status).toBe(200);
    const renewedGrant = await renewed.json() as Record<string, unknown>;
    expect(Object.keys(renewedGrant).sort()).toEqual(keys);
    expect(renewedGrant).toMatchObject({ device_id: p.device_id, tip: p.tip, witness_epoch: 2, expires_at, freshness: 'witness_local_only' });
    expect(await (await call(path, { headers })).json()).toMatchObject({ run_id: 1, lease: { run_id: 1, witness_epoch: 2 }, latest: { run_id: 1, seq: 1, commitment: p.commitment } });
  });
  it('binds JWT owner, configured authority, source and scopes; reads the exact historical receipt', async () => {
    const sub = 'ingress-http-auth', { headers, post, p, path } = await setup(sub);
    expect((await call(path)).status).toBe(401);
    expect((await call(path, { headers: { Authorization: `Bearer ${await fake.signAccess(sub, ['gleanit.devices.write'])}` } })).status).toBe(403);
    expect((await post(path, p, { Authorization: `Bearer ${await fake.signAccess(sub, ['gleanit.devices.read'])}` })).status).toBe(403);
    expect((await post(path, p, { Authorization: `Bearer ${await fake.signAccess('other-owner')}` })).status).toBe(403);
    expect((await post(path, publication(ownerOf(sub), p.tip, {}, 'ff'.repeat(32)))).status).toBe(403);
    expect((await post(path, p, { Authorization: `Bearer ${await fake.signAccess(sub, undefined, 'gleanit-web')}` })).status).toBe(403);
    expect((await post(path.replace(source, 'ff'.repeat(32)), p)).status).toBe(403);
    const receipt = await post(path, p);
    expect(receipt.status).toBe(200);
    expect(receipt.headers.get('cache-control')).toBe('no-store');
    const original = await receipt.json() as Receipt;
    expect(original).toMatchObject({ authority: A, owner: ownerOf(sub), agent_id: agent, source_id: source, publication: p });
    expect((await call(path, { headers: { Authorization: `Bearer ${await fake.signAccess(sub, undefined, 'gleanit-web')}` } })).status).toBe(403);
    expect((await post(path, publication(ownerOf(sub), p.tip, { seq: 3 }, A))).status).toBe(200);
    expect(await (await call(path + '?run_id=1&seq=1', { headers })).json()).toEqual(original);
    expect((await call(path + '?run_id=1&seq=2', { headers })).status).toBe(404);
    expect(await (await post(path, Object.fromEntries(Object.entries(p).reverse()))).json()).toEqual(original);
    expect((await call(path, { headers: { ...headers, Forwarded: 'host=attacker.example;proto=http' } })).status).toBe(200);
  });
  it('rejects 4KiB overflow, recursive hidden data, duplicates and caller-supplied addressing metadata', async () => {
    const { headers, post, p, path } = await setup('ingress-http-invalid');
    const log = vi.spyOn(console, 'error');
    try {
      for (const body of [
        JSON.stringify(p).replace('"seq":', '"seq":{"payload":"synthetic-secret"},"\\u0073eq":'),
        JSON.stringify({ ...p, inherits: { run_id: 1, seq: 1, commitment: p.commitment, cursor: 'synthetic-secret' } }),
        JSON.stringify(p).replace('"inherits":null', '"inherits":{"é":0,"é":"synthetic-secret"}'),
        JSON.stringify({ ...p, manifest: ['synthetic-secret'] }),
        JSON.stringify({ ...p, seq: Number.MAX_SAFE_INTEGER + 1 }),
        JSON.stringify({ ...p, commitment: 'not-an-opaque-commitment' }),
      ]) expect((await post(path, body)).status).toBe(400);
      expect((await post(path, ' '.repeat(4097))).status).toBe(413);
      for (const query of ['?run_id=1', '?run_id=1&seq=1&seq=2', '?run_id=01&seq=1', '?authority=' + A, '?owner=other', '?cursor=synthetic-secret']) expect((await call(path + query, { headers })).status).toBe(400);
      expect((await post(path + '?run_id=1&seq=1', p)).status).toBe(400);
      expect((await call(path.replace(source, 'telegram'), { headers })).status).toBe(400);
      expect(await (await call(path, { headers })).json()).toMatchObject({ floor: null, latest: null });
      expect((await call(path + '?run_id=1&seq=1', { headers })).status).toBe(404);
      expect(JSON.stringify(log.mock.calls)).not.toContain('synthetic-secret');
    } finally { log.mockRestore(); }
  });
  it('reopens persistent Node SQLite / Worker storage after an unconsumed success response', async () => {
    const { headers, post, p, path } = await setup('ingress-http-restart');
    const response = await post(path, p);
    expect(response.status).toBe(200);
    // Caller never consumes the response; shutdown and reopen the real storage adapters.
    await response.body?.cancel();
    await close(); await start();
    const read = await call(path + '?run_id=1&seq=1', { headers });
    expect(read.status).toBe(200);
    const receipt = await read.json() as Receipt;
    expect(receipt.publication).toEqual(p);
    expect(await (await post(path, p)).json()).toEqual(receipt);
    expect(await (await call(path, { headers })).json()).toMatchObject({ latest: { run_id: 1, seq: 1, commitment: p.commitment } });
  }, 60000);
});
