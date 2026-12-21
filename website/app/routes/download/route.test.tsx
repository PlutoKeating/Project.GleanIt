import type { ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Channel, Offers } from "@shared/releases";
import { messages } from "./i18n";
import { type LoadState, ReleasePanel, loadOffers } from "./route";

const ORIGIN = "https://gleanit.plutokeating.beer";
const SHA_X64 = "0123456789abcdef".repeat(4);
const SHA_ARM = "fedcba9876543210".repeat(4);

const entry = (version: string, arch: "x64" | "arm64", overrides: Record<string, unknown> = {}) => ({
  version,
  versionCode: 20304,
  minSupportedCode: 20304,
  date: "2026-12-21",
  notes: [`稳定版 ${version}`, "发行说明"],
  url: `${ORIGIN}/dl/gleanit-${version}-linux-${arch}.tar.gz`,
  fallbackUrl: "",
  releasePage: `${ORIGIN}/download`,
  size: 34657964,
  sha256: arch === "x64" ? SHA_X64 : SHA_ARM,
  requestedChannel: "stable",
  channel: "stable",
  fallbackReason: null,
  ...overrides,
});

afterEach(() => vi.unstubAllGlobals());

const markup = (el: ReactElement) => renderToStaticMarkup(<MemoryRouter>{el}</MemoryRouter>);

function serve(body: unknown, status = 200) {
  const get = vi.fn(async (_url: string) => Response.json(body, { status }));
  vi.stubGlobal("fetch", get);
  return get;
}

async function render(body: unknown, channel: Channel = "stable", lang: "zh" | "en" = "zh") {
  serve(body);
  const offers: Offers = await loadOffers(channel);
  const state: LoadState = { status: "ready", offers };
  return markup(<ReleasePanel state={state} channel={channel} m={messages[lang]} lang={lang} onRetry={() => {}} />);
}

describe("loadOffers", () => {
  it("reads /api/version for stable and adds ?channel=preview for preview", async () => {
    const get = serve({ linuxx64: null, linuxarm64: null });
    await loadOffers("stable");
    await loadOffers("preview");
    expect(get.mock.calls.map(([url]) => url)).toEqual([`${ORIGIN}/api/version`, `${ORIGIN}/api/version?channel=preview`]);
  });

  it("fails on 503 and on malformed bodies", async () => {
    serve({ error: "release_storage_unavailable", message: "发行信息暂时不可用" }, 503);
    await expect(loadOffers("stable")).rejects.toThrow();
    serve({ linuxx64: { version: "2.3.4" }, linuxarm64: null });
    await expect(loadOffers("stable")).rejects.toThrow();
  });
});

describe("ReleasePanel", () => {
  it("shows both stable packages with version, date, size, SHA-256 and manifest links", async () => {
    const html = await render({ linuxx64: entry("2.3.4", "x64"), linuxarm64: entry("2.3.4", "arm64") });
    const m = messages.zh;
    expect(html).toContain("v2.3.4");
    expect(html).toContain(`stable · ${m.release.signed} · 2026-12-21`);
    expect(html).toContain("v2.3.4 · stable · 2026-12-21");
    expect(html.split(`${m.release.size} 33.1 MiB`)).toHaveLength(3);
    expect(html).toContain(`title="${SHA_X64}"`);
    expect(html).toContain("0123456789ab…");
    expect(html).toContain(`title="${SHA_ARM}"`);
    expect(html).toContain(`href="${ORIGIN}/dl/gleanit-2.3.4-linux-x64.tar.gz"`);
    expect(html).toContain(`href="${ORIGIN}/dl/gleanit-2.3.4-linux-arm64.tar.gz"`);
    expect(html).toContain(`href="${ORIGIN}/dl/gleanit-2.3.4.SHA256SUMS"`);
    expect(html).toContain(`href="${ORIGIN}/dl/gleanit-2.3.4.SHA256SUMS.sig"`);
    expect(html).not.toContain(m.release.fallback);
  });

  it("explains a preview substitute when stable lacks arm64", async () => {
    const preview = entry("2.4.0-preview.1", "arm64", { channel: "preview", fallbackReason: "stable_package_unavailable" });
    for (const lang of ["zh", "en"] as const) {
      const html = await render({ linuxx64: entry("2.3.4", "x64"), linuxarm64: preview }, "stable", lang);
      const m = messages[lang];
      expect(html, lang).toContain(`${m.release.fallback} 2.4.0-preview.1`);
      expect(html, lang).toContain("v2.4.0-preview.1 · preview · 2026-12-21");
      expect(html, lang).toContain(`href="${ORIGIN}/dl/gleanit-2.4.0-preview.1-linux-arm64.tar.gz"`);
      expect(html, lang).toContain(`href="${ORIGIN}/dl/gleanit-2.4.0-preview.1.SHA256SUMS"`);
      // 标题行仍是所选 stable 频道的版本
      expect(html, lang).toContain(`<span dir="ltr" class="site-nowrap">v2.3.4</span>`);
    }
  });

  it("shows the preview channel when selected", async () => {
    const preview = (arch: "x64" | "arm64") => entry("2.4.0-preview.1", arch, { requestedChannel: "preview", channel: "preview" });
    const html = await render({ linuxx64: preview("x64"), linuxarm64: preview("arm64") }, "preview");
    expect(html).toContain(`<span dir="ltr" class="site-nowrap">v2.4.0-preview.1</span>`);
    expect(html).toContain(`preview · ${messages.zh.release.signed} · 2026-12-21`);
    expect(html).not.toContain(messages.zh.release.fallback);
  });

  it("says a platform has no package when its value is null", async () => {
    const html = await render({ linuxx64: entry("2.3.4", "x64"), linuxarm64: null });
    expect(html).toContain(messages.zh.release.missing);
    expect(html).toContain("gleanit-2.3.4-linux-x64.tar.gz");
    expect(html).not.toContain("linux-arm64.tar.gz");
  });

  it("does not render a download link for a URL outside the site's /dl/", async () => {
    for (const url of ["https://evil.example/dl/gleanit-2.3.4-linux-x64.tar.gz", `${ORIGIN}/install`]) {
      const html = await render({ linuxx64: entry("2.3.4", "x64", { url }), linuxarm64: null });
      expect(html, url).not.toContain(url);
      expect(html, url).not.toContain(messages.zh.release.archive);
    }
    const relative = await render({ linuxx64: entry("2.3.4", "x64", { url: "/dl/gleanit-2.3.4-linux-x64.tar.gz" }), linuxarm64: null });
    expect(relative).toContain('href="/dl/gleanit-2.3.4-linux-x64.tar.gz"');
  });

  it("shows loading, then failure with a retry button", () => {
    const m = messages.zh;
    const panel = (state: LoadState) =>
      markup(<ReleasePanel state={state} channel="stable" m={m} lang="zh" onRetry={() => {}} />);
    const loading = panel({ status: "loading" });
    expect(loading).toContain(m.release.loading);
    expect(loading).toContain('aria-busy="true"');
    expect(loading).not.toContain(m.release.missing);
    const failed = panel({ status: "error" });
    expect(failed).toContain(m.release.failed);
    expect(failed).toContain(m.release.retry);
    expect(failed).not.toContain("aria-busy");
  });
});
