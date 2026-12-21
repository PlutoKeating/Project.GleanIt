import { useCallback, useEffect, useState } from "react";
import { Link } from "react-router";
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
import { Inline, Rail } from "~/components/Blocks";
import { CommandBar } from "~/components/CommandBar";
import { ArrowRight } from "~/components/icons";
import { INSTALL_COMMAND, SITE_ORIGIN, type Lang, langFromPath, localized, useLang } from "~/i18n/core";
import { pageMeta } from "~/lib/meta";
import { type DownloadMessages, messages } from "./i18n";

export function meta({ location }: { location: { pathname: string } }) {
  const m = messages[langFromPath(location.pathname)];
  return pageMeta(`${m.metaTitle} · GleanIt`, m.metaDescription);
}

const ARCH_LABEL: Record<PlatformId, string> = {
  linuxx64: "Linux x64",
  linuxarm64: "Linux arm64",
};

/** 下载按钮：只接受同源 /dl/ 地址，其他地址什么都不画。 */
export function AssetDownload({ url, m }: { url: string; m: DownloadMessages }) {
  const href = downloadHref(url, SITE_ORIGIN);
  if (!href) return null;
  return (
    <a href={href} className="gleanit-btn-outline" rel="noreferrer noopener">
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

/** 一个架构的安装包：状态行、版本与日期、SHA-256、下载与签名清单。 */
function PackageCell({ platform, state, m }: { platform: PlatformId; state: LoadState; m: DownloadMessages }) {
  const offer = state.status === "ready" ? state.offers[platform] : null;
  const manifest = offer ? manifestLinks(SITE_ORIGIN, offer.version) : null;
  return (
    <div className="gleanit-cell">
      <h3 dir="ltr">{ARCH_LABEL[platform]}</h3>
      <p>{releaseStatus(state, offer, m)}</p>
      {offer && manifest ? (
        <>
          <p className="gleanit-meta" dir="ltr">
            {[`v${offer.version}`, offer.channel, offer.date].join(" · ")}
          </p>
          <p className="gleanit-meta">
            SHA-256{" "}
            <code dir="ltr" title={offer.sha256}>
              {shortSha256(offer.sha256)}
            </code>
          </p>
          <p className="gleanit-meta" dir="ltr">
            <a href={manifest.sums}>SHA256SUMS</a> · <a href={manifest.sig}>SHA256SUMS.sig</a>
          </p>
          {downloadHref(offer.url, SITE_ORIGIN) ? (
            <div className="site-cell-action">
              <AssetDownload url={offer.url} m={m} />
            </div>
          ) : null}
        </>
      ) : null}
    </div>
  );
}

/** 版本区：标题行显示所选频道的版本，下面是两个架构的安装包。 */
export function ReleasePanel({
  state,
  channel,
  m,
  lang,
  onRetry,
}: {
  state: LoadState;
  channel: Channel;
  m: DownloadMessages;
  lang: Lang;
  onRetry: () => void;
}) {
  const loading = state.status === "loading";
  const offers = state.status === "ready" ? PLATFORMS.map((p) => state.offers[p]) : [];
  const current = offers.find((o): o is Offer => !!o && o.channel === channel);
  const releaseMeta = current
    ? [channel, m.release.signed, current.date].join(" · ")
    : loading
      ? m.release.loading
      : "";
  return (
    <div className="gleanit-hero-stage site-panel" {...releaseRegionProps(loading)}>
      <div className="gleanit-rail-head">
        <span className="gleanit-caret" dir="ltr" aria-hidden="true">
          &gt;
        </span>
        <span dir="ltr" className="site-nowrap">
          {current ? `v${current.version}` : "Linux"}
        </span>
        {releaseMeta ? <span className="gleanit-meta">{releaseMeta}</span> : null}
      </div>
      <div className="gleanit-rail is-2">
        {PLATFORMS.map((platform) => (
          <PackageCell key={platform} platform={platform} state={state} m={m} />
        ))}
      </div>
      {state.status === "error" ? (
        <button type="button" className="gleanit-btn-outline site-gap" onClick={onRetry}>
          {m.release.retry}
        </button>
      ) : null}
      <p className="gleanit-meta site-gap">
        <Inline text={m.release.lead} lang={lang} />
      </p>
    </div>
  );
}

export default function Download() {
  const lang = useLang();
  const m = messages[lang];
  const [state, setState] = useState<LoadState>({ status: "loading" });
  const [channel, setChannel] = useState<Channel>("stable");
  const [attempt, setAttempt] = useState(0);
  const link = (path: string) => localized(lang, path);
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
      {/* 访客此刻想要的只有一样：适合这台机器的那一行命令。版本与安装包就在它下面。 */}
      <section className="gleanit-hero" data-gleanit-lit>
        <div className="gleanit-container gleanit-hero-inner">
          <h1 className="gleanit-display">
            {m.title.before}
            <span className="gleanit-wordmark" dir="ltr">
              <span className="gleanit-wordmark-accent">Glean</span>It
            </span>
            {m.title.after}
          </h1>
          <p className="gleanit-lead">{m.lead}</p>

          <div className="gleanit-action-stack">
            <div className="gleanit-actions">
              {(["stable", "preview"] as const).map((c) => (
                <button
                  key={c}
                  type="button"
                  className="gleanit-btn-outline"
                  aria-pressed={c === channel}
                  onClick={() => setChannel(c)}
                >
                  {m.release[c]}
                </button>
              ))}
            </div>
            <p className="gleanit-meta">{m.release.channelNote}</p>
            <div className="gleanit-action-row">
              <CommandBar command={command} />
            </div>
            <p className="gleanit-meta-line">
              {m.under.flatMap((item, i) => [
                i > 0 ? (
                  <span key={`dot-${item}`} aria-hidden="true">
                    ·
                  </span>
                ) : null,
                <span key={item}>{item}</span>,
              ])}
            </p>
          </div>

          <ReleasePanel state={state} channel={channel} m={m} lang={lang} onRetry={retry} />
        </div>
      </section>

      {/* 先选版本，再安装，最后检查实际工具接入。 */}
      <section className="gleanit-section" data-gleanit-lit>
        <div className="gleanit-container">
          <div className="gleanit-section-head">
            <h2 className="gleanit-title">{m.steps.title}</h2>
            <p>{m.steps.lead}</p>
          </div>
          <Rail cols={3} cells={m.steps.cells} lang={lang} />
        </div>
      </section>

      <section className="gleanit-close" data-gleanit-lit>
        <div className="gleanit-container gleanit-close-inner">
          <h2 className="gleanit-monument">{m.close.title}</h2>
          <p className="gleanit-close-note">
            <Inline text={m.close.note} lang={lang} />
          </p>
          <div className="gleanit-action-stack">
            <div className="gleanit-action-row">
              <Link to={link("/docs/start/connect")} className="gleanit-btn-outline">
                <span>{m.close.connect}</span>
                <ArrowRight />
              </Link>
            </div>
          </div>
        </div>
      </section>
    </>
  );
}
