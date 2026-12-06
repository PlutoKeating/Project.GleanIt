import { Link } from "react-router";
import { Rail } from "~/components/Blocks";
import { ArrowRight } from "~/components/icons";
import { langFromPath, localized, useLang } from "~/i18n/core";
import { pageMeta } from "~/lib/meta";
import { messages } from "./i18n";

export function meta({ location }: { location: { pathname: string } }) {
  const m = messages[langFromPath(location.pathname)];
  return pageMeta(m.metaTitle, m.metaDescription);
}

export default function Home() {
  const lang = useLang();
  const m = messages[lang];
  const link = (path: string) => localized(lang, path);
  return (
    <>
      <section className="gleanit-hero" data-gleanit-lit>
        <div className="gleanit-container gleanit-hero-inner">
          <h1 className="gleanit-display">{m.hero.title}</h1>
          <p className="gleanit-lead">{m.hero.lead}</p>
          <div className="gleanit-action-stack">
            <div className="gleanit-action-row">
              <Link to={link("/download")} className="gleanit-btn-white">
                <span>{m.hero.start}</span>
              </Link>
              <Link to={link("/docs/guide/in-host")} className="gleanit-link-arrow">
                <span>{m.hero.docs}</span><ArrowRight />
              </Link>
            </div>
            <p className="gleanit-meta-line">{m.hero.meta}</p>
          </div>
          <div className="gleanit-hero-stage">
            <div className="gleanit-stage-wrap" data-gleanit-rim>
              <div className="gleanit-stage-rim" aria-hidden="true" />
              <div role="group" aria-label={m.stage.label}>
                <Rail cols={2} cells={m.stage.cells} lang={lang} />
              </div>
            </div>
          </div>
        </div>
      </section>

      <section id="highlights" className="gleanit-section" data-gleanit-lit>
        <div className="gleanit-container">
          <div className="gleanit-section-head">
            <h2 className="gleanit-title">{m.examples.title}</h2>
            <p>{m.examples.lead}</p>
          </div>
          <Rail cols={3} cells={m.examples.cells} lang={lang} />
        </div>
      </section>

      <section className="gleanit-section" data-gleanit-lit>
        <div className="gleanit-container">
          <div className="gleanit-section-head">
            <h2 className="gleanit-title">{m.control.title}</h2>
            <p>{m.control.lead}</p>
          </div>
          <Rail cols={3} cells={m.control.cells} lang={lang} />
          <div className="gleanit-actions site-gap">
            <Link to={link("/docs/guide/in-host")} className="gleanit-link-arrow">
              <span>{m.control.all}</span><ArrowRight />
            </Link>
          </div>
        </div>
      </section>

      <section className="gleanit-close" data-gleanit-lit>
        <div className="gleanit-container gleanit-close-inner">
          <h2 className="gleanit-monument">{m.close.title}</h2>
          <p className="gleanit-close-note">{m.close.note}</p>
          <div className="gleanit-action-stack">
            <div className="gleanit-action-row">
              <Link to={link("/docs/start/install")} className="gleanit-btn-outline">
                <span>{m.close.install}</span><ArrowRight />
              </Link>
              <Link to={link("/download")} className="gleanit-link-arrow">
                <span>{m.close.download}</span><ArrowRight />
              </Link>
            </div>
          </div>
        </div>
      </section>
    </>
  );
}
