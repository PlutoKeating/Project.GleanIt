import { mkdtempSync, rmSync } from 'node:fs';
import { afterEach, expect, it } from 'vitest';
import { createNodeService, nodeConfig } from '../src/node/server';
import { recordDeletion } from '../src/db';
import { subHash } from '../src/causally';
import { httpFetch } from './helpers/http';

const services: Awaited<ReturnType<typeof createNodeService>>[] = [];
const homes: string[] = [];
const env = { CONTROL_ORIGIN: 'https://metadata.example', CAUSALLY_ISSUER: 'https://issuer.example', CAUSALLY_CLIENT_IDS: 'synthetic', ALLOWED_HOSTS: 'metadata.example', CORS_ORIGINS: 'https://governance.example', APP_ENV: 'production', DEVICE_METADATA_ENABLED: '1' };
const start = async (home = mkdtempSync('/tmp/opencode/gleanit-server-')) => {
  if (!homes.includes(home)) homes.push(home);
  const service = await createNodeService({ home, env, hostname: '127.0.0.1', port: 0 });
  services.push(service);
  return service;
};
afterEach(async () => {
  for (const service of services.splice(0)) await service.close();
  for (const home of homes.splice(0)) rmSync(home, { recursive: true, force: true });
});

it('requires explicit production identity and host configuration', () => {
  expect(() => nodeConfig({})).toThrow(/GLEANIT_HOME/);
  expect(() => nodeConfig({ GLEANIT_HOME: '/synthetic' })).toThrow(/CAUSALLY_ISSUER/);
  const config = nodeConfig({ GLEANIT_HOME: '/synthetic', ...env, CAUSALLY_JWKS_URL: 'https://keys.example/access', CAUSALLY_EVENT_JWKS_URL: 'https://keys.example/events' });
  expect(config.env.APP_ENV).toBe('production');
  expect(config.env.CONTROL_ORIGIN).toBe('https://metadata.example');
  expect(() => nodeConfig({ GLEANIT_HOME: '/synthetic', ...env, CONTROL_ORIGIN: undefined })).toThrow(/CONTROL_ORIGIN/);
  for (const CONTROL_ORIGIN of ['https://metadata.example/path', 'https://metadata.example?x=1', 'http://metadata.example', 'https://METADATA.example', 'https://metadata.example:443']) expect(() => nodeConfig({ GLEANIT_HOME: '/synthetic', ...env, CONTROL_ORIGIN })).toThrow(/CONTROL_ORIGIN/);
  expect(config.env).toMatchObject({ CAUSALLY_JWKS_URL: 'https://keys.example/access', CAUSALLY_EVENT_JWKS_URL: 'https://keys.example/events' });
  expect(() => nodeConfig({ GLEANIT_HOME: '/synthetic', ...env, APP_ENV: 'development', LISTEN_HOST: '0.0.0.0' })).toThrow(/loopback/);
});

it('passes the configured STUN list through to the application', () => {
  expect(nodeConfig({ GLEANIT_HOME: '/synthetic', ...env }).env.STUN_SERVERS).toBeUndefined();
  expect(nodeConfig({ GLEANIT_HOME: '/synthetic', ...env, STUN_SERVERS: 'stun.example.test:3478' }).env.STUN_SERVERS).toBe('stun.example.test:3478');
});

it('never forwards unknown non-API paths to Pages, itself or the official service', async () => {
  const service = await start();
  const response = await httpFetch(service.origin + '/unknown', { headers: { Host: 'metadata.example' } });
  expect(response.status).toBe(404);
  expect(await response.json()).toEqual({ detail: 'not found' });
});

it.each(['purge', 'complete'] as const)('retries a pending %s failure on startup; other owners survive', async stage => {
  const service = await start();
  const { platform } = service;
  const owner = await subHash('pending-user');
  const other = await subHash('other-user');
  for (const hash of [owner, other]) await platform.runtime(hash).exclusive(async ({ storage }) => { await storage.put('metadata', true); await storage.setAlarm(Date.now() + 60_000); });
  const trigger = stage === 'purge'
    ? "CREATE TRIGGER fail_stage BEFORE DELETE ON node_kv BEGIN SELECT RAISE(ABORT, 'purge failed'); END"
    : "CREATE TRIGGER fail_stage BEFORE UPDATE ON deletion_receipts WHEN NEW.state='complete' BEGIN SELECT RAISE(ABORT, 'complete failed'); END";
  await platform.db.prepare(trigger).run();
  await expect(recordDeletion('pending-user', platform.registry)).rejects.toThrow();
  expect(await platform.db.prepare('SELECT state FROM deletion_receipts WHERE sub_hash=?').bind(owner).first()).toEqual({ state: 'pending' });
   expect((await platform.db.prepare("SELECT * FROM node_kv WHERE key<>'delete-intent'").all()).results).toHaveLength(stage === 'purge' ? 2 : 1);
   expect(await platform.db.prepare("SELECT owner FROM node_kv WHERE key='delete-intent'").first()).toEqual({ owner });
   expect((await platform.db.prepare('SELECT * FROM node_alarms').all()).results).toHaveLength(2);
  await service.close();
  // Failed startup retry remains pending and fenced; the process still serves 410 for this owner.
  const again = await start(platform.home);
  expect(await again.platform.db.prepare('SELECT state FROM deletion_receipts WHERE sub_hash=?').bind(owner).first()).toEqual({ state: 'pending' });
  await again.platform.db.prepare('DROP TRIGGER fail_stage').run();
  await again.close();
  const recovered = await start(platform.home);
  expect(await recovered.platform.db.prepare('SELECT state FROM deletion_receipts WHERE sub_hash=?').bind(owner).first()).toEqual({ state: 'complete' });
  expect((await recovered.platform.db.prepare('SELECT owner FROM node_kv').all()).results).toEqual([{ owner: other }]);
  expect((await recovered.platform.db.prepare('SELECT owner FROM node_alarms').all()).results).toEqual([{ owner: other }]);
});
it('reopens a durable intent with no D1 receipt and recovers from its alarm', async () => {
  const service = await start();
  const owner = await subHash('intent-only');
  await service.platform.db.prepare("CREATE TRIGGER fail_intent_receipt BEFORE INSERT ON deletion_receipts BEGIN SELECT RAISE(ABORT, 'synthetic outage'); END").run();
  await expect(recordDeletion('intent-only', service.platform.registry)).rejects.toThrow();
  expect(await service.platform.db.prepare('SELECT * FROM deletion_receipts').first()).toBeNull();
  await service.close();
  const reopened = await start(service.platform.home);
  expect((await reopened.platform.registry.fetch(owner, new Request(`https://registry/${owner}/status`))).status).toBe(410);
  await reopened.platform.db.prepare('DROP TRIGGER fail_intent_receipt').run();
  await expect.poll(async () => (await reopened.platform.db.prepare('SELECT state FROM deletion_receipts WHERE sub_hash=?').bind(owner).first<{ state: string }>())?.state, { timeout: 5000 }).toBe('complete');
  expect((await reopened.platform.db.prepare('SELECT * FROM node_kv').all()).results).toEqual([]);
  expect((await reopened.platform.db.prepare('SELECT * FROM node_alarms').all()).results).toEqual([]);
});
