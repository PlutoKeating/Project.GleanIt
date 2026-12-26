// RFC 9497 VOPRF（ristretto255-SHA512，模式 0x01）的服务端一半，外加测试要用的客户端一半。
// 盲化票据靠它：发票的一方认得账号、看不见票面；收票的一方验得出票是真的、认不出是谁的。
import { ed25519, RistrettoPoint } from '@noble/curves/ed25519';
import { expand_message_xmd } from '@noble/curves/abstract/hash-to-curve';
import { sha512 } from '@noble/hashes/sha2';
import { concatBytes, randomBytes, utf8ToBytes } from '@noble/hashes/utils';

type Point = InstanceType<typeof RistrettoPoint>;
const ORDER = ed25519.CURVE.n;
const CONTEXT = concatBytes(utf8ToBytes('OPRFV1-'), Uint8Array.of(1), utf8ToBytes('-ristretto255-SHA512'));
const mod = (n: bigint) => ((n % ORDER) + ORDER) % ORDER;
const size = (n: number) => Uint8Array.of(n >> 8, n & 255);
const framed = (part: Uint8Array) => concatBytes(size(part.length), part);
const le = (raw: Uint8Array) => raw.reduceRight((n, byte) => (n << 8n) | BigInt(byte), 0n);
const scalarBytes = (n: bigint) => Uint8Array.from({ length: 32 }, (_, i) => Number((n >> BigInt(8 * i)) & 255n));
const dst = (label: string) => concatBytes(utf8ToBytes(label), CONTEXT);
const toScalar = (message: Uint8Array, label = 'HashToScalar-') => mod(le(expand_message_xmd(message, dst(label), 64, sha512)));
const toPoint = (message: Uint8Array) => RistrettoPoint.hashToCurve(expand_message_xmd(message, dst('HashToGroup-'), 64, sha512));
const randomScalar = () => mod(le(randomBytes(64)));

export function readPoint(raw: Uint8Array): Point | null {
  try {
    const point = RistrettoPoint.fromHex(raw);
    return point.equals(RistrettoPoint.ZERO) ? null : point;
  } catch { return null; }
}
export function deriveKey(seed: Uint8Array, info: Uint8Array): bigint {
  for (let counter = 0; counter < 256; counter += 1) {
    const key = toScalar(concatBytes(seed, framed(info), Uint8Array.of(counter)), 'DeriveKeyPair');
    if (key !== 0n) return key;
  }
  throw new Error('key derivation failed');
}
export const publicKey = (key: bigint) => RistrettoPoint.BASE.multiply(key).toRawBytes();

function composite(pub: Uint8Array, blinded: Uint8Array, evaluated: Uint8Array): bigint {
  const seed = sha512(concatBytes(framed(pub), framed(dst('Seed-'))));
  return toScalar(concatBytes(framed(seed), size(0), framed(blinded), framed(evaluated), utf8ToBytes('Composite')));
}
const challenge = (parts: Uint8Array[]) => toScalar(concatBytes(...parts.map(framed), utf8ToBytes('Challenge')));

/** 盖章，并证明用的就是公开的那一把钥匙：不能给某个人单独换一把来认他。 */
export function evaluate(key: bigint, blinded: Point, random = randomScalar()) {
  const pub = publicKey(key), evaluated = blinded.multiply(key);
  const d = composite(pub, blinded.toRawBytes(), evaluated.toRawBytes());
  const m = blinded.multiply(d), z = m.multiply(key);
  const c = challenge([pub, m.toRawBytes(), z.toRawBytes(), RistrettoPoint.BASE.multiply(random).toRawBytes(), m.multiply(random).toRawBytes()]);
  return { pub, evaluated: evaluated.toRawBytes(), proof: concatBytes(scalarBytes(c), scalarBytes(mod(random - c * key))) };
}
const finish = (input: Uint8Array, point: Point) => sha512(concatBytes(framed(input), framed(point.toRawBytes()), utf8ToBytes('Finalize')));

/** 收票时自己再算一遍：与票面一致就是真票。 */
export const expected = (key: bigint, input: Uint8Array) => finish(input, toPoint(input).multiply(key));

/** 客户端一半：只给测试与对照用，产品里是 Rust 那一份。 */
export const client = {
  blind: (input: Uint8Array, blind = randomScalar()) => ({ blind, blinded: toPoint(input).multiply(blind).toRawBytes() }),
  finalize(input: Uint8Array, blind: bigint, blinded: Uint8Array, evaluated: Uint8Array, proof: Uint8Array, pub: Uint8Array) {
    const [b, e, k] = [readPoint(blinded), readPoint(evaluated), readPoint(pub)];
    if (!b || !e || !k || proof.length !== 64) return null;
    const c = le(proof.subarray(0, 32)), s = le(proof.subarray(32));
    if (c === 0n || s === 0n || c >= ORDER || s >= ORDER) return null;
    const d = composite(pub, blinded, evaluated), m = b.multiply(d), z = e.multiply(d);
    const t2 = RistrettoPoint.BASE.multiply(s).add(k.multiply(c)), t3 = m.multiply(s).add(z.multiply(c));
    if (challenge([pub, m.toRawBytes(), z.toRawBytes(), t2.toRawBytes(), t3.toRawBytes()]) !== c) return null;
    return finish(input, e.multiply(invert(blind)));
  },
};
function invert(n: bigint): bigint {
  let [result, base, exponent] = [1n, mod(n), ORDER - 2n];
  for (; exponent > 0n; exponent >>= 1n) {
    if (exponent & 1n) result = mod(result * base);
    base = mod(base * base);
  }
  return result;
}
