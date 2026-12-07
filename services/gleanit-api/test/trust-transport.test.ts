import { mkdtempSync, rmSync } from 'node:fs';
import { fileURLToPath, URL } from 'node:url';
import { build } from 'esbuild';
import { Miniflare, convertV4MiniflareOptions } from 'miniflare';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { createNodeService, nodeConfig } from '../src/node/server';
import { verifyAccessToken, verifyDeletionEvent } from '../src/causally';
import { startFakeIssuer, type FakeIssuer } from './helpers/causally';
import { httpFetch } from './helpers/http';

const issuer = 'https://transport-issuer.example';
let fake: FakeIssuer;
let script: string;
beforeAll(async () => {
  fake = await startFakeIssuer();
  const bundle = await build({ entryPoints: [fileURLToPath(new URL('../src/index.ts', import.meta.url))], bundle: true, format: 'esm', platform: 'neutral', conditions: ['workerd', 'worker', 'browser'], write: false });
  script = bundle.outputFiles![0]!.text;
});
afterAll(async () => { await fake.close(); });

it.each(['CAUSALLY_JWKS_URL', 'CAUSALLY_EVENT_JWKS_URL'])('Node production configuration rejects public HTTP %s', name => {
  expect(() => nodeConfig({ GLEANIT_HOME: '/synthetic', CONTROL_ORIGIN: 'https://metadata.example', CAUSALLY_ISSUER: issuer, CAUSALLY_CLIENT_IDS: 'gleanit-runtime', ALLOWED_HOSTS: 'metadata.example', CORS_ORIGINS: 'https://governance.example', [name]: 'http://keys.example/keys' })).toThrow(/HTTPS/);
});

it('explicit development loopback authentication still verifies signatures; cached trust never crosses into production', async () => {
  const options = { issuer: fake.issuer, clientIds: ['gleanit-runtime'], appEnv: 'development' };
  const token = await fake.signAccess('synthetic-development');
  expect((await verifyAccessToken(token, options)).sub).toBe('synthetic-development');
  const event = await fake.signEvent({ sub: 'synthetic-development' });
  expect((await verifyDeletionEvent(event, options)).sub).toBe('synthetic-development');
  for (const appEnv of [undefined, 'production', 'staging']) {
    await expect(verifyAccessToken(token, { ...options, appEnv })).rejects.toThrow(/HTTPS/);
    await expect(verifyDeletionEvent(event, { ...options, appEnv })).rejects.toThrow(/HTTPS/);
  }
});
it('does not collapse exact issuer identities with and without a trailing slash', async () => {
  const options = { issuer: fake.issuer, clientIds: ['gleanit-runtime'], appEnv: 'development' };
  const token = await fake.signAccess('exact-issuer', undefined, undefined, undefined, fake.issuer + '/');
  await expect(verifyAccessToken(token, { ...options, jwksUri: fake.issuer + '/.well-known/jwks.json' })).rejects.toThrow();
  await expect(verifyDeletionEvent(await fake.signEvent({ iss: fake.issuer + '/' }), options)).rejects.toThrow();
});

describe.each(['node', 'workerd'] as const)('%s shared trust transport', adapter => {
  it.each(['access-explicit', 'event-explicit', 'access-loopback-production', 'event-loopback-production', 'access-development-public', 'event-development-public', 'discovery-keys', 'discovery-issuer', 'discovery-other-issuer', 'discovery-redirect', 'issuer-http', 'event-issuer-http', 'secure'] as const)('enforces trust transport for %s with real synthetic keys', async scenario => {
    const publicHttp = scenario.includes('loopback') ? `${fake.issuer}/${adapter}/${scenario}` : `http://keys.example/${adapter}/${scenario}`;
    const configuredIssuer = scenario.endsWith('issuer-http') ? 'http://transport-issuer.example' : `${issuer}/${adapter}/${scenario}`;
    const claimIssuer = scenario === 'discovery-issuer' ? 'http://transport-issuer.example' : scenario === 'discovery-other-issuer' ? 'https://other-issuer.example' : configuredIssuer;
    const env = {
      DEVICE_METADATA_ENABLED: '1', APP_ENV: scenario.includes('development') ? 'development' : 'production', ALLOWED_HOSTS: 'metadata.example', CORS_ORIGINS: 'https://governance.example', CAUSALLY_ISSUER: configuredIssuer, CAUSALLY_CLIENT_IDS: 'gleanit-runtime',
      ...(scenario.startsWith('access-') ? { CAUSALLY_JWKS_URL: publicHttp } : {}),
      ...(scenario.startsWith('event-') && scenario !== 'event-issuer-http' ? { CAUSALLY_EVENT_JWKS_URL: publicHttp } : {}),
    };
    let fetchedKeys = 0;
    // Test-only transport fixture. Every key is real RSA/EC material from the isolated issuer.
    // Production verifier receives the unsafe URLs, not the loopback fixture's address.
    const transport = async (url: string): Promise<Response> => {
      if (url.endsWith('/.well-known/openid-configuration')) {
        if (scenario === 'discovery-redirect') return new Response(null, { status: 302, headers: { Location: 'http://keys.example/discovery' } });
        return Response.json({ issuer: claimIssuer, jwks_uri: scenario === 'discovery-keys' ? publicHttp : `https://keys.example/${adapter}/${scenario}` });
      }
      fetchedKeys++;
      return httpFetch(fake.issuer + (scenario.startsWith('event-') ? '/security-events/jwks.json' : '/.well-known/jwks.json'));
    };
    let call: (path: string, init: RequestInit) => Promise<Response>;
    let close: () => Promise<void>;
    if (adapter === 'node') {
      vi.stubGlobal('fetch', (url: string | URL | Request) => transport(typeof url === 'string' ? url : url instanceof URL ? url.href : url.url));
      const home = mkdtempSync('/tmp/opencode/gleanit-trust-');
      const service = await createNodeService({ home, env, hostname: '127.0.0.1', port: 0 });
      call = (path, init) => httpFetch(service.origin + path, { ...init, headers: { Host: 'metadata.example', ...Object.fromEntries(new Headers(init.headers)) } });
      close = async () => { await service.close(); rmSync(home, { recursive: true, force: true }); vi.unstubAllGlobals(); };
    } else {
      const mf = new Miniflare(convertV4MiniflareOptions({ modules: true, script, compatibilityDate: '2026-11-01', compatibilityFlags: ['nodejs_compat'], d1Databases: { DB: 'trust' }, bindings: env, outboundService: request => transport(request.url) }));
      const db = await mf.getD1Database('DB');
      await db.prepare('CREATE TABLE deleted_subs (sub_hash TEXT)').run();
      const origin = (await mf.ready).origin;
      call = (path, init) => httpFetch(origin + path, { ...init, headers: { Host: 'metadata.example', ...Object.fromEntries(new Headers(init.headers)) } });
      close = () => mf.dispose();
    }
    try {
      if (scenario.startsWith('event-')) {
        const response = await call('/api/auth/events', { method: 'POST', body: await fake.signEvent({ iss: configuredIssuer }) });
        expect(response.status).toBe(400);
      } else {
        const token = await fake.signAccess('synthetic-transport', [], undefined, undefined, claimIssuer);
        // A valid but unscoped token would return 403; unsafe trust must fail earlier with 401.
        expect((await call('/api/devices', { headers: { Authorization: `Bearer ${token}` } })).status).toBe(scenario === 'secure' ? 403 : 401);
      }
      expect(fetchedKeys).toBe(scenario === 'secure' ? 1 : 0);
    } finally { await close(); }
  });
});
