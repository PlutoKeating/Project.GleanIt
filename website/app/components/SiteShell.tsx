import type { ReactNode } from "react";
import { Link, useLocation } from "react-router";
import { HTML_LANG, alternatePath, chrome, feedbackUrl, langFromPath, localized } from "~/i18n/core";
import { FOOTER_PAGES, isKnownPath, isReadingPath } from "~/lib/pages";
import { BrandMark } from "./BrandMark";

/** 固定在视口里的胶片颗粒：<body> 的第一个子元素。背景不加光效，层次只靠分隔线与留白。 */
export function Grain() {
  return <div className="gleanit-grain" aria-hidden="true" />;
}

function ThemeSwitch({ label }: { label: string }) {
  return (
    <button type="button" className="site-theme" aria-label={label} aria-pressed={false} suppressHydrationWarning ref={el => {
      if (el) el.setAttribute('aria-pressed', String(document.documentElement.dataset.theme === 'light'));
    }}>
      <svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
        <path className="site-theme-glyph" d="M16 12a4 4 0 1 1-8 0a4 4 0 1 1 8 0ZM12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5" />
      </svg>
    </button>
  );
}

function SiteNav() {
  const { pathname, search, hash } = useLocation();
  const lang = langFromPath(pathname);
  const t = chrome[lang];
  const other = lang === "zh" ? "en" : "zh";
  const alternate = isKnownPath(pathname) ? alternatePath(pathname, other) + search + hash : localized(other, "/");
  const download = localized(lang, "/download");
  return (
    <header className="gleanit-nav site-header">
      <div className="site-frame site-header-row">
        <Link to={localized(lang, "/")} className="gleanit-brand" aria-label="GleanIt" dir="ltr">
          <BrandMark className="site-brand-icon" />
          <span className="gleanit-wordmark"><span className="gleanit-wordmark-accent">Glean</span>It</span>
        </Link>
        <nav className="gleanit-nav-links site-header-links" aria-label={t.nav.label}>
          <Link to={localized(lang, "/#highlights")}>{lang === "zh" ? "亮点" : "Highlights"}</Link>
          <Link to={download} aria-current={pathname === download ? "page" : undefined}>
            {t.nav.download}
          </Link>
          <Link to={alternate} hrefLang={HTML_LANG[other]} lang={HTML_LANG[other]}>{chrome[other].langShort}</Link>
          <ThemeSwitch label={lang === "zh" ? "浅色主题" : "Light theme"} />
        </nav>
      </div>
    </header>
  );
}

function SiteFooter() {
  const { pathname } = useLocation();
  const lang = langFromPath(pathname);
  const t = chrome[lang];
  return (
    <footer className="site-footer">
      <nav className="site-frame site-footer-links" aria-label={t.footer.label} lang="en">
        {FOOTER_PAGES.map(({ path, label }) => <Link key={path} to={localized(lang, path)}>{label}</Link>)}
        <a href={feedbackUrl(lang)} lang={HTML_LANG[lang]}>{t.footer.feedback}</a>
      </nav>
    </footer>
  );
}

/** 页面骨架：内容全部包在 .gleanit-page 里（透明、z-index 1），颗粒层从它后面透出来。 */
export function SiteShell({ children }: { children: ReactNode }) {
  const { pathname } = useLocation();
  const t = chrome[langFromPath(pathname)];
  return (
    <div className={isReadingPath(pathname) ? "gleanit-page site-reading" : "gleanit-page"}>
      <a className="gleanit-btn-outline site-skip" href="#main">
        {t.skip}
      </a>
      <SiteNav />
      <main id="main" className="site-main">
        {children}
      </main>
      <SiteFooter />
    </div>
  );
}
