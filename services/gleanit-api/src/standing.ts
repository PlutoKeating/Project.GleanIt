// 编程工具的评分：匿名、一个账号一季对一个工具只算一份、人人看得到依据。
//
// 1. 领票（要登录）：设备送来一个盲化过的随机数，云端盖章。云端记得「这个账号领过这一季的票」，看不见票面。
// 2. 投票（不登录）：设备隔一阵，用另一条不带账号的连接送来票面与评分。云端验得出章是真的，认不出是谁。
// 盖章与验章的曲线运算都在 Durable Object 里做：Worker 每次请求的算力上限装不下它们。
// 3. 公布：满 20 份才给分布，不足时只说不足，由担保名册（spec/agents.json）顶上。
import type { Context } from 'hono';
import { bytesToHex, hexToBytes, utf8ToBytes } from '@noble/hashes/utils';
import { sha256 } from '@noble/hashes/sha2';
import register from '../../../spec/agents.json';
import published from '../../../spec/standing-keys.json';
import type { AppEnv } from './app';
import { subHash } from './causally';
import { parseStrictJson, readCappedBody } from './http';
import type { RegistryScope } from './platform';
import { fields, hex } from './roster';
import { deriveKey, evaluate, expected, readPoint } from './voprf';

const DAY = 86_400_000;
/** 登记满这么多天的账号才能领票：临时注册一批账号刷分，要先等一周。 */
export const MIN_AGE = 7 * DAY;
/** 上一季的票，换季后还收这么久。 */
const GRACE = 14 * DAY;
/** 少于这么多份不公布分布：人太少时，看分布就猜得出是谁。 */
export const ENOUGH = 20;
/** 平滑：先垫上这么多份 3 分，几份极端的评分带不动结果。 */
const PRIOR = 20;

const json = (body: unknown, status = 200, cache = 'no-store') => Response.json(body, { status, headers: { 'Cache-Control': cache } });
const error = (detail: string, status: number) => json({ detail }, status);
const rated = new Set(register.agents.map((agent) => agent.id));
/** 随仓库公布的公钥：`{季: {agent: 公钥}}`。安装包里带着同一份，设备拿它核对。 */
const pinned: Record<string, Record<string, string>> = published.keys;
/** 投票用的那一个 Durable Object，不属于任何账号。 */
export const BALLOT = 'standing';

export function seasonOf(at: number): string {
  const date = new Date(at);
  return `${date.getUTCFullYear()}Q${Math.floor(date.getUTCMonth() / 3) + 1}`;
}
function seasonsBack(at: number, count: number): string[] {
  const date = new Date(at), quarter = date.getUTCFullYear() * 4 + Math.floor(date.getUTCMonth() / 3);
  return Array.from({ length: count }, (_, i) => `${Math.floor((quarter - i) / 4)}Q${((quarter - i) % 4) + 1}`);
}
/** 盖章的私钥。种子没配，或它对不上公布的公钥，都当作没准备好。 */
const key = (seed: string | undefined, agent: string, season: string): bigint | null =>
  hex(seed, 32) && pinned[season]?.[agent] ? deriveKey(hexToBytes(seed), utf8ToBytes(`gleanit-standing/1|${season}|${agent}`)) : null;
/** 同一个地址一分钟里问得太多就先停下。地址只用来数这一分钟，不记录。 */
async function tooMany(c: Context<AppEnv>): Promise<boolean> {
  const from = c.req.header('cf-connecting-ip');
  return !!from && !!c.env.ANONYMOUS_LIMIT && !(await c.env.ANONYMOUS_LIMIT.limit({ key: `${c.req.method}:${from}` })).success;
}
async function body(c: Context<AppEnv>, ...names: string[]): Promise<Record<string, unknown> | Response> {
  const raw = await readCappedBody(c.req.raw, 2048);
  if (raw === null) return error('request too large', 413);
  let value: unknown;
  try { value = parseStrictJson(raw); } catch { return error('invalid JSON', 400); }
  return fields(value, ...names) ? value : error('invalid request', 400);
}

/** 领票的前一半：看清要的是什么，交给这个账号自己的 Durable Object。 */
export async function ticket(c: Context<AppEnv>): Promise<Response> {
  const request = await body(c, 'agent', 'blinded');
  if (request instanceof Response) return request;
  const { agent, blinded } = request;
  if (typeof agent !== 'string' || !rated.has(agent)) return error('unknown agent', 404);
  if (!hex(blinded, 32)) return error('invalid ticket', 400);
  if (!c.env.DEVICE_REGISTRY) return error('standing not ready', 503);
  const owner = await subHash(c.get('auth').sub);
  return c.env.DEVICE_REGISTRY.fetch(owner, new Request(`https://registry/${owner}/standing/${agent}?ticket=${blinded}`, { method: 'POST' }));
}

/**
 * 账号闸门里的一步：登记满一周、这一季没领过，才盖章并记下。同一个盲化值可以重取（回复丢了再要一次），换一个就算第二张。
 * 注销账号时这些记号随账号一起清掉。
 */
export async function admit({ storage, seed }: RegistryScope, agent: string, blinded: string | null): Promise<Response> {
  const now = Date.now(), season = seasonOf(now);
  const enrolled = await storage.get<{ state: string; registered_at?: number }>('default');
  if (enrolled?.state !== 'registered') return error('no device yet', 403);
  // 这项功能上线之前登记的账号没有登记时间，从第一次来领票那天算起。
  let since = enrolled.registered_at ?? await storage.get<number>('standing:since');
  if (since === undefined) await storage.put('standing:since', since = now);
  if (now < since + MIN_AGE) return json({ detail: 'too new', ready_at: since + MIN_AGE }, 403);
  const point = hex(blinded, 32) ? readPoint(hexToBytes(blinded)) : null;
  if (!point) return error('invalid ticket', 400);
  const mark = `standing:${season}:${agent}`, digest = bytesToHex(sha256(point.toRawBytes()));
  const taken = await storage.get<string>(mark);
  if (taken && taken !== digest) return error('already issued this season', 409);
  const secret = key(seed, agent, season);
  if (secret === null) return error('standing not ready', 503);
  const stamped = evaluate(secret, point);
  if (bytesToHex(stamped.pub) !== pinned[season]![agent]) return error('standing not ready', 503);
  if (!taken) await storage.put(mark, digest);
  return json({ season, evaluated: bytesToHex(stamped.evaluated), proof: bytesToHex(stamped.proof) });
}

interface Vote { agent: string; season: string; input: string; output: string; score: number; reasons: number }

/** 投票的前一半。不看登录，也不收任何多余字段。 */
export async function rate(c: Context<AppEnv>): Promise<Response> {
  if (c.req.header('authorization') !== undefined) return error('send this without an account', 400);
  if (await tooMany(c)) return error('too many requests', 429);
  const request = await body(c, 'agent', 'season', 'input', 'output', 'score', 'reasons');
  if (request instanceof Response) return request;
  const { agent, season, input, output, score, reasons } = request;
  if (typeof agent !== 'string' || !rated.has(agent)) return error('unknown agent', 404);
  const now = Date.now();
  if (typeof season !== 'string' || (season !== seasonOf(now) && season !== seasonOf(now - GRACE))) return error('season closed', 410);
  const whole = (value: unknown, low: number, high: number): value is number => Number.isInteger(value) && (value as number) >= low && (value as number) <= high;
  if (!hex(input, 32) || !hex(output, 64) || !whole(score, 1, 5) || !whole(reasons, 0, 127)) return error('invalid rating', 400);
  if (!c.env.DEVICE_REGISTRY) return error('standing not ready', 503);
  const vote: Vote = { agent, season, input, output, score, reasons };
  return c.env.DEVICE_REGISTRY.fetch(BALLOT, new Request(`https://registry/${BALLOT}`, { method: 'POST', body: JSON.stringify(vote) }));
}

/** 验章入账。同一张票再送一次就是改主意，以后一次为准；分数与理由都没变就不写库。 */
export async function count(request: Request, { db, seed }: RegistryScope): Promise<Response> {
  const { agent, season, input, output, score, reasons } = (await request.json()) as Vote;
  const secret = key(seed, agent, season);
  if (secret === null || !db) return error('standing not ready', 503);
  if (bytesToHex(expected(secret, hexToBytes(input))) !== output) return error('invalid ticket', 403);
  await db.prepare(
    `INSERT INTO agent_ratings (spent,agent,season,score,reasons) VALUES (?,?,?,?,?)
     ON CONFLICT(spent) DO UPDATE SET score=excluded.score, reasons=excluded.reasons
     WHERE score<>excluded.score OR reasons<>excluded.reasons`,
  ).bind(bytesToHex(sha256(hexToBytes(input))), agent, season, score, reasons).run();
  return json({ state: 'counted' });
}

/** 公布：最近四季的分布与理由，本季与上一季的公钥，以及现在还担不担保。查一次在边缘留五分钟。 */
export async function standing(c: Context<AppEnv>): Promise<Response> {
  if (await tooMany(c)) return error('too many requests', 429);
  const edge = typeof caches === 'undefined' ? undefined : caches.default;
  // 查询串不进缓存的键：加个随机参数绕不过去。
  const place = new URL('/api/standing', c.req.url).href;
  const kept = await edge?.match(place);
  if (kept) return new Response(kept.body, kept);
  if (!c.env.DB) return error('standing not ready', 503);
  const seasons = seasonsBack(Date.now(), 4);
  const rows = (await c.env.DB.prepare(
    `SELECT agent,score,reasons,COUNT(*) AS n FROM agent_ratings WHERE season IN (?,?,?,?) GROUP BY agent,score,reasons`,
  ).bind(...seasons).all<{ agent: string; score: number; reasons: number; n: number }>()).results;
  const agents = register.agents.map((agent) => {
    const { id } = agent, mine = rows.filter((row) => row.agent === id), total = mine.reduce((sum, row) => sum + row.n, 0);
    const keys = Object.fromEntries(seasons.slice(0, 2).flatMap((season) => pinned[season]?.[id] ? [[season, pinned[season][id]]] : []));
    const vouch = 'withdrawn' in agent
      ? { state: 'withdrawn', ...(agent.withdrawn as { on: string; why: string[] }) }
      : { state: 'vouched', on: agent.vouched_on, why: agent.why };
    if (total < ENOUGH) return { id, keys, vouch, rated: null };
    const scores = [1, 2, 3, 4, 5].map((score) => mine.filter((row) => row.score === score).reduce((sum, row) => sum + row.n, 0));
    const sum = scores.reduce((all, n, i) => all + n * (i + 1), 0);
    const reasons = Object.fromEntries(register.reasons.map(({ id: reason, bit }) =>
      [reason, mine.filter((row) => (row.reasons & bit) !== 0).reduce((all, row) => all + row.n, 0)]));
    return { id, keys, vouch, rated: { total, scores, score: Math.round(((sum + 3 * PRIOR) / (total + PRIOR)) * 10) / 10, reasons } };
  });
  const answer = json({ season: seasons[0], since: seasons[3], enough: ENOUGH, agents }, 200, 'public, max-age=300');
  await edge?.put(place, answer.clone());
  return answer;
}
