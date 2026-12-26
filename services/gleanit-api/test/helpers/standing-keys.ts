// 测试用的盖章种子，和由它算出的公布表：与 scripts/standing-keys.mjs 写进 spec/ 的是同一种形状。
import { bytesToHex, hexToBytes, utf8ToBytes } from '@noble/hashes/utils';
import register from '../../../../spec/agents.json';
import { deriveKey, publicKey } from '../../src/voprf';

export const SEED = '07'.repeat(32);
export function publishedKeys(seed = SEED, from = new Date().getUTCFullYear() - 1, years = 4) {
  const seasons = Array.from({ length: years * 4 }, (_, i) => `${from + Math.floor(i / 4)}Q${(i % 4) + 1}`);
  return { format: 'gleanit.standing-keys.v1', keys: Object.fromEntries(seasons.map((season) => [season, Object.fromEntries(register.agents.map(({ id }) =>
    [id, bytesToHex(publicKey(deriveKey(hexToBytes(seed), utf8ToBytes(`gleanit-standing/1|${season}|${id}`))))]))])) };
}
