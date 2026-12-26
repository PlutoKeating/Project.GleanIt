// 读回 GleanIt 的公开导出（gleanit.export.v1）。规格见 spec/export.md，不依赖任何包。
// 用法：unzip 导出.zip open/gleanit.jsonl && node spec/conformance/export.mjs open/gleanit.jsonl

export class ExportError extends Error {}

/** 读一整份。少一行、多一行、不认识的格式都报错；不认识的类别原样留下。 */
export function read(text) {
  const [header, ...records] = text.split("\n").filter((line) => line !== "").map((line, at) => {
    try {
      return JSON.parse(line);
    } catch {
      throw new ExportError(`第 ${at + 1} 行读不懂`);
    }
  });
  if (header?.type !== "header") throw new ExportError("第一行应当是 header");
  if (header.format !== "gleanit.export.v1") throw new ExportError(`不认识的格式 ${header.format}`);
  const byType = {};
  for (const { type, ...fields } of records) (byType[type] ??= []).push(fields);
  const kinds = new Set([...Object.keys(header.counts), ...Object.keys(byType)]);
  for (const kind of kinds) {
    const [want, got] = [header.counts[kind] ?? 0, byType[kind]?.length ?? 0];
    if (want !== got) throw new ExportError(`${kind} 应有 ${want} 条，实际 ${got} 条`);
  }
  return { name: header.name, exportedAt: header.exported_at_ms, records: byType };
}

/** 现在仍然作数的往事，新的在前。 */
export const memories = ({ records }) =>
  (records.memory ?? []).filter((m) => m.invalid_at_ms === null).sort((a, b) => b.valid_from_ms - a.valid_from_ms);

if (process.argv[1] === (await import("node:url")).fileURLToPath(import.meta.url)) {
  const { readFileSync } = await import("node:fs");
  const all = read(readFileSync(process.argv[2], "utf8"));
  const day = (ms) => new Date(ms).toISOString().slice(0, 10);
  console.log(`# ${all.name}（${day(all.exportedAt)} 导出）\n`);
  for (const block of all.records.identity ?? []) console.log(`${block.label}：${block.value}`);
  for (const line of all.records.line ?? []) console.log(`底线：${line.title}。${line.content}`);
  for (const value of (all.records.value ?? []).filter((v) => v.invalid_at_ms === null)) console.log(`看重：${value.statement}`);
  for (const memory of memories(all)) console.log(`${day(memory.valid_from_ms)} ${memory.content}`);
}
