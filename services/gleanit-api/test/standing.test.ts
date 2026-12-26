// 评分：一人一季对一个工具一份、认不出是谁、改得了主意、刷不动。
import { readFileSync } from "node:fs";
import { URL } from "node:url";
import { bytesToHex, hexToBytes, randomBytes } from "@noble/hashes/utils";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import register from "../../../spec/agents.json";
import { makeApp } from "../src/app";
import { subHash } from "../src/causally";
import type { Env } from "../src/config";
import { SqliteStorage } from "../src/node/storage";
import { recordDeletion } from "../src/db";
import { authorityBinding } from "../src/onboarding";
import { ENOUGH, MIN_AGE, seasonOf } from "../src/standing";
import { client, deriveKey, evaluate, expected, publicKey, readPoint } from "../src/voprf";
import { startFakeIssuer, type FakeIssuer } from "./helpers/causally";
import { enrollment } from "./helpers/roster";
import { openMigratedD1, registryFor } from "./helpers/sqlite-d1";
import { SEED } from "./helpers/standing-keys";

vi.mock("../../../spec/standing-keys.json", async () => ({ default: (await import("./helpers/standing-keys")).publishedKeys() }));

const ORIGIN = "https://gleanit.plutokeating.beer";
const DAY = 86_400_000;
const little = (hex: string) => hexToBytes(hex).reduceRight((n, byte) => (n << 8n) | BigInt(byte), 0n);

describe("盲化票据与 RFC 9497 逐字一致", () => {
  const vectors = JSON.parse(readFileSync(new URL("../../../spec/vectors/voprf_ristretto255.json", import.meta.url), "utf8")) as {
    seed: string; info: string; secret_key: string; public_key: string;
    cases: { id: string; input: string; blind: string; blinded: string; evaluated: string; proof: string; proof_random: string; output: string }[];
  };
  const key = deriveKey(hexToBytes(vectors.seed), hexToBytes(vectors.info));
  it("钥匙", () => {
    expect(key).toBe(little(vectors.secret_key));
    expect(bytesToHex(publicKey(key))).toBe(vectors.public_key);
  });
  it.each(vectors.cases)("$id", (c) => {
    const { blinded } = client.blind(hexToBytes(c.input), little(c.blind));
    expect(bytesToHex(blinded)).toBe(c.blinded);
    const stamped = evaluate(key, readPoint(blinded)!, little(c.proof_random));
    expect(bytesToHex(stamped.evaluated)).toBe(c.evaluated);
    expect(bytesToHex(stamped.proof)).toBe(c.proof);
    const output = client.finalize(hexToBytes(c.input), little(c.blind), blinded, stamped.evaluated, stamped.proof, publicKey(key));
    expect(bytesToHex(output!)).toBe(c.output);
    expect(bytesToHex(expected(key, hexToBytes(c.input)))).toBe(c.output);
  });
  it("换了钥匙盖的章，设备验得出来", () => {
    const input = randomBytes(32), { blind, blinded } = client.blind(input), other = deriveKey(randomBytes(32), randomBytes(4));
    const stamped = evaluate(other, readPoint(blinded)!);
    expect(client.finalize(input, blind, blinded, stamped.evaluated, stamped.proof, publicKey(key))).toBeNull();
  });
  it("零点与乱码不收", () => {
    expect(readPoint(new Uint8Array(32))).toBeNull();
    expect(readPoint(new Uint8Array(32).fill(255))).toBeNull();
  });
});

describe("评分", () => {
  let fake: FakeIssuer;
  let opened: ReturnType<typeof openMigratedD1>;
  let env: Env;
  beforeAll(async () => { fake = await startFakeIssuer(); });
  afterAll(() => fake.close());
  beforeEach(() => {
    opened = openMigratedD1();
    env = {
      DB: opened.d1, DEVICE_REGISTRY: registryFor(opened.sqlite, opened.d1, SEED), DEVICE_METADATA_ENABLED: "1",
      CAUSALLY_ISSUER: fake.issuer, CAUSALLY_CLIENT_IDS: "gleanit-runtime", ALLOWED_HOSTS: "gleanit.plutokeating.beer",
      APP_ENV: "development",
    };
  });
  afterEach(() => { vi.useRealTimers(); opened.sqlite.close(); });

  const enrolled = async (sub: string, at: number | undefined) =>
    new SqliteStorage(opened.sqlite, await subHash(sub)).put("default", { state: "registered", ...(at === undefined ? {} : { registered_at: at }) });
  const post = async (path: string, body: unknown, sub?: string) => makeApp(env).request(ORIGIN + path, {
    method: "POST", body: JSON.stringify(body),
    headers: { "Content-Type": "application/json", ...(sub ? { Authorization: `Bearer ${await fake.signAccess(sub)}` } : {}) },
  }, env);
  type Published = { season: string; agents: { id: string; vouch: { state: string; on: string; why: string[] }; keys: Record<string, string>; rated: null | { total: number; scores: number[]; score: number; reasons: Record<string, number> } }[] };
  const published = async () => (await (await makeApp(env).request(`${ORIGIN}/api/standing`, {}, env)).json()) as Published;
  async function ticket(sub: string, agent = "codex") {
    const input = randomBytes(32), { blind, blinded } = client.blind(input);
    const response = await post("/api/standing/tickets", { agent, blinded: bytesToHex(blinded) }, sub);
    if (response.status !== 200) return { response, blinded: bytesToHex(blinded) };
    const { season, evaluated, proof } = (await response.clone().json()) as { season: string; evaluated: string; proof: string };
    const pub = (await published()).agents.find((item) => item.id === agent)!.keys[season]!;
    const output = client.finalize(input, blind, blinded, hexToBytes(evaluated), hexToBytes(proof), hexToBytes(pub))!;
    return { response, blinded: bytesToHex(blinded), vote: { agent, season, input: bytesToHex(input), output: bytesToHex(output) } };
  }

  it("登记满一周才领得到；一季一张；丢了回复可以再要同一张", async () => {
    const now = Date.now();
    expect((await ticket("nobody")).response.status).toBe(403);
    await enrolled("fresh", now - MIN_AGE + DAY);
    expect(await (await ticket("fresh")).response.json()).toMatchObject({ detail: "too new", ready_at: now + DAY });
    await enrolled("old", now - MIN_AGE);
    const first = await ticket("old");
    expect(first.response.status).toBe(200);
    expect((await post("/api/standing/tickets", { agent: "codex", blinded: first.blinded }, "old")).status).toBe(200);
    expect((await ticket("old")).response.status).toBe(409);
    expect((await ticket("old", "opencode")).response.status, "换一个工具另算").toBe(200);
    vi.useFakeTimers({ toFake: ["Date"], now: now + 100 * DAY });
    expect((await ticket("old")).response.status, "下一季重新来").toBe(200);
  });

  it("早先登记、没有登记时间的账号，从第一次来领票那天算起", async () => {
    const now = Date.now();
    await enrolled("early", undefined);
    expect(await (await ticket("early")).response.json()).toMatchObject({ detail: "too new", ready_at: expect.closeTo(now + MIN_AGE, -4) });
    vi.useFakeTimers({ toFake: ["Date"], now: now + MIN_AGE - DAY });
    expect((await ticket("early")).response.status, "再问一次不会重新起算，也不会提前").toBe(403);
    vi.setSystemTime(now + MIN_AGE + DAY);
    expect((await ticket("early")).response.status).toBe(200);
  });

  it("登记那一刻就记下时间：新账号要等满七天", async () => {
    env.CONTROL_ORIGIN = ORIGIN;
    const request = enrollment("newcomer", authorityBinding(ORIGIN, fake.issuer, "gleanit-runtime"));
    const now = Date.now();
    expect((await post("/api/agents/default", request, "newcomer")).status).toBe(200);
    expect(await (await ticket("newcomer")).response.json()).toMatchObject({ detail: "too new", ready_at: expect.closeTo(now + MIN_AGE, -4) });
    vi.useFakeTimers({ toFake: ["Date"], now: now + MIN_AGE + DAY / 24 });
    expect((await ticket("newcomer")).response.status).toBe(200);
  });

  it("领票要有写设备的权限", async () => {
    await enrolled("a", 0);
    const { blinded } = client.blind(randomBytes(32));
    const ask = async (scopes?: string[]) => makeApp(env).request(`${ORIGIN}/api/standing/tickets`, {
      method: "POST", body: JSON.stringify({ agent: "codex", blinded: bytesToHex(blinded) }),
      headers: scopes ? { Authorization: `Bearer ${await fake.signAccess("a", scopes)}` } : {},
    }, env);
    expect((await ask()).status).toBe(401);
    expect((await ask(["gleanit.devices.read"])).status).toBe(403);
    expect((await ask(["gleanit.devices.write"])).status).toBe(200);
  });

  it("上一季的票换季后再收十四天", async () => {
    const turn = Date.UTC(2027, 0, 1);
    vi.useFakeTimers({ toFake: ["Date"], now: turn - DAY });
    await enrolled("a", 0);
    const { vote } = await ticket("a");
    const send = async () => (await post("/api/standing/ratings", { ...vote, score: 4, reasons: 0 })).status;
    vi.setSystemTime(turn + 13 * DAY);
    expect(await send()).toBe(200);
    vi.setSystemTime(turn + 15 * DAY);
    expect(await send()).toBe(410);
  });

  it("注销账号时，领票的记号一起清掉", async () => {
    await enrolled("a", undefined);
    await ticket("a");
    await enrolled("a", 0);
    await ticket("a");
    const marks = () => opened.sqlite.prepare("SELECT key FROM node_kv WHERE key LIKE 'standing:%' ORDER BY key").all().map((row) => row.key);
    expect(marks()).toEqual([`standing:${seasonOf(Date.now())}:codex`, "standing:since"]);
    await recordDeletion("a", env.DEVICE_REGISTRY);
    expect(marks()).toEqual([]);
    expect((await ticket("a")).response.status).toBe(410);
  });

  it("日志里没有来源地址，也没有票面", async () => {
    const said: string[] = [];
    const spies = (["log", "info", "warn", "error", "debug"] as const).map((name) => vi.spyOn(console, name).mockImplementation((...words) => { said.push(words.map(String).join(" ")); }));
    await enrolled("a", 0);
    const { vote, blinded } = await ticket("a");
    const send = (extra: object) => makeApp(env).request(`${ORIGIN}/api/standing/ratings`, {
      method: "POST", body: JSON.stringify({ ...vote, score: 4, reasons: 0, ...extra }), headers: { "cf-connecting-ip": "203.0.113.9" },
    }, env);
    expect((await send({})).status).toBe(200);
    expect((await send({ output: "00".repeat(64) })).status).toBe(403);
    opened.sqlite.exec("DROP TABLE agent_ratings");
    expect((await send({ score: 1 })).status, "库坏了").toBe(503);
    expect((await makeApp(env).request(`${ORIGIN}/api/standing`, { headers: { "cf-connecting-ip": "203.0.113.9" } }, env)).status).toBe(500);
    spies.forEach((spy) => spy.mockRestore());
    for (const secret of ["203.0.113.9", vote!.input, vote!.output, blinded, await subHash("a")]) expect(said.join("\n")).not.toContain(secret);
  });

  it("不登录的两个接口按来源地址限次；登录的那个不受它管", async () => {
    const asked: string[] = [];
    let open = true;
    env.ANONYMOUS_LIMIT = { limit: ({ key }) => { asked.push(key); return Promise.resolve({ success: open }); } };
    const headers = { "cf-connecting-ip": "203.0.113.9" };
    const read = () => makeApp(env).request(`${ORIGIN}/api/standing`, { headers }, env);
    const vote = () => makeApp(env).request(`${ORIGIN}/api/standing/ratings`, { method: "POST", headers, body: "{}" }, env);
    expect([(await read()).status, (await vote()).status]).toEqual([200, 400]);
    open = false;
    expect([(await read()).status, (await vote()).status]).toEqual([429, 429]);
    expect(new Set(asked)).toEqual(new Set(["GET:203.0.113.9", "POST:203.0.113.9"]));
    expect((await ticket("nobody")).response.status).toBe(403);
    delete env.ANONYMOUS_LIMIT;
  });

  it("公布的结果在边缘留五分钟，换个查询串绕不过去", async () => {
    const kept = new Map<string, Response>();
    vi.stubGlobal("caches", { default: {
      match: (key: string) => Promise.resolve(kept.get(key)?.clone()),
      put: (key: string, value: Response) => { kept.set(key, value); return Promise.resolve(); },
    } });
    const read = async (query: string) => makeApp(env).request(`${ORIGIN}/api/standing${query}`, {}, env);
    const first = await read("");
    expect(first.headers.get("cache-control")).toBe("public, max-age=300");
    opened.sqlite.exec("DROP TABLE agent_ratings");
    const again = await read("?x=1");
    vi.unstubAllGlobals();
    expect(again.status).toBe(200);
    expect(await again.json()).toEqual(await first.json());
    expect([...kept.keys()]).toEqual([`${ORIGIN}/api/standing`]);
  });

  it("票投一次；同一张再投是改主意；伪造的、带账号的、多带字段的都不收", async () => {
    await enrolled("a", 0);
    const { vote } = await ticket("a");
    const send = (extra: object, sub?: string) => post("/api/standing/ratings", { ...vote, score: 2, reasons: 16, ...extra }, sub);
    expect((await send({})).status).toBe(200);
    expect((await send({ score: 5, reasons: 3 })).status).toBe(200);
    expect(opened.sqlite.prepare("SELECT agent,score,reasons FROM agent_ratings").all().map((row) => ({ ...row }))).toEqual([{ agent: "codex", score: 5, reasons: 3 }]);
    const changes = () => Number(opened.sqlite.prepare("SELECT total_changes() AS n").get()!.n);
    const before = changes();
    expect((await send({ score: 5, reasons: 3 })).status).toBe(200);
    expect(changes(), "没改就不写库").toBe(before);
    expect((await send({ agent: "opencode" })).status, "给别的工具用").toBe(403);
    expect((await send({ input: "00".repeat(32) })).status).toBe(403);
    expect((await send({ score: 6 })).status).toBe(400);
    expect((await send({ reasons: 128 })).status).toBe(400);
    expect((await send({ note: "多带一句" })).status).toBe(400);
    expect((await send({}, "a")).status).toBe(400);
    expect((await send({ season: "2020Q1" })).status).toBe(410);
    expect((await send({ agent: "someone-new" })).status).toBe(404);
  });

  it("库里找不到账号与评分之间的任何对应", async () => {
    await enrolled("a", 0);
    const { vote, blinded } = await ticket("a");
    await post("/api/standing/ratings", { ...vote, score: 4, reasons: 0 });
    const stored = JSON.stringify(opened.sqlite.prepare("SELECT * FROM agent_ratings").all());
    const issued = JSON.stringify(opened.sqlite.prepare("SELECT * FROM node_kv").all());
    expect(stored).not.toContain(await subHash("a"));
    for (const secret of [vote!.input, vote!.output]) expect(issued + stored).not.toContain(secret);
    expect(issued).not.toContain(blinded);
  });

  it(`不足 ${ENOUGH} 份只说不足；够了给分布、理由与平滑后的分`, async () => {
    const season = seasonOf(Date.now());
    const insert = opened.sqlite.prepare("INSERT INTO agent_ratings VALUES (?,'codex',?,?,?)");
    for (let i = 0; i < ENOUGH - 1; i += 1) insert.run(`r${i}`, season, 5, 1);
    expect((await published()).agents.find((item) => item.id === "codex")!.rated).toBeNull();
    insert.run("last", season, 1, 16 | 64);
    const { rated } = (await published()).agents.find((item) => item.id === "codex")!;
    expect(rated).toMatchObject({ total: 20, scores: [1, 0, 0, 0, 19], score: 3.9 });
    expect(rated!.reasons).toMatchObject({ knows_me: 19, pushy: 1, oversteps: 1, honest: 0 });
  });

  it("算最近四季，再早的不算", async () => {
    const insert = opened.sqlite.prepare("INSERT INTO agent_ratings VALUES (?,'codex',?,5,0)");
    const seasons = [0, 1, 2, 3, 4].map((back) => seasonOf(Date.UTC(new Date().getUTCFullYear(), new Date().getUTCMonth() - back * 3, 1)));
    seasons.forEach((season, back) => { for (let i = 0; i < 10; i += 1) insert.run(`${back}-${i}`, season); });
    expect((await published()).agents.find((item) => item.id === "codex")!.rated).toMatchObject({ total: 40 });
  });

  it("每个工具都带着担保：撤下的写明哪天、为什么", async () => {
    const codex = register.agents.find((item) => item.id === "codex")! as { withdrawn?: { on: string; why: string[] } };
    expect((await published()).agents.every((item) => item.vouch.state === "vouched" && item.vouch.why.length > 0)).toBe(true);
    codex.withdrawn = { on: "2027-02-01", why: ["接入自查不再通过。"] };
    const now = (await published()).agents.find((item) => item.id === "codex")!.vouch;
    delete codex.withdrawn;
    expect(now).toEqual({ state: "withdrawn", on: "2027-02-01", why: ["接入自查不再通过。"] });
  });

  it.each([["没配种子", undefined], ["种子对不上公布的公钥", "08".repeat(32)]])("%s：不盖章，也不占掉这一季的那一张；公布照常", async (_, seed) => {
    env.DEVICE_REGISTRY = registryFor(opened.sqlite, opened.d1, seed);
    await enrolled("a", 0);
    expect((await ticket("a")).response.status).toBe(503);
    expect((await published()).agents).toHaveLength(register.agents.length);
    env.DEVICE_REGISTRY = registryFor(opened.sqlite, opened.d1, SEED);
    expect((await ticket("a")).response.status).toBe(200);
  });

  it("带账号的请求只访问账号自己的 Durable Object 一次", async () => {
    await enrolled("a", 0);
    let visits = 0;
    const inner = env.DEVICE_REGISTRY!;
    env.DEVICE_REGISTRY = { fetch: (owner, request) => { visits += 1; return inner.fetch(owner, request); } };
    const agent = "00000000-0000-4000-8000-000000000001", Authorization = `Bearer ${await fake.signAccess("a")}`;
    env.CONTROL_ORIGIN = ORIGIN;
    for (const [method, path] of [
      ["GET", "/api/me"], ["GET", "/api/devices"], ["GET", "/api/agents/default"], ["GET", `/api/agents/${agent}/roster`],
      ["POST", `/api/agents/${agent}/discovery`], ["POST", `/api/agents/${agent}/rendezvous`],
    ] as const) {
      visits = 0;
      const response = await makeApp(env).request(ORIGIN + path, { method, headers: { Authorization }, ...(method === "POST" ? { body: "{}" } : {}) }, env);
      expect([401, 500]).not.toContain(response.status);
      expect(visits, path).toBe(1);
    }
    visits = 0;
    await ticket("a");
    expect(visits, "领票").toBe(1);
  });
});
