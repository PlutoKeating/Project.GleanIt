import { mkdtempSync, rmSync } from 'node:fs';
import { fileURLToPath, URL } from 'node:url';
import { build } from 'esbuild';
import { Miniflare, convertV4MiniflareOptions } from 'miniflare';
import { expect, it } from 'vitest';
import { openNodePlatform } from '../src/node/platform';
import { storageContract } from './helpers/storage-contract';

it.each(['workerd', 'node'] as const)('%s shares transactional storage, cursor and bounded alarm contracts', async adapter => {
  let result: unknown;
  if (adapter === 'node') {
    const home = mkdtempSync('/tmp/opencode/gleanit-storage-');
    const platform = await openNodePlatform(home);
    try { result = await platform.runtime('synthetic-contract').exclusive(({ storage }) => storageContract(storage)); }
    finally { await platform.close(); rmSync(home, { recursive: true, force: true }); }
  } else {
    const bundle = await build({ entryPoints: [fileURLToPath(new URL('./fixtures/storage-worker.ts', import.meta.url))], bundle: true, format: 'esm', platform: 'neutral', write: false });
    const mf = new Miniflare(convertV4MiniflareOptions({ modules: true, script: bundle.outputFiles![0]!.text, compatibilityDate: '2026-11-01', durableObjects: { PROBE: { className: 'StorageProbe', useSQLite: true } } }));
    try {
      const response = await mf.dispatchFetch('https://fixture/storage');
      const text = await response.text();
      expect(response.status, text).toBe(200);
      result = JSON.parse(text);
    }
    finally { await mf.dispose(); }
  }
  expect(result).toEqual({
    rolledBack: true, value: { n: 1 }, multi: [['p:b', 2]], page: [['p:b', 2]], literalPrefix: [['p%:x', 4]], alarm: null, deleted: 2, missing: false,
    firstBatch: 6, remaining: ['future', 'ttl:future'], nextAlarmMatches: true,
  });
});
