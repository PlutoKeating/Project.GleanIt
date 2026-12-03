import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { dirname, resolve } from "node:path";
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
