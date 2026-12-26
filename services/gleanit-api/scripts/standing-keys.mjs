// 由盖章种子算出各季的公钥，写进 spec/standing-keys.json。种子从标准输入读，不打印、不落盘。
//   printf %s "$STANDING_SEED" | node scripts/standing-keys.mjs [往后几季，默认 8]
// 已经写进去的季不许变：换种子要连同没投完的票一起考虑，所以遇到不同的公钥就停下。
import { readFileSync, writeFileSync } from 'node:fs';
import { hexToBytes, bytesToHex, utf8ToBytes } from '@noble/hashes/utils';
import { deriveKey, publicKey } from '../src/voprf.ts';

const seed = readFileSync(0, 'utf8').trim(), count = Number(process.argv[2] ?? 8);
if (!/^[0-9a-f]{64}$/.test(seed)) throw new Error('种子要 64 位小写十六进制');
if (!Number.isInteger(count) || count < 1 || count > 40) throw new Error('季数要在 1 到 40 之间');
const spec = new URL('../../../spec/', import.meta.url), file = new URL('standing-keys.json', spec);
const { agents } = JSON.parse(readFileSync(new URL('agents.json', spec), 'utf8'));
const { format, keys } = JSON.parse(readFileSync(file, 'utf8'));
const now = new Date(), quarter = now.getUTCFullYear() * 4 + Math.floor(now.getUTCMonth() / 3);
for (let i = 0; i < count; i += 1) {
  const season = `${Math.floor((quarter + i) / 4)}Q${((quarter + i) % 4) + 1}`;
  const row = keys[season] ??= {};
  for (const { id } of agents) {
    const pub = bytesToHex(publicKey(deriveKey(hexToBytes(seed), utf8ToBytes(`gleanit-standing/1|${season}|${id}`))));
    if ((row[id] ??= pub) !== pub) throw new Error(`${season} ${id} 的公钥已经公布过，和这个种子算出的不同`);
  }
}
writeFileSync(file, `${JSON.stringify({ format, keys }, null, 2)}\n`);
console.log(`写好 ${Object.keys(keys).length} 季、${agents.length} 个 agent 的公钥。`);
