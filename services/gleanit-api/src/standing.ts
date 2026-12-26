// 编程工具的评分：匿名、一个账号一季对一个工具只算一份、人人看得到依据。
//
// 1. 领票（要登录）：设备送来一个盲化过的随机数，云端盖章。云端记得「这个账号领过这一季的票」，看不见票面。
// 2. 投票（不登录）：设备隔一阵，用另一条不带账号的连接送来票面与评分。云端验得出章是真的，认不出是谁。
// 3. 公布：满 20 份才给分布，不足时只说不足，由担保名册（spec/agents.json）顶上。
import type { Context } from 'hono';
import { bytesToHex, hexToBytes, utf8ToBytes } from '@noble/hashes/utils';
import { sha256 } from '@noble/hashes/sha2';
import register from '../../../spec/agents.json';
import type { AppEnv } from './app';
import { subHash } from './causally';
import type { Env } from './config';
import { parseStrictJson, readCappedBody } from './http';
import type { RegistryStorage } from './platform';
import { fields, hex } from './roster';
import { deriveKey, evaluate, expected, publicKey, readPoint } from './voprf';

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

export function seasonOf(at: number): string {
  const date = new Date(at);
  return `${date.getUTCFullYear()}Q${Math.floor(date.getUTCMonth() / 3) + 1}`;
}
function seasonsBack(at: number, count: number): string[] {
  const date = new Date(at), quarter = date.getUTCFullYear() * 4 + Math.floor(date.getUTCMonth() / 3);
  return Array.from({ length: count }, (_, i) => `${Math.floor((quarter - i) / 4)}Q${((quarter - i) % 4) + 1}`);
}
function key(env: Env, agent: string, season: string): bigint | null {
  if (!hex(env.STANDING_SEED, 32)) return null;
  return deriveKey(hexToBytes(env.STANDING_SEED), utf8ToBytes(`gleanit-standing/1|${season}|${agent}`));
}
async function body(c: Context<AppEnv>, ...names: string[]): Promise<Record<string, unknown> | Response> {
  const raw = await readCappedBody(c.req.raw, 2048);
  if (raw === null) return error('request too large', 413);
  let value: unknown;
  try { value = parseStrictJson(raw); } catch { return error('invalid JSON', 400); }
  return fields(value, ...names) ? value : error('invalid request', 400);
}

/** 领票。同一个盲化值可以重取（回复丢了再要一次），换一个就算第二张。 */
export async function ticket(c: Context<AppEnv>): Promise<Response> {
  const request = await body(c, 'agent', 'blinded');
  if (request instanceof Response) return request;
  const { agent, blinded } = request;
  if (typeof agent !== 'string' || !rated.has(agent)) return error('unknown agent', 404);
  const point = hex(blinded, 32) ? readPoint(hexToBytes(blinded)) : null;
  if (!point) return error('invalid ticket', 400);
  const season = seasonOf(Date.now()), secret = key(c.env, agent, season);
  if (secret === null || !c.env.DEVICE_REGISTRY) return error('standing not ready', 503);
  const owner = await subHash(c.get('auth').sub);
  const gate = await c.env.DEVICE_REGISTRY.fetch(owner, new Request(`https://registry/${owner}/standing/${agent}/${season}?ticket=${bytesToHex(sha256(point.toRawBytes()))}`, { method: 'POST' }));
  if (!gate.ok) return gate;
  const { evaluated, proof } = evaluate(secret, point);
  return json({ season, evaluated: bytesToHex(evaluated), proof: bytesToHex(proof) });
}

/** 账号闸门里的一步：登记满一周、这一季没领过，才记下并放行。注销账号时这些记号随账号一起清掉。 */
export async function admit(storage: RegistryStorage, agent: string, season: string, blinded: string | null): Promise<Response> {
  const enrolled = await storage.get<{ state: string; registered_at?: number }>('default');
  if (enrolled?.state !== 'registered') return error('no device yet', 403);
  // 没有这个时间的，是这项功能上线之前就登记过的账号。
  const ready = (enrolled.registered_at ?? 0) + MIN_AGE;
  if (Date.now() < ready) return json({ detail: 'too new', ready_at: ready }, 403);
  const mark = `standing:${season}:${agent}`;
  const taken = await storage.get<string>(mark);
  if (taken && taken !== blinded) return error('already issued this season', 409);
  if (!taken) await storage.put(mark, blinded);
  return json({ state: 'ok' });
}

/** 投票。不看登录，也不收任何多余字段；同一张票再送一次就是改主意，以后一次为准。 */
export async function rate(c: Context<AppEnv>): Promise<Response> {
  if (c.req.header('authorization') !== undefined) return error('send this without an account', 400);
  const request = await body(c, 'agent', 'season', 'input', 'output', 'score', 'reasons');
  if (request instanceof Response) return request;
  const { agent, season, input, output, score, reasons } = request;
  if (typeof agent !== 'string' || !rated.has(agent)) return error('unknown agent', 404);
  const now = Date.now();
  if (season !== seasonOf(now) && season !== seasonOf(now - GRACE)) return error('season closed', 410);
  const whole = (value: unknown, low: number, high: number): value is number => Number.isInteger(value) && (value as number) >= low && (value as number) <= high;
  if (!hex(input, 32) || !hex(output, 64) || !whole(score, 1, 5) || !whole(reasons, 0, 127)) return error('invalid rating', 400);
  const secret = key(c.env, agent, season);
  if (secret === null || !c.env.DB) return error('standing not ready', 503);
  if (bytesToHex(expected(secret, hexToBytes(input))) !== output) return error('invalid ticket', 403);
  await c.env.DB.prepare(
    `INSERT INTO agent_ratings (spent,agent,season,score,reasons) VALUES (?,?,?,?,?)
     ON CONFLICT(spent) DO UPDATE SET score=excluded.score, reasons=excluded.reasons`,
  ).bind(bytesToHex(sha256(hexToBytes(input))), agent, season, score, reasons).run();
  return json({ state: 'counted' });
}

/** 公布：最近四季的分布与理由，以及本季与上一季盖章用的公钥。 */
export async function standing(c: Context<AppEnv>): Promise<Response> {
  const now = Date.now(), seasons = seasonsBack(now, 4);
  if (!c.env.DB || key(c.env, 'x', 'x') === null) return error('standing not ready', 503);
  const rows = (await c.env.DB.prepare(
    `SELECT agent,score,reasons,COUNT(*) AS n FROM agent_ratings WHERE season IN (?,?,?,?) GROUP BY agent,score,reasons`,
  ).bind(...seasons).all<{ agent: string; score: number; reasons: number; n: number }>()).results;
  const agents = register.agents.map(({ id }) => {
    const mine = rows.filter((row) => row.agent === id), total = mine.reduce((sum, row) => sum + row.n, 0);
    const keys = Object.fromEntries(seasons.slice(0, 2).map((season) => [season, bytesToHex(publicKey(key(c.env, id, season)!))]));
    if (total < ENOUGH) return { id, keys, rated: null };
    const scores = [1, 2, 3, 4, 5].map((score) => mine.filter((row) => row.score === score).reduce((sum, row) => sum + row.n, 0));
    const sum = scores.reduce((all, n, i) => all + n * (i + 1), 0);
    const reasons = Object.fromEntries(register.reasons.map(({ id: reason, bit }) =>
      [reason, mine.filter((row) => (row.reasons & bit) !== 0).reduce((all, row) => all + row.n, 0)]));
    return { id, keys, rated: { total, scores, score: Math.round(((sum + 3 * PRIOR) / (total + PRIOR)) * 10) / 10, reasons } };
  });
  return json({ season: seasons[0], since: seasons[3], enough: ENOUGH, agents }, 200, 'public, max-age=300');
}
