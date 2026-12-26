import type { ReactNode } from "react";
import { Link, useLocation } from "react-router";
import { GITHUB_URL, HTML_LANG, LANGS, alternatePath, chrome, feedbackUrl, langFromPath, localized } from "~/i18n/core";
import { INFO_PAGES, isKnownPath } from "~/lib/pages";
import { BrandLink } from "./BrandMark";

/** 固定在视口里的胶片颗粒：<body> 的第一个子元素。背景不加光效，层次只靠分隔线与留白。 */
export function Grain() {
  return <div className="gleanit-grain" aria-hidden="true" />;
}

function SiteHeader() {
  const { pathname, search, hash } = useLocation();
  const lang = langFromPath(pathname);
  const t = chrome[lang];
  const download = localized(lang, "/download");
  return (
    <header className="site-header" data-skel="header">
      <BrandLink />
      <nav className="site-nav" aria-label={t.nav.label}>
        <Link to={localized(lang, "/#how")} data-skel="nav-link">{t.nav.how}</Link>
        <Link to={localized(lang, "/#features")} data-skel="nav-link">{t.nav.features}</Link>
        <Link to={localized(lang, "/#faq")} data-skel="nav-link">{t.nav.faq}</Link>
        <Link to={download} aria-current={pathname === download ? "page" : undefined} data-skel="nav-link">{t.nav.download}</Link>
      </nav>
      <nav className="site-lang" aria-label={t.nav.language} data-skel="lang">
        {LANGS.map((code) => (
          <Link
            key={code}
            to={isKnownPath(pathname) ? alternatePath(pathname, code) + search + hash : localized(code, "/")}
            hrefLang={HTML_LANG[code]}
            lang={HTML_LANG[code]}
            aria-current={code === lang ? "true" : undefined}
            data-skel="lang-cell"
          >
            {chrome[code].langShort}
          </Link>
        ))}
      </nav>
    </header>
  );
}

function SiteFooter() {
  const { pathname } = useLocation();
  const lang = langFromPath(pathname);
  const t = chrome[lang].footer;
  return (
    <footer className="site-footer" data-skel="footer">
      <div className="site-footer-grid">
        <div className="site-footer-brand">
          <BrandLink foot />
          <p className="site-footer-tagline">{t.tagline}</p>
          <p className="site-footer-links">
            <Link to={localized(lang, "/docs")}>{t.docs}</Link>
            <a href={GITHUB_URL}>GitHub</a>
            <a href={feedbackUrl(lang)}>{t.feedback}</a>
          </p>
        </div>
        <nav className="site-footer-col" aria-label={t.label}>
          <p className="site-footer-title" data-skel="foot-title">{t.legal}</p>
          {INFO_PAGES.map((path) => {
            const to = localized(lang, path);
            return <Link key={path} to={to} aria-current={pathname === to ? "page" : undefined} data-skel="foot-link">{t.pages[path]}</Link>;
          })}
        </nav>
        <div className="site-footer-col">
          <p className="site-footer-title">{t.more}</p>
          {t.family.map(([name, text]) => (
            <a key={name} className="site-footer-product" href={`https://${name.toLowerCase()}.causally.xyz/`}>
              <span>{name}</span>
              <span className="site-footer-product-text">{text}</span>
            </a>
          ))}
        </div>
      </div>
      <div className="site-footer-bottom" data-skel="foot-bottom">
        <p>{t.copyright}</p>
        <p className="site-footer-quirk">{t.quirk}</p>
      </div>
    </footer>
  );
}

/** 页面骨架：内容全部包在 .gleanit-page 里（透明、z-index 1），颗粒层从它后面透出来。 */
export function SiteShell({ children }: { children: ReactNode }) {
  const { pathname } = useLocation();
  const t = chrome[langFromPath(pathname)];
  return (
    <div className="gleanit-page site-page">
      <a className="site-skip" href="#main">
        {t.skip}
      </a>
      <div className="site-frame">
        <SiteHeader />
        <main id="main" className="site-main" data-skel="stack">
          {children}
        </main>
        <SiteFooter />
      </div>
    </div>
  );
}
