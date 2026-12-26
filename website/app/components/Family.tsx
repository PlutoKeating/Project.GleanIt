import type { ReactNode } from "react";
import { Link } from "react-router";
import { type Lang, localized } from "~/i18n/core";
import { Inline } from "./Blocks";

/** 首页一段：居中的身份色小字、标题、一句说明，下面是正文。 */
export function SiteBlock({ id, head, children }: { id: string; head: { eyebrow: string; title: string; text: string }; children: ReactNode }) {
  return (
    <section id={id} className="site-block">
      <div className="site-block-head" data-skel="section-head">
        <p className="site-eyebrow" data-skel="eyebrow">{head.eyebrow}</p>
        <h2 className="site-h2 is-center" data-skel="h2">{head.title}</h2>
        <p className="site-block-sub" data-skel="section-sub">{head.text}</p>
      </div>
      {children}
    </section>
  );
}

export type Feat = { title: string; text: string; link?: { text: string; href: string } };

/** 三列卡片：标题与一句话；numbered 时每张前面有序号，表示先后。 */
export function Feats({ cells, numbered = false, lang }: { cells: Feat[]; numbered?: boolean; lang: Lang }) {
  const List = numbered ? "ol" : "ul";
  return (
    <List className="site-feats">
      {cells.map((cell, i) => (
        <li key={cell.title} className="site-feat" data-skel="card">
          {numbered ? <span className="site-feat-num" aria-hidden="true">{`0${i + 1}`}</span> : null}
          <h3 className="site-feat-title" data-skel="card-title">{cell.title}</h3>
          <p className="site-feat-text" data-skel="card-text"><Inline text={cell.text} lang={lang} /></p>
          {cell.link ? <ArrowLink to={localized(lang, cell.link.href)} text={cell.link.text} /> : null}
        </li>
      ))}
    </List>
  );
}

export function Arrow() {
  return <span className="site-arrow" aria-hidden="true">→</span>;
}

export function ArrowLink({ to, text, className = "site-accent-link" }: { to: string; text: string; className?: string }) {
  return <Link to={to} className={className}>{text} <Arrow /></Link>;
}

/** 折叠列表：加减号自绘，第一问默认展开。 */
export function Faq({ items, lang }: { items: [string, string][]; lang: Lang }) {
  return (
    <div className="site-faq" data-skel="faq">
      {items.map(([question, answer], i) => (
        <details key={question} className="site-faq-item" open={i === 0}>
          <summary className="site-faq-q" data-skel="faq-q">
            <span>{question}</span>
            <svg className="site-faq-icon" width="20" height="20" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" aria-hidden="true">
              <path className="site-faq-v" d="M10 4v12" />
              <path d="M4 10h12" />
            </svg>
          </summary>
          <p className="site-faq-a" data-skel="faq-a"><Inline text={answer} lang={lang} /></p>
        </details>
      ))}
    </div>
  );
}

/** 内页页头：标题与一句话。 */
export function PageHead({ title, lead, children }: { title: string; lead: string; children?: ReactNode }) {
  return (
    <header className="site-head">
      <h1 className="site-h1" data-skel="page-title">{title}</h1>
      <p className="site-lead">{lead}</p>
      {children}
    </header>
  );
}
