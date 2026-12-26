// 与产品往来的信封（causally.vault.v1 的小对象信封），与读者怎样认准库公钥。只用 WebCrypto，浏览器与 Node 都能跑。
const { subtle } = globalThis.crypto;
const text = new TextEncoder();
const join = (...parts) => new Uint8Array(parts.flatMap((part) => [...(typeof part === "string" ? text.encode(part) : part)]));

export const b64 = (bytes) => btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
/** 严格的 base64url：不带填充，末尾多余的位必须是 0；长度不对也不收。 */
export function unb64(value, length) {
  if (typeof value !== "string" || !/^[A-Za-z0-9_-]*$/.test(value) || value.length % 4 === 1) return null;
  const bytes = Uint8Array.from(atob(value.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0));
  return b64(bytes) === value && (length === undefined || bytes.length === length) ? bytes : null;
}
const sha256 = async (bytes) => new Uint8Array(await subtle.digest("SHA-256", bytes));
async function hmac(key, bytes) {
  const k = await subtle.importKey("raw", key, { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return new Uint8Array(await subtle.sign("HMAC", k, bytes));
}
export const keyId = async (publicKey) => b64((await sha256(publicKey)).slice(0, 16));

// RFC 9180：DHKEM(P-256, HKDF-SHA256)、HKDF-SHA256、AES-256-GCM，Base 与 Auth 模式。
const KEM = join("KEM", [0, 0x10]);
const SUITE = join("HPKE", [0, 0x10, 0, 0x01, 0, 0x02]);
const extract = (suite, salt, label, ikm) => hmac(salt.length ? salt : new Uint8Array(32), join("HPKE-v1", suite, label, ikm));
async function expand(suite, prk, label, info, length) {
  return (await hmac(prk, join([length >> 8, length & 255], "HPKE-v1", suite, label, info, [1]))).slice(0, length);
}

/** 由种子得出一对钥匙（DeriveKeyPair）。 */
export async function deriveKey(seed) {
  const prk = await extract(KEM, [], "dkp_prk", seed);
  const d = await expand(KEM, prk, "candidate", [0], 32);
  // PKCS#8 只带私钥，导出 JWK 时由实现算出公钥。
  const head = [0x30, 0x41, 2, 1, 0, 0x30, 0x13, 6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1, 6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7, 4, 0x27, 0x30, 0x25, 2, 1, 1, 4, 0x20];
  const secret = await subtle.importKey("pkcs8", join(head, d), { name: "ECDH", namedCurve: "P-256" }, true, ["deriveBits"]);
  const { x, y } = await subtle.exportKey("jwk", secret);
  return { secret, public: join([4], unb64(x), unb64(y)) };
}

async function schedule(dh, enc, recipient, info, mode = 0) {
  const shared = await expand(KEM, await extract(KEM, [], "eae_prk", dh), "shared_secret", join(enc, recipient), 32);
  const context = join([mode], await extract(SUITE, [], "psk_id_hash", []), await extract(SUITE, [], "info_hash", text.encode(info)));
  const secret = await extract(SUITE, shared, "secret", []);
  return { key: await expand(SUITE, secret, "key", context, 32), nonce: await expand(SUITE, secret, "base_nonce", context, 12) };
}
async function gcm(mode, key, iv, aad, bytes) {
  const k = await subtle.importKey("raw", key, "AES-GCM", false, [mode]);
  return new Uint8Array(await subtle[mode]({ name: "AES-GCM", iv, additionalData: aad }, k, bytes));
}

const refuse = (code) => {
  throw Object.assign(new Error(code), { code });
};

/** 打开发给自己的信封。place 由调用方按信封所在的位置算出。 */
export async function open(key, place, envelope) {
  if (!Number.isInteger(envelope?.v)) refuse("tampered");
  if (envelope.v !== 1) refuse("unsupported_suite");
  const nonce = unb64(envelope.n, 12);
  const body = unb64(envelope.c);
  const to = Array.isArray(envelope.to) ? envelope.to.map((r) => ({ k: unb64(r?.k, 16) && r.k, e: unb64(r?.e, 65), w: unb64(r?.w, 48) })) : null;
  const placed = typeof envelope.o === "string" && envelope.o !== "" && !envelope.o.includes("|");
  if (!Number.isInteger(envelope.s) || !placed || !nonce || !body || body.length < 16 || !to || to.some((r) => !r.k || !r.e || !r.w)) refuse("tampered");
  if (envelope.s !== 1) refuse("unsupported_suite");
  if (envelope.o !== place) refuse("misplaced");
  const mine = await keyId(key.public);
  const wrapped = to.find((r) => r.k === mine) ?? refuse("wrong_key");
  let dek;
  try {
    const sender = await subtle.importKey("raw", wrapped.e, { name: "ECDH", namedCurve: "P-256" }, false, []);
    const dh = new Uint8Array(await subtle.deriveBits({ name: "ECDH", public: sender }, key.secret, 256));
    const s = await schedule(dh, wrapped.e, key.public, `causally-vault/1|dek|${place}`);
    dek = await gcm("decrypt", s.key, s.nonce, new Uint8Array(), wrapped.w);
  } catch {
    refuse("wrong_key");
  }
  return gcm("decrypt", dek, nonce, text.encode(`causally-vault/1|obj|${place}`), body).catch(() => refuse("tampered"));
}

/** 封给几把公钥。 */
export async function seal(place, plaintext, publics) {
  const random = (n) => crypto.getRandomValues(new Uint8Array(n));
  const [dek, nonce] = [random(32), random(12)];
  const to = [];
  for (const recipient of publics) {
    const once = await deriveKey(random(32));
    const theirs = await subtle.importKey("raw", recipient, { name: "ECDH", namedCurve: "P-256" }, false, []);
    const dh = new Uint8Array(await subtle.deriveBits({ name: "ECDH", public: theirs }, once.secret, 256));
    const s = await schedule(dh, once.public, recipient, `causally-vault/1|dek|${place}`);
    to.push({ k: await keyId(recipient), e: b64(once.public), w: b64(await gcm("encrypt", s.key, s.nonce, new Uint8Array(), dek)) });
  }
  return { v: 1, s: 1, o: place, to, n: b64(nonce), c: b64(await gcm("encrypt", dek, nonce, text.encode(`causally-vault/1|obj|${place}`), plaintext)) };
}

/** 点同意时读者先亮出的承诺；收到对方的随机数之后才亮出公钥与 a。 */
export const linkCommitment = async (reader, a) => b64(await sha256(join(reader, a)));
/** 二维码里的口信。只有用摄像头从屏幕上读到的才可信。 */
export const linkNote = async (reader, secret) => `r=${b64(await sha256(reader))}.${b64(secret)}`;
const signed = (prefix, { sub, product, gen, library }, reader) => join(`${prefix}|${sub}|${product}|${gen}|`, reader, library);
/** 两边屏幕上的六位数。 */
export async function shortCode(pin, reader, a, b) {
  const digest = await hmac(join(a, b), signed("sas/reader/1", pin, reader));
  return String(new DataView(digest.buffer).getUint32(0) % 1_000_000).padStart(6, "0");
}
/** 扫码放行时设备给出的标记。 */
export const scanTag = async (pin, secret, reader) => b64(await hmac(secret, signed("reader/1", pin, reader)));

const dhOf = async (key, theirs) =>
  new Uint8Array(await subtle.deriveBits({ name: "ECDH", public: await subtle.importKey("raw", theirs, { name: "ECDH", namedCurve: "P-256" }, false, []) }, key.secret, 256));

/** 与产品答的「第几代、哪一把」比；代数更高就凭旧一代的作证逐条跟上。 */
export async function followLibrary(key, pin, answer) {
  if (answer.product !== pin.product) refuse("directory_tampered");
  if (answer.gen < pin.gen) refuse("directory_rolled_back");
  let { gen, library } = pin;
  for (; gen < answer.gen; gen++) {
    const entry = answer.next.find((n) => n.gen === gen) ?? refuse("directory_tampered");
    const [e, w] = [unb64(entry.e, 65), unb64(entry.w)];
    if (!e || !w) refuse("directory_tampered");
    try {
      const dh = join(await dhOf(key, e), await dhOf(key, library));
      const s = await schedule(dh, e, join(key.public, library), `causally-vault/1|next|${pin.sub}|${pin.product}|${gen}`, 2);
      library = await gcm("decrypt", s.key, s.nonce, new Uint8Array(), w);
    } catch {
      refuse("directory_tampered");
    }
  }
  if (b64(library) !== answer.pub) refuse("directory_tampered");
  return { ...pin, gen, library };
}
