// 双语与全站通用文案。默认中文，英文在 /en 下。
import { useLocation } from "react-router";
import type { INFO_PAGES } from "~/lib/pages";

export const LANGS = ["zh", "en"] as const;
export type Lang = (typeof LANGS)[number];
export const DEFAULT_LANG: Lang = "zh";
export const HTML_LANG: Record<Lang, string> = { zh: "zh-CN", en: "en" };

export const SITE_ORIGIN = "https://gleanit.causally.xyz";
export const GITHUB_URL = "https://github.com/PlutoKeating/Project.GleanIt";
/** 还没到用户手里的功能从哪一版开始有。新版安装包就位以后才合并官网，见 docs/RELEASE.md。 */
export const NEXT = "4.3.0";
/** 匿名反馈的网页。官网自己不提交，也不带别的参数。 */
export const feedbackUrl = (lang: Lang) => `https://id.causally.xyz/experience?product=gleanit&platform=web&lang=${lang}`;
export const INSTALL_COMMAND = `curl -fsSL ${SITE_ORIGIN}/install | bash`;
export const SOURCE_BUILD_COMMAND = `git clone ${GITHUB_URL} && cd Project.GleanIt && cargo build -p gleanit-daemon --release`;

/** 把不带语言的站内路径加上语言前缀：/download → /download（zh）或 /en/download（en）。 */
export function localized(lang: Lang, path: string): string {
  if (path.startsWith("http") || path.startsWith("#")) return path;
  const [bare = "/", hash] = path.split("#");
  const clean = bare.startsWith("/") ? bare : `/${bare}`;
  const target = lang === DEFAULT_LANG ? clean : clean === "/" ? "/en" : `/en${clean}`;
  return hash ? `${target}#${hash}` : target;
}

export function langFromPath(pathname: string): Lang {
  return pathname === "/en" || pathname.startsWith("/en/") ? "en" : DEFAULT_LANG;
}

export function useLang(): Lang {
  const { pathname } = useLocation();
  return langFromPath(pathname);
}

/** 当前页面的另一种语言地址。 */
export function alternatePath(pathname: string, lang: Lang): string {
  const bare = pathname === "/en" ? "/" : pathname.startsWith("/en/") ? pathname.slice(3) : pathname;
  return localized(lang, bare);
}

type Chrome = {
  skip: string;
  nav: { label: string; how: string; features: string; faq: string; download: string; language: string };
  langShort: string;
  footer: {
    label: string;
    tagline: string;
    docs: string;
    feedback: string;
    legal: string;
    pages: Record<(typeof INFO_PAGES)[number], string>;
    more: string;
    family: [string, string][];
    copyright: string;
    quirk: string;
  };
  copy: { idle: string; done: string };
  docs: {
    sections: { start: string; guide: string; advanced: string; reference: string };
    sideLabel: string;
    tocLabel: string;
    menu: string;
    pagerLabel: string;
    prev: string;
    next: string;
  };
  notFound: { metaTitle: string; title: string; lead: string; home: string; docs: string };
  error: { title: string; lead: string };
};

const zh: Chrome = {
  skip: "跳到正文",
  nav: { label: "主导航", how: "怎么用", features: "能做什么", faq: "常见问题", download: "下载", language: "语言" },
  langShort: "中",
  footer: {
    label: "条款与公司",
    tagline: "让你常用的 AI 工具记住重要偏好，换个会话也能接着做事。",
    docs: "文档",
    feedback: "说说用得怎么样",
    legal: "条款",
    pages: { "/about": "关于我们", "/privacy": "隐私政策", "/terms": "条款与条件" },
    more: "更多产品",
    family: [["SayIt", "碎碎念理成笔记"], ["JellIt", "小事交给 Jennifer"], ["HailIt", "在飞书里指挥电脑上的 agent"]],
    copyright: "© 2026 Causally Inc. · 以 MITNC 许可公开源码",
    quirk: "说一次，下次用上。",
  },
  copy: { idle: "复制", done: "已复制" },
  docs: {
    sections: { start: "开始", guide: "使用", advanced: "进阶", reference: "参考" },
    sideLabel: "文档导航",
    tocLabel: "本页内容",
    menu: "全部文档",
    pagerLabel: "上一页与下一页",
    prev: "上一页",
    next: "下一页",
  },
  notFound: {
    metaTitle: "页面不存在",
    title: "这里什么也没有",
    lead: "这个地址上没有页面。它可能已经搬走，或者从未存在。",
    home: "回到首页",
    docs: "阅读文档",
  },
  error: { title: "页面出了点问题", lead: "刷新一次，或者回到首页。" },
};

const en: Chrome = {
  skip: "Skip to content",
  nav: { label: "Main navigation", how: "How it works", features: "Features", faq: "FAQ", download: "Download", language: "Language" },
  langShort: "EN",
  footer: {
    label: "Legal and company",
    tagline: "Let the AI tools you use remember what matters to you and pick up where you left off.",
    docs: "Docs",
    feedback: "Tell us how it feels",
    legal: "Legal",
    pages: { "/about": "About Us", "/privacy": "Privacy Policy", "/terms": "Terms & Conditions" },
    more: "More products",
    family: [["SayIt", "Ramble in. Clear notes out."], ["JellIt", "Hand small things to Jennifer"], ["HailIt", "Direct your agents from Feishu and Lark"]],
    copyright: "© 2026 Causally Inc. · Source available under MITNC",
    quirk: "Say it once, use it next time.",
  },
  copy: { idle: "Copy", done: "Copied" },
  docs: {
    sections: { start: "Start", guide: "Use", advanced: "Advanced", reference: "Reference" },
    sideLabel: "Documentation",
    tocLabel: "On this page",
    menu: "All docs",
    pagerLabel: "Previous and next",
    prev: "Previous",
    next: "Next",
  },
  notFound: {
    metaTitle: "Not found",
    title: "Nothing here",
    lead: "There is no page at this address. It may have moved, or it never existed.",
    home: "Back to home",
    docs: "Read the docs",
  },
  error: { title: "Something went wrong", lead: "Reload once, or go back to the home page." },
};

export const chrome: Record<Lang, Chrome> = { zh, en };

export function useChrome(): { t: Chrome; lang: Lang } {
  const lang = useLang();
  return { t: chrome[lang], lang };
}
