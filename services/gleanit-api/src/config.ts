import type { MetaDb, RegistryBinding } from './platform';
/** Shared business bindings and public configuration. */
export interface Env {
  /** Test harness only: local Pages-origin worker. Production uses private-origin fetch. */
  PAGES_ORIGIN?: Pick<Fetcher, "fetch">;
  DEVICE_METADATA_ENABLED?: string;
  /** D1：账号索引、设备登记、删除墓碑与回执。生产必须绑定。 */
  DB?: MetaDb;
  DEVICE_REGISTRY?: RegistryBinding;
  /** CausallyID（三产品统一账号）issuer；账号删除事件与访问令牌都从这里发现公钥。 */
  CAUSALLY_ISSUER?: string;
  CONTROL_ORIGIN?: string;
  /** Optional explicit public JWKS endpoints; signatures and configured issuer remain mandatory. */
  CAUSALLY_JWKS_URL?: string;
  CAUSALLY_EVENT_JWKS_URL?: string;
  /** 在 CausallyID 登记了 GleanIt 的客户端 ID，逗号分隔。 */
  CAUSALLY_CLIENT_IDS?: string;
  /** 逗号分隔的 Host 白名单。 */
  ALLOWED_HOSTS?: string;
  /** 浏览器可读取响应的 Origin。 */
  CORS_ORIGINS?: string;
  /** production 时只认 ALLOWED_HOSTS；localhost 仅在非生产放行。 */
  APP_ENV?: string;
  APP_VERSION?: string;
  /** 私有发行专桶 `gleanit-releases`（release-kit 规范 §4），不能绑定用户数据桶。 */
  RELEASES?: R2Bucket;
  /** release-kit 写入端的发布令牌（Bitwarden 笔记 gleanit-release 的 publish-token）。 */
  RELEASE_PUBLISH_TOKEN?: string;
  /** 把当前 preview 晋升为 stable 的令牌（同一笔记的 promote-token），须与发布令牌不同。 */
  RELEASE_PROMOTE_TOKEN?: string;
  /** 给评分票据盖章的种子，64 位十六进制。它派生出的公钥要与 spec/standing-keys.json 一致，否则不盖章。 */
  STANDING_SEED?: string;
  /** 不登录的两个评分接口按来源地址限次。自托管没有这个绑定，由前面的反向代理限。 */
  ANONYMOUS_LIMIT?: { limit(options: { key: string }): Promise<{ success: boolean }> };
  /** 下发给设备的公共 STUN 服务器，逗号分隔的 host:port，按探测顺序排列，最多 8 个。 */
  STUN_SERVERS?: string;
}

export const DEFAULTS = {
  APP_ENV: "production",
  APP_VERSION: "0.1.0",
  ALLOWED_HOSTS: "gleanit.plutokeating.beer",
  CORS_ORIGINS: "https://gleanit.plutokeating.beer",
  CAUSALLY_ISSUER: "https://id.causally.xyz",
  CAUSALLY_CLIENT_IDS: "gleanit-runtime,gleanit-web",
  STUN_SERVERS: "stun.cloudflare.com:3478,stun.miwifi.com:3478,stun.chat.bilibili.com:3478",
} as const;

export const csv = (value: string | undefined): string[] =>
  (value ?? "")
    .split(",")
    .map((item) => item.trim())
    .filter(Boolean);

const STUN_SERVER = /^(?!-)[a-z0-9.-]{1,253}(?<![.-]):([1-9]\d{0,4})$/;

/**
 * 解析 STUN 清单。任何一项格式不符、重复或总数超过 8 个时整份清单无效，返回空数组；
 * 设备此时使用内置清单，不会拿到一份残缺的清单。
 */
export function stunServers(raw: string | undefined): string[] {
  const servers = csv(raw ?? DEFAULTS.STUN_SERVERS).map((item) => item.toLowerCase());
  const valid = (item: string) => {
    const match = STUN_SERVER.exec(item);
    return !!match && !item.startsWith(".") && Number(match[1]) <= 65535;
  };
  return servers.length <= 8 && servers.every(valid) && new Set(servers).size === servers.length
    ? servers
    : [];
}
