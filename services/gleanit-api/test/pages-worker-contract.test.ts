import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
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

  const production = JSON.parse(readFileSync(join(root, "wrangler.production.jsonc"), "utf8"));
  delete production.$schema;
  production.main = join(root, "src/index.ts");
  production.d1_databases[0].migrations_dir = join(root, "migrations");
  production.services = [{ binding: "PAGES_ORIGIN", service: "gleanit-pages-origin" }];
  const runtimeConfig = join(sandbox, "wrangler.production.contract.jsonc");
  writeFileSync(runtimeConfig, JSON.stringify(production));

  harness = createTestHarness({ root, workers: [
    { configPath: "test/fixtures/wrangler.pages-origin.jsonc" },
    { configPath: runtimeConfig, prebuiltWorkerDir: sandbox },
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
async function multipartInit(form: FormData): Promise<{ init: RequestInit; bytes: Uint8Array }> {
  const encoded = new Request("https://fixture.invalid/", { method: "POST", body: form });
  const bytes = new Uint8Array(await encoded.arrayBuffer());
  return { bytes, init: { method: "POST", body: bytes, headers: { "content-type": encoded.headers.get("content-type")! } } };
}

describe("prebuilt Worker and built Pages request matrix", () => {
  it("test_worker_falls_through_near_miss_without_credential_leak", async () => {
    for (const [path, init, expectedBody] of [
      ["/apiary?keep=1", {}, ""],
      ["/dlx/", { method: "HEAD" }, ""],
      ["/healthcheck?keep=1", { method: "POST", body: "note=preserve-this-body&kind=clean", headers: { "content-type": "application/x-www-form-urlencoded" } }, "note=preserve-this-body&kind=clean"],
      ["/dlx/clean?keep=json", { method: "POST", body: JSON.stringify({ note: "preserve-this-json", kind: "clean" }), headers: { "content-type": "application/json" } }, JSON.stringify({ note: "preserve-this-json", kind: "clean" })],
      ["/apiary?keep=binary", { method: "POST", body: new Uint8Array([0, 1, 2, 127, 255]), headers: { "content-type": "application/octet-stream" } }, new Uint8Array([0, 1, 2, 127, 255])],
      ["/?keep=1", { headers: { accept: "text/html" } }, ""],
    ] satisfies Array<[string, RequestInit, string | Uint8Array]>) {
      const response = await call(path, init);
      expect(response.status, path).toBe(200);
      expect(response.headers.get("x-preview-origin"), path).toBe("pages");
      expect(response.headers.get("x-origin-url"), path).toBe(path);
      expect(response.headers.get("x-origin-body-sha256"), path).toBe(digest(expectedBody));
      if (init.method !== "HEAD") expect(digest(new Uint8Array(await response.arrayBuffer())), path).toBe(siteDigest);
    }

    const cleanMultipart = new FormData();
    cleanMultipart.append("note", "preserve multipart");
    cleanMultipart.append("attachment", new Blob([new Uint8Array([0, 1, 2, 255])]), "clean.bin");
    const cleanMultipartEncoded = await multipartInit(cleanMultipart);
    const cleanMultipartDigest = digest(cleanMultipartEncoded.bytes);
    const cleanMultipartResponse = await call("/apiary?keep=multipart", cleanMultipartEncoded.init);
    expect(cleanMultipartResponse.status).toBe(200);
    expect(cleanMultipartResponse.headers.get("x-preview-origin")).toBe("pages");
    expect(cleanMultipartResponse.headers.get("x-origin-body-sha256")).toBe(cleanMultipartDigest);

    for (const [label, body, contentType] of ([
      ["form", "code=body-canary&state=body-canary", "application/x-www-form-urlencoded"],
      ["json-verifier", JSON.stringify({ nested: { code_verifier: "body-canary" } }), "application/json"],
      ["json-authorization", JSON.stringify({ Authorization: "body-canary" }), "application/json"],
      ["json-token", JSON.stringify({ refresh_token: "body-canary" }), "application/json"],
      ["json-password", JSON.stringify({ password: "body-canary" }), "application/json"],
      ["json-secret", JSON.stringify({ client_secret: "body-canary" }), "application/json"],
      ["json-duplicate-hidden-secret", '{"nested":{"client_secret":"body-canary"},"\\u006eested":1}', "application/json"],
      ["unsupported-sensitive", "client_secret=body-canary", "application/octet-stream"],
      ["oversized", `note=${"x".repeat(65537)}`, "application/x-www-form-urlencoded"],
    ] satisfies Array<[string, string, string]>)) {
      const response = await call(`/apiary?case=${label}`, { method: "POST", body, headers: { "content-type": contentType } });
      expect(response.status, label).toBe(404);
      expect(response.headers.get("x-preview-origin"), label).toBeNull();
      expect(await response.json(), label).toEqual({ detail: "not found" });
    }

    for (const [path, init] of [
      ["/apiary?header=authorization", { headers: { authorization: "Bearer header-canary" } }],
      ["/dlx/?header=cookie", { headers: { cookie: "session=header-canary" } }],
      ["/healthcheck?code=query-canary&state=query-canary", {}],
    ] satisfies Array<[string, RequestInit]>) {
      const response = await call(path, init);
      expect(response.status, path).toBe(404);
      expect(response.headers.get("x-preview-origin"), path).toBeNull();
      expect(await response.json(), path).toEqual({ detail: "not found" });
    }

    for (const field of ["code", "state", "code_verifier", "Authorization", "refresh_token", "password", "client_secret", "profile[code]"]) {
      const form = new FormData();
      form.append(field, "multipart-canary");
      const response = await call(`/apiary?multipart=${encodeURIComponent(field)}`, (await multipartInit(form)).init);
      expect(response.status, field).toBe(404);
      expect(response.headers.get("x-preview-origin"), field).toBeNull();
      expect(await response.json(), field).toEqual({ detail: "not found" });
    }
    const malformed = await call("/apiary?multipart=malformed", { method: "POST", body: "--broken", headers: { "content-type": "multipart/form-data; boundary=missing" } });
    expect(malformed.status).toBe(404);
    expect(malformed.headers.get("x-preview-origin")).toBeNull();
    const oversized = new FormData();
    oversized.append("note", "x".repeat(65537));
    const oversizedResponse = await call("/apiary?multipart=oversized", (await multipartInit(oversized)).init);
    expect(oversizedResponse.status).toBe(404);
    expect(oversizedResponse.headers.get("x-preview-origin")).toBeNull();
  });

  it("keeps every exact dynamic variant on the prebuilt Worker", async () => {
    for (const family of ["/api", "/health"]) {
      for (const path of [family, `${family}?q=1`, `${family}/`, `${family}/?q=1`, `${family}/missing`, `${family}/missing?q=1`, `${family}/missing/`, `${family}/missing/?q=1`]) {
        const response = await call(path, { headers: { accept: "application/json" } });
        expect(response.headers.get("x-preview-origin"), path).toBeNull();
        expect(response.headers.get("content-type"), path).toMatch(/^application\/json\b/);
      }
    }
  });

  it("serves release-kit's release routes under /dl and /api", async () => {
    // The local RELEASES bucket is empty: every route that reads the index says the release store is unavailable.
    for (const [path, status] of [
      ["/dl", 404], ["/dl?q=1", 404], ["/dl/", 404], ["/dl/?q=1", 404],
      ["/dl/missing", 404], ["/dl/missing?q=1", 404], ["/dl/missing/", 404], ["/dl/v2.3.3/gleanit-2.3.3-linux-x64.tar.gz", 404],
      ["/dl/gleanit-2.3.4-linux-x64.tar.gz", 503], ["/dl/gleanit-2.3.4.SHA256SUMS", 503], ["/dl/gleanit-2.3.4.SHA256SUMS.sig", 503],
      ["/dl/latest/linuxx64", 503], ["/dl/latest/linuxarm64?channel=preview", 503], ["/dl/latest/windows", 404],
      ["/api/version", 503], ["/api/releases/channels", 503],
    ] as const) {
      for (const method of ["GET", "HEAD"] as const) {
        const response = await call(path, { method });
        expect(response.status, `${method} ${path}`).toBe(status);
        expect(response.headers.get("x-preview-origin"), `${method} ${path}`).toBeNull();
        expect(response.headers.get("content-type"), `${method} ${path}`).toMatch(/^application\/json/);
        expect(response.headers.get("cache-control"), `${method} ${path}`).toBe("private, no-store");
      }
    }
    for (const path of ["/dl/gleanit-2.3.4-linux-x64.tar.gz", "/api/version"]) {
      const response = await call(path, { method: "POST" });
      expect(response.status, `POST ${path}`).toBe(404);
    }
    // The old distribution API is gone.
    expect((await call("/api/distribution/v1/channels/stable/linux-x64")).status).toBe(404);
    // The writer refuses a request without its token.
    expect((await call("/api/release-write/state")).status).toBe(403);
  });

  it("serves static and lexical near-miss routes from built Pages", async () => {
    for (const path of ["/", "/install", "/docs", "/download", "/apiary", "/apiary/", "/dlx", "/dlx/", "/healthcheck", "/healthcheck/"]) {
      const response = await call(path);
      expect(response.status, path).toBe(200);
      expect(response.headers.get("x-preview-origin"), path).toBe("pages");
      expect(digest(new Uint8Array(await response.arrayBuffer())), path).toBe(siteDigest);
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
