import { Link } from "react-router";
import { localized, useLang } from "~/i18n/core";

/** 「标志＋两色字标」：图标与 /favicon.svg 同一份（design/brand/gleanit-rounded.svg）。换标志按 design/brand/README.md 重出。 */
export function BrandLink({ foot = false }: { foot?: boolean }) {
  const lang = useLang();
  const size = foot ? 28 : 32;
  return (
    <Link to={localized(lang, "/")} className={foot ? "site-brand is-foot" : "site-brand"}>
      <img src="/favicon.svg" alt="" width={size} height={size} data-skel={foot ? "foot-icon" : "brand-icon"} />
      <span className="site-wordmark" data-skel="wordmark">
        <span className="site-wordmark-name">Glean</span>It
      </span>
    </Link>
  );
}
