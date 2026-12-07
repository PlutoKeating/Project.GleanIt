import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { URL, fileURLToPath } from 'node:url';
import { request as httpRequest } from 'node:http';
import { build } from 'esbuild';
import { Miniflare, convertV4MiniflareOptions } from 'miniflare';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { createNodeService } from '../src/node/server';
import { cloudflareDb } from '../src/cloudflare';
import type { MetaDb } from '../src/platform';
import { subHash } from '../src/causally';
import { startFakeIssuer, type FakeIssuer } from './helpers/causally';
import { httpFetch } from './helpers/http';
import { vector, seed, enrollment, ownerOf, sign } from './helpers/roster';
import { ed25519 } from '@noble/curves/ed25519';
import { sha256 } from '@noble/hashes/sha2';
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { getCACertificates, setDefaultCACertificates } from 'node:tls';

// One set of business expectations, exercised by actual workerd and production Node HTTP.
describe.each(['workerd', 'node'] as const)('%s metadata contract', adapter => {
  let fake: FakeIssuer;
  let other: FakeIssuer;
  let db: MetaDb;
  let call: (path: string, init?: RequestInit) => Promise<Response>;
  let close: () => Promise<void>;
  let address: string;
  let issuerHome: string;
  let trustedRoots: string[];
  let launch: (origin: string | undefined) => Promise<{ db: MetaDb; call: typeof call; close: typeof close; address: string }>;
  beforeAll(async () => {
    issuerHome = mkdtempSync('/tmp/opencode/gleanit-contract-ca-');
    execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=GleanIt synthetic contract issuer', '-addext', 'subjectAltName=IP:127.0.0.1', '-keyout', issuerHome + '/key.pem', '-out', issuerHome + '/ca.pem'], { stdio: 'ignore' });
    const cert = readFileSync(issuerHome + '/ca.pem', 'utf8');
    trustedRoots = getCACertificates('default');
    setDefaultCACertificates([...trustedRoots, cert]);
    fake = await startFakeIssuer({ customKeys: true, tls: { key: readFileSync(issuerHome + '/key.pem', 'utf8'), cert } });
    other = await startFakeIssuer();
    const env = { DEVICE_METADATA_ENABLED: '1', CONTROL_ORIGIN: 'https://metadata.example', CAUSALLY_ISSUER: fake.issuer, CAUSALLY_JWKS_URL: fake.issuer + '/access-keys', CAUSALLY_EVENT_JWKS_URL: fake.issuer + '/event-keys', CAUSALLY_CLIENT_IDS: 'gleanit-runtime', APP_ENV: 'production', ALLOWED_HOSTS: 'metadata.example', CORS_ORIGINS: 'https://governance.example' };
    launch = async origin => {
      const { CONTROL_ORIGIN, ...rest } = env;
      const configured = origin === undefined ? rest : { ...rest, CONTROL_ORIGIN: origin };
      let db: MetaDb, call: (path: string, init?: RequestInit) => Promise<Response>, close: () => Promise<void>, address: string;
      if (adapter === 'node') {
        const home = mkdtempSync('/tmp/opencode/gleanit-contract-');
        const service = await createNodeService({ home, env: configured, hostname: '127.0.0.1', port: 0 });
        db = service.platform.db;
        address = service.origin;
        call = (path, init = {}) => httpFetch(address + path, { ...init, headers: { host: 'metadata.example', ...Object.fromEntries(new Headers(init.headers).entries()) } });
        close = async () => { await service.close(); rmSync(home, { recursive: true, force: true }); };
      } else {
        const bundle = await build({ entryPoints: [fileURLToPath(new URL('../src/index.ts', import.meta.url))], bundle: true, format: 'esm', platform: 'neutral', conditions: ['workerd', 'worker', 'browser'], write: false });
        const mf = new Miniflare(convertV4MiniflareOptions({ modules: true, script: bundle.outputFiles![0]!.text, compatibilityDate: '2026-11-01', compatibilityFlags: ['nodejs_compat'], d1Databases: { DB: 'contract' }, durableObjects: { DEVICE_REGISTRY: { className: 'DeviceRegistry', useSQLite: true } }, bindings: configured, outboundService: request => fetch(request.url, { headers: Object.fromEntries(request.headers.entries()) }) }));
        const native = await mf.getD1Database('DB');
        db = cloudflareDb(native);
        for (const name of readdirSync(new URL('../migrations/', import.meta.url)).filter(n => n.endsWith('.sql')).sort()) {
          const sql = readFileSync(new URL('../migrations/' + name, import.meta.url), 'utf8');
          for (const statement of sql.replace(/--.*$/gm, '').split(';').map(s => s.trim()).filter(Boolean)) await db.prepare(statement).run();
        }
        address = (await mf.ready).origin;
        call = (path, init = {}) => httpFetch(address + path, { ...init, headers: { host: 'metadata.example', ...Object.fromEntries(new Headers(init.headers).entries()) } });
        close = () => mf.dispose();
      }
      return { db, call, close, address };
    };
    ({ db, call, close, address } = await launch(env.CONTROL_ORIGIN));
  }, 60_000);
  afterAll(async () => { await close?.(); await fake?.close(); await other?.close(); if (trustedRoots) setDefaultCACertificates(trustedRoots); if (issuerHome) rmSync(issuerHome, { recursive: true, force: true }); });

  const auth = async (sub = 'fixture-user', scopes?: string[]) => ({ Authorization: `Bearer ${await fake.signAccess(sub, scopes)}` });
  const authority = (origin = 'https://metadata.example') => {
    const hash = createHash('sha256').update('gleanit/control-plane/authority/v1\0');
    for (const value of [origin, fake.issuer, 'gleanit-runtime']) {
      const length = Buffer.alloc(8); length.writeBigUInt64BE(BigInt(Buffer.byteLength(value))); hash.update(length).update(value);
    }
    return hash.digest('hex');
  };
  it('requires explicit canonical CONTROL_ORIGIN without falling back to official authority', async () => {
    for (const origin of [undefined, 'https://metadata.example/path']) {
      const service = await launch(origin);
      try {
        const headers = await auth('missing-origin');
        for (const init of [{ headers }, { method: 'POST', headers, body: JSON.stringify(enrollment('missing-origin', authority('https://gleanit.plutokeating.beer'))) }]) {
          const response = await service.call('/api/agents/default', init);
          expect(response.status).toBe(500);
          expect(await response.json()).toEqual({ detail: 'server misconfigured' });
        }
        expect(await service.db.prepare('SELECT * FROM registry_anchors').first()).toBeNull();
      } finally { await service.close(); }
    }
  });
  it('distinguishes malformed enrollment from failed cryptographic proof', async () => {
    const headers = await auth('invalid-enrollment-proof');
    const request = enrollment('invalid-enrollment-proof', authority());
    const post = (body: unknown) => call('/api/agents/default', { method: 'POST', headers, body: JSON.stringify(body) });
    for (const body of [
      { ...request, signature: '00'.repeat(64) },
      { ...request, genesis: { ...request.genesis, signature: '00'.repeat(64) } },
      { ...request, genesis: { ...request.genesis, change: { ...request.genesis.change, root_signature: Array(64).fill(0) } } },
    ]) {
      const response = await post(body);
      expect(response.status).toBe(403);
      expect(await response.json()).toEqual({ detail: 'invalid enrollment proof' });
    }
    for (const body of [
      { ...request, signature: '00' },
      { ...request, genesis: { ...request.genesis, payload: 'forbidden' } },
      { ...request, genesis: { ...request.genesis, change: { ...request.genesis.change, epoch: Number.MAX_SAFE_INTEGER + 1 } } },
    ]) expect((await post(body)).status).toBe(400);
    expect(await (await call('/api/agents/default', { headers })).json()).toEqual({ state: 'absent' });
  });
  it('enrolls one default with exact retry, public pairing and account isolation', async () => {
    const headers = await auth('enrollment');
    const request = enrollment('enrollment', authority());
    const post = (path: string, body: unknown) => call(path, { method: 'POST', headers, body: JSON.stringify(body) });
    expect(await (await call('/api/agents/default', { headers })).json()).toEqual({ state: 'absent' });
    const results = await Promise.all([post('/api/agents/default', request), post('/api/agents/default', request)]);
    expect(results.map(r => r.status)).toEqual([200, 200]);
    expect(await results[0]!.json()).toMatchObject({ state: 'registered', agent_id: request.agent_id, checkpoint: { height: 1 } });
    expect((await post('/api/agents/default', { ...request, genesis: Object.fromEntries(Object.entries(request.genesis).reverse()) })).status).toBe(200);
    expect((await post('/api/agents/default', { ...request, agent_id: crypto.randomUUID() })).status).toBe(409);
    expect((await post('/api/agents/default', { ...request, payload: 'secret' })).status).toBe(400);
    expect(await (await call('/api/agents/default', { headers: await auth('unregistered') })).json()).toEqual({ state: 'absent' });
    const pairing = 'ab'.repeat(32), path = `/api/agents/${request.agent_id}/pairings/${pairing}`;
    const checkpoint = { height: 1, tip: vector.entries[0]!.parent }; // replaced with committed enrollment tip
    checkpoint.tip = bytesToHex(sha256(Uint8Array.from(Buffer.from(request.genesis.signature, 'hex'))));
    const issued_at = Date.now(), expires_at = issued_at + 600000, candidates = ['192.0.2.10:7842'];
    const device = request.device;
    const P = [device.device_id, bytesToHex(Uint8Array.from(device.ed25519_pubkey)), bytesToHex(Uint8Array.from(device.xwing_pubkey))];
    const start = { op: 'start', issued_at, expires_at, root_key_hex: request.root_key_hex, checkpoint, device, candidates,
      signature: sign(JSON.stringify(['gleanit/pair-start/v1', authority(), ownerOf('enrollment'), request.agent_id, pairing, issued_at, expires_at, request.root_key_hex, 1, checkpoint.tip, P, candidates]), 'device1') };
    for (const bad of [
      { ...start, device: { ...device, ed25519_pubkey: Array(32).fill(1) } },
      { ...start, device: { ...device, xwing_pubkey: Array(1216).fill(9) } },
      { ...start, checkpoint: { ...checkpoint, tip: '00'.repeat(32) } },
      { ...start, root_key_hex: 'ab'.repeat(32) },
      { ...start, signature: '00'.repeat(64) },
    ]) expect((await post(path, bad)).status).toBe(403);
    for (const bad of [
      { ...start, issued_at: Number.MAX_SAFE_INTEGER + 1 },
      { ...start, device: { ...device, seed: 'secret' } },
      { ...start, checkpoint: { ...checkpoint, secret: 'secret' } },
      { ...start, candidates: Array(9).fill('192.0.2.10:7842') },
      { ...start, candidates: ['https://invalid.example'] },
      { ...start, authority: authority() },
      { ...start, owner: ownerOf('enrollment') },
    ]) expect((await post(path, bad)).status).toBe(400);
    expect((await post(path, { ...start, expires_at: issued_at + 600001 })).status).toBe(409);
    expect((await post(path, { ...start, expires_at: issued_at - 1 })).status).toBe(409);
    expect((await post(path, { ...start, payload: 'x'.repeat(16384) })).status).toBe(413);
    expect((await post(path.replace(pairing, 'cd'.repeat(32)), start)).status).toBe(403); // Nonce bound in signature.
    expect((await post(path, start)).status).toBe(200);
    expect((await post(path, start)).status).toBe(200);
    expect((await post(path, { ...start, device: Object.fromEntries(Object.entries(device).reverse()) })).status).toBe(200);
    expect((await post(path, { ...start, signature: '00'.repeat(64) })).status).toBe(409);
    expect((await post(path, { ...start, payload: 'secret' })).status).toBe(400);
    expect((await call(path, { headers: await auth('unregistered') })).status).toBe(403);
    const joinDevice = { device_id: vector.entries[1]!.change.device_id, ed25519_pubkey: vector.entries[1]!.change.ed25519_pubkey, xwing_pubkey: Array(1216).fill(8) as number[] };
    const JP = [joinDevice.device_id, bytesToHex(Uint8Array.from(joinDevice.ed25519_pubkey)), bytesToHex(Uint8Array.from(joinDevice.xwing_pubkey))];
    const join = { op: 'join', start_signature: start.signature, issued_at, device: joinDevice, candidates,
      signature: sign(JSON.stringify(['gleanit/pair-join/v1', authority(), ownerOf('enrollment'), request.agent_id, pairing, start.signature, issued_at, JP, candidates]), 'device2') };
    expect((await post(path, { ...join, device })).status).toBe(403);
    expect((await post(path, { ...join, signature: '00'.repeat(64) })).status).toBe(403);
    expect((await post(path, { ...join, start_signature: '00'.repeat(64) })).status).toBe(409);
    expect((await post(path, { ...join, issued_at: expires_at })).status).toBe(409);
    expect((await post(path, { ...join, sealed: 'secret' })).status).toBe(400);
    expect((await post(path, join)).status).toBe(200);
    expect((await post(path, join)).status).toBe(200);
    expect((await post(path, { ...join, candidates: ['192.0.2.11:7842'] })).status).toBe(409);
    const response = await call(path, { headers });
    expect(await response.json()).toEqual({ start, join });
    expect((await post(path + '/approve', { secret: 'forbidden' })).status).toBe(404);
    expect((await post(path + '/complete', { secret: 'forbidden' })).status).toBe(404);
    const shortId = 'ef'.repeat(32), shortPath = path.replace(pairing, shortId);
    const short = { ...start, issued_at: Date.now(), expires_at: Date.now() + 100 };
    short.signature = sign(JSON.stringify(['gleanit/pair-start/v1', authority(), ownerOf('enrollment'), request.agent_id, shortId, short.issued_at, short.expires_at, request.root_key_hex, 1, checkpoint.tip, P, candidates]), 'device1');
    expect((await post(shortPath, short)).status).toBe(200);
    await new Promise(resolve => setTimeout(resolve, 150));
    expect((await call(shortPath, { headers })).status).not.toBe(200);
    const replacement = { ...short, issued_at: Date.now(), expires_at: Date.now() + 600000 };
    replacement.signature = sign(JSON.stringify(['gleanit/pair-start/v1', authority(), ownerOf('enrollment'), request.agent_id, shortId, replacement.issued_at, replacement.expires_at, request.root_key_hex, 1, checkpoint.tip, P, candidates]), 'device1');
    expect((await post(shortPath, replacement)).status).toBe(409); // Never recycle an expired pairing nonce.
  });
  it('rejects nested duplicate enrollment and device fields before losing hidden payload', async () => {
    const sub = 'duplicate-enrollment', headers = await auth(sub), request = enrollment(sub, authority());
    const original = JSON.stringify(request);
    for (const replacement of ['"height"', '"\\u0068eight"']) {
      const body = original.replace('"height":', `"height":{"private_seed":"synthetic-secret"},${replacement}:`);
      expect(JSON.parse(body)).toEqual(request); // Signatures remain valid after a lossy parser.
      const response = await call('/api/agents/default', { method: 'POST', headers, body });
      expect(response.status).toBe(400);
      expect(await response.json()).toEqual({ detail: 'invalid JSON' });
      expect(await (await call('/api/agents/default', { headers })).json()).toEqual({ state: 'absent' });
      expect(await db.prepare('SELECT * FROM registry_anchors WHERE sub_hash=?').bind(ownerOf(sub)).first()).toBeNull();
    }
    const body = '{"device_id":"duplicate-device","platform":{"private_seed":"synthetic-secret"},"\\u0070latform":"linux","public_key":"' + 'ab'.repeat(32) + '"}';
    expect((await call('/api/devices', { method: 'POST', headers, body })).status).toBe(400);
    expect(await (await call('/api/devices', { headers })).json()).toEqual({ devices: [] });
  });
  it('rejects signed start/join and roster duplicates without persisting their overwritten payload', async () => {
    const sub = 'duplicate-pair', headers = await auth(sub), request = enrollment(sub, authority());
    const post = (path: string, body: string) => call(path, { method: 'POST', headers, body });
    expect((await post('/api/agents/default', JSON.stringify(request))).status).toBe(200);
    const checkpoint = { height: 1, tip: bytesToHex(sha256(Buffer.from(request.genesis.signature, 'hex'))) };
    const id = 'ca'.repeat(32), path = `/api/agents/${request.agent_id}/pairings/${id}`;
    const issued_at = Date.now(), expires_at = issued_at + 600000, candidates = ['192.0.2.10:7842'];
    const device = request.device, P = [device.device_id, bytesToHex(Uint8Array.from(device.ed25519_pubkey)), bytesToHex(Uint8Array.from(device.xwing_pubkey))];
    const start = { op: 'start', issued_at, expires_at, root_key_hex: request.root_key_hex, checkpoint, device, candidates,
      signature: sign(JSON.stringify(['gleanit/pair-start/v1', authority(), ownerOf(sub), request.agent_id, id, issued_at, expires_at, request.root_key_hex, 1, checkpoint.tip, P, candidates]), 'device1') };
    const duplicateStart = JSON.stringify(start).replace('"height":', '"height":{"private_seed":"synthetic-secret"},"\\u0068eight":');
    expect(JSON.parse(duplicateStart)).toEqual(start);
    expect((await post(path, duplicateStart)).status).toBe(400);
    expect((await call(path, { headers })).status).toBe(404);
    expect((await post(path, JSON.stringify(start))).status).toBe(200);
    const join = { op: 'join', start_signature: start.signature, issued_at, device, candidates,
      signature: sign(JSON.stringify(['gleanit/pair-join/v1', authority(), ownerOf(sub), request.agent_id, id, start.signature, issued_at, P, candidates]), 'device1') };
    const duplicateJoin = JSON.stringify(join).replace('"device_id":', '"device_id":{"private_seed":"synthetic-secret"},"\\u0064evice_id":');
    expect(JSON.parse(duplicateJoin)).toEqual(join);
    expect((await post(path, duplicateJoin)).status).toBe(400);
    expect(await (await call(path, { headers })).json()).toEqual({ start, join: null });
    const duplicateRoster = JSON.stringify(request.genesis).replace('"epoch":', '"epoch":{"private_seed":"synthetic-secret"},"\\u0065poch":');
    expect((await post(`/api/agents/${request.agent_id}/roster`, duplicateRoster)).status).toBe(400);
    const roster = await (await call(`/api/agents/${request.agent_id}/roster`, { headers })).text();
    expect(JSON.parse(roster)).toMatchObject({ height: 1, entries: [request.genesis] });
    expect(roster).not.toContain('synthetic-secret');
  });
  it('Host/CORS, unknown routes, issuer/signature/client/scope fail closed', async () => {
    expect((await call('/health', { headers: { Host: 'attacker.example' } })).status).toBe(403);
    const good = await call('/health', { headers: { Origin: 'https://governance.example' } });
    expect(good.status).toBe(200);
    expect(good.headers.get('access-control-allow-origin')).toBe('https://governance.example');
    expect((await call('/health', { headers: { Origin: 'https://attacker.example' } })).headers.get('access-control-allow-origin')).toBeNull();
    // /api unknown is owned by the Worker too; Node additionally checks arbitrary paths below.
    expect((await call('/api/unknown')).status).toBe(404);
    expect((await call('/api/devices')).status).toBe(401);
    expect((await call('/api/devices', { headers: { Authorization: `Bearer ${await other.signAccess('fixture-user')}` } })).status).toBe(401);
    expect((await call('/api/devices', { headers: { Authorization: `Bearer ${await fake.signAccess('fixture-user', undefined, undefined, undefined, 'https://wrong-issuer.example')}` } })).status).toBe(401);
    const token = await fake.signAccess('fixture-user');
    const [head, payload] = token.split('.');
    expect((await call('/api/devices', { headers: { Authorization: `Bearer ${head}.${payload}.${'A'.repeat(342)}` } })).status).toBe(401);
    expect((await call('/api/devices', { headers: await auth('fixture-user', []) })).status).toBe(403);
    expect((await call('/api/devices', { headers: { Authorization: `Bearer ${await fake.signAccess('fixture-user', undefined, 'other-client')}` } })).status).toBe(401);
    for (const body of [await fake.signEvent({ iss: 'https://wrong-issuer.example' }), await fake.signEvent({ key: fake.otherEventKey }), await fake.signEvent({ typ: 'JWT' })]) {
      expect((await call('/api/auth/events', { method: 'POST', body })).status).toBe(400);
    }
    expect(await db.prepare('SELECT * FROM deleted_subs').first()).toBeNull();
  });
  it('concurrent distinct genesis has one winner; authority and scopes cannot be supplied by the caller', async () => {
    const headers = await auth('genesis-race');
    const submit = (body: unknown, authHeaders = headers) => call('/api/agents/default', { method: 'POST', body: JSON.stringify(body), headers: { ...authHeaders, Forwarded: 'host=attacker.example;proto=http', 'X-Forwarded-Host': 'attacker.example' } });
    const first = enrollment('genesis-race', authority()), second = enrollment('genesis-race', authority(), crypto.randomUUID());
    expect((await submit(enrollment('genesis-race', 'ff'.repeat(32)))).status).toBe(403);
    expect((await submit(first, await auth('genesis-race', ['gleanit.devices.read']))).status).toBe(403);
    expect((await submit(first, await auth('unrelated'))).status).toBe(403);
    const race = await Promise.all([submit(first), submit(second)]);
    expect(race.map(r => r.status).sort()).toEqual([200, 409]);
    const loser = race[0]!.ok ? second : first;
    expect(await (await submit(loser)).json()).toEqual({ detail: 'enrollment_conflict' });
    const registered = await (await call('/api/agents/default', { headers })).json() as { agent_id: string };
    expect(registered.agent_id).toBe(race[0]!.ok ? first.agent_id : second.agent_id);
    const anchors = await db.prepare('SELECT agent_id FROM registry_anchors WHERE sub_hash=?').bind(ownerOf('genesis-race')).all();
    expect(anchors.results).toEqual([{ agent_id: registered.agent_id }]);
  });
  it('streams chunked bodies with a strict limit over real HTTP', async () => {
    const headers = await auth('chunked');
    const status = await new Promise<number>((resolve, reject) => {
      const req = httpRequest(address + '/api/devices', { method: 'POST', headers: { Host: 'metadata.example', ...headers, 'Transfer-Encoding': 'chunked' } }, res => { res.resume(); res.on('end', () => resolve(res.statusCode!)); });
      req.on('error', reject);
      req.write('x'.repeat(8192)); req.write('y'.repeat(8192)); req.end('z');
    });
    expect(status).toBe(413);
  });
  it('serializes same-tip roster and lease CAS and isolates another account', async () => {
    await db.prepare('INSERT INTO registry_anchors VALUES (?,?,?)').bind(vector.sub_hash, vector.agent_id, vector.root).run();
    const headers = await auth();
    const post = (action: string, body: unknown) => call(`/api/agents/${vector.agent_id}/${action}`, { method: 'POST', headers, body: JSON.stringify(body) });
    const genesis = vector.entries[0]!;
    expect((await Promise.all([post('roster', genesis), post('roster', genesis)])).map(r => r.status).sort()).toEqual([200, 409]);
    expect((await call(`/api/agents/${vector.agent_id}/roster`, { headers: await auth('bystander') })).status).toBe(403);
    const tip = vector.entries[1]!.parent;
    const device_id = genesis.change.device_id;
    const expires_at = Date.now() + 20000;
    const signature = bytesToHex(ed25519.sign(utf8ToBytes(['gleanit/lease/v1', vector.sub_hash, vector.agent_id, device_id, tip, 0, expires_at].join(':')), seed('device1')));
    const lease = { device_id, tip, expected_witness: 0, expires_at, signature };
    expect((await Promise.all([post('lease', lease), post('lease', lease)])).map(r => r.status).sort()).toEqual([200, 409]);
  });
  it('rolls back deletion batch on failure and retries only the target account', async () => {
    for (const sub of ['contract-target', 'contract-other']) {
      await db.prepare('INSERT INTO accounts VALUES (?,?,1)').bind(await subHash(sub), 'active').run();
    }
    await db.prepare("CREATE TRIGGER contract_fail BEFORE INSERT ON deletion_receipts BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END").run();
    const body = await fake.signEvent({ sub: 'contract-target' });
    expect((await call('/api/auth/events', { method: 'POST', body })).status).toBe(503);
    expect(await db.prepare('SELECT * FROM deleted_subs').first()).toBeNull();
    // The durable registry intent fences even when the D1 batch rolls back.
    expect((await call('/api/me', { headers: await auth('contract-target') })).status).toBe(410);
    expect((await call('/api/agents/default', { headers: await auth('contract-target') })).status).toBe(410);
    await db.prepare('DROP TRIGGER contract_fail').run();
    const result = await call('/api/auth/events', { method: 'POST', body });
    expect(result.status).toBe(202);
    expect(await result.json()).toEqual({ state: 'complete' });
    expect((await call('/api/me', { headers: await auth('contract-target') })).status).toBe(410);
    expect((await call('/api/me', { headers: await auth('contract-other') })).status).toBe(200);
  });
  it('reports unavailable registry storage without losing later requests', async () => {
    const headers = await auth();
    const path = `/api/agents/${vector.agent_id}/roster`;
    await db.prepare('ALTER TABLE registry_anchors RENAME TO unavailable_anchors').run();
    try { expect((await call(path, { headers })).status).toBe(503); }
    finally { await db.prepare('ALTER TABLE unavailable_anchors RENAME TO registry_anchors').run(); }
    expect((await call(path, { headers })).status).toBe(200);
  });
  it('durable deletion alarm resumes an intent before any D1 receipt without a webhook retry', async () => {
    const sub = 'alarm-only-delete', owner = ownerOf(sub);
    await db.prepare(`CREATE TRIGGER fail_alarm_receipt BEFORE INSERT ON deletion_receipts WHEN NEW.sub_hash='${owner}' BEGIN SELECT RAISE(ABORT, 'synthetic receipt failure'); END`).run();
    expect((await call('/api/auth/events', { method: 'POST', body: await fake.signEvent({ sub }) })).status).toBe(503);
    expect(await db.prepare('SELECT state FROM deletion_receipts WHERE sub_hash=?').bind(owner).first()).toBeNull();
    const headers = await auth(sub);
    expect((await call('/api/agents/default', { headers })).status).toBe(410);
    expect((await call('/api/devices', { method: 'POST', headers, body: '{}' })).status).toBe(410);
    await db.prepare('DROP TRIGGER fail_alarm_receipt').run();
    await expect.poll(async () => (await db.prepare('SELECT state FROM deletion_receipts WHERE sub_hash=?').bind(owner).first<{ state: string }>())?.state, { timeout: 10000 }).toBe('complete');
    expect((await call('/api/agents/default', { headers })).status).toBe(410);
  });
});
