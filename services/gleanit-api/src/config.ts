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
  /** 逗号分隔的 Host 白名单；过渡期同时接受 gleanit 与 quetzal。 */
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
}

export const DEFAULTS = {
  APP_ENV: "production",
  APP_VERSION: "0.1.0",
  ALLOWED_HOSTS: "gleanit.plutokeating.beer",
  CORS_ORIGINS: "https://gleanit.plutokeating.beer",
  CAUSALLY_ISSUER: "https://id.causally.xyz/",
  CAUSALLY_CLIENT_IDS: "gleanit-runtime,gleanit-web",
} as const;

export const csv = (value: string | undefined): string[] =>
  (value ?? "")
    .split(",")
    .map((item) => item.trim())
    .filter(Boolean);
