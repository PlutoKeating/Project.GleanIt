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
const REVIEWED_HEAD = requireReviewedHead(process.argv.slice(2));
const PLACEHOLDER_CASES = Object.freeze([
  ["runtime", "Linux runtime pending"],
  ["main_task", "main task not run"],
  ["negative_task", "status unverified"],
  ["accessibility", "accessibility TODO later"],
  ["runtime", "not-run"],
  ["main_task", "Main   Task   NoT   RuN"],
  ["negative_task", "status-UnVeRiFiEd-after retry"],
]);
const PLACEHOLDER_STATUS = /(?:\bpending\b|\bfailed\b|\bfailure\b|\bunknown\b|\bnone\b|\bnull\b|\bn\/?a\b|\bnot(?:[\s-]+yet)?[\s-]+run\b|\btodo\b|\btbd\b|\bplaceholder\b|\bunverified\b)/i;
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

function requireReviewedHead(args) {
  assert.equal(args.length, 2, "Task-6 reviewed head is required: --reviewed-head <git-sha>");
  assert.equal(args[0], "--reviewed-head", "Task-6 reviewed head is required: --reviewed-head <git-sha>");
  assert.match(args[1], /^[0-9a-f]{40}$/, "Task-6 reviewed head must be a full lowercase Git commit");
  const actual = execFileSync("git", ["rev-parse", "HEAD"], { cwd: ROOT, encoding: "utf8" }).trim();
  assert.equal(args[1], actual, `Task-6 reviewed head mismatch: current HEAD is ${actual}`);
  return actual;
}

function assertNoCredentialMaterial(value) {
  const text = typeof value === "string" ? value : JSON.stringify(value);
  assert.doesNotMatch(text, /(?:authorization\s*[:=]\s*(?:bearer|product)|\bbearer)\s+[A-Za-z0-9._~+\/-]{8,}|-----BEGIN [A-Z ]*PRIVATE KEY-----/i, "credential material in ledger");
  assert.doesNotMatch(text, /\beyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\b|\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-(?:proj-)?[A-Za-z0-9_-]{20,}|AKIA[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}|xox[baprs]-[A-Za-z0-9-]{10,})\b/, "credential material in ledger");
  assert.doesNotMatch(text, /(?:password|passwd|pwd|secret|client[_ -]?secret|api[_ -]?key|access[_ -]?token|refresh[_ -]?token|id[_ -]?token|auth[_ -]?token|token)["']?\s*[:=]\s*["']?[^\s,"';}]{4,}/i, "credential material in ledger");
  assert.doesNotMatch(text, /[?&](?:code|state|code_verifier|verifier)=[^\s"'&]+|\b(?:oauth[_ -]?(?:code|state|verifier)|code[_ -]?verifier)\s*[:=]\s*[^\s,"';&]+/i, "OAuth query value in ledger");
  assert.doesNotMatch(text, /"(?:sub|raw_sub|subject|user_content|transcript|prompt|jennifer_private(?:_memory|_persona)?|private_canary)"\s*:/i, "private evidence field in ledger");
  assert.doesNotMatch(text, /\bsub\s*[:=]\s*[^\s,;"}]+/i, "raw sub in ledger");
  assert.doesNotMatch(text, /Jennifer[^.\n]{0,80}(?:private|persona|memory|canary|hidden prompt)|(?:private|persona|memory|canary|hidden prompt)[^.\n]{0,80}Jennifer/i, "Jennifer private content in ledger");
}

// Route examples are allowed only in the surface entrypoint, never in evidence.
const PRODUCT_ROUTES = new Set(["/app", "/auth/verify", "/#/devices", "/docs/start/install"]);

function assertNoAbsoluteEvidencePath(value, path = []) {
  if (typeof value === "string") {
    // Do not include rejected path values in assertion diagnostics.
    assert.ok(!/[A-Za-z]:[\\/]|\\{2,}[^\\\s"]+\\{1,}[^\\\s"]+|\bfile:/i.test(value), "absolute filesystem path in ledger");
    // Match after description punctuation, but not inside a relative path segment.
    assert.ok(!/(?<![\p{L}\p{N}\p{M}._~\/\\-])~[^/\\\s"'`<>|,;})\]]*[\/\\]/u.test(value), "absolute filesystem path in ledger");
    const isSurfaceEntrypoint = path.length === 3 && path[0] === "surfaces" && Number.isInteger(path[1]) && path[2] === "entrypoint";
    for (const [, absolutePath] of value.matchAll(/(?<![\p{L}\p{N}\p{M}._~\/\\-])(\/[^\s"'`<>|,;})\]]+)/gu)) {
      assert.ok(isSurfaceEntrypoint && PRODUCT_ROUTES.has(absolutePath), "absolute filesystem path in ledger");
    }
    return;
  }
  if (Array.isArray(value)) {
    for (const [index, item] of value.entries()) assertNoAbsoluteEvidencePath(item, [...path, index]);
    return;
  }
  if (value && typeof value === "object") {
    for (const [childKey, child] of Object.entries(value)) assertNoAbsoluteEvidencePath(child, [...path, childKey]);
  }
}

function assertNoPrivateEvidence(value) {
  assertNoCredentialMaterial(value);
  assertNoAbsoluteEvidencePath(value);
}

function assertRealRuntimeEvidence(row) {
  const evidence = row.evidence?.real_runtime;
  assert.equal(typeof evidence, "object", `${row.surface_id} verified without real_runtime evidence`);
  for (const key of ["runtime", "main_task", "negative_task", "command", "accessibility"]) {
    assert.equal(typeof evidence?.[key], "string", `${row.surface_id} real_runtime.${key} is required`);
    assert.ok(evidence[key].trim(), `${row.surface_id} real_runtime.${key} is empty`);
    assert.doesNotMatch(evidence[key].trim(), PLACEHOLDER_STATUS, `${row.surface_id} real_runtime.${key} is a placeholder`);
  }
  assert.match(evidence.artifact_digest, /^[0-9a-f]{64}$/i, `${row.surface_id} artifact digest must be 64 hex`);
  assert.equal(evidence.result, "passed", `${row.surface_id} result must be passed`);
  assert.deepEqual(evidence.themes, ["dark", "morning"], `${row.surface_id} needs both themes`);
  assert.match(evidence.screenshots?.dark, /^[0-9a-f]{64}$/i, `${row.surface_id} dark screenshot digest must be 64 hex`);
  assert.match(evidence.screenshots?.morning, /^[0-9a-f]{64}$/i, `${row.surface_id} morning screenshot digest must be 64 hex`);
}

export function validateLedger(ledger, { checkGit = true } = {}) {
  assert.equal(ledger.schema_version, 1);
  assert.equal(ledger.product, "GleanIt");
  assert.equal(ledger.product_head, PRODUCT_HEAD, "stale GleanIt product_head");
  assert.deepEqual(ledger.source, SOURCE, "source provenance drift");
  assert.equal(ledger.verifier_command, "sha256sum -c packages/design-system/SHA256SUMS", "verifier command drift");
  assertNoPrivateEvidence(ledger);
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
    if (Object.hasOwn(row, "formal_support")) assert.equal(typeof row.formal_support, "boolean", `${row.surface_id} formal_support must be boolean`);
    if (row.formal_support === true) {
      assert.equal(row.class, "formal", `${row.surface_id} non-formal row cannot satisfy formal support`);
      assert.equal(row.state, "verified", `${row.surface_id} formal_support requires verified state`);
      assertRealRuntimeEvidence(row);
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

function verifiedRow() {
  return { surface_id: "formal-fixture", class: "formal", state: "verified", formal_support: true, evidence: { real_runtime: { runtime: "Linux 7 x86_64 on physical hardware", main_task: "main product flow passed", negative_task: "offline isolation passed", artifact_digest: "a".repeat(64), command: "run-formal-acceptance", result: "passed", accessibility: "keyboard and accessible names passed", themes: ["dark", "morning"], screenshots: { dark: "b".repeat(64), morning: "c".repeat(64) } } } };
}

function rejectsPrivate(label, value) {
  rejects(label, (x) => { x.surfaces[0].evidence.runtime = value; }, /absolute|credential|OAuth|private|raw sub/i);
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
for (const [index, row] of validFixture().surfaces.entries()) {
  if (row.class === "formal") rejects(`${row.surface_id} pending formal support`, (x) => { x.surfaces[index].formal_support = true; }, /formal_support requires verified/);
}
assert.doesNotThrow(() => assertRealRuntimeEvidence(verifiedRow()));
for (const [label, mutate, pattern] of [
  ["empty dark screenshot", (x) => { x.evidence.real_runtime.screenshots.dark = ""; }, /dark screenshot digest/],
  ["invalid morning screenshot digest", (x) => { x.evidence.real_runtime.screenshots.morning = "not-a-digest"; }, /morning screenshot digest/],
  ["invalid artifact digest", (x) => { x.evidence.real_runtime.artifact_digest = "abc"; }, /artifact digest/],
  ["failed result", (x) => { x.evidence.real_runtime.result = "failed"; }, /result must be passed/],
  ["pending result", (x) => { x.evidence.real_runtime.result = "pending"; }, /result must be passed/],
  ["placeholder runtime", (x) => { x.evidence.real_runtime.runtime = "pending runtime"; }, /runtime is a placeholder/],
  ["empty command", (x) => { x.evidence.real_runtime.command = ""; }, /command is empty/],
  ["placeholder accessibility", (x) => { x.evidence.real_runtime.accessibility = "not run"; }, /accessibility is a placeholder/],
]) { const row = verifiedRow(); mutate(row); assert.throws(() => assertRealRuntimeEvidence(row), pattern, label); }
for (const [key, value] of PLACEHOLDER_CASES) {
  const row = verifiedRow();
  row.evidence.real_runtime[key] = value;
  assert.throws(() => assertRealRuntimeEvidence(row), new RegExp(`${key} is a placeholder`), `${key}: ${value}`);
}
const legitimateEvidence = verifiedRow();
legitimateEvidence.evidence.real_runtime.runtime = "Public artifact release-client-x86_64; token SHA-256 recorded";
assert.doesNotThrow(() => assertRealRuntimeEvidence(legitimateEvidence));
for (const [label, value] of [
  ["home path", "/home/person/private.json"], ["tmp path", "/tmp/private.json"], ["var path", "/var/lib/private.json"], ["root path", "/root/private.json"], ["etc path", "/etc/private.conf"], ["run path", "/run/user/1000/private.sock"],
  ["Windows path", "C:\\Users\\person\\private.json"], ["UNC path", "\\\\server\\share\\private.json"], ["file URI", "file:///srv/private.json"],
  ["Bearer authorization", "Authorization: Bearer abcdefghijklmnop"], ["Product authorization", "Authorization: Product abcdefghijklmnop"],
  ["JWT", "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJwZXJzb24ifQ.signaturevalue"], ["OAuth code", "callback?code=secret-value"], ["OAuth state", "callback?state=secret-value"], ["OAuth verifier", "code_verifier=verifier-secret-value"], ["OAuth named verifier", "oauth_verifier=verifier-secret-value"],
  ["password", "password=hunter2"], ["secret", "secret=super-secret-value"], ["API key", "api-key=abcdef1234567890"], ["token assignment", "token=abcdef1234567890"], ["private key", "-----BEGIN PRIVATE KEY-----"],
  ["GitHub token", "ghp_abcdefghijklmnopqrstuvwxyz123456"], ["OpenAI token", "sk-proj-abcdefghijklmnopqrstuvwxyz123456"], ["raw sub", "sub=person-123"],
  ["Jennifer canary", "JENNIFER_PRIVATE_CANARY_ALPHA"], ["Jennifer private prose", "private memory belonging to Jennifer must stay hidden"],
  ["srv path", "/srv/private/evidence.json"], ["macOS user path", "/Users/alice/private.json"],
  ["opt path", "/opt/app/evidence.txt"], ["mounted drive path", "/mnt/c/secret.txt"],
  ["workspace path", "/workspace/project/log.txt"], ["tilde path", "~/private"],
]) rejectsPrivate(label, value);
assert.doesNotThrow(() => assertNoPrivateEvidence("Public metadata: token SHA-256 4f8b478bf2b5932c; artifact SHA-256 bee7e7bd17dbdf5f"));
for (const route of ["/app", "/auth/verify", "/#/devices", "/docs/start/install"]) {
  const fixture = validFixture();
  fixture.surfaces[0].entrypoint = route;
  assert.doesNotThrow(() => validateLedger(fixture, { checkGit: false }), `route entrypoint ${route}`);
}

const raw = readFileSync(LEDGER, "utf8");
assertNoCredentialMaterial(raw);
validateLedger(markedJson(raw));
assert.match(raw, new RegExp("Candidate HEAD: `" + PRODUCT_HEAD + "`"), "Candidate HEAD prose is stale");
assert.match(raw, new RegExp("Rollback commit: `" + ROLLBACK + "`"), "Rollback commit prose is stale");
console.log(`validated ${Object.keys(REQUIRED).length} GleanIt design-baseline rows design_commit=${PRODUCT_HEAD} reviewed_head=${REVIEWED_HEAD}`);
