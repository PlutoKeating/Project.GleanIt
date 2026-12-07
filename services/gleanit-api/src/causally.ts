// CausallyID（三产品统一账号服务）的令牌与账号删除事件校验。
//
// - 访问令牌：issuer 由运行时配置，先读发现文档拿到 issuer 与 jwks_uri，再验签（RS256）。
//   受众/客户端必须落在 CAUSALLY_CLIENT_IDS（gleanit-runtime、gleanit-web）；权限按 scope 判断。
// - 账号删除：CausallyID 的 RISC 推送，请求体是 secevent+jwt。typ 必须是 secevent+jwt、算法 ES256，
//   公钥默认在 <issuer>/security-events/jwks.json，可显式配置独立的公开 JWKS 地址。
//   校验失败抛 TokenError，调用方必须返回 4xx 且不删除任何数据。
import { createRemoteJWKSet, decodeProtectedHeader, jwtVerify, type JWTPayload } from "jose";
import type { MetaDb } from './platform';

export const ACCOUNT_PURGED = "https://schemas.openid.net/secevent/risc/event-type/account-purged";
export const ACCESS_TOKEN_ALG = "RS256";
export const DELETION_EVENT_ALG = "ES256";
export const DELETION_EVENT_TYP = "secevent+jwt";

export class TokenError extends Error {
  constructor(message: string, options?: ErrorOptions) {
    super(message, options);
    this.name = "TokenError";
  }
}

const trimSlash = (url: string) => url.replace(/\/+$/, "");

/** Trust roots require authenticated transport. Development HTTP is numeric loopback only. */
export function trustUrl(value: string, appEnv?: string): URL {
  const url = new URL(value);
  const localDevelopment = appEnv === 'development' && url.protocol === 'http:' &&
    (url.hostname === '127.0.0.1' || url.hostname === '[::1]');
  if ((url.protocol !== 'https:' && !localDevelopment) || url.username || url.password || url.hash) {
    throw new TokenError('issuer/JWKS requires HTTPS (development HTTP requires numeric loopback)');
  }
  return url;
}

type Discovery = { issuer: string; jwksUri: string };
const discoveryCache = new Map<string, Promise<Discovery>>();

/** Discovery and tokens must preserve the configured issuer byte-for-byte. */
export function discoveryFor(issuer: string, appEnv?: string): Promise<Discovery> {
  trustUrl(issuer, appEnv);
  const base = trimSlash(issuer);
  const cacheKey = `${appEnv === 'development' ? 'development' : 'production'}:${issuer}`;
  let pending = discoveryCache.get(cacheKey);
  if (!pending) {
    pending = (async () => {
      const res = await fetch(`${base}/.well-known/openid-configuration`, { headers: { accept: "application/json" }, redirect: 'manual' });
      if (!res.ok) throw new TokenError(`发现文档读取失败（${res.status}）`);
      const meta = (await res.json()) as { issuer?: unknown; jwks_uri?: unknown };
      if (typeof meta.issuer !== "string" || typeof meta.jwks_uri !== "string") {
        throw new TokenError("发现文档缺少 issuer 或 jwks_uri");
      }
      trustUrl(meta.issuer, appEnv);
      trustUrl(meta.jwks_uri, appEnv);
      if (meta.issuer !== issuer) throw new TokenError('discovery issuer mismatch');
      return { issuer: meta.issuer, jwksUri: meta.jwks_uri };
    })();
    discoveryCache.set(cacheKey, pending);
    pending.catch(() => discoveryCache.delete(cacheKey)); // 网络错误不长期缓存
  }
  return pending;
}

const jwksCache = new Map<string, ReturnType<typeof createRemoteJWKSet>>();
function jwksFor(url: string) {
  let set = jwksCache.get(url);
  if (!set) {
    set = createRemoteJWKSet(new URL(url));
    jwksCache.set(url, set);
  }
  return set;
}

export function grantedScopes(payload: JWTPayload): Set<string> {
  if (Array.isArray(payload.scp)) return new Set(payload.scp.map(String));
  if (typeof payload.scope === "string") return new Set(payload.scope.split(" ").filter(Boolean));
  return new Set();
}

export interface AccessTokenOptions {
  issuer: string;
  clientIds: string[];
  jwksUri?: string;
  appEnv?: string;
}

/** 校验 CausallyID 访问令牌；失败抛 TokenError。返回声明（含 sub）。 */
export async function verifyAccessToken(token: string, options: AccessTokenOptions): Promise<JWTPayload> {
  const allowed = new Set(options.clientIds);
  if (!options.issuer) throw new TokenError("未配置 CausallyID issuer");
  if (allowed.size === 0) throw new TokenError("未配置 CausallyID 客户端");
  trustUrl(options.issuer, options.appEnv);
  if (options.jwksUri) trustUrl(options.jwksUri, options.appEnv);

  const { issuer, jwksUri } = options.jwksUri
    ? { issuer: options.issuer, jwksUri: options.jwksUri }
    : await discoveryFor(options.issuer, options.appEnv);
  let payload: JWTPayload;
  try {
    ({ payload } = await jwtVerify(token, jwksFor(jwksUri), {
      issuer,
      algorithms: [ACCESS_TOKEN_ALG],
      clockTolerance: 5,
    }));
  } catch (err) {
    throw new TokenError(`令牌无效：${(err as Error).message}`, { cause: err });
  }

  const audience = Array.isArray(payload.aud)
    ? payload.aud.map(String)
    : typeof payload.aud === "string"
      ? [payload.aud]
      : [];
  const clientId = typeof payload.client_id === "string" ? payload.client_id : undefined;
  if (audience.length > 0 && !audience.some((a) => allowed.has(a))) throw new TokenError("令牌受众未知");
  if (audience.length === 0 && !clientId) throw new TokenError("令牌缺少受众");
  if (clientId && !allowed.has(clientId)) throw new TokenError("令牌客户端未知");
  if (typeof payload.sub !== "string" || !payload.sub) throw new TokenError("令牌缺少 sub");
  return payload;
}

export interface DeletionEventOptions {
  issuer: string;
  clientIds: string[];
  jwksUri?: string;
  appEnv?: string;
  now?: number;
}

/**
 * 校验账号删除事件（account-purged），通过时返回 { sub, jti }。
 * 失败抛 TokenError；调用方不得在失败路径删除任何数据。
 */
export async function verifyDeletionEvent(
  token: string,
  options: DeletionEventOptions,
): Promise<{ sub: string; jti: string }> {
  const base = trimSlash(options.issuer);
  const allowed = options.clientIds.filter(Boolean);
  if (!base) throw new TokenError("未配置 CausallyID issuer");
  if (allowed.length === 0) throw new TokenError("未配置 CausallyID 客户端");
  trustUrl(base, options.appEnv);
  const jwksUri = options.jwksUri ?? `${base}/security-events/jwks.json`;
  trustUrl(jwksUri, options.appEnv);
  const now = options.now ?? Date.now();

  let typ: unknown;
  try {
    typ = decodeProtectedHeader(token).typ;
  } catch (err) {
    throw new TokenError("事件无效：不是 JWT", { cause: err });
  }
  if (typ !== DELETION_EVENT_TYP) throw new TokenError("事件无效：typ 不是 secevent+jwt");

  const jwks = jwksFor(jwksUri);
  let payload: JWTPayload;
  try {
    ({ payload } = await jwtVerify(token, jwks, {
      algorithms: [DELETION_EVENT_ALG],
      issuer: options.issuer,
      audience: allowed,
      currentDate: new Date(now),
    }));
  } catch (err) {
    throw new TokenError(`事件无效：${(err as Error).message}`, { cause: err });
  }
  if (typeof payload.iat === "number" && payload.iat * 1000 > now + 5 * 60_000) {
    throw new TokenError("事件无效：iat 在未来");
  }

  const events = payload.events as
    | Record<string, { subject?: { subject_type?: unknown; iss?: unknown; sub?: unknown } }>
    | undefined;
  const subject = events?.[ACCOUNT_PURGED]?.subject;
  if (
    typeof subject?.sub !== "string" ||
    !subject.sub ||
    subject.subject_type !== "iss-sub" ||
    typeof subject.iss !== "string" ||
    subject.iss !== options.issuer
  ) {
    throw new TokenError("事件无效：缺少账号清除事件或主体不匹配");
  }
  if (typeof payload.jti !== "string" || !payload.jti) throw new TokenError("事件无效：缺少 jti");

  return { sub: subject.sub, jti: payload.jti };
}

/** deleted_subs 与设备表只存 sub 的 sha256，不存原 sub。 */
export async function subHash(sub: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(sub));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

export type DeletionDb = Pick<MetaDb, "prepare">;

export async function isDeleted(db: DeletionDb, sub: string): Promise<boolean> {
  const row = await db
    .prepare("SELECT 1 AS x FROM deleted_subs WHERE sub_hash = ?")
    .bind(await subHash(sub))
    .first();
  return row !== null;
}
