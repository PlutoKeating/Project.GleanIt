// 量评分各条路在真的 workerd 里花多少 CPU。不随测试跑：
//   npx vitest run --config test/standing-cpu.config.ts
// 读的是 workerd 进程用掉的 CPU 时间除以请求数，Worker 与 Durable Object 都算在内；
// 「只有 Worker 那一半」用同一条路上 Durable Object 立刻回绝的请求来量，是上限。
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { bytesToHex, hexToBytes, randomBytes } from '@noble/hashes/utils';
import type { Miniflare } from 'miniflare';
import { it } from 'vitest';
import { subHash } from '../src/causally';
import { client } from '../src/voprf';
import { startFakeIssuer } from './helpers/causally';
import { ORIGIN, standingWorkerd } from './helpers/standing-workerd';

const COUNT = 200;
/** 本进程名下所有 workerd 用掉的 CPU 毫秒数。 */
const used = () => execFileSync('pgrep', ['-P', String(process.pid), 'workerd'], { encoding: 'utf8' }).trim().split('\n')
  .reduce((sum, pid) => { const f = readFileSync(`/proc/${pid}/stat`, 'utf8').split(') ')[1]!.split(' '); return sum + (Number(f[11]) + Number(f[12])) * 10; }, 0);

it('CPU', async () => {
  const fake = await startFakeIssuer();
  const lines: string[] = [];
  const open = async (options?: Parameters<typeof standingWorkerd>[1]) => {
    const { mf } = await standingWorkerd(fake.issuer, options);
    for (let i = 0; i < 100; i += 1) await (await mf.dispatchFetch(`${ORIGIN}/health`)).text();
    return mf;
  };
  const measure = async (name: string, wanted: number, send: (i: number) => ReturnType<Miniflare['dispatchFetch']>) => {
    for (let i = 0; i < 30; i += 1) await (await send(i)).text();
    const before = used();
    for (let i = 30; i < 30 + COUNT; i += 1) { const r = await send(i); if (r.status !== wanted) throw new Error(`${name} ${r.status} ${await r.text()}`); await r.text(); }
    lines.push(`${name.padEnd(24)} ${((used() - before) / COUNT).toFixed(2)} ms`);
  };
  const tokens = await Promise.all(Array.from({ length: 30 + COUNT }, (_, i) => fake.signAccess(`u${i}`)));
  const tickets = tokens.map(() => { const input = randomBytes(32); return { input, ...client.blind(input) }; });
  const post = (mf: Miniflare, path: string, body: unknown, token?: string) => mf.dispatchFetch(ORIGIN + path, { method: 'POST', body: JSON.stringify(body), headers: token ? { Authorization: `Bearer ${token}` } : {} });

  const mf = await open();
  await measure('空跑 /health', 200, () => mf.dispatchFetch(`${ORIGIN}/health`));
  await measure('公布，边缘有', 200, () => mf.dispatchFetch(`${ORIGIN}/api/standing`));
  const { keys } = (await (await mf.dispatchFetch(`${ORIGIN}/api/standing`)).json() as { agents: { id: string; keys: Record<string, string> }[] }).agents.find(({ id }) => id === 'codex')!;
  await measure('领票，只有 Worker 那一半', 403, (i) => post(mf, '/api/standing/tickets', { agent: 'codex', blinded: bytesToHex(tickets[i]!.blinded) }, tokens[i]));
  for (let i = 0; i < tokens.length; i += 1) await mf.dispatchFetch(`${ORIGIN}/?enrolled=${await subHash(`u${i}`)}`);
  const stamped: { season: string; evaluated: string; proof: string }[] = [];
  await measure('领票，连同盖章', 200, async (i) => { const r = await post(mf, '/api/standing/tickets', { agent: 'codex', blinded: bytesToHex(tickets[i]!.blinded) }, tokens[i]); stamped[i] = await r.clone().json() as never; return r; });
  const votes = stamped.map(({ season, evaluated, proof }, i) => { const t = tickets[i]!; return { agent: 'codex', season, input: bytesToHex(t.input), output: bytesToHex(client.finalize(t.input, t.blind, t.blinded, hexToBytes(evaluated), hexToBytes(proof), hexToBytes(keys[season]!))!), score: 4, reasons: 1 }; });
  await measure('投票，连同验章入账', 200, (i) => post(mf, '/api/standing/ratings', votes[i]));
  await mf.dispose();
  const bare = await open({ seed: '', cache: false });
  await measure('公布，边缘没有', 200, () => bare.dispatchFetch(`${ORIGIN}/api/standing`));
  await measure('投票，只有 Worker 那一半', 503, (i) => post(bare, '/api/standing/ratings', votes[i]));
  await bare.dispose();
  await fake.close();
  console.log(lines.join('\n'));
}, 300_000);
