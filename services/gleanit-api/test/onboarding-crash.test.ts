import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { URL, fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { Miniflare, convertV4MiniflareOptions } from 'miniflare';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { openNodePlatform } from '../src/node/platform';
import { enrollmentSteps, deletionSteps, onboardingCrashContract, consumedAlarmContract } from './helpers/onboarding-contract';
import { rosterContract } from './helpers/roster-contract';

describe.each(['node', 'workerd'] as const)('%s durable onboarding failure matrix', adapter => {
  let platform: Awaited<ReturnType<typeof openNodePlatform>>;
  let home: string;
  let mf: Miniflare;
  beforeAll(async () => {
    if (adapter === 'node') { home = mkdtempSync('/tmp/opencode/gleanit-crash-'); platform = await openNodePlatform(home); }
    else {
      const bundle = await build({ entryPoints: [fileURLToPath(new URL('./fixtures/onboarding-worker.ts', import.meta.url))], bundle: true, format: 'esm', platform: 'neutral', write: false });
      mf = new Miniflare(convertV4MiniflareOptions({ modules: true, script: bundle.outputFiles![0]!.text, compatibilityDate: '2026-11-01', d1Databases: { DB: 'crash-contract' }, durableObjects: { PROBE: { className: 'OnboardingProbe', useSQLite: true } } }));
      const db = await mf.getD1Database('DB');
      for (const name of readdirSync(new URL('../migrations/', import.meta.url)).filter(n => n.endsWith('.sql')).sort()) for (const sql of readFileSync(new URL('../migrations/' + name, import.meta.url), 'utf8').replace(/--.*$/gm, '').split(';').map(s => s.trim()).filter(Boolean)) await db.prepare(sql).run();
    }
  }, 60000);
  afterAll(async () => { await mf?.dispose(); await platform?.close(); if (home) rmSync(home, { recursive: true, force: true }); });
  it('verifies Rust v2 golden prefixes and rejects unauthorized transitions', async () => {
    const result = adapter === 'node' ? await platform.runtime('roster').exclusive(rosterContract, true) : await (await mf.dispatchFetch('https://fixture/roster')).json();
    expect(result).toEqual({ prefixes: 4, protocol: 2 });
  });
  it('persists a retry when a consumed deletion alarm fails', async () => {
    const result = adapter === 'node' ? await platform.runtime('alarm').exclusive(consumedAlarmContract, true) : await (await mf.dispatchFetch('https://fixture/alarm')).json();
    expect(result).toEqual({ rejected: true, intent: true, retry: true });
  });
  for (const enrollment of enrollmentSteps) for (const deletion of [null, ...deletionSteps]) {
    it(`crash after ${enrollment}; ${deletion ? 'delete crash after ' + deletion : 'exact retry'}`, async () => {
      const suffix = enrollment + '-' + deletion;
      const result = adapter === 'node'
        ? await platform.runtime(suffix).exclusive(scope => onboardingCrashContract(scope, enrollment, deletion, suffix), true)
        : await (await mf.dispatchFetch('https://fixture/' + suffix, { method: 'POST', body: JSON.stringify({ enrollment, deletion, suffix }) })).json();
      expect(result).toEqual({ enrollment, deletion, ok: true });
    });
  }
});
