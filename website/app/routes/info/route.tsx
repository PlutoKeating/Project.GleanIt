import { Fragment } from "react";
import { Link, useLocation } from "react-router";
import { Inline } from "~/components/Blocks";
import { chrome, langFromPath, localized } from "~/i18n/core";
import { INFO_PAGES } from "~/lib/pages";
import { pageMeta } from "~/lib/meta";
import { messages } from "./i18n";

function content(pathname: string) {
  const bare = pathname.replace(/^\/en\//, "/").replace(/\/$/, "");
  const path = INFO_PAGES.find((page) => page === bare);
  if (!path) throw new Error(`Unknown information page: ${bare}`);
  const lang = langFromPath(pathname);
  return { ...messages[path][lang], title: chrome[lang].footer.pages[path], lang };
}

export function meta({ location }: { location: { pathname: string } }) {
  const m = content(location.pathname);
  return pageMeta(`${m.title} · GleanIt`, m.description);
}

export default function InfoPage() {
  const { title, intro, sections, lang } = content(useLocation().pathname);
  const home = localized(lang, "/");
  const homeName = lang === "zh" ? "首页" : "Home";
  return (
    <div className="site-doc">
      <div className="site-doc-head">
        <Link to={home} aria-label={homeName}>
          <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
            <path d="M11 1 4 8l7 7" stroke="currentColor" strokeWidth="1.5" fill="none" />
          </svg>
        </Link>
        <h1>{title}</h1>
      </div>
      <nav className="site-crumbs" aria-label={lang === "zh" ? "面包屑导航" : "Breadcrumb"}>
        <Link to={home}>{homeName}</Link>
        <span aria-hidden="true">›</span>
        <span aria-current="page">{title}</span>
      </nav>
      <article className="site-prose">
        {intro.map((text) => <p key={text}><Inline text={text} lang={lang} /></p>)}
        {sections.map((section) => (
          <Fragment key={section.title}>
            <h2>{section.title}</h2>
            {section.text.map((text) => <p key={text}><Inline text={text} lang={lang} /></p>)}
          </Fragment>
        ))}
      </article>
    </div>
  );
}
