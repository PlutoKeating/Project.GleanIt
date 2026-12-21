import { Link, useLocation } from "react-router";
import { Inline } from "~/components/Blocks";
import { chrome, langFromPath, localized } from "~/i18n/core";
import { pageMeta } from "~/lib/meta";
import { messages } from "./i18n";

function content(pathname: string) {
  const path = pathname.replace(/^\/en\//, "/").replace(/\/$/, "");
  if (path !== "/about" && path !== "/terms" && path !== "/privacy") throw new Error(`Unknown information page: ${path}`);
  return messages[path][langFromPath(pathname)];
}

export function meta({ location }: { location: { pathname: string } }) {
  const m = content(location.pathname);
  return pageMeta(`${m.title} · GleanIt`, m.lead);
}

export default function InfoPage() {
  const { pathname } = useLocation();
  const lang = langFromPath(pathname);
  const m = content(pathname);
  const home = localized(lang, "/");
  return (
    <div className="site-info">
      <div className="site-info-head">
        <Link to={home} aria-label={chrome[lang].notFound.home}>
          <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
            <path d="M11 1 4 8l7 7" stroke="currentColor" strokeWidth="1.5" fill="none" />
          </svg>
        </Link>
        <h1>{m.title}</h1>
      </div>
      <nav className="site-info-crumbs" aria-label={lang === "zh" ? "面包屑导航" : "Breadcrumb"}>
        <Link to={home}>{lang === "zh" ? "首页" : "Home"}</Link>
        <span aria-hidden="true">›</span>
        <span aria-current="page">{m.title}</span>
      </nav>
      <article className="site-info-body">
        <p><Inline text={m.lead} lang={lang} /></p>
        {m.sections.map(({ title, text, href }) => (
          <section key={title}>
            <h2>{href ? <Link to={localized(lang, href)}>{title}</Link> : title}</h2>
            <p><Inline text={text} lang={lang} /></p>
          </section>
        ))}
        <p><Inline text={m.further} lang={lang} /></p>
      </article>
    </div>
  );
}
