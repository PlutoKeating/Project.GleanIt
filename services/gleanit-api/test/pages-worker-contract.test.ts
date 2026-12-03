import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { makeApp } from "../src/app";
import type { Env } from "../src/config";
import { dispatch } from "../src/index";

const root = fileURLToPath(new URL("..", import.meta.url).href);
const host = "gleanit.plutokeating.beer";
const digest = (body: Uint8Array | string) => createHash("sha256").update(body).digest("hex");
const siteBody = readFileSync(fileURLToPath(new URL("../../../website/pages-build/client/index.html", import.meta.url).href));
const siteDigest = digest(siteBody);
const env = {
  DEVICE_METADATA_ENABLED: "1", APP_ENV: "production", APP_VERSION: "contract-test",
  ALLOWED_HOSTS: host, CORS_ORIGINS: `https://${host}`,
  CAUSALLY_ISSUER: "https://issuer.invalid", CAUSALLY_CLIENT_IDS: "gleanit-runtime,gleanit-web", DB: {},
} as unknown as Env;
let sandbox = "";
let workerDigest = "";
let pagesCalls: Array<{ url: string; method: string; body: string }> = [];
let originalRequest: Request | undefined;

beforeAll(() => {
  sandbox = mkdtempSync(join(tmpdir(), "gleanit-pages-worker-"));
  const built = spawnSync(join(root, "node_modules/.bin/wrangler"), [
    "deploy", "--dry-run", "--config", "wrangler.production.jsonc", "--outdir", sandbox,
  ], { cwd: root, encoding: "utf8", env: { ...process.env, WRANGLER_SEND_METRICS: "false", WRANGLER_HIDE_BANNER: "true" } });
  expect(built.status, built.stderr).toBe(0);
  workerDigest = digest(readFileSync(join(sandbox, "index.js")));
  expect(workerDigest).toMatch(/^[0-9a-f]{64}$/);
  expect(workerDigest).not.toBe(siteDigest);
}, 30_000);

afterAll(() => {
  if (sandbox) rmSync(sandbox, { recursive: true, force: true });
});

const backend = (request: Request, runtime: Env, ctx: ExecutionContext) => makeApp(runtime).fetch(request, runtime, ctx);
const pages = async (request: Request) => {
  expect(request).toBe(originalRequest);
  const url = new URL(request.url);
  if (request.headers.has("authorization") || request.headers.has("cookie") ||
    [...url.searchParams.keys()].some((key) => ["code", "state"].includes(key.toLowerCase()))) {
    throw new Error(`credential leaked to Pages: ${url.pathname}`);
  }
  pagesCalls.push({ url: request.url, method: request.method, body: await request.clone().text() });
  return new Response(request.method === "HEAD" ? null : siteBody, {
    status: 200,
    headers: { "content-type": "text/html; charset=utf-8", "x-pages-digest": siteDigest },
  });
};
const call = (path: string, init: RequestInit = {}) => {
  const request = new Request(`https://${host}${path}`, init);
  originalRequest = request;
  return dispatch(request, env, {} as ExecutionContext, backend, pages);
};

describe("built Pages/Worker request matrix", () => {
  it("test_worker_falls_through_near_miss_without_credential_leak", async () => {
    pagesCalls = [];
    for (const [path, init] of [
      ["/apiary?keep=1", {}],
      ["/dlx/", { method: "HEAD" }],
      ["/healthcheck?keep=1", { method: "POST", body: "preserve-this-body" }],
      ["/?keep=1", { headers: { accept: "text/html" } }],
    ] satisfies Array<[string, RequestInit]>) {
      const response = await call(path, init);
      expect(response.status, path).toBe(200);
      expect(response.headers.get("x-pages-digest"), path).toBe(siteDigest);
      if (init.method !== "HEAD") expect(digest(new Uint8Array(await response.arrayBuffer())), path).toBe(siteDigest);
    }
    expect(pagesCalls.map(({ url, method, body }) => ({ path: new URL(url).pathname + new URL(url).search, method, body }))).toEqual([
      { path: "/apiary?keep=1", method: "GET", body: "" },
      { path: "/dlx/", method: "HEAD", body: "" },
      { path: "/healthcheck?keep=1", method: "POST", body: "preserve-this-body" },
      { path: "/?keep=1", method: "GET", body: "" },
    ]);

    for (const [path, headers] of ([
      ["/apiary", { authorization: "Bearer secret" }],
      ["/dlx/file", { cookie: "session=secret" }],
      ["/healthcheck?code=secret&state=secret", { accept: "text/html", "sec-fetch-mode": "navigate" }],
    ] satisfies Array<[string, HeadersInit]>)) {
      const response = await call(path, { headers });
      expect(response.status, path).toBe(404);
      expect(response.headers.get("content-type"), path).toMatch(/^application\/json\b/);
      expect(await response.json(), path).toEqual({ detail: "not found" });
    }
    expect(pagesCalls).toHaveLength(4);
  });

  it("test_navigation_mode_cannot_turn_callback_into_spa_html", async () => {
    const callback = await call("/api/auth/events?source=navigate", {
      method: "POST", body: "not-a-jwt", headers: { accept: "text/html", "sec-fetch-mode": "navigate" },
    });
    expect(callback.status).toBe(400);
    expect(callback.headers.get("content-type")).toMatch(/^application\/json\b/);
    expect(await callback.json()).toEqual({ detail: "invalid event" });

    for (const [path, method] of [["/api", "GET"], ["/api/", "GET"], ["/dl", "POST"], ["/health?format=json", "GET"], ["/health/", "HEAD"]] as const) {
      const response = await call(path, { method, headers: { accept: "application/json" } });
      expect(response.headers.get("x-pages-digest"), path).toBeNull();
      if (path === "/dl") expect(response.status, path).toBe(405);
      else expect(response.headers.get("content-type"), path).toMatch(/^application\/json\b/);
    }
    const health = await call("/health?format=json", { headers: { accept: "text/html", "sec-fetch-mode": "navigate" } });
    expect(await health.json()).toMatchObject({ status: "ok", name: "gleanit-api" });
  });
});
