// 一致性检查：node spec/conformance/check.mjs [检查名…]
// 不依赖仓库里的 Rust 代码，也不需要安装任何包。
import { readFileSync } from "node:fs";
import * as sealed from "./envelope.mjs";
import * as exported from "./export.mjs";
import { Redactor, VERSION, withoutPlaceholders } from "./redaction.mjs";

const vectors = (name) => JSON.parse(readFileSync(new URL(`../vectors/${name}.json`, import.meta.url), "utf8"));
let failed = 0;
let passed = 0;
function same(id, actual, expected) {
  if (JSON.stringify(actual) === JSON.stringify(expected)) {
    passed += 1;
    return;
  }
  failed += 1;
  console.error(`不一致 ${id}\n  得到 ${JSON.stringify(actual)}\n  应为 ${JSON.stringify(expected)}`);
}

const checks = {
  redaction() {
    const { cases, restore, secrets, table, digits } = vectors("redaction_v1");
    same("redaction/version", VERSION, JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8")).version);
    for (const c of cases) {
      const redactor = new Redactor(c.terms);
      const times = (text) => text.repeat(c.repeat ?? 1);
      const redacted = redactor.redact(times(c.input));
      same(`redaction/${c.id}`, redacted, times(c.redacted));
      same(`redaction/${c.id}/restore`, redactor.restore(redacted), times(c.restored ?? c.input));
    }
    for (const c of [...restore, ...secrets]) {
      const redactor = new Redactor(c.terms);
      redactor.redact(c.input);
      same(`redaction/${c.id}`, redactor.restore(c.answer), c.restored);
      if (c.restored_with_secrets) {
        same(`redaction/${c.id}/secrets`, redactor.restore(c.answer, { secrets: true }), c.restored_with_secrets);
      }
    }
    for (const c of table) {
      const redactor = new Redactor(c.terms);
      redactor.redact(c.input);
      same(`redaction/${c.id}`, redactor.toJSON(), c.table);
      same(`redaction/${c.id}/then`, new Redactor([], c.table).redact(c.then_input), c.then_redacted);
    }
    for (const c of digits) {
      const plain = withoutPlaceholders(c.input);
      same(`redaction/${c.id}`, plain, c.without_placeholders);
      same(`redaction/${c.id}/numbers`, plain.match(/[0-9]+/g), c.numbers);
    }
  },

  async envelope() {
    const { open, reject, pairing } = vectors("product_envelope_v1");
    const bytes = (text) => new TextEncoder().encode(text);
    const string = (raw) => new TextDecoder().decode(raw);
    for (const c of open) {
      const key = await sealed.deriveKey(sealed.unb64(c.seed));
      same(`envelope/${c.id}/public`, sealed.b64(key.public), c.public);
      same(`envelope/${c.id}/kid`, await sealed.keyId(key.public), c.kid);
      same(`envelope/${c.id}`, string(await sealed.open(key, c.place, c.envelope)), c.plaintext);
      const again = await sealed.seal(c.place, bytes(c.plaintext), [key.public]);
      same(`envelope/${c.id}/again`, string(await sealed.open(key, c.place, again)), c.plaintext);
    }
    for (const c of reject) {
      const key = await sealed.deriveKey(sealed.unb64(c.seed));
      const code = await sealed.open(key, c.place, c.envelope).then(() => "opened", (e) => e.code ?? String(e));
      same(`envelope/${c.id}`, code, c.error);
    }
    for (const c of pairing) {
      const reader = (await sealed.deriveKey(sealed.unb64(c.reader_seed))).public;
      const secret = sealed.unb64(c.secret);
      same(`pairing/${c.id}/note`, await sealed.pairingNote(reader, secret), c.note);
      same(`pairing/${c.id}/tag`, await sealed.pairingTag(c.product, secret, reader, sealed.unb64(c.library_public)), c.tag);
    }
  },
};

checks.export = () => {
  const text = readFileSync(new URL("../vectors/export_v1.jsonl", import.meta.url), "utf8");
  const all = exported.read(text);
  same("export/name", all.name, all.records.identity.find((block) => block.id === "name").value);
  same("export/memories", exported.memories(all).map((m) => m.content), ["他们约好发版前先看一遍变更说明", "鸢尾花计划的发布日是周四"]);
  const refuses = (id, broken) => {
    let said = "没有报错";
    try {
      exported.read(broken);
    } catch (error) {
      said = error instanceof exported.ExportError ? "refused" : String(error);
    }
    same(`export/${id}`, said, "refused");
  };
  const lines = text.trimEnd().split("\n");
  refuses("one-line-missing", lines.slice(0, -1).join("\n"));
  refuses("one-line-twice", [...lines, lines.at(-1)].join("\n"));
  refuses("no-header", lines.slice(1).join("\n"));
  refuses("unknown-format", text.replace("export.v1", "export.v9"));
};

checks.agents = () => {
  const register = JSON.parse(readFileSync(new URL("../agents.json", import.meta.url), "utf8"));
  same("agents/format", register.format, "gleanit.agents.v1");
  const ids = register.agents.map((agent) => agent.id);
  same("agents/ids", ids.filter((id, i) => !/^[a-z][a-z0-9-]*$/.test(id) || ids.indexOf(id) !== i), []);
  for (const agent of register.agents) {
    same(`agents/${agent.id}`, [typeof agent.name, /^\d{4}-\d{2}-\d{2}$/.test(agent.vouched_on), agent.why.length > 0], ["string", true, true]);
  }
  same("agents/reasons", register.reasons.map((reason) => reason.bit), register.reasons.map((_, i) => 2 ** i));
};

const wanted = process.argv.slice(2);
for (const [name, check] of Object.entries(checks)) {
  if (wanted.length === 0 || wanted.includes(name)) await check();
}
console.log(`${passed} 项一致，${failed} 项不一致`);
process.exitCode = failed === 0 ? 0 : 1;
