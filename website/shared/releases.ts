// 下载页读取 release-kit 的 `GET /api/version`：键是平台，值是该平台推荐的安装包或 null。
// 这里只放纯函数：校验响应形状、只放行同源 /dl/ 下载地址、格式化展示。

export const PLATFORMS = ["linuxx64", "linuxarm64"] as const;
export type PlatformId = (typeof PLATFORMS)[number];

export const CHANNELS = ["stable", "preview"] as const;
export type Channel = (typeof CHANNELS)[number];

export type Offer = {
  version: string;
  date: string;
  size: number;
  sha256: string;
  url: string;
  channel: Channel;
  fallbackReason: "stable_package_unavailable" | null;
};

export type Offers = Record<PlatformId, Offer | null>;

const VERSION_RE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?$/;
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;
const SHA256_RE = /^[0-9a-f]{64}$/;
const FILE_RE = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;

/** `/api/version` 的查询地址；stable 是默认频道，不带参数。 */
export function versionEndpoint(origin: string, channel: Channel): string {
  return channel === "preview" ? `${origin}/api/version?channel=preview` : `${origin}/api/version`;
}

function parseOffer(value: unknown): Offer | null {
  if (value === null) return null;
  const o = value as Record<string, unknown>;
  if (
    !o ||
    typeof o !== "object" ||
    typeof o.version !== "string" ||
    !VERSION_RE.test(o.version) ||
    typeof o.date !== "string" ||
    !DATE_RE.test(o.date) ||
    typeof o.size !== "number" ||
    !Number.isSafeInteger(o.size) ||
    o.size <= 0 ||
    typeof o.sha256 !== "string" ||
    !SHA256_RE.test(o.sha256) ||
    typeof o.url !== "string" ||
    !CHANNELS.includes(o.channel as Channel) ||
    (o.fallbackReason !== null && o.fallbackReason !== "stable_package_unavailable")
  )
    throw new Error("Invalid release offer");
  return {
    version: o.version,
    date: o.date,
    size: o.size,
    sha256: o.sha256,
    url: o.url,
    channel: o.channel as Channel,
    fallbackReason: o.fallbackReason,
  };
}

/** 校验整份响应：每个平台都必须出现，值为 null 或完整的安装包；任何一处不对就整体拒绝。 */
export function parseOffers(data: unknown): Offers {
  if (!data || typeof data !== "object" || Array.isArray(data)) throw new Error("Invalid release response");
  const record = data as Record<string, unknown>;
  const entries = PLATFORMS.map((platform) => {
    if (!(platform in record)) throw new Error(`Missing platform ${platform}`);
    return [platform, parseOffer(record[platform])] as const;
  });
  return Object.fromEntries(entries) as Offers;
}

/** 发行接口可能仍给出上一个域名的地址；两个域名上是同一份文件。 */
const FORMER_ORIGIN = "https://gleanit.plutokeating.beer";

/** 只放行官网域名下的 `/dl/<文件名>`，并统一写成 `<origin>/dl/<文件名>`；其他地址返回 null，页面不渲染链接。 */
export function downloadHref(url: string, origin: string): string | null {
  const base = [origin, FORMER_ORIGIN].find((known) => url.startsWith(`${known}/dl/`)) ?? "";
  const path = url.slice(base.length);
  return path.startsWith("/dl/") && FILE_RE.test(path.slice(4)) ? `${origin}${path}` : null;
}

/** 签名清单与签名文件：`/dl/gleanit-<版本>.SHA256SUMS` 与 `.SHA256SUMS.sig`。 */
export function manifestLinks(origin: string, version: string): { sums: string; sig: string } {
  const sums = `${origin}/dl/gleanit-${version}.SHA256SUMS`;
  return { sums, sig: `${sums}.sig` };
}

export function formatBytes(size: number): string {
  const units = ["B", "KiB", "MiB", "GiB"];
  let value = size;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

/** SHA-256 的截短展示：前 12 位加省略号。完整值由调用方放进 title。 */
export function shortSha256(sha256: string): string {
  return `${sha256.slice(0, 12)}…`;
}
