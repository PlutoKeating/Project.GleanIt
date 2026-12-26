// 评分在真的 workerd 上走一遍：D1 的语句、Durable Object 里的曲线运算、边缘缓存都是真的。
import { bytesToHex, hexToBytes, randomBytes } from '@noble/hashes/utils';
import type { Miniflare } from 'miniflare';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { subHash } from '../src/causally';
import { ENOUGH } from '../src/standing';
import { client } from '../src/voprf';
import { startFakeIssuer, type FakeIssuer } from './helpers/causally';
import { ORIGIN, standingWorkerd } from './helpers/standing-workerd';

let fake: FakeIssuer, mf: Miniflare, db: Awaited<ReturnType<Miniflare['getD1Database']>>;
beforeAll(async () => { fake = await startFakeIssuer(); ({ mf, db } = await standingWorkerd(fake.issuer)); }, 60_000);
afterAll(async () => { await mf?.dispose(); await fake?.close(); });

type Published = { season: string; agents: { id: string; keys: Record<string, string>; rated: { total: number; score: number } | null }[] };

it('领票、投票、改主意、公布', async () => {
  const post = async (path: string, body: unknown, sub?: string) => mf.dispatchFetch(ORIGIN + path, {
    method: 'POST', body: JSON.stringify(body), headers: sub ? { Authorization: `Bearer ${await fake.signAccess(sub)}` } : {},
  });
  const read = async () => (await (await mf.dispatchFetch(`${ORIGIN}/api/standing?${Math.random()}`)).json()) as Published;
  await mf.dispatchFetch(`${ORIGIN}/?enrolled=${await subHash('a')}`);
  const input = randomBytes(32), { blind, blinded } = client.blind(input);
  const issued = await post('/api/standing/tickets', { agent: 'codex', blinded: bytesToHex(blinded) }, 'a');
  expect(issued.status).toBe(200);
  const { season, evaluated, proof } = (await issued.json()) as { season: string; evaluated: string; proof: string };
  const before = await read();
  expect(before.agents.find(({ id }) => id === 'codex')!.rated).toBeNull();
  const pub = before.agents.find(({ id }) => id === 'codex')!.keys[season]!;
  const output = client.finalize(input, blind, blinded, hexToBytes(evaluated), hexToBytes(proof), hexToBytes(pub))!;
  for (const score of [2, 5, 5]) expect((await post('/api/standing/ratings', { agent: 'codex', season, input: bytesToHex(input), output: bytesToHex(output), score, reasons: 3 })).status).toBe(200);
  expect((await db.prepare('SELECT agent,season,score,reasons FROM agent_ratings').all()).results).toEqual([{ agent: 'codex', season, score: 5, reasons: 3 }]);
  await expect(db.prepare('SELECT rowid FROM agent_ratings').all(), '表里没有先后').rejects.toThrow(/rowid/);
  await db.batch(Array.from({ length: ENOUGH }, (_, i) => db.prepare('INSERT INTO agent_ratings VALUES (?,?,?,4,1)').bind(`r${i}`, 'codex', season)));
  expect((await read()).agents.find(({ id }) => id === 'codex')!.rated, '五分钟内读的是边缘上那一份').toBeNull();
  const caches = await mf.getCaches();
  await caches.default.delete(`${ORIGIN}/api/standing`);
  expect((await read()).agents.find(({ id }) => id === 'codex')!.rated).toMatchObject({ total: ENOUGH + 1 });
});
