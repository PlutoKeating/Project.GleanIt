#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$ROOT"

node --input-type=module <<'EOF'
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const APPROVED_COMMIT = "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2";
const APPROVED_TREE = "e08476f2e00d3a63790d2c29d8abe52e56b11964";
const APPROVED_FILE_SET = "b18bdf64d39942594c390be8098a7a9cf3d4552a48eabc9034e44306ca68cd5b";
const HISTORICAL_FILE_SET = "4f8b478bf2b5932ce537dddf7edf95182c5bbc062d6c5bd5662bcffaa06757c8";
const PRODUCT_HEAD = "6fbb62b5efce3439f35d27133b32bade348a7b92";

function markedJson(file, marker) {
  const text = readFileSync(file, "utf8");
  const start = `<!-- ${marker} -->\n\`\`\`json\n`;
  const from = text.indexOf(start);
  assert.notEqual(from, -1, `${file} must contain ${marker}`);
  const bodyStart = from + start.length;
  const to = text.indexOf("\n```", bodyStart);
  assert.notEqual(to, -1, `${file} must close ${marker}`);
  return JSON.parse(text.slice(bodyStart, to));
}

function validateLedger(rows) {
  assert.equal(new Set(rows.map((row) => row.surface_id)).size, rows.length, "surface_id values must be unique");
  for (const row of rows) {
    for (const key of ["surface_id", "entrypoint", "platform", "class", "source_commit", "design_commit", "artifact_version", "rollback_commit", "owner_task", "state", "evidence"]) assert.ok(Object.hasOwn(row, key), `${row.surface_id ?? "row"} is missing ${key}`);
    assert.ok(["formal", "auxiliary", "transitional", "excluded", "missing"].includes(row.class));
    if (row.class === "formal") {
      assert.equal(typeof row.evidence.platform, "string", `${row.surface_id} needs platform evidence`);
      assert.equal(typeof row.evidence.runtime, "string", `${row.surface_id} needs runtime evidence`);
    }
  }
}

const source = markedJson("packages/design-system/README.md", "design-source-v1");
assert.equal(source.schemaVersion, 1);
assert.equal(source.repository, "profile-readme");
assert.equal(source.directory, "Quetzalcoatl design system");
assert.equal(source.commit, APPROVED_COMMIT);
assert.match(source.commit, /^[0-9a-f]{40}$/);
assert.equal(source.gitTree, APPROVED_TREE);
assert.match(source.gitTree, /^[0-9a-f]{40}$/);
assert.equal(source.fileSetSha256, APPROVED_FILE_SET);
const paths = source.files.map(({ path }) => path);
assert.deepEqual(paths, [...paths].sort());
assert.ok(paths.every((path) => !path.startsWith("/") && !/^[A-Za-z]:[\\/]/.test(path)));

const sums = readFileSync("packages/design-system/SHA256SUMS", "utf8").trim().split("\n").map((line) => {
  const match = line.match(/^([0-9a-f]{64})  (.+)$/);
  assert.ok(match, `invalid SHA256SUMS row: ${line}`);
  assert.match(match[2], /^packages\/design-system\//, `checksum path must be repository-relative: ${match[2]}`);
  return { sha256: match[1], path: match[2].slice("packages/design-system/".length) };
}).sort((a, b) => a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
assert.deepEqual(sums, source.files.map(({ path, sha256 }) => ({ path, sha256 })));
for (const file of source.files) {
  const bytes = readFileSync(resolve("packages/design-system", file.path));
  assert.equal(bytes.length, file.bytes, file.path);
  assert.equal(createHash("sha256").update(bytes).digest("hex"), file.sha256, file.path);
}
const rows = source.files.map(({ path, sha256 }) => `${path}\0${sha256}\n`).join("");
assert.equal(createHash("sha256").update(rows).digest("hex"), source.fileSetSha256);

const ledger = markedJson("docs/qa/product-family-design-baseline.md", "surface-ledger-v1");
validateLedger(ledger.surfaces);
assert.throws(() => validateLedger([ledger.surfaces[0], ledger.surfaces[0]]), /unique/);
assert.throws(() => validateLedger([{ ...ledger.surfaces.find((row) => row.class === "formal"), evidence: {} }]), /platform evidence/);
assert.equal(ledger.product_head, PRODUCT_HEAD);
assert.equal(ledger.source.commit, APPROVED_COMMIT);
assert.equal(ledger.source.gitTree, APPROVED_TREE);
assert.equal(ledger.source.fileSetSha256, HISTORICAL_FILE_SET);
assert.equal(ledger.verifier_command, "sha256sum -c packages/design-system/SHA256SUMS");

console.log(`verified ${source.files.length} design files and ${ledger.surfaces.length} GleanIt surfaces`);
EOF

sha256sum -c packages/design-system/SHA256SUMS
