// Use the package's ESM build in both esbuild-neutral workerd and Node bundles.
import { parseTree, type ParseError } from 'jsonc-parser/lib/esm/main.js';

/** Inspect every property before JSON.parse can discard duplicate values. */
export function parseStrictJson(text: string): unknown {
  try {
    const errors: ParseError[] = [];
    const root = parseTree(text, errors, { disallowComments: true, allowTrailingComma: false, allowEmptyContent: false });
    if (!root || errors.length) throw new SyntaxError();
    const pending = [root];
    while (pending.length) {
      const node = pending.pop()!;
      if (node.type === 'object') {
        const keys = new Set<string>();
        for (const property of node.children ?? []) {
          // parseTree's property key is already Unicode-escape decoded. NFC is
          // only for collision detection; returned keys and values stay unchanged.
          const decoded: string = property.children![0]!.value;
          const key = decoded.normalize('NFC');
          if (keys.has(key)) throw new SyntaxError();
          keys.add(key);
        }
      }
      for (const child of node.children ?? []) pending.push(child);
    }
    return JSON.parse(text);
  } catch {
    // Parser exceptions may contain input snippets. Never expose or log them.
    throw new SyntaxError('invalid JSON');
  }
}

// 请求体按字节流限长：chunked 请求没有 Content-Length，不能先读完整 body 再拒绝。
export async function readCappedBody(req: Request, max: number): Promise<string | null> {
  if (!req.body) return "";
  const reader = req.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value) continue;
      total += value.byteLength;
      if (total > max) {
        await reader.cancel().catch(() => {});
        return null;
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }

  const merged = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    merged.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return new TextDecoder().decode(merged);
}
