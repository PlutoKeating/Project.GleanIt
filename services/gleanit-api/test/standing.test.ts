// 评分：一人一季对一个工具一份、认不出是谁、改得了主意、刷不动。
import { readFileSync } from "node:fs";
import { URL } from "node:url";
import { bytesToHex, hexToBytes, randomBytes } from "@noble/hashes/utils";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { makeApp } from "../src/app";
import { subHash } from "../src/causally";
import type { Env } from "../src/config";
import { SqliteStorage } from "../src/node/storage";
import { ENOUGH, MIN_AGE, seasonOf } from "../src/standing";
import { client, deriveKey, evaluate, expected, publicKey, readPoint } from "../src/voprf";
import { startFakeIssuer, type FakeIssuer } from "./helpers/causally";
import { openMigratedD1, registryFor } from "./helpers/sqlite-d1";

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
      DB: opened.d1, DEVICE_REGISTRY: registryFor(opened.sqlite, opened.d1), DEVICE_METADATA_ENABLED: "1",
      CAUSALLY_ISSUER: fake.issuer, CAUSALLY_CLIENT_IDS: "gleanit-runtime", ALLOWED_HOSTS: "gleanit.plutokeating.beer",
      APP_ENV: "development", STANDING_SEED: "07".repeat(32),
    };
  });
  afterEach(() => { vi.useRealTimers(); opened.sqlite.close(); });

  const enrolled = async (sub: string, at: number | undefined) =>
    new SqliteStorage(opened.sqlite, await subHash(sub)).put("default", { state: "registered", ...(at === undefined ? {} : { registered_at: at }) });
  const post = async (path: string, body: unknown, sub?: string) => makeApp(env).request(ORIGIN + path, {
    method: "POST", body: JSON.stringify(body),
    headers: { "Content-Type": "application/json", ...(sub ? { Authorization: `Bearer ${await fake.signAccess(sub)}` } : {}) },
  }, env);
  type Published = { season: string; agents: { id: string; keys: Record<string, string>; rated: null | { total: number; scores: number[]; score: number; reasons: Record<string, number> } }[] };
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
    await enrolled("old", undefined);
    const first = await ticket("old");
    expect(first.response.status).toBe(200);
    expect((await post("/api/standing/tickets", { agent: "codex", blinded: first.blinded }, "old")).status).toBe(200);
    expect((await ticket("old")).response.status).toBe(409);
    expect((await ticket("old", "opencode")).response.status, "换一个工具另算").toBe(200);
    vi.useFakeTimers({ toFake: ["Date"], now: now + 100 * DAY });
    expect((await ticket("old")).response.status, "下一季重新来").toBe(200);
  });

  it("票投一次；同一张再投是改主意；伪造的、带账号的、多带字段的都不收", async () => {
    await enrolled("a", undefined);
    const { vote } = await ticket("a");
    const send = (extra: object, sub?: string) => post("/api/standing/ratings", { ...vote, score: 2, reasons: 16, ...extra }, sub);
    expect((await send({})).status).toBe(200);
    expect((await send({ score: 5, reasons: 3 })).status).toBe(200);
    expect(opened.sqlite.prepare("SELECT agent,score,reasons FROM agent_ratings").all().map((row) => ({ ...row }))).toEqual([{ agent: "codex", score: 5, reasons: 3 }]);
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
    await enrolled("a", undefined);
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

  it("没配种子就照实说没准备好", async () => {
    delete env.STANDING_SEED;
    await enrolled("a", undefined);
    expect((await makeApp(env).request(`${ORIGIN}/api/standing`, {}, env)).status).toBe(503);
    expect((await ticket("a")).response.status).toBe(503);
  });
});
