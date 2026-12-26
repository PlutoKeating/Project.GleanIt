// 页面不变量：把每个页面 × 每种语言渲染成静态 HTML，逐页检查骨架、设计系统硬规则与文案事实。
// 构建产物上的同类断言在 scripts/postbuild.mjs（那里看到的是真正的 <body>）。
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import type { ComponentType } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { describe, expect, it } from "vitest";
import { CommandBar } from "./components/CommandBar";
import { Grain, SiteShell } from "./components/SiteShell";
import { HTML_LANG, INSTALL_COMMAND, LANGS, SITE_ORIGIN, type Lang, chrome, localized } from "./i18n/core";
import type { Block, Messages } from "./lib/content";
import { DOC_NAV, MOVED, NOT_FOUND_PATHS, PAGE_PATHS, prerenderPaths } from "./lib/pages";
import Connect from "./routes/docs/connect/route";
import { messages as connectMessages } from "./routes/docs/connect/i18n";
import Devices from "./routes/docs/devices/route";
import { messages as devicesMessages } from "./routes/docs/devices/i18n";
import Export from "./routes/docs/export/route";
import { messages as exportMessages } from "./routes/docs/export/i18n";
import Governance from "./routes/docs/governance/route";
import { messages as governanceMessages } from "./routes/docs/governance/i18n";
import InHost from "./routes/docs/in-host/route";
import { messages as inHostMessages } from "./routes/docs/in-host/i18n";
import DocsIndex, { meta as docsMeta } from "./routes/docs/index/route";
import { messages as indexMessages } from "./routes/docs/index/i18n";
import Install from "./routes/docs/install/route";
import { messages as installMessages } from "./routes/docs/install/i18n";
import Trust from "./routes/docs/trust/route";
import { messages as trustMessages } from "./routes/docs/trust/i18n";
import Download, { AssetDownload, meta as downloadMeta, releaseRegionProps, releaseStatus } from "./routes/download/route";
import { messages as downloadMessages } from "./routes/download/i18n";
import Home, { meta as homeMeta } from "./routes/home/route";
import NotFound, { meta as notFoundMeta } from "./routes/not-found";
import Info, { meta as infoMeta } from "./routes/info/route";

const DOC_PAGES: Record<string, { Page: ComponentType; messages: Messages }> = {
  "/docs": { Page: DocsIndex, messages: indexMessages },
  "/docs/start/install": { Page: Install, messages: installMessages },
  "/docs/start/connect": { Page: Connect, messages: connectMessages },
  "/docs/guide/in-host": { Page: InHost, messages: inHostMessages },
  "/docs/guide/governance": { Page: Governance, messages: governanceMessages },
  "/docs/guide/devices": { Page: Devices, messages: devicesMessages },
  "/docs/guide/export": { Page: Export, messages: exportMessages },
  "/docs/guide/trust": { Page: Trust, messages: trustMessages },
};

const TOP: Record<string, ComponentType> = { "/": Home, "/download": Download, "/about": Info, "/privacy": Info, "/terms": Info };

type Rendered = { path: string; bare: string; lang: Lang; html: string; text: string; kind: "landing" | "info" | "doc" | "missing" };

function render(path: string, Page: ComponentType): string {
  return renderToStaticMarkup(
    <MemoryRouter initialEntries={[path]}>
      <Grain />
      <SiteShell>
        <Page />
      </SiteShell>
    </MemoryRouter>,
  ).replace(/^(?:<link rel="preload"[^>]*>)+/, ""); // React 把图片预取提到最前面，构建时它进 <head>
}

/** 去掉标签与注释，只留访客读到的字（含 aria-label 之外的全部文本）。 */
function textOf(html: string): string {
  return html
    .replace(/<!--[\s\S]*?-->/g, "")
    .replace(/<[^>]+>/g, " ")
    .replace(/&gt;/g, ">")
    .replace(/&lt;/g, "<")
    .replace(/&amp;/g, "&")
    .replace(/&quot;/g, '"')
    .replace(/&#x27;/g, "'");
}

const pages: Rendered[] = [];
for (const lang of LANGS) {
  for (const [bare, Page] of Object.entries(TOP)) {
    const path = localized(lang, bare);
    const html = render(path, Page);
    pages.push({ path, bare, lang, html, text: textOf(html), kind: Page === Info ? "info" : "landing" });
  }
  for (const [bare, { Page }] of Object.entries(DOC_PAGES)) {
    const path = localized(lang, bare);
    const html = render(path, Page);
    pages.push({ path, bare, lang, html, text: textOf(html), kind: "doc" });
  }
}
for (const path of NOT_FOUND_PATHS) {
  const html = render(path, NotFound);
  pages.push({ path, bare: "/404", lang: path.startsWith("/en/") ? "en" : "zh", html, text: textOf(html), kind: "missing" });
}

const count = (html: string, needle: string | RegExp): number =>
  typeof needle === "string" ? html.split(needle).length - 1 : (html.match(needle) ?? []).length;

const here = (rel: string): string => fileURLToPath(new URL(rel, import.meta.url));
const designCss = [
  ...readdirSync(here("../../packages/design-system/tokens")).map((f) => readFileSync(here(`../../packages/design-system/tokens/${f}`), "utf8")),
  readFileSync(here("../../packages/design-system/components/components.css"), "utf8"),
].join("\n");
const siteCss = readFileSync(here("./family.css"), "utf8") + readFileSync(here("./site.css"), "utf8");

describe("site map", () => {
  it("renders every page of the site map in every language", () => {
    expect(Object.keys({ ...TOP, ...DOC_PAGES }).sort()).toEqual([...PAGE_PATHS].sort());
    expect(pages.length).toBe(PAGE_PATHS.length * LANGS.length + NOT_FOUND_PATHS.length);
  });

  it("prerenders each page in both languages plus a 404 for each language", () => {
    const paths = prerenderPaths();
    for (const path of NOT_FOUND_PATHS) expect(paths).toContain(path);
    for (const path of PAGE_PATHS) {
      expect(paths).toContain(path);
      expect(paths).toContain(localized("en", path));
    }
    expect(paths.length).toBe(PAGE_PATHS.length * 2 + NOT_FOUND_PATHS.length);
  });

  it("has a route module and a bilingual copy file for every doc, and nothing left over", () => {
    const dirs = readdirSync(here("./routes/docs")).sort();
    expect(dirs).toEqual(DOC_NAV.map((d) => d.dir).sort());
    for (const dir of dirs) {
      expect(existsSync(here(`./routes/docs/${dir}/route.tsx`)), dir).toBe(true);
      expect(existsSync(here(`./routes/docs/${dir}/i18n.ts`)), dir).toBe(true);
    }
  });

  it("no longer has the pages that described removed features, and redirects each to a live page", () => {
    const live = new Set(PAGE_PATHS);
    for (const [from, to] of MOVED) {
      expect(live.has(from), from).toBe(false);
      expect(live.has(to), to).toBe(true);
    }
    for (const gone of ["linux", "macos", "windows", "multi-body", "other-machines", "self-host-hub", "custom-adapter", "spine-backup"]) {
      expect(DOC_NAV.some((d) => d.path.endsWith(`/${gone}`)), gone).toBe(false);
    }
  });

  it("links only to pages that exist", () => {
    const known = new Set(prerenderPaths());
    for (const page of pages) {
      for (const match of page.html.matchAll(/href="(\/[^"#]*)(#[^"]*)?"/g)) {
        const href = match[1] ?? "";
        if (href.startsWith("/dl/") || href === "/favicon.svg") continue;
        expect(known.has(href), `${page.path} links to ${href}`).toBe(true);
      }
    }
  });

  it("keeps links inside the visitor's language", () => {
    for (const page of pages.filter((p) => p.lang === "en")) {
      const main = page.html.slice(page.html.indexOf("<main"), page.html.indexOf("</main>"));
      for (const match of main.matchAll(/href="(\/[^"]*)"/g)) {
        const href = match[1] ?? "";
        expect(href === "/en" || href.startsWith("/en/"), `${page.path} links to ${href}`).toBe(true);
      }
    }
  });
});

describe("page shell", () => {
  it("ends every page with the family footer in the visitor's language", () => {
    for (const page of pages) {
      const t = chrome[page.lang].footer;
      const footer = page.html.split("<footer")[1] ?? "";
      expect([...footer.matchAll(/<a [^>]*href="([^"]+)"/g)].map((m) => m[1])).toEqual([
        localized(page.lang, "/"), localized(page.lang, "/docs"), "https://github.com/PlutoKeating/Project.GleanIt",
        // 反馈合同：只有 product、platform、lang 三个参数，官网自己不提交。
        `https://id.causally.xyz/experience?product=gleanit&amp;platform=web&amp;lang=${page.lang}`,
        localized(page.lang, "/about"), localized(page.lang, "/privacy"), localized(page.lang, "/terms"),
        "https://sayit.causally.xyz/", "https://jellit.causally.xyz/", "https://hailit.causally.xyz/",
      ]);
      expect(textOf(footer), page.path).toContain(t.copyright);
    }
  });
  it("says it is free, and says when something leaves the device", () => {
    for (const page of pages) {
      const zh = page.lang === "zh";
      if (["/", "/download", "/about"].includes(page.bare)) expect(page.text, page.path).toContain(zh ? "免费" : page.bare === "/about" ? "free" : "ree");
      if (page.bare !== "/privacy") continue;
      for (const said of zh
        ? ["默认不上报任何东西", "180 天", "90 天", "30 天", "Cloudflare", "随机编号", "给的是原文", "没有加密", "4.3.0 起", "更早的版本送出去的是原文", "可能猜得出来"]
        : ["reports nothing by default", "180 days", "90", "30 more days", "Cloudflare", "random number", "original text is given", "not encrypted", "From 4.3.0", "Earlier versions send the original text", "could hint at who"])
        expect(page.text, page.path).toContain(said);
    }
  });
  it("never calls the license open source, and does not promise what is not open yet", () => {
    for (const page of pages) {
      expect(page.text.replaceAll("公开源码", ""), page.path).not.toMatch(/开源|open[ -]source/i);
      const body = textOf(page.html.split("<footer")[0] ?? "");
      expect(body, page.path).not.toMatch(/交回|give something back|JellIt/i);
    }
  });
  it("puts the grain first, draws no light layer, and wraps the content in .gleanit-page", () => {
    for (const page of pages) {
      expect(page.html, page.path).toMatch(/^<div class="gleanit-grain" aria-hidden="true"><\/div><div class="gleanit-page/);
      expect(page.html, page.path).not.toMatch(/gleanit-optical-horizon|gleanit-dusk/);
      expect(page.html.endsWith("</footer></div></div>"), page.path).toBe(true);
    }
  });

  it("offers the same four links and both languages, or the home pages on unknown addresses", () => {
    for (const page of pages) {
      const header = page.html.split("</header>")[0] ?? "";
      const bare = page.kind === "missing" ? "/" : page.bare;
      expect([...header.matchAll(/<a [^>]*href="([^"]+)"/g)].map((m) => m[1]), page.path).toEqual([
        "#main", localized(page.lang, "/"),
        localized(page.lang, "/#how"), localized(page.lang, "/#features"), localized(page.lang, "/#faq"), localized(page.lang, "/download"),
        localized("zh", bare), localized("en", bare),
      ]);
      expect(header.match(/<a [^>]*aria-current="true"[^>]*>/)?.[0], page.path).toContain(`lang="${HTML_LANG[page.lang]}"`);
    }
  });

  it("gives documentation the three panes: side navigation, prose, table of contents", () => {
    for (const page of pages.filter((p) => p.kind === "doc")) {
      expect(count(page.html, 'class="gleanit-sidenav '), page.path).toBe(1);
      expect(count(page.html, 'class="gleanit-toc '), page.path).toBe(1);
      expect(page.html, page.path).toContain('class="gleanit-prose"');
      const side = page.html.slice(page.html.indexOf("gleanit-sidenav "), page.html.indexOf("</aside>"));
      expect(count(side, 'aria-current="page"'), page.path).toBe(1);
      expect(count(side, "<a "), page.path).toBe(DOC_NAV.length);
    }
  });

  it("has exactly one h1 per page", () => {
    for (const page of pages) expect(count(page.html, "<h1"), page.path).toBe(1);
  });

  it("marks the brand with the app icon and the two-tone wordmark in the header and the footer", () => {
    for (const page of pages) expect(count(page.html, /<img src="\/favicon\.svg" alt=""[^>]*><span class="site-wordmark"[^>]*><span class="site-wordmark-name">Glean<\/span>It<\/span>/g), page.path).toBe(2);
  });

  it("labels the favicon with the public name", () => {
    const favicon = readFileSync(here("../public/favicon.svg"), "utf8");
    expect(favicon).toContain('aria-label="GleanIt"');
    expect(favicon).not.toMatch(/Quetzalcoatl/);
  });

  it("writes a GleanIt title and og:title on every page family", () => {
    const families = [
      homeMeta({ location: { pathname: "/" } }),
      homeMeta({ location: { pathname: "/en" } }),
      downloadMeta({ location: { pathname: "/download" } }),
      downloadMeta({ location: { pathname: "/en/download" } }),
      docsMeta({ location: { pathname: "/docs" } }),
      docsMeta({ location: { pathname: "/en/docs" } }),
      ...pages.filter(p => p.kind === "info").map(p => infoMeta({ location: { pathname: p.path } })),
      notFoundMeta({ location: { pathname: "/404" } }),
      notFoundMeta({ location: { pathname: "/en/404" } }),
    ];
    for (const tags of families) {
      const title = tags.flatMap((tag) => ("title" in tag ? [tag.title] : []))[0] ?? "";
      const og = tags.flatMap((tag) => ("property" in tag && tag.property === "og:title" ? [tag.content] : []))[0] ?? "";
      expect(title, title).toContain("GleanIt");
      expect(title, title).not.toContain("Quetzalcoatl");
      if (og) expect(og, title).toBe(title);
    }
    expect(readFileSync(here("./root.tsx"), "utf8")).toContain('<meta property="og:site_name" content="GleanIt" />');
  });

  it("uses GleanIt names across the installation and build interfaces", () => {
    expect(INSTALL_COMMAND).toBe("curl -fsSL https://gleanit.causally.xyz/install | bash");
    expect(SITE_ORIGIN).toBe("https://gleanit.causally.xyz");
    expect(readFileSync(here("./root.tsx"), "utf8")).toContain("GleanItOptics");
  });
});

describe("design system hard rules", () => {
  it("uses the shared skeleton's buttons, not the design system's white one", () => {
    for (const page of pages) expect(page.html, page.path).not.toContain("gleanit-btn-white");
    for (const page of pages.filter((p) => p.kind === "landing" && p.bare === "/")) expect(count(page.html, 'class="site-btn"'), page.path).toBe(2);
  });

  it("uses only classes that the design system or the site layout defines", () => {
    const old = new Set(["wrap", "btn", "hero", "card", "cards", "grid", "nav", "section", "prose", "brand", "skip", "steps", "eyebrow", "callout", "codeblock", "badge", "site-foot", "not-found"]);
    for (const page of pages) {
      for (const match of page.html.matchAll(/class="([^"]*)"/g)) {
        for (const name of (match[1] ?? "").split(/\s+/).filter(Boolean)) {
          expect(old.has(name), `${page.path}: old class .${name}`).toBe(false);
          if (/^(?:site|is)-/.test(name) && siteCss.includes(`.${name}`)) continue;
          if (name.startsWith("site-")) expect(siteCss.includes(`.${name}`), `${page.path}: .${name} is not in site.css`).toBe(true);
          else expect(new RegExp(`\\.${name}(?![\\w-])`).test(designCss), `${page.path}: .${name} is not in the design system`).toBe(true);
        }
      }
    }
  });

  it("never restyles inline and never uses bold", () => {
    for (const page of pages) {
      expect(page.html, page.path).not.toMatch(/\sstyle="/);
      expect(page.html, page.path).not.toMatch(/<(strong|b)[\s>]/);
      expect(page.html, page.path).not.toMatch(/font-weight="(600|700|800|900|bold)"/);
    }
  });

  it("draws every diagram as an inline SVG with a text alternative, and uses no screenshots", () => {
    for (const page of pages) {
      for (const [img] of page.html.matchAll(/<img[^>]*>/g)) expect(img, page.path).toMatch(/src="[^"]*(?:favicon|gleanit-square[^"]*)\.svg(?:\?no-inline)?"/);
      for (const match of page.html.matchAll(/<svg[^>]*class="gleanit-diagram"[^>]*>/g)) {
        expect(match[0], page.path).toContain('role="img"');
        expect(match[0], page.path).toMatch(/aria-label="[^"]{20,}"/);
      }
    }
    // 首页用用户场景取代技术图；共享技术图仍留在文档中。
    for (const page of pages.filter((p) => p.bare === "/")) {
      expect(count(page.html, 'class="gleanit-diagram"')).toBe(0);
      expect(count(page.html, 'class="site-feats"')).toBe(2);
    }
  });

  it("staggers the notes on the dense timeline so they cannot overprint", () => {
    const docs = pages.find((p) => p.path === "/docs")?.html ?? "";
    const wide = docs.slice(docs.indexOf('class="site-figure-wide"'), docs.indexOf('class="site-figure-compact"'));
    const noteYs = [...wide.matchAll(/<text[^>]*\by="(\d+)"[^>]*\bfont-size="12\.5"[^>]*>/g)]
      .map((m) => Number(m[1]))
      .filter((y) => y > 100);
    expect(noteYs).toHaveLength(5);
    expect(new Set(noteYs).size).toBe(2);
  });

  it("gives each information page a local home link, breadcrumb and the family's sections", () => {
    const numbered: Record<string, number> = { "/about": 0, "/privacy": 10, "/terms": 11 };
    for (const page of pages.filter((p) => p.kind === "info")) {
      const home = localized(page.lang, "/");
      expect(page.html, page.path).toMatch(new RegExp(`<div class="site-doc-head"><a [^>]*href="${home}"`));
      expect(page.html, page.path).toMatch(/<nav class="site-crumbs"[^>]*>.*?aria-current="page"/);
      expect(count(page.html, '<article class="site-prose">'), page.path).toBe(1);
      expect([...page.html.matchAll(/<h2>(\d+)\. /g)].map((m) => Number(m[1])), page.path).toEqual(Array.from({ length: numbered[page.bare] ?? -1 }, (_, i) => i + 1));
      expect(page.text, page.path).toContain("Causally Inc.");
      expect(page.html, page.path).toContain('<!--email_off--><a href="mailto:support@causally.xyz">');
      if (page.bare === "/terms") {
        expect(page.text).toContain("MITNC-1.0");
        expect(page.html).toContain("https://github.com/PlutoKeating/Project.GleanIt/blob/main/LICENSE");
      }
    }
  });

  it("shows a figure, table, cards or hairline rail on landing and documentation pages", () => {
    for (const page of pages.filter((p) => p.kind === "landing" || p.kind === "doc")) {
      const structure = count(page.html, 'class="gleanit-diagram"') + count(page.html, /class="gleanit-rail[ "]/g) + count(page.html, "<table") + count(page.html, 'class="site-feats"');
      expect(structure, page.path).toBeGreaterThanOrEqual(1);
    }
  });

  it("writes without exclamation marks or emoji", () => {
    for (const page of pages) {
      expect(page.text, page.path).not.toMatch(/[!！]/);
      expect(page.text.replaceAll("©", ""), page.path).not.toMatch(/\p{Extended_Pictographic}/u);
    }
  });
});

describe("copy matches the product", () => {
  const banned: [string, RegExp][] = [
    ["a chat command", /glit chat/i],
    ["a web console", /控制台|\bconsole\b/i],
    ["an API key prompt", /API\s?Key/i],
    ["the three densities", /三档|陪伴|工作台|检视|\bCompanion\b|\bWorkbench\b|\bInspector\b|densit/i],
    ["mobile clients", /\biOS\b|\bAndroid\b|\biPhone\b|\biPad\b/i],
    ["a built-in model proxy", /模型代理|model proxy|内置模型/i],
    ["the old product name", /Quetzal(?!coatl)\b(?!\.)/],
    ["the internal runtime name in public prose", /Quetzalcoatl/],
    ["an obsolete command or asset prefix", /\bqz\b|quetzalcoatl/i],
    ["the old tagline", /主权 Agent 操作系统|sovereign agent OS/i],
  ];

  it("never mentions features that no longer exist", () => {
    for (const page of pages) {
      const prose = page.text;
      for (const [what, pattern] of banned) expect(pattern.test(prose), `${page.path} mentions ${what}`).toBe(false);
    }
  });

  it("only mentions voice and phone apps to say they are not there", () => {
    for (const page of pages) {
      if (page.bare === "/") continue;
      expect(page.text, page.path).not.toMatch(/语音|\bvoice\b|手机 App|phone app/i);
    }
  });

  it("states the positioning on the home page", () => {
    const zh = pages.find((p) => p.path === "/")?.text ?? "";
    for (const phrase of ["少重复交代背景", "Claude Code", "Codex", "OpenCode", "示例", "下次", "纠正", "导出"]) expect(zh).toContain(phrase);
    const en = pages.find((p) => p.path === "/en")?.text ?? "";
    for (const phrase of ["Less explaining", "Claude Code", "Codex", "OpenCode", "Examples", "Next time", "correct", "export"]) expect(en).toContain(phrase);
    for (const text of [zh, en]) expect(text).not.toMatch(/权威等级|签名|每一次调用|四层|ranked by authority|signed|model call|Four places/i);
    for (const lang of LANGS) {
      const html = pages.find((p) => p.path === localized(lang, "/"))?.html ?? "";
      expect(html).toMatch(new RegExp(`class="site-btn"[^>]*href="${localized(lang, "/download")}"`));
    }
  });

  it("labels the download as an archive", () => {
    const tar = `${SITE_ORIGIN}/dl/gleanit-1.2.3-linux-x64.tar.gz`;
    for (const lang of LANGS) {
      const m = downloadMessages[lang];
      const html = renderToStaticMarkup(<AssetDownload url={tar} m={m} />);
      expect(html, lang).toContain(`href="${tar}"`);
      expect(html, lang).toContain(m.release.archive);
    }
  });

  it("shows loading, not unsupported, while release information is in flight", () => {
    const m = downloadMessages.zh;
    expect(releaseStatus({ status: "loading" }, null, m)).toBe(m.release.loading);
    expect(releaseStatus({ status: "error" }, null, m)).toBe(m.release.failed);
    const ready = { status: "ready", offers: { linuxx64: null, linuxarm64: null } } as const;
    expect(releaseStatus(ready, null, m)).toBe(m.release.missing);
    const offer = {
      version: "1.2.3",
      date: "2026-12-21",
      size: 1024,
      sha256: "a".repeat(64),
      url: `${SITE_ORIGIN}/dl/gleanit-1.2.3-linux-x64.tar.gz`,
      channel: "stable",
      fallbackReason: null,
    } as const;
    expect(releaseStatus(ready, offer, m)).toContain("1.0 KiB");
  });

  it("keeps installation commands on the download page, after the home CTA", () => {
    for (const path of ["/", "/en"]) {
      expect(pages.find((p) => p.path === path)?.html ?? "", path).not.toContain('class="site-command"');
    }
    for (const path of ["/download", "/en/download"]) {
      const html = pages.find((p) => p.path === path)?.html ?? "";
      expect(count(html, 'class="site-command"'), path).toBe(1);
      expect(html.replace(/<wbr\s*\/?>/g, ""), path).toContain("curl -fsSL https://gleanit.causally.xyz/install | bash");
    }
  });

  it("explains channel selection and asks users to check their tool connection", () => {
    for (const lang of LANGS) {
      const download = downloadMessages[lang];
      expect(download.install.text).toMatch(/稳定版.*预览版|stable.*preview/);
      expect(download.steps.cells).toHaveLength(3);
      expect(download.steps.cells[1]?.text).toMatch(/记住|remember/i);
      const install = JSON.stringify(installMessages[lang]);
      expect(install).toContain(`${INSTALL_COMMAND} -s -- --channel preview`);
      expect(install).toContain("glit up");
      expect(install).toContain("glit connect");
      expect(install).not.toMatch(/\bqz\b/);
      expect(install).toMatch(/arm64/);
      expect(install).toMatch(/发布不等于已在你的设备上验证|has not necessarily been verified on your device/);
    }
  });

  it("offers line breaks only at safe URL boundaries in the command bar", () => {
    const html = renderToStaticMarkup(
      <MemoryRouter>
        <CommandBar command={INSTALL_COMMAND} />
      </MemoryRouter>,
    );
    expect(html).toMatch(/https:\/\/<wbr\s*\/?>gleanit\.causally\.xyz<wbr\s*\/?>\/install \| bash/);
    expect(html).not.toContain("causally.<wbr");
  });

  it("announces the loading release region and clears the ARIA state after it resolves", () => {
    for (const path of ["/download", "/en/download"]) {
      const html = pages.find((p) => p.path === path)?.html ?? "";
      expect(html, path).toContain('role="status"');
      expect(html, path).toContain('aria-live="polite"');
      expect(html, path).toContain('aria-busy="true"');
    }
    expect(releaseRegionProps(true)).toEqual({ role: "status", "aria-live": "polite", "aria-busy": "true" });
    expect(releaseRegionProps(false)).toEqual({});
  });

  it("keeps engineering diagnostics and migration details off the public site", () => {
    const all = pages.map((p) => p.text).join("\n");
    for (const cmd of ["glit connect", "glit export", "glit import", "glit bring", "glit login", "glit pair"]) {
      expect(all, cmd).toContain(cmd);
    }
    for (const forbidden of ["glit doctor", "SHA256SUMS", "check-sum", "import-v1", "发布签名与校验", "Release signing"]) {
      expect(all, forbidden).not.toContain(forbidden);
    }
  });

  it("never describes a relay, bootstrap node or self-hosted hub: devices connect directly", () => {
    for (const page of pages.filter((p) => p.kind !== "missing")) {
      expect(page.text, page.path).not.toMatch(/\bHub\b|bootstrap|引导服务|QAD|iroh|AGPL/i);
    }
    expect(MOVED).toContainEqual(["/docs/advanced/self-host-hub", "/docs/guide/devices"]);
  });

});

describe("both languages stay in step", () => {
  const shape = (block: Block): string => {
    switch (block.kind) {
      case "rail":
        return `rail:${block.cols}:${block.cells.length}:${block.cells.map((c) => `${c.href ?? ""}|${c.line?.kind ?? ""}`).join(",")}`;
      case "table":
        return `table:${block.head.length}x${block.rows.length}`;
      case "ul":
      case "ol":
        return `${block.kind}:${block.items.length}`;
      case "h2":
        return `h2:${block.id}:${block.step ?? ""}`;
      case "figure":
        return `figure:${block.id}`;
      default:
        return block.kind;
    }
  };

  it("gives every documentation page the same structure in Chinese and English", () => {
    for (const [path, { messages }] of Object.entries(DOC_PAGES)) {
      expect(messages.zh.doc.blocks.map(shape), path).toEqual(messages.en.doc.blocks.map(shape));
    }
  });

  it("keeps commands identical across languages", () => {
    const commands = (m: Messages, lang: Lang) => m[lang].doc.blocks.flatMap((b) => (b.kind === "cmd" && !b.text.includes("#") && !b.text.includes("<") ? [b.text] : []));
    for (const [path, { messages }] of Object.entries(DOC_PAGES)) expect(commands(messages, "zh"), path).toEqual(commands(messages, "en"));
  });

  it("keeps inline code out of hairline cells, where the design system does not style it", () => {
    for (const { messages } of Object.values(DOC_PAGES)) {
      for (const lang of LANGS) {
        for (const block of messages[lang].doc.blocks) {
          if (block.kind === "rail") for (const cell of block.cells) expect(cell.text).not.toContain("`");
        }
      }
    }
  });
});
