import { Link } from "react-router";
import { ArrowLink, PageHead } from "~/components/Family";
import { chrome, langFromPath, localized, useLang } from "~/i18n/core";

export function meta({ location }: { location: { pathname: string } }) {
  const t = chrome[langFromPath(location.pathname)];
  return [{ title: `${t.notFound.metaTitle} · GleanIt` }, { name: "robots", content: "noindex" }];
}

/** 这一页只有一件事可做：回到首页。 */
export default function NotFound() {
  const lang = useLang();
  const t = chrome[lang].notFound;
  return (
    <PageHead title={t.title} lead={t.lead}>
      <div className="site-actions">
        <Link to={localized(lang, "/")} className="site-btn">{t.home}</Link>
        <ArrowLink to={localized(lang, "/docs")} text={t.docs} className="site-btn is-ghost" />
      </div>
    </PageHead>
  );
}
