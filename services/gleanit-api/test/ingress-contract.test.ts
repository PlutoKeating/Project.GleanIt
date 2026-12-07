import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { URL, fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { Miniflare, convertV4MiniflareOptions } from 'miniflare';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { openNodePlatform } from '../src/node/platform';
import { ingressContract, scenarios } from './helpers/ingress-contract';
import { ownerOf } from './helpers/roster';
import { ingressMessage } from '../src/ingress';
import { checkSignature } from '../src/roster';
import { agent, authority, publication, source } from './helpers/ingress-contract';

it('matches the frozen cross-language ingress signature vector', () => {
  const owner = '1533c47b92280ff93511a544bb31e9a639697664d40f79d316d0dc4f29a92507';
  const p = publication(owner, '12'.repeat(32), { run_id: 7, witness_epoch: 9, seq: 11, inherits: { run_id: 3, seq: 5, commitment: 'bc'.repeat(32) } });
  const signature = '1c402e293fe2a610a0e8e0a4295ca6ee959fb93337a29c4e4dbc0ef61f820218f54e94e71cd6dba9928f6e4526d40bb07e82dc2b3ed62d8bd0134d4ac3b62107';
  expect(p.signature).toBe(signature);
  expect(checkSignature(signature, ingressMessage(authority, owner, agent, source, p), '2cca28d29b8b059e2b7d6e26d7a31ed5169a5394c9791c57cc6c252ebe32cb31')).toBe(true);
});

describe.each(['node', 'workerd'] as const)('%s ingress shared contract', adapter => {
  let platform: Awaited<ReturnType<typeof openNodePlatform>>;
  let home: string;
  let mf: Miniflare;
  beforeAll(async () => {
    if (adapter === 'node') { home = mkdtempSync('/tmp/opencode/gleanit-ingress-'); platform = await openNodePlatform(home); }
    else {
      const bundle = await build({ entryPoints: [fileURLToPath(new URL('./helpers/ingress-worker.ts', import.meta.url))], bundle: true, format: 'esm', platform: 'neutral', write: false });
      mf = new Miniflare(convertV4MiniflareOptions({ modules: true, script: bundle.outputFiles![0]!.text, compatibilityDate: '2026-11-01', d1Databases: { DB: 'ingress-contract' }, durableObjects: { PROBE: { className: 'IngressProbe', useSQLite: true } } }));
      const db = await mf.getD1Database('DB');
      for (const name of readdirSync(new URL('../migrations/', import.meta.url)).filter(n => n.endsWith('.sql')).sort()) for (const sql of readFileSync(new URL('../migrations/' + name, import.meta.url), 'utf8').replace(/--.*$/gm, '').split(';').map(s => s.trim()).filter(Boolean)) await db.prepare(sql).run();
    }
  }, 60000);
  afterAll(async () => { await mf?.dispose(); await platform?.close(); if (home) rmSync(home, { recursive: true, force: true }); });
  for (const scenario of scenarios) it(scenario, async () => {
    const log = vi.spyOn(console, 'error');
    try {
      let result: unknown;
      if (adapter === 'node') result = await ingressContract(platform.runtime(ownerOf('ingress-' + scenario)), scenario);
      else {
        const response = await mf.dispatchFetch('https://fixture/' + scenario);
        expect(response.status, await response.clone().text()).toBe(200);
        result = await response.json();
      }
      expect(result).toEqual({ scenario, ok: true });
      expect(JSON.stringify(log.mock.calls)).not.toContain('synthetic-secret');
    } finally { log.mockRestore(); }
  });
});
