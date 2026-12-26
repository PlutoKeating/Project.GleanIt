import { useCallback, useEffect, useState } from "react";
import {
  PLATFORMS,
  downloadHref,
  formatBytes,
  manifestLinks,
  parseOffers,
  shortSha256,
  versionEndpoint,
  type Channel,
  type Offer,
  type Offers,
  type PlatformId,
} from "@shared/releases";
import { CommandBar } from "~/components/CommandBar";
import { Feats, PageHead } from "~/components/Family";
import { INSTALL_COMMAND, SITE_ORIGIN, langFromPath, useLang } from "~/i18n/core";
import { pageMeta } from "~/lib/meta";
import { type DownloadMessages, messages } from "./i18n";

export function meta({ location }: { location: { pathname: string } }) {
  const m = messages[langFromPath(location.pathname)];
  return pageMeta(`${m.metaTitle} · GleanIt`, m.metaDescription);
}

const ARCH_LABEL: Record<PlatformId, string> = {
  linuxx64: "Linux x64",
  linuxarm64: "Linux ARM64",
};

/** 下载按钮：只接受官网的 /dl/ 地址，其他地址什么都不画。 */
export function AssetDownload({ url, m }: { url: string; m: DownloadMessages }) {
  const href = downloadHref(url, SITE_ORIGIN);
  if (!href) return null;
  return (
    <a href={href} className="site-btn" rel="noreferrer noopener">
      {m.release.archive}
    </a>
  );
}

export type LoadState = { status: "loading" } | { status: "error" } | { status: "ready"; offers: Offers };

/** 加载中的版本区是 live region；请求结束（成功或失败）后把三个属性全部移除。 */
export function releaseRegionProps(loading: boolean): {
  role?: "status";
  "aria-live"?: "polite";
  "aria-busy"?: "true";
} {
  return loading ? { role: "status", "aria-live": "polite", "aria-busy": "true" } : {};
}

/** 先区分请求状态，再区分有没有包；加载中绝不显示“这个架构没有安装包”。 */
export function releaseStatus(state: LoadState, offer: Offer | null, m: DownloadMessages): string {
  if (state.status === "loading") return m.release.loading;
  if (state.status === "error") return m.release.failed;
  if (!offer) return m.release.missing;
  if (offer.fallbackReason) return `${m.release.fallback} ${offer.version}`;
  return `${m.release.size} ${formatBytes(offer.size)}`;
}

export async function loadOffers(channel: Channel): Promise<Offers> {
  const res = await fetch(versionEndpoint(SITE_ORIGIN, channel), {
    headers: { Accept: "application/json" },
    cache: "no-store",
    redirect: "error",
  });
  if (!res.ok) throw new Error(`Release API ${res.status}`);
  return parseOffers(await res.json());
}

/** 一个架构的安装包：状态、版本与日期、下载、SHA-256 与签名清单。 */
function PackageCard({ platform, state, m }: { platform: PlatformId; state: LoadState; m: DownloadMessages }) {
  const offer = state.status === "ready" ? state.offers[platform] : null;
  const manifest = offer ? manifestLinks(SITE_ORIGIN, offer.version) : null;
  return (
    <article className="site-dl-card">
      <h3 className="site-card-title">{ARCH_LABEL[platform]}</h3>
      <p className="site-card-text">{releaseStatus(state, offer, m)}</p>
      {offer && manifest ? (
        <>
          <p className="site-dl-version">{`${m.release.version} ${offer.version} · ${offer.date}`}</p>
          <AssetDownload url={offer.url} m={m} />
          <p className="site-dl-meta">
            SHA-256 <span title={offer.sha256}>{shortSha256(offer.sha256)}</span> · <a href={manifest.sums}>SHA256SUMS</a> · <a href={manifest.sig}>SHA256SUMS.sig</a>
          </p>
        </>
      ) : null}
    </article>
  );
}

/** 两个架构的安装包，并排两张卡。 */
export function ReleasePanel({ state, m, onRetry }: { state: LoadState; m: DownloadMessages; onRetry: () => void }) {
  return (
    <div className="site-dl-grid is-2" {...releaseRegionProps(state.status === "loading")}>
      {PLATFORMS.map((platform) => (
        <PackageCard key={platform} platform={platform} state={state} m={m} />
      ))}
      {state.status === "error" ? (
        <button type="button" className="site-retry" onClick={onRetry}>
          {m.release.retry}
        </button>
      ) : null}
    </div>
  );
}

export default function Download() {
  const lang = useLang();
  const m = messages[lang];
  const [state, setState] = useState<LoadState>({ status: "loading" });
  const [channel, setChannel] = useState<Channel>("stable");
  const [attempt, setAttempt] = useState(0);
  const retry = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    let current = true;
    setState({ status: "loading" });
    loadOffers(channel)
      .then((offers) => current && setState({ status: "ready", offers }))
      .catch(() => current && setState({ status: "error" }));
    return () => {
      current = false;
    };
  }, [channel, attempt]);

  const command = channel === "stable" ? INSTALL_COMMAND : `${INSTALL_COMMAND} -s -- --channel preview`;

  return (
    <>
      <PageHead title={m.title} lead={m.lead} />

      <section className="site-section">
        <h2 className="site-h2">{m.install.title}</h2>
        <p className="site-section-text">{m.install.text}</p>
        <div className="site-segment" role="group" aria-label={m.install.channel}>
          {(["stable", "preview"] as const).map((c) => (
            <button key={c} type="button" aria-pressed={c === channel} onClick={() => setChannel(c)}>
              {m.release[c]}
            </button>
          ))}
        </div>
        <CommandBar command={command} />
      </section>

      <section className="site-section">
        <h2 className="site-h2">{m.packages.title}</h2>
        <p className="site-section-text">{m.packages.text}</p>
        <ReleasePanel state={state} m={m} onRetry={retry} />
      </section>

      <section className="site-section">
        <h2 className="site-h2">{m.steps.title}</h2>
        <Feats cells={m.steps.cells} numbered lang={lang} />
      </section>
    </>
  );
}
