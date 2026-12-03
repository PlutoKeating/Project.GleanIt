import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createTestHarness, type TestHarness } from "wrangler";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

const root = fileURLToPath(new URL("..", import.meta.url).href);
const host = "gleanit.plutokeating.beer";
const digest = (body: Uint8Array | string) => createHash("sha256").update(body).digest("hex");
let sandbox = "";
let harness: TestHarness;
let siteDigest = "";

beforeAll(async () => {
  const website = spawnSync("npm", ["run", "build:pages"], { cwd: join(root, "../../website"), encoding: "utf8" });
  expect(website.status, website.stderr).toBe(0);
  siteDigest = digest(readFileSync(join(root, "../../website/pages-build/client/index.html")));

  sandbox = mkdtempSync(join(tmpdir(), "gleanit-pages-worker-"));
  const built = spawnSync(join(root, "node_modules/.bin/wrangler"), [
    "deploy", "--dry-run", "--config", "wrangler.production.jsonc", "--outdir", sandbox,
  ], { cwd: root, encoding: "utf8", env: { ...process.env, WRANGLER_SEND_METRICS: "false", WRANGLER_HIDE_BANNER: "true" } });
  expect(built.status, built.stderr).toBe(0);
  expect(digest(readFileSync(join(sandbox, "index.js")))).toMatch(/^[0-9a-f]{64}$/);

  harness = createTestHarness({ root, workers: [
    { configPath: "test/fixtures/wrangler.pages-origin.jsonc" },
    { configPath: "test/fixtures/wrangler.pages-worker-contract.jsonc", prebuiltWorkerDir: sandbox },
  ] });
  await harness.listen();
}, 30_000);

afterAll(async () => {
  await harness?.close();
  if (sandbox) rmSync(sandbox, { recursive: true, force: true });
});

const call = (path: string, init: RequestInit = {}) => harness.fetch(
  `https://${host}${path}`,
  init as unknown as Parameters<TestHarness["fetch"]>[1],
);

describe("prebuilt Worker and built Pages request matrix", () => {
  it("test_worker_falls_through_near_miss_without_credential_leak", async () => {
    for (const [path, init, expectedBody] of [
      ["/apiary?keep=1", {}, ""],
      ["/dlx/", { method: "HEAD" }, ""],
      ["/healthcheck?keep=1", { method: "POST", body: "note=preserve-this-body&kind=clean", headers: { "content-type": "application/x-www-form-urlencoded" } }, "note=preserve-this-body&kind=clean"],
      ["/dlx/clean?keep=json", { method: "POST", body: JSON.stringify({ note: "preserve-this-json", kind: "clean" }), headers: { "content-type": "application/json" } }, JSON.stringify({ note: "preserve-this-json", kind: "clean" })],
      ["/?keep=1", { headers: { accept: "text/html" } }, ""],
    ] satisfies Array<[string, RequestInit, string]>) {
      const response = await call(path, init);
      expect(response.status, path).toBe(200);
      expect(response.headers.get("x-preview-origin"), path).toBe("pages");
      expect(response.headers.get("x-origin-url"), path).toBe(path);
      expect(response.headers.get("x-origin-body-sha256"), path).toBe(digest(expectedBody));
      if (init.method !== "HEAD") expect(digest(new Uint8Array(await response.arrayBuffer())), path).toBe(siteDigest);
    }

    for (const [label, body, contentType] of ([
      ["form", "code=body-canary&state=body-canary", "application/x-www-form-urlencoded"],
      ["json-verifier", JSON.stringify({ nested: { code_verifier: "body-canary" } }), "application/json"],
      ["json-authorization", JSON.stringify({ Authorization: "body-canary" }), "application/json"],
      ["json-token", JSON.stringify({ refresh_token: "body-canary" }), "application/json"],
      ["json-password", JSON.stringify({ password: "body-canary" }), "application/json"],
      ["json-secret", JSON.stringify({ client_secret: "body-canary" }), "application/json"],
      ["unsupported", "body-canary", "application/octet-stream"],
      ["oversized", `note=${"x".repeat(65537)}`, "application/x-www-form-urlencoded"],
    ] satisfies Array<[string, string, string]>)) {
      const response = await call(`/apiary?case=${label}`, { method: "POST", body, headers: { "content-type": contentType } });
      expect(response.status, label).toBe(404);
      expect(response.headers.get("x-preview-origin"), label).toBeNull();
      expect(await response.json(), label).toEqual({ detail: "not found" });
    }
  });

  it("test_navigation_mode_cannot_turn_callback_into_spa_html", async () => {
    const callback = await call("/api/auth/events?source=navigate", {
      method: "POST", body: "not-a-jwt", headers: { accept: "text/html", "sec-fetch-mode": "navigate" },
    });
    expect(callback.status).toBe(400);
    expect(callback.headers.get("x-preview-origin")).toBeNull();
    expect(callback.headers.get("content-type")).toMatch(/^application\/json\b/);
    expect(await callback.json()).toEqual({ detail: "invalid event" });

    const health = await call("/health?format=json", { headers: { accept: "text/html", "sec-fetch-mode": "navigate" } });
    expect(health.headers.get("x-preview-origin")).toBeNull();
    expect(await health.json()).toMatchObject({ status: "ok", name: "gleanit-api" });
  });
});
