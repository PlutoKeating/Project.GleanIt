import { Link } from "react-router";
import art from "@brand/gleanit-square.svg?url&no-inline";
import { Arrow, ArrowLink, Faq, Feats, SiteBlock } from "~/components/Family";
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
      <section className="site-hero" data-skel="hero">
        <img className="site-hero-icon" src="/favicon.svg" alt="" width={112} height={112} data-skel="hero-icon" />
        <h1 className="site-h1" data-skel="hero-title">{m.hero.title}</h1>
        <p className="site-lead" data-skel="hero-sub">{m.hero.lead}</p>
        <div className="site-actions is-center">
          <Link to={link("/download")} className="site-btn" data-skel="btn-primary">{m.hero.download}</Link>
          <Link to={link("/docs")} className="site-btn is-ghost" data-skel="btn-secondary">{m.hero.docs} <Arrow /></Link>
        </div>
        <p className="site-meta" data-skel="hero-micro">{m.hero.meta}</p>
      </section>

      <SiteBlock id="how" head={m.how}>
        <div className="site-demo" data-skel="demo">
          <div className="site-demo-said">
            <p className="site-label">{m.how.saidLabel}</p>
            <blockquote>
              <p>
                <span className="site-quote" aria-hidden="true">{m.how.quote[0]}</span>
                {m.how.said}
                <span className="site-quote" aria-hidden="true">{m.how.quote[1]}</span>
              </p>
            </blockquote>
          </div>
          <div className="site-demo-got">
            <p className="site-label">{m.how.gotLabel}</p>
            <div className="site-note-head">
              <p className="site-note-project">{m.how.project}</p>
              <h3 className="site-note-title">{m.how.ask}</h3>
            </div>
            <dl className="site-note-rows">
              {m.how.rows.map(([name, text]) => (
                <div key={name}><dt>{name}</dt><dd>{text}</dd></div>
              ))}
            </dl>
            <p className="site-label is-todo">{m.how.moreLabel}</p>
            <ul className="site-todos">
              {m.how.more.map(([name, text]) => (
                <li key={name}><span className="site-todo-when">{name}</span><span>{text}</span></li>
              ))}
            </ul>
          </div>
        </div>
      </SiteBlock>

      <SiteBlock id="features" head={m.features}><Feats cells={m.features.cells} lang={lang} /></SiteBlock>
      <SiteBlock id="control" head={m.control}><Feats cells={m.control.cells} lang={lang} /></SiteBlock>
      <SiteBlock id="faq" head={m.faq}><Faq items={m.faq.items} lang={lang} /></SiteBlock>

      <section id="start" className="site-start" data-skel="band">
        <div className="site-start-text">
          <p className="site-eyebrow">{m.start.eyebrow}</p>
          <h2 className="site-start-title" data-skel="band-title">{m.start.title}</h2>
          <p className="site-start-sub">{m.start.text}</p>
          <div className="site-actions">
            <Link to={link("/download")} className="site-btn">{m.hero.download}</Link>
            <Link to={link("/docs")} className="site-btn is-ghost">{m.hero.docs} <Arrow /></Link>
          </div>
          <ArrowLink to={link("/docs/start/connect")} text={m.start.extra} className="site-accent-link site-start-extra" />
        </div>
        <div className="site-start-art" aria-hidden="true" data-skel="band-art"><img src={art} alt="" width={400} height={400} /></div>
      </section>
    </>
  );
}
