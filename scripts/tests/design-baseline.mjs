import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const LEDGER = resolve(ROOT, "docs/qa/product-family-design-baseline.md");
const PRODUCT_HEAD = "6fbb62b5efce3439f35d27133b32bade348a7b92";
const ROLLBACK = "15a0a82ac7cf05805c414d6380d72b1e04cea669";
const SOURCE = Object.freeze({ commit: "bee7e7bd17dbdf5f2da674034c3d5265c735d0a2", gitTree: "e08476f2e00d3a63790d2c29d8abe52e56b11964", fileSetSha256: "4f8b478bf2b5932ce537dddf7edf95182c5bbc062d6c5bd5662bcffaa06757c8" });
const ARTIFACT = "qz-gleanit-1";
const REQUIRED = Object.freeze({
  "gleanit-website": ["auxiliary", "verified_auxiliary", null],
  "gleanit-loopback-web-governance": ["auxiliary", "verified_auxiliary", null],
  "gleanit-linux-gtk-governance": ["auxiliary", "verified_auxiliary", null],
  "gleanit-linux-host-flow": ["formal", "pending_runtime_evidence", "apps-design Task 9"],
  "gleanit-macos-shell": ["excluded", "out_of_release_scope", null],
  "gleanit-windows-shell": ["excluded", "out_of_release_scope", null],
  "gleanit-mobile": ["excluded", "out_of_release_scope", null],
});

function markedJson(text) {
  const marker = "<!-- surface-ledger-v1 -->\n```json\n";
  const from = text.indexOf(marker);
  assert.notEqual(from, -1, "missing surface-ledger-v1 marker");
  const start = from + marker.length;
  const end = text.indexOf("\n```", start);
  assert.notEqual(end, -1, "surface-ledger-v1 JSON is not closed");
  return JSON.parse(text.slice(start, end));
}

function assertCommitExists(commit, label) {
  assert.match(commit, /^[0-9a-f]{40}$/, `${label} must be a full commit`);
  execFileSync("git", ["cat-file", "-e", `${commit}^{commit}`], { cwd: ROOT, stdio: "pipe" });
}

function assertNoPrivateEvidence(text) {
  assert.doesNotMatch(text, /(?:\/home\/|\/tmp\/|\/Users\/|[A-Za-z]:[\\/])/, "absolute filesystem path in ledger");
  assert.doesNotMatch(text, /(?:authorization\s*[:=]\s*bearer|bearer\s+[A-Za-z0-9._-]{8,}|access[_ -]?token\s*[:=]|refresh[_ -]?token\s*[:=]|client[_ -]?secret\s*[:=]|api[_ -]?key\s*[:=]|-----BEGIN [A-Z ]*PRIVATE KEY-----)/i, "credential material in ledger");
  assert.doesNotMatch(text, /[?&](?:code|state)=[^\s"'&]+/i, "OAuth query value in ledger");
  assert.doesNotMatch(text, /"(?:sub|raw_sub|subject|user_content|transcript|prompt|jennifer_private(?:_memory|_persona)?|private_canary)"\s*:/i, "private evidence field in ledger");
  assert.doesNotMatch(text, /\bsub\s*=\s*[^\s,;]+/i, "raw sub in ledger");
  assert.doesNotMatch(text, /Jennifer[^.\n]{0,48}(?:private|persona|memory|canary)/i, "Jennifer private content in ledger");
}

function assertRealRuntimeEvidence(row) {
  const evidence = row.evidence?.real_runtime;
  assert.equal(typeof evidence, "object", `${row.surface_id} verified without real_runtime evidence`);
  for (const key of ["runtime", "main_task", "negative_task", "artifact_digest", "command", "result", "accessibility"]) {
    assert.equal(typeof evidence?.[key], "string", `${row.surface_id} real_runtime.${key} is required`);
    assert.ok(evidence[key].trim(), `${row.surface_id} real_runtime.${key} is empty`);
  }
  assert.deepEqual(evidence.themes, ["dark", "morning"], `${row.surface_id} needs both themes`);
  assert.equal(typeof evidence.screenshots?.dark, "string", `${row.surface_id} needs a dark screenshot digest`);
  assert.equal(typeof evidence.screenshots?.morning, "string", `${row.surface_id} needs a morning screenshot digest`);
}

function validateLedger(ledger, { checkGit = true } = {}) {
  assert.equal(ledger.schema_version, 1);
  assert.equal(ledger.product, "GleanIt");
  assert.equal(ledger.product_head, PRODUCT_HEAD, "stale GleanIt product_head");
  assert.deepEqual(ledger.source, SOURCE, "source provenance drift");
  assert.equal(ledger.verifier_command, "sha256sum -c packages/design-system/SHA256SUMS", "verifier command drift");
  const rows = ledger.surfaces;
  assert.ok(Array.isArray(rows), "surfaces must be an array");
  const ids = rows.map((row) => row.surface_id);
  assert.equal(new Set(ids).size, ids.length, "duplicate surface row");
  assert.deepEqual([...ids].sort(), Object.keys(REQUIRED).sort(), "missing or unexpected surface row");
  for (const row of rows) {
    const expected = REQUIRED[row.surface_id];
    for (const key of ["surface_id", "entrypoint", "platform", "class", "owner_task", "state", "evidence", "source_commit", "design_commit", "artifact_version", "rollback_commit"]) assert.ok(Object.hasOwn(row, key), `${row.surface_id ?? "row"} missing ${key}`);
    assert.equal(row.class, expected[0], `${row.surface_id} class drift`);
    assert.equal(row.state, expected[1], `${row.surface_id} unsupported state`);
    assert.equal(typeof row.owner_task, "string", `${row.surface_id} missing owner task`);
    assert.ok(row.owner_task.trim(), `${row.surface_id} missing owner task`);
    assert.equal(row.source_commit, SOURCE.commit, `${row.surface_id} source commit drift`);
    assert.equal(row.design_commit, PRODUCT_HEAD, `${row.surface_id} stale design commit`);
    assert.equal(row.artifact_version, ARTIFACT, `${row.surface_id} artifact drift`);
    assert.equal(row.rollback_commit, ROLLBACK, `${row.surface_id} missing rollback commit`);
    assert.equal(typeof row.evidence, "object", `${row.surface_id} evidence must be an object`);
    for (const key of ["platform", "runtime", "verification"]) {
      assert.equal(typeof row.evidence[key], "string", `${row.surface_id} evidence.${key} is required`);
      assert.ok(row.evidence[key].trim(), `${row.surface_id} evidence.${key} is empty`);
    }
    if (row.class === "formal") {
      assert.equal(row.owner_task, expected[2], `${row.surface_id} missing downstream apps-design owner`);
      assert.ok(["pending_runtime_evidence", "pending_implementation_and_runtime_evidence", "missing_implementation", "verified"].includes(row.state), `${row.surface_id} unsupported formal claim`);
      if (row.state === "verified") assertRealRuntimeEvidence(row);
    } else {
      assert.notEqual(row.state, "verified", `${row.surface_id} non-formal row cannot satisfy formal support`);
      assert.notEqual(row.formal_support, true, `${row.surface_id} non-formal row cannot satisfy formal support`);
    }
  }
  if (checkGit) {
    assertCommitExists(ledger.product_head, "product_head");
    assertCommitExists(ROLLBACK, "rollback_commit");
  }
}

function validFixture() {
  return { schema_version: 1, product: "GleanIt", product_head: PRODUCT_HEAD, verifier_command: "sha256sum -c packages/design-system/SHA256SUMS", source: { ...SOURCE }, surfaces: Object.entries(REQUIRED).map(([surface_id, [className, state, formalOwner]]) => ({ surface_id, entrypoint: "repository-relative or product route", platform: "synthetic validator fixture", class: className, owner_task: formalOwner ?? "design-baseline Task 5", state, evidence: { platform: "pending", runtime: "pending", verification: "pending" }, source_commit: SOURCE.commit, design_commit: PRODUCT_HEAD, artifact_version: ARTIFACT, rollback_commit: ROLLBACK })) };
}

function rejects(label, mutate, pattern) {
  const candidate = structuredClone(validFixture());
  mutate(candidate);
  assert.throws(() => validateLedger(candidate, { checkGit: false }), pattern, label);
}

rejects("duplicate rows", (x) => x.surfaces.push(x.surfaces[0]), /duplicate/);
rejects("missing rows", (x) => x.surfaces.pop(), /missing or unexpected/);
rejects("class drift", (x) => { x.surfaces[3].class = "auxiliary"; }, /class drift/);
rejects("stale product commit", (x) => { x.product_head = ROLLBACK; }, /stale GleanIt product_head/);
rejects("stale design commit", (x) => { x.surfaces[0].design_commit = ROLLBACK; }, /stale design commit/);
rejects("missing rollback", (x) => { x.surfaces[0].rollback_commit = ""; }, /missing rollback/);
rejects("missing owner", (x) => { x.surfaces[3].owner_task = ""; }, /missing owner/);
rejects("source verifier drift", (x) => { x.verifier_command = "true"; }, /verifier command drift/);
rejects("missing evidence metadata", (x) => { delete x.surfaces[0].evidence.platform; }, /evidence\.platform/);
rejects("auxiliary substitution", (x) => { x.surfaces[0].formal_support = true; }, /cannot satisfy formal/);
rejects("false verified", (x) => { x.surfaces[3].state = "verified"; }, /unsupported state|real_runtime/);
assert.throws(() => assertRealRuntimeEvidence({ surface_id: "formal", evidence: {} }), /real_runtime/);
assert.throws(() => assertNoPrivateEvidence("evidence: /home/person/private.json"), /absolute/);
assert.throws(() => assertNoPrivateEvidence("Authorization: Bearer secret-value"), /credential/);
assert.throws(() => assertNoPrivateEvidence('{"user_content":"private"}'), /private evidence/);

const raw = readFileSync(LEDGER, "utf8");
assertNoPrivateEvidence(raw);
validateLedger(markedJson(raw));
assert.match(raw, new RegExp("Candidate HEAD: `" + PRODUCT_HEAD + "`"), "Candidate HEAD prose is stale");
assert.match(raw, new RegExp("Rollback commit: `" + ROLLBACK + "`"), "Rollback commit prose is stale");
console.log(`validated ${Object.keys(REQUIRED).length} GleanIt design-baseline rows at ${PRODUCT_HEAD}`);
