// 真的 workerd、真的 D1 与 Durable Object 上跑评分。测试与 scripts/measure-standing.mjs 共用。
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath, URL } from 'node:url';
import { build } from 'esbuild';
import { Miniflare, convertV4MiniflareOptions } from 'miniflare';
import { publishedKeys, SEED } from './standing-keys';

export const ORIGIN = 'https://gleanit.plutokeating.beer';
export async function standingWorkerd(issuer: string, { seed = SEED, cache = true } = {}) {
  const bundle = await build({
    entryPoints: [fileURLToPath(new URL('../fixtures/standing-worker.ts', import.meta.url))], bundle: true, format: 'esm', platform: 'neutral',
    target: 'es2023', conditions: ['workerd', 'worker', 'browser'], mainFields: ['module', 'main'], write: false,
    plugins: [{ name: 'test-keys', setup(api) { api.onLoad({ filter: /spec\/standing-keys\.json$/ }, () => ({ contents: JSON.stringify(publishedKeys()), loader: 'json' })); } }],
  });
  const mf = new Miniflare(convertV4MiniflareOptions({
    modules: true, script: bundle.outputFiles![0]!.text, compatibilityDate: '2026-11-01', compatibilityFlags: ['nodejs_compat'], cache,
    d1Databases: { DB: 'standing' }, durableObjects: { DEVICE_REGISTRY: { className: 'DeviceRegistry', useSQLite: true } },
    bindings: { DEVICE_METADATA_ENABLED: '1', APP_ENV: 'development', ALLOWED_HOSTS: 'gleanit.plutokeating.beer', CAUSALLY_ISSUER: issuer, CAUSALLY_CLIENT_IDS: 'gleanit-runtime', STANDING_SEED: seed },
    outboundService: (request: { url: string; method: string }) => fetch(request.url, { method: request.method }) as never,
  }));
  const db = await mf.getD1Database('DB');
  const migrations = new URL('../../migrations/', import.meta.url);
  for (const name of readdirSync(migrations).filter((file) => file.endsWith('.sql')).sort()) {
    for (const sql of readFileSync(new URL(name, migrations), 'utf8').replace(/--.*$/gm, '').split(';').map((part) => part.trim()).filter(Boolean)) await db.prepare(sql).run();
  }
  return { mf, db };
}
