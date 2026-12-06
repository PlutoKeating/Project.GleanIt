import { Link } from "react-router";
import { ArrowRight } from "~/components/icons";
import { chrome, langFromPath, localized, useLang } from "~/i18n/core";

export function meta({ location }: { location: { pathname: string } }) {
  const t = chrome[langFromPath(location.pathname)];
  return [{ title: `${t.notFound.metaTitle} · GleanIt` }, { name: "robots", content: "noindex" }];
}

/** 这一页只有一件事可做：回到首页。所以白色主按钮在这里。 */
export default function NotFound() {
  const lang = useLang();
  const t = chrome[lang];
  return (
    <section className="gleanit-hero" data-gleanit-lit>
      <div className="gleanit-container gleanit-hero-inner">
        <p className="gleanit-meta" dir="ltr">
          404
        </p>
        <h1 className="gleanit-display">{t.notFound.title}</h1>
        <p className="gleanit-lead">{t.notFound.lead}</p>
        <div className="gleanit-action-stack">
          <div className="gleanit-action-row">
            <Link to={localized(lang, "/")} className="gleanit-btn-white">
              {t.notFound.home}
            </Link>
            <Link to={localized(lang, "/docs")} className="gleanit-link-arrow">
              <span>{t.notFound.docs}</span>
              <ArrowRight />
            </Link>
          </div>
        </div>
      </div>
    </section>
  );
}
