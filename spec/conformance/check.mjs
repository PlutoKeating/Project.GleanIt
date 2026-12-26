// 一致性检查：node spec/conformance/check.mjs [检查名…]
// 不依赖仓库里的 Rust 代码，也不需要安装任何包。
import { readFileSync } from "node:fs";
import { Redactor } from "./redaction.mjs";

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
    const { cases, restore } = vectors("redaction_v1");
    for (const c of cases) {
      const redactor = new Redactor(c.terms);
      const redacted = redactor.redact(c.input);
      same(`redaction/${c.id}`, redacted, c.redacted);
      same(`redaction/${c.id}/restore`, redactor.restore(redacted), c.restored ?? c.input);
    }
    for (const c of restore) {
      const redactor = new Redactor(c.terms);
      redactor.redact(c.input);
      same(`redaction/${c.id}`, redactor.restore(c.answer), c.restored);
    }
  },
};

const wanted = process.argv.slice(2);
for (const [name, check] of Object.entries(checks)) {
  if (wanted.length === 0 || wanted.includes(name)) check();
}
console.log(`${passed} 项一致，${failed} 项不一致`);
process.exitCode = failed === 0 ? 0 : 1;
