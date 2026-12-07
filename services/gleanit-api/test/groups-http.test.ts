import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { URL, fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';
import { getCACertificates, setDefaultCACertificates } from 'node:tls';
import { build } from 'esbuild';
import { Miniflare, convertV4MiniflareOptions } from 'miniflare';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { createNodeService } from '../src/node/server';
import { startFakeIssuer, type FakeIssuer } from './helpers/causally';
import { httpFetch } from './helpers/http';
import { authorityBinding } from '../src/onboarding';
import { checkSignature } from '../src/roster';
import { J, user, intent, candidate, resign, target, presence, readHeaders, id, zero, type User } from './helpers/groups';
import { tipOf } from './helpers/roster';
import type { Receipt, Authorization } from '../src/groups/contract';

describe.each(['node', 'workerd'] as const)('%s group public contract', adapter => {
  let fake: FakeIssuer, home: string, A: string, roots: string[];
  let call: (path: string, init?: RequestInit) => Promise<Response>;
  let close: () => Promise<void>, start: () => Promise<void>;
  let dump: (room: string) => Promise<Record<string, unknown>>;
  let accountDump: (owner: string) => Promise<Record<string, unknown>>;
  let fault: (room: string, key: string) => Promise<() => Promise<void>>;
  beforeAll(async () => {
    home = mkdtempSync('/tmp/opencode/gleanit-groups-');
    execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=Synthetic groups', '-addext', 'subjectAltName=IP:127.0.0.1', '-keyout', home + '/key.pem', '-out', home + '/ca.pem'], { stdio: 'ignore' });
    const cert = readFileSync(home + '/ca.pem', 'utf8');
    roots = getCACertificates('default'); setDefaultCACertificates([...roots, cert]);
    fake = await startFakeIssuer({ customKeys: true, tls: { key: readFileSync(home + '/key.pem', 'utf8'), cert } });
    const env = { DEVICE_METADATA_ENABLED: '1', CONTROL_ORIGIN: 'https://metadata.example', CAUSALLY_ISSUER: fake.issuer, CAUSALLY_JWKS_URL: fake.issuer + '/access-keys', CAUSALLY_EVENT_JWKS_URL: fake.issuer + '/event-keys', CAUSALLY_CLIENT_IDS: 'gleanit-runtime,gleanit-web', APP_ENV: 'production', ALLOWED_HOSTS: 'metadata.example' };
    A = authorityBinding(env.CONTROL_ORIGIN, fake.issuer, 'gleanit-runtime');
    if (adapter === 'node') start = async () => {
      const service = await createNodeService({ home: home + '/node', env, hostname: '127.0.0.1', port: 0 });
      call = (path, init = {}) => httpFetch(service.origin + path, { ...init, headers: { host: 'metadata.example', ...Object.fromEntries(new Headers(init.headers).entries()) } });
      close = () => service.close();
      dump = room => service.platform.runtime(`group:${A}:${room}`).exclusive(async ({ storage }) => Object.fromEntries(await storage.list()));
      accountDump = owner => service.platform.runtime(owner).exclusive(async ({ storage }) => Object.fromEntries(await storage.list()));
      fault = async (room, key) => {
        await service.platform.db.prepare(`CREATE TRIGGER groups_failure BEFORE INSERT ON node_kv WHEN NEW.owner='group:${A}:${room}' AND substr(NEW.key,1,${key.length})='${key}' BEGIN SELECT RAISE(ABORT,'synthetic storage failure'); END`).run();
        return async () => { await service.platform.db.prepare('DROP TRIGGER groups_failure').run(); };
      };
    };
    else {
      const bundle = await build({ entryPoints: [fileURLToPath(new URL('./helpers/groups-worker.ts', import.meta.url))], bundle: true, format: 'esm', platform: 'neutral', conditions: ['workerd', 'worker', 'browser'], write: false });
      let migrated = false;
      start = async () => {
        const mf = new Miniflare(convertV4MiniflareOptions({ modules: true, script: bundle.outputFiles![0]!.text, compatibilityDate: '2026-11-01', compatibilityFlags: ['nodejs_compat'], d1Databases: { DB: 'groups' }, durableObjects: { DEVICE_REGISTRY: { className: 'DeviceRegistry', useSQLite: true } }, resourcePersistencePath: home + '/worker', bindings: env, outboundService: req => fetch(req.url, { headers: Object.fromEntries(req.headers.entries()) }) }));
        if (!migrated) {
          const db = await mf.getD1Database('DB');
          for (const name of readdirSync(new URL('../migrations/', import.meta.url)).filter(n => n.endsWith('.sql')).sort()) for (const sql of readFileSync(new URL('../migrations/' + name, import.meta.url), 'utf8').replace(/--.*$/gm, '').split(';').map(s => s.trim()).filter(Boolean)) await db.prepare(sql).run();
          migrated = true;
        }
        const origin = (await mf.ready).origin;
        call = (path, init = {}) => httpFetch(origin + path, { ...init, headers: { host: 'metadata.example', ...Object.fromEntries(new Headers(init.headers).entries()) } });
        close = () => mf.dispose();
        const ns = await mf.getDurableObjectNamespace('DEVICE_REGISTRY');
        const probe = (room: string, path: string) => ns.get(ns.idFromName(`group:${A}:${room}`)).fetch('https://registry' + path);
        dump = async room => await (await probe(room, '/__groups-dump')).json() as Record<string, unknown>;
        accountDump = async owner => await (await ns.get(ns.idFromName(owner)).fetch('https://registry/__groups-dump')).json() as Record<string, unknown>;
        fault = async (room, key) => { await probe(room, '/__groups-fault?key=' + encodeURIComponent(key)); return async () => {}; };
      };
    }
    await start();
  }, 60000);
  afterAll(async () => { await close?.(); await fake?.close(); if (roots) setDefaultCACertificates(roots); if (home) rmSync(home, { recursive: true, force: true }); });
  const path = (u: User, room: string, resource: string) => `/api/agents/${u.agent}/groups/${room}/${resource}`;
  const auth = async (u: User, scopes?: string[]) => ({ Authorization: `Bearer ${await fake.signAccess(u.sub, scopes)}` });
  const post = async (u: User, room: string, resource: string, p: unknown) => call(path(u, room, resource), { method: 'POST', headers: await auth(u), body: typeof p === 'string' ? p : J(p) });
  const get = async (u: User, room: string, resource: string, query = '', device = u.device) => call(path(u, room, resource) + (query ? '?' + query : ''), { headers: { ...await auth(u), ...readHeaders(u, room, resource, query, device) } });
  async function setup(label: string, agent?: string) {
    const u = user(adapter + label, A, agent);
    const response = await call('/api/agents/default', { method: 'POST', headers: await auth(u), body: J(u.enrollment) });
    expect(response.status, await response.clone().text()).toBe(200);
    return u;
  }
  async function create(u: User, room = id()) {
    const p = intent(u, room, 'create', 0, { keypackage_digest: 'ab'.repeat(32) });
    const r = await post(u, room, 'intents', p);
    expect(r.status, await r.clone().text()).toBe(200);
    return { room, p, receipt: await r.json() };
  }
  it('creates a room with a trusted authority/room key, scopes and exact signed intent retry', async () => {
    const u = await setup('create'), { room, p, receipt } = await create(u);
    expect(await (await post(u, room, 'intents', p)).json()).toEqual(receipt);
    expect(await (await get(u, room, 'members')).json()).toMatchObject({ entries: [{ agent: u.agent, owner: u.owner, root: u.root, role: 'owner', active: true, authorization_ref: 1 }] });
    const key = await (await get(u, room, 'key')).json() as { public_key: string };
    expect(key).toEqual({ authority: A, room, algorithm: 'Ed25519', public_key: expect.stringMatching(/^[0-9a-f]{64}$/) });
    expect((await call(path(u, room, 'key'))).status).toBe(401);
    expect((await call(path(u, room, 'key'), { headers: await auth(u) })).status).toBe(400);
    expect((await call(path(u, room, 'key'), { headers: { ...await auth(u, ['gleanit.devices.write']), ...readHeaders(u, room, 'key') } })).status).toBe(403);
    expect((await call(path(u, room, 'intents'), { method: 'POST', headers: await auth(u, ['gleanit.devices.read']), body: J(p) })).status).toBe(403);
  });
  async function admit(owner: User, guest: User, room: string, role = 'member', ref = 1) {
    const inv = intent(owner, room, 'invite', ref, { target: target(guest), role, expires_at: Date.now() + 600000 });
    const issued = await post(owner, room, 'intents', inv);
    expect(issued.status, await issued.clone().text()).toBe(200);
    const queued = await post(owner, room, 'candidates', candidate(owner, room, ref, inv.operation_id));
    expect(queued.status, await queued.clone().text()).toBe(200);
    const receipt = await queued.json() as Receipt;
    const activation = intent(guest, room, 'activate', 0, { invite_id: inv.operation_id, admission_seq: receipt.seq });
    const activated = await post(guest, room, 'intents', activation);
    expect(activated.status, await activated.clone().text()).toBe(200);
    return { inv, activation, ref: (await activated.json() as Authorization).version };
  }
  it('orders same-epoch candidates, exact retries, missing originals and continuous bounded pages', async () => {
    const u = await setup('candidates'), { room } = await create(u);
    const p = candidate(u, room), q = candidate(u, room);
    const responses = await Promise.all([post(u, room, 'candidates', p), post(u, room, 'candidates', q)]);
    expect(responses.map(r => r.status)).toEqual([200, 200]);
    const receipts = await Promise.all(responses.map(r => r.json() as Promise<Receipt>));
    receipts.sort((a, b) => a.seq - b.seq);
    expect(receipts.map(r => r.seq)).toEqual([1, 2]); expect(receipts[1]!.previous_head).toBe(receipts[0]!.head);
    const first = receipts.find(r => r.candidate.operation_id === p.operation_id)!;
    expect(await (await post(u, room, 'candidates', Object.fromEntries(Object.entries(p).reverse()))).json()).toEqual(first);
    expect((await post(u, room, 'candidates', resign(u, { ...p, original_digest: 'ef'.repeat(32) }))).status).toBe(409);
    expect((await post(u, room, 'candidates', resign(u, { ...candidate(u, room), observed_log_head: { seq: 1, head: zero } }))).status).toBe(409);
    expect((await get(u, room, 'candidates', `device=${u.device.id}&operation_id=${id()}`)).status).toBe(404);
    expect(await (await get(u, room, 'candidates', `device=${u.device.id}&operation_id=${p.operation_id}`)).json()).toEqual(first);
    const key = await (await get(u, room, 'key')).json() as { public_key: string };
    const message = (A2 = A, room2 = room, digest = first.candidate_digest) => new TextEncoder().encode(J(['gleanit/group-receipt/v1', A2, room2, digest, first.seq, first.previous_head, first.head]));
    expect(checkSignature(first.signature, message(), key.public_key)).toBe(true);
    for (const m of [message('ff'.repeat(32)), message(A, id()), message(A, room, zero)]) expect(checkSignature(first.signature, m, key.public_key)).toBe(false);
    for (let i = 0; i < 65; i++) expect((await post(u, room, 'candidates', candidate(u, room))).status).toBe(200);
    const page = await (await get(u, room, 'candidates', 'after=0')).json() as { entries: Receipt[]; next: number };
    const tail = await (await get(u, room, 'candidates', 'after=' + page.next)).json() as { entries: Receipt[]; next: number };
    expect(page.entries).toHaveLength(64); expect(tail.entries).toHaveLength(3);
    const all = [...page.entries, ...tail.entries];
    expect(all.map(r => r.seq)).toEqual(Array.from({ length: 67 }, (_, i) => i + 1));
    all.forEach((r, i) => expect(r.previous_head).toBe(i ? all[i - 1]!.head : zero));
    expect(J(all)).not.toMatch(/ACCEPTED|REJECTED|SUPERSEDED|Welcome|ciphertext/);
  });
  it('limits invitations and binds cross-account owner/root/device before activation', async () => {
    const owner = await setup('invite-owner'), guest = await setup('invite-guest'), outsider = await setup('outsider'), impostor = await setup('impostor', guest.agent);
    const { room } = await create(owner);
    const inv = intent(owner, room, 'invite', 1, { target: target(guest), role: 'member', expires_at: Date.now() + 600000 });
    expect((await post(owner, room, 'intents', inv)).status).toBe(200);
    for (const resource of ['members', 'intents', 'candidates', 'key']) expect((await get(guest, room, resource)).status).toBe(403);
    const limited = await get(guest, room, 'invitations/' + inv.operation_id);
    expect(limited.status).toBe(200); expect(await limited.json()).toMatchObject({ invitation: { intent: inv }, entries: [] });
    expect((await get(outsider, room, 'invitations/' + inv.operation_id)).status).toBe(403);
    expect((await get(impostor, room, 'invitations/' + inv.operation_id)).status).toBe(403);
    expect((await post(guest, room, 'intents', intent(guest, room, 'activate', 0, { invite_id: inv.operation_id, admission_seq: 1 }))).status).toBe(409);
    const admission = await post(owner, room, 'candidates', candidate(owner, room, 1, inv.operation_id));
    expect(admission.status).toBe(200);
    const activate = intent(guest, room, 'activate', 0, { invite_id: inv.operation_id, admission_seq: 1 });
    expect((await post(impostor, room, 'intents', intent(impostor, room, 'activate', 0, { invite_id: inv.operation_id, admission_seq: 1 }))).status).toBe(403);
    const active = await post(guest, room, 'intents', activate); expect(active.status).toBe(200);
    const ref = (await active.json() as Authorization).version;
    expect((await post(guest, room, 'candidates', candidate(guest, room, ref))).status).toBe(200);
    expect((await get(guest, room, 'candidates', 'after=0')).status).toBe(403); // No pre-join history.
    expect(await (await get(guest, room, 'candidates', 'after=1')).json()).toMatchObject({ entries: [{ seq: 2 }], authorization_ref: ref });
    expect((await post(impostor, room, 'candidates', candidate(impostor, room, ref))).status).toBe(403);
    expect((await post(owner, room, 'intents', intent(owner, room, 'invite', 1, { target: target(impostor), role: 'member', expires_at: Date.now() + 10000 }))).status).toBe(403);
  });
  it('enforces management roles, self-leave, all-leaf revocation and old invitation fencing', async () => {
    const owner = await setup('roles-owner'), member = await setup('roles-member'), steward = await setup('roles-steward'), pending = await setup('roles-pending');
    const { room } = await create(owner);
    const m = await admit(owner, member, room), s = await admit(owner, steward, room, 'steward');
    for (const [action, args] of [
      ['invite', { target: target(pending), role: 'member', expires_at: Date.now() + 10000 }],
      ['remove_agent', { target_agent: steward.agent }], ['remove_agent', { target_agent: owner.agent }],
      ['revoke_steward', { target_agent: steward.agent }], ['cancel_invite', { invite_id: m.inv.operation_id }],
    ] as const) expect((await post(member, room, 'intents', intent(member, room, action, m.ref, args))).status).toBe(403);
    expect((await post(owner, room, 'intents', intent(owner, room, 'invite', 1, { target: target(pending), role: 'owner', expires_at: Date.now() + 10000 }))).status).toBe(400);
    expect((await post(steward, room, 'intents', intent(steward, room, 'remove_agent', s.ref, { target_agent: owner.agent }))).status).toBe(403);
    const invitation = intent(steward, room, 'invite', s.ref, { target: target(pending), role: 'member', expires_at: Date.now() + 10000 });
    expect((await post(steward, room, 'intents', invitation)).status).toBe(200);
    expect((await post(owner, room, 'intents', intent(owner, room, 'revoke_steward', 1, { target_agent: steward.agent }))).status).toBe(200);
    expect((await get(pending, room, 'invitations/' + invitation.operation_id)).status).toBe(409);
    expect((await post(steward, room, 'intents', invitation)).status).not.toBe(200);
    expect((await post(steward, room, 'candidates', candidate(steward, room, s.ref))).status).toBe(403);
    expect((await post(member, room, 'intents', intent(member, room, 'leave', m.ref))).status).toBe(200);
    expect((await post(member, room, 'intents', m.activation)).status).not.toBe(200);
    expect((await get(member, room, 'members')).status).toBe(403);
    expect((await post(owner, room, 'intents', intent(owner, room, 'leave', 1))).status).toBe(200);
    expect((await post(owner, room, 'candidates', candidate(owner, room))).status).not.toBe(200);
    expect((await post(owner, room, 'intents', intent(owner, room, 'create', 0, { keypackage_digest: zero }))).status).toBe(409);
  });
  it('authorizes a second same-Agent device and revokes only its leaf with roster evidence', async () => {
    const owner = await setup('devices'), guest = await setup('devices-guest'), { room } = await create(owner);
    const m = await admit(owner, guest, room);
    const add = guest.roster(guest.second, 2, tipOf(guest.enrollment.genesis));
    expect((await call(`/api/agents/${guest.agent}/roster`, { method: 'POST', headers: await auth(guest), body: J(add) })).status).toBe(200);
    expect((await post(guest, room, 'candidates', candidate(guest, room, m.ref, null, guest.second))).status).toBe(403);
    expect((await post(guest, room, 'intents', intent(guest, room, 'add_device', m.ref, { keypackage_digest: zero }, guest.second))).status).toBe(200);
    expect((await post(guest, room, 'candidates', candidate(guest, room, m.ref, null, guest.second))).status).toBe(200);
    expect((await post(guest, room, 'intents', intent(guest, room, 'revoke_device', m.ref, { target_device: guest.second.id }))).status).toBe(403);
    const revoke = guest.roster(guest.second, 3, tipOf(add), true);
    expect((await call(`/api/agents/${guest.agent}/roster`, { method: 'POST', headers: await auth(guest), body: J(revoke) })).status).toBe(200);
    expect((await post(guest, room, 'intents', intent(guest, room, 'revoke_device', m.ref, { target_device: guest.second.id }))).status).toBe(200);
    expect((await post(guest, room, 'candidates', candidate(guest, room, m.ref, null, guest.second))).status).toBe(403);
    expect((await post(guest, room, 'candidates', candidate(guest, room, m.ref))).status).toBe(200);
    expect((await post(owner, room, 'intents', intent(owner, room, 'remove_agent', 1, { target_agent: guest.agent }))).status).toBe(200);
    expect((await post(guest, room, 'candidates', candidate(guest, room, m.ref))).status).toBe(403);
  });
  it('rejects payload canaries, unknown nested fields, duplicate keys and forged addressing', async () => {
    const u = await setup('canary'), { room } = await create(u), p = candidate(u, room);
    const log = vi.spyOn(console, 'error');
    try {
      const bodies = [
        J({ ...p, payload: 'synthetic-secret' }), J({ ...p, Welcome: 'synthetic-secret' }), J({ ...p, mentions: ['synthetic-secret'] }),
        J({ ...p, observed_log_head: { ...p.observed_log_head, content: 'synthetic-secret' } }),
        J({ ...p, authorization_ref: { ...p.authorization_ref, body: 'synthetic-secret' } }),
        J(p).replace('"seq":', '"seq":{"payload":"synthetic-secret"},"\\u0073eq":'),
        J(p).replace('"intent_id":null', '"intent_id":{"é":0,"é":"synthetic-secret"}'),
      ];
      for (const body of bodies) { const r = await post(u, room, 'candidates', body); expect(r.status).toBe(400); expect(await r.text()).not.toContain('synthetic-secret'); }
      expect((await post(u, room, 'candidates', ' '.repeat(4097))).status).toBe(413);
      for (const query of ['owner=synthetic-secret', 'after=0&after=1', 'authority=' + A, 'after=01', 'device=' + u.device.id]) expect((await get(u, room, 'candidates', query)).status).toBe(400);
      expect((await post({ ...u, A: zero }, room, 'candidates', candidate({ ...u, A: zero }, room))).status).toBe(403);
      expect((await post(u, room, 'candidates', { ...p, room: id() })).status).toBe(403);
      expect(await (await get(u, room, 'candidates')).json()).toMatchObject({ entries: [], head: { seq: 0 } });
      expect(J(log.mock.calls)).not.toContain('synthetic-secret');
      const raw = await dump(room);
      expect(J(raw)).not.toContain('synthetic-secret');
      expect(J(await accountDump(u.owner))).not.toContain('synthetic-secret');
      expect(Object.keys(raw)).not.toContain('candidate:' + '1'.padStart(16, '0'));
      const response = await get(u, room, 'key');
      expect(await response.text()).not.toContain((raw['signing-key'] as { seed: string }).seed);
    } finally { log.mockRestore(); }
  });
  it('persists the same key, authorization and exact lost candidate receipt across restart', async () => {
    const u = await setup('restart'), { room } = await create(u), p = candidate(u, room);
    const key = await (await get(u, room, 'key')).json();
    const result = await post(u, room, 'candidates', p); expect(result.status).toBe(200);
    const before = await result.clone().json(); await result.body?.cancel();
    await close(); await start();
    expect(await (await get(u, room, 'key')).json()).toEqual(key);
    expect(await (await post(u, room, 'candidates', p)).json()).toEqual(before);
    expect(await (await get(u, room, 'candidates', `device=${u.device.id}&operation_id=${p.operation_id}`)).json()).toEqual(before);
  }, 60000);
  it('orders deletion and same-account append without deadlock and fences all later group access', async () => {
    const u = await setup('deletion'), { room } = await create(u), p = candidate(u, room);
    const event = await fake.signEvent({ sub: u.sub });
    const [append, deletion] = await Promise.all([post(u, room, 'candidates', p), call('/api/auth/events', { method: 'POST', body: event })]);
    expect([200, 410]).toContain(append.status); expect(deletion.status).toBe(202);
    expect((await post(u, room, 'candidates', candidate(u, room))).status).toBe(410);
    expect((await get(u, room, 'members')).status).toBe(410);
  });
  it('atomically rolls back key creation, authorization and mid-append writes without half receipts', async () => {
    const u = await setup('rollback'), room = id(), initial = intent(u, room, 'create', 0, { keypackage_digest: zero });
    let disarm = await fault(room, 'member:');
    expect((await post(u, room, 'intents', initial)).status).toBe(503); await disarm();
    expect(await dump(room)).toEqual({});
    expect((await post(u, room, 'intents', initial)).status).toBe(200);
    const before = await dump(room), p = candidate(u, room);
    disarm = await fault(room, 'candidate:');
    expect((await post(u, room, 'candidates', p)).status).toBe(503); await disarm();
    expect(await dump(room)).toEqual(before);
    expect((await get(u, room, 'candidates', `device=${u.device.id}&operation_id=${p.operation_id}`)).status).toBe(404);
    const accepted = await post(u, room, 'candidates', p); expect(accepted.status).toBe(200);
    expect(await accepted.json()).toMatchObject({ seq: 1, previous_head: zero });
    const guest = await setup('rollback-guest'), inv = intent(u, room, 'invite', 1, { target: target(guest), role: 'member', expires_at: Date.now() + 10000 });
    const beforeInvite = await dump(room);
    disarm = await fault(room, 'intent:');
    expect((await post(u, room, 'intents', inv)).status).toBe(503); await disarm();
    expect(await dump(room)).toEqual(beforeInvite);
    expect((await get(guest, room, 'invitations/' + inv.operation_id)).status).toBe(404);
    expect((await post(u, room, 'intents', inv)).status).toBe(200);
  });
  it('cancels and expires finite invitations and does not reuse an old target authorization', async () => {
    const u = await setup('cancel'), guest = await setup('cancel-guest'), { room } = await create(u);
    const inv = intent(u, room, 'invite', 1, { target: target(guest), role: 'member', expires_at: Date.now() + 10000 });
    expect((await post(u, room, 'intents', inv)).status).toBe(200);
    const p = candidate(u, room, 1, inv.operation_id);
    expect((await post(u, room, 'candidates', p)).status).toBe(200);
    expect((await post(u, room, 'intents', intent(u, room, 'cancel_invite', 1, { invite_id: inv.operation_id }))).status).toBe(200);
    expect((await post(u, room, 'intents', inv)).status).toBe(409);
    expect((await post(guest, room, 'intents', intent(guest, room, 'activate', 0, { invite_id: inv.operation_id, admission_seq: 1 }))).status).toBe(409);
    expect((await post(u, room, 'candidates', candidate(u, room, 1, inv.operation_id))).status).toBe(409);
    const stale = intent(u, room, 'invite', 1, { target: target(guest), role: 'member', expires_at: Date.now() - 1 });
    expect((await post(u, room, 'intents', stale)).status).toBe(409);
    const later = intent(u, room, 'invite', 1, { target: target(guest), role: 'member', expires_at: Date.now() + 10000 });
    expect((await post(u, room, 'intents', later)).status).toBe(200);
    expect((await post(u, room, 'intents', intent(u, room, 'remove_agent', 1, { target_agent: guest.agent }))).status).toBe(200);
    expect((await get(guest, room, 'invitations/' + later.operation_id)).status).toBe(409);
  });
  it('rejoins without acquiring the absence interval and removes all active devices at once', async () => {
    const u = await setup('interval'), guest = await setup('interval-guest'), { room } = await create(u);
    const first = await admit(u, guest, room);
    expect((await post(guest, room, 'candidates', candidate(guest, room, first.ref))).status).toBe(200); // seq2
    const add = guest.roster(guest.second, 2, tipOf(guest.enrollment.genesis));
    expect((await call(`/api/agents/${guest.agent}/roster`, { method: 'POST', headers: await auth(guest), body: J(add) })).status).toBe(200);
    expect((await post(guest, room, 'intents', intent(guest, room, 'add_device', first.ref, { keypackage_digest: zero }, guest.second))).status).toBe(200);
    expect((await post(u, room, 'intents', intent(u, room, 'remove_agent', 1, { target_agent: guest.agent }))).status).toBe(200);
    for (const d of [guest.device, guest.second]) expect((await post(guest, room, 'candidates', candidate(guest, room, first.ref, null, d))).status).toBe(403);
    const absent = candidate(u, room); expect((await post(u, room, 'candidates', absent)).status).toBe(200); // seq3
    const second = await admit(u, guest, room); // admission seq4
    expect((await post(guest, room, 'candidates', candidate(guest, room, second.ref))).status).toBe(200); // seq5
    expect(await (await get(guest, room, 'candidates', `after=1&authorization_ref=${first.ref}`)).json()).toMatchObject({ entries: [{ seq: 2 }], through: 2 });
    expect((await get(guest, room, 'candidates', `after=3&authorization_ref=${first.ref}`)).status).toBe(403);
    expect((await get(guest, room, 'candidates', `device=${u.device.id}&operation_id=${absent.operation_id}`)).status).toBe(403);
    expect(await (await get(guest, room, 'candidates')).json()).toMatchObject({ entries: [{ seq: 5 }], authorization_ref: second.ref });
    expect((await post(guest, room, 'candidates', candidate(guest, room, second.ref, null, guest.second))).status).toBe(403);
  });
  it('linearizes roster revoke against the revoked device append, preserving the other leaf', async () => {
    const u = await setup('revoke-race'), { room } = await create(u);
    const add = u.roster(u.second, 2, tipOf(u.enrollment.genesis));
    expect((await call(`/api/agents/${u.agent}/roster`, { method: 'POST', headers: await auth(u), body: J(add) })).status).toBe(200);
    expect((await post(u, room, 'intents', intent(u, room, 'add_device', 1, { keypackage_digest: zero }, u.second))).status).toBe(200);
    const revoke = u.roster(u.second, 3, tipOf(add), true);
    const [append, revoked] = await Promise.all([post(u, room, 'candidates', candidate(u, room, 1, null, u.second)), call(`/api/agents/${u.agent}/roster`, { method: 'POST', headers: await auth(u), body: J(revoke) })]);
    expect([200, 403]).toContain(append.status); expect(revoked.status).toBe(200);
    expect((await post(u, room, 'candidates', candidate(u, room, 1, null, u.second))).status).toBe(403);
    expect((await post(u, room, 'candidates', candidate(u, room))).status).toBe(200);
  });
  it('returns an exact self-leave retry without reauthorizing a closed room', async () => {
    const u = await setup('leave-retry'), { room } = await create(u);
    const leave = intent(u, room, 'leave');
    const first = await post(u, room, 'intents', leave); expect(first.status).toBe(200);
    const receipt = await first.json();
    const retry = await post(u, room, 'intents', leave);
    expect(retry.status).toBe(200); expect(await retry.json()).toEqual(receipt);
    expect((await get(u, room, 'members')).status).toBe(403);
    expect((await post(u, room, 'candidates', candidate(u, room))).status).toBe(403);
    expect(await dump(room)).toMatchObject({ state: { closed: true, version: 2, count: 0 } });
  });
  it('rejects nested invitation payload, wrong root and wrong read scope without leaking authorization', async () => {
    const u = await setup('target-root'), guest = await setup('target-root-guest'), { room } = await create(u);
    const inv = intent(u, room, 'invite', 1, { target: target(guest), role: 'member', expires_at: Date.now() + 10000 });
    for (const body of [
      J(inv).replace('"root":', '"root":{"Welcome":"synthetic-secret"},"\\u0072oot":'),
      J({ ...inv, target: { ...target(guest), KeyPackage: 'synthetic-secret' } }),
      J({ ...inv, ciphertext: 'synthetic-secret' }),
    ]) { const r = await post(u, room, 'intents', body); expect(r.status).toBe(400); expect(await r.text()).not.toContain('synthetic-secret'); }
    expect((await get(guest, room, 'invitations/' + inv.operation_id)).status).toBe(404);
    const wrong = intent(u, room, 'invite', 1, { target: { ...target(guest), root: zero }, role: 'member', expires_at: Date.now() + 10000 });
    expect((await post(u, room, 'intents', wrong)).status).toBe(200); // Claimed target is only a finite offer, not an identity grant.
    expect((await post(u, room, 'candidates', candidate(u, room, 1, wrong.operation_id))).status).toBe(200);
    expect((await post(guest, room, 'intents', intent(guest, room, 'activate', 0, { invite_id: wrong.operation_id, admission_seq: 1 }))).status).toBe(403);
    const headers = { ...await auth(u), ...readHeaders(u, room, 'members') };
    expect((await call(path(u, room, 'candidates'), { headers })).status).toBe(403);
    const alternateClient = { Authorization: `Bearer ${await fake.signAccess(u.sub, undefined, 'gleanit-web')}`, ...readHeaders(u, room, 'members') };
    expect((await call(path(u, room, 'members'), { headers: alternateClient })).status).toBe(403);
    expect(J(await dump(room))).not.toContain('synthetic-secret');
  });
  it('starts the new history interval after the acknowledged admission, not a later HTTP activation', async () => {
    const u = await setup('delayed-activation'), guest = await setup('delayed-guest'), { room } = await create(u);
    const inv = intent(u, room, 'invite', 1, { target: target(guest), role: 'member', expires_at: Date.now() + 10000 });
    expect((await post(u, room, 'intents', inv)).status).toBe(200);
    expect((await post(u, room, 'candidates', candidate(u, room, 1, inv.operation_id))).status).toBe(200); // Admission seq1.
    expect((await post(u, room, 'candidates', candidate(u, room))).status).toBe(200); // May contain required next-epoch material.
    expect((await get(guest, room, 'candidates', 'after=1')).status).toBe(403);
    expect((await post(guest, room, 'intents', intent(guest, room, 'activate', 0, { invite_id: inv.operation_id, admission_seq: 1 }))).status).toBe(200);
    const history = await get(guest, room, 'candidates', 'after=1');
    expect(history.status).toBe(200); expect(await history.json()).toMatchObject({ entries: [{ seq: 2 }] });
    expect((await get(guest, room, 'candidates', 'after=0')).status).toBe(403);
  });
  it('shares signed direct addresses only among active member devices', async () => {
    const u = await setup('presence'), guest = await setup('presence-guest'), { room } = await create(u);
    const ownerPresence = presence(u, room, ['203.0.113.5:5000']);
    const pres = await post(u, room, 'presence', ownerPresence);
    expect(pres.status, await pres.clone().text()).toBe(200);
    expect(await (await get(u, room, 'presence')).json()).toEqual({ entries: [ownerPresence], next: null });
    expect((await post(u, room, 'presence', presence(u, room, ['0.0.0.0:5000']))).status).toBe(400);
    expect((await post(u, room, 'presence', presence(u, room, ['203.0.113.5:5000', '203.0.113.5:5000']))).status).toBe(400);
    expect((await post(guest, room, 'presence', presence(guest, room, ['203.0.113.6:6000']))).status).toBe(403);
    expect((await get(guest, room, 'presence')).status).toBe(403);
    await admit(u, guest, room);
    const guestPresence = presence(guest, room, ['203.0.113.6:6000']);
    expect((await post(guest, room, 'presence', guestPresence)).status).toBe(200);
    const entries = (await (await get(u, room, 'presence')).json() as { entries: { agent: string; device: string; candidates: string[] }[] }).entries;
    expect(entries.map(e => [e.agent, e.candidates])).toEqual(expect.arrayContaining([[u.agent, ['203.0.113.5:5000']], [guest.agent, ['203.0.113.6:6000']]]));
    // Removed members stop being advertised; no presence payload is retained on the service.
    expect((await post(u, room, 'intents', intent(u, room, 'remove_agent', 1, { target_agent: guest.agent }))).status).toBe(200);
    const after = (await (await get(u, room, 'presence')).json() as { entries: { device: string }[] }).entries;
    expect(after.map(e => e.device)).not.toContain(guest.device.id);
  });
});
