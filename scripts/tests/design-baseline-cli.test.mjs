import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { test } from "node:test";
import { inspect } from "node:util";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const validator = resolve(root, "scripts/tests/design-baseline.mjs");
const head = execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim();

const run = (...args) => spawnSync(process.execPath, [validator, ...args], { cwd: root, encoding: "utf8" });

const missing = run();
assert.notEqual(missing.status, 0, "missing Task-6 reviewed head must fail");
assert.match(`${missing.stdout}\n${missing.stderr}`, /reviewed head/i);

const mismatch = run("--reviewed-head", "0".repeat(40));
assert.notEqual(mismatch.status, 0, "mismatched Task-6 reviewed head must fail");
assert.match(`${mismatch.stdout}\n${mismatch.stderr}`, /reviewed head/i);

const matched = run("--reviewed-head", head);
assert.equal(matched.status, 0, matched.stderr || matched.stdout);
assert.match(matched.stdout, new RegExp(`design_commit=[0-9a-f]{40} reviewed_head=${head}`));

console.log(`validated required reviewed-head contract at ${head}`);

// Exercise the actual ledger validator without changing its CLI head contract.
const originalArgs = process.argv;
process.argv = [process.execPath, validator, "--reviewed-head", head];
const { validateLedger } = await import("./design-baseline.mjs");
process.argv = originalArgs;
const ledgerText = readFileSync(resolve(root, "docs/qa/product-family-design-baseline.md"), "utf8");
const ledger = JSON.parse(ledgerText.split("<!-- surface-ledger-v1 -->\n```json\n")[1].split("\n```")[0]);

const locations = [
  ["surface entrypoint", (x, value) => { x.surfaces[0].entrypoint = value; }],
  ["runtime evidence", (x, value) => { x.surfaces[0].evidence.runtime = value; }],
  ["nested evidence entrypoint", (x, value) => { x.surfaces[0].evidence.entrypoint = value; }],
  ["array evidence entrypoint", (x, value) => { x.surfaces[0].evidence.extra = [{ entrypoint: value }]; }],
  ["root entrypoint", (x, value) => { x.entrypoint = value; }],
];
const forbiddenPaths = [
  ["Windows backslash", "C:\\canary\\evidence.json"],
  ["Windows slash", "C:/canary/evidence.json"],
  ["UNC", "\\\\canary-server\\share\\evidence.json"],
  ["file URI", "file:///canary/evidence.json"],
  ["protocol relative", "//canary-server/share"],
  ["POSIX", "/srv/canary/evidence.json"],
  ["home tilde", "~/canary/evidence.json"],
  ["named-user tilde", "~canary/evidence.json"],
];
for (const [label, value] of [
  ["angle POSIX", "</srv/SCOPED_CANARY/evidence.json>"],
  ["angle tilde", "<~canary/evidence.json>"],
  ["fullwidth colon POSIX", "evidence：/srv/SCOPED_CANARY/evidence.json"],
  ["fullwidth colon tilde", "evidence：~canary/evidence.json"],
  ["markdown POSIX", "*/srv/SCOPED_CANARY/evidence.json*"],
  ["unicode bracket tilde", "【~canary/evidence.json】"],
]) {
  for (const [location, set] of locations.slice(0, 2)) {
    test(`rejects description boundary ${label} in ${location} with Git checks`, () => {
      const candidate = structuredClone(ledger);
      set(candidate, value);
      assert.throws(() => validateLedger(candidate), /absolute filesystem path/);
    });
  }
}

test("description boundaries preserve routes, relative entries and platform separators", () => {
  for (const entrypoint of ["</app>", "entry：/auth/verify", "./surfaces/web", "scripts/tests/design-baseline.mjs"]) {
    const candidate = structuredClone(ledger);
    candidate.surfaces[0].entrypoint = entrypoint;
    candidate.surfaces[0].evidence.runtime = "Linux / Rust GTK";
    assert.doesNotThrow(() => validateLedger(candidate));
  }
});

for (const [location, set] of locations) {
  for (const [kind, value] of forbiddenPaths) {
    test(`rejects ${kind} in ${location}`, () => {
      const candidate = structuredClone(ledger);
      set(candidate, value);
      assert.throws(() => validateLedger(candidate, { checkGit: false }), /absolute filesystem path/);
    });
  }
}

for (const route of ["/app", "/auth/verify", "/#/devices", "/docs/start/install"]) {
  test(`accepts product route ${route} only at the surface entrypoint`, () => {
    const candidate = structuredClone(ledger);
    candidate.surfaces[0].entrypoint = route;
    assert.doesNotThrow(() => validateLedger(candidate, { checkGit: false }));
    candidate.surfaces[0].evidence.entrypoint = route;
    assert.throws(() => validateLedger(candidate, { checkGit: false }), /absolute filesystem path/);
  });
}

test("validates the current repository-relative and host-flow entrypoint descriptions", () => {
  assert.doesNotThrow(() => validateLedger(ledger));
});

for (const [label, value] of [
  ["route plus POSIX", "/app and /srv/canary/evidence.json"],
  ["repository entry plus tilde", "surfaces/web (~canary/evidence.json)"],
]) {
  test(`rejects an absolute path mixed into an entrypoint: ${label}`, () => {
    const candidate = structuredClone(ledger);
    candidate.surfaces[0].entrypoint = value;
    assert.throws(() => validateLedger(candidate, { checkGit: false }), /absolute filesystem path/);
  });
}

test("does not inherit a route exemption through an entrypoint object or array", () => {
  for (const value of [{ entrypoint: "/app" }, ["/app"]]) {
    const candidate = structuredClone(ledger);
    candidate.surfaces[0].entrypoint = value;
    assert.throws(() => validateLedger(candidate, { checkGit: false }), /absolute filesystem path|entrypoint/);
  }
});

test("path rejection diagnostics do not echo the synthetic canary", () => {
  const candidate = structuredClone(ledger);
  candidate.surfaces[0].evidence.runtime = "/srv/PATH_CANARY_DO_NOT_ECHO/evidence.json";
  assert.throws(() => validateLedger(candidate, { checkGit: false }), (error) => {
    assert.match(error.message, /absolute filesystem path/);
    assert.doesNotMatch(inspect(error), /PATH_CANARY_DO_NOT_ECHO/);
    return true;
  });
});
