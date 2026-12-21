#!/usr/bin/env node
// 构建后处理：
//   1. 预渲染的 /404 与 /en/404 复制为 404.html 与 en/404.html（Workers 静态资源的 not_found_handling 取最近的一份）
//   2. 把 scripts/install.sh 再放一份到站点根（/install）；
//      Worker 的 run_worker_first 会先接管这个路径，静态副本只是边缘/直连兜底，内容同源同字节
//   3. _headers：全站安全响应头（CSP 的 script-src 在下面逐页用 <meta> 收紧到 sha256）
//   4. _redirects：已删除页面的旧地址 301 到新页面（清单在 app/lib/moved.json）
//   5. 每个 HTML 的 <head> 最前面插入按页计算的内联脚本 CSP（含每个内联脚本的 sha256），
//      并补 <link rel="canonical">；hreflang 由 app/root.tsx 在渲染时输出
//   6. 字体许可证随字体放进 assets/
//   7. sitemap.xml / robots.txt
//   8. Pages 构建只允许站点文件（拒绝 _worker.js 等可执行入口）
// 产物断言（CSP 覆盖、设计系统骨架、字体与光学脚本同源）在 scripts/pages-build.test.mjs，本地 `npm run check` 运行。
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const standalone = process.env.VITE_GLEANIT_PAGES === "1";
const client = fileURLToPath(new URL(standalone ? "../pages-build/client" : "../build/client", import.meta.url));
const officialOrigin = "https://gleanit.plutokeating.beer";
const origin = standalone ? officialOrigin : process.env.SITE_ORIGIN ?? officialOrigin;
const connectSrc = `connect-src 'self' ${officialOrigin}`;

// 两种语言各一份 404.html：Workers 静态资源对不存在的地址取「最近的」404.html，/en/ 下的取英文那一份。
for (const dir of ["", "en"]) {
  const notFound = join(client, dir, "404", "index.html");
  if (!existsSync(notFound)) throw new Error(`postbuild: missing prerendered 404 at ${notFound}`);
  copyFileSync(notFound, join(client, dir, "404.html"));
}

{
  const from = fileURLToPath(new URL("../../scripts/install.sh", import.meta.url));
  if (!existsSync(from)) throw new Error(`postbuild: missing ${from}`);
  copyFileSync(from, join(client, "install"));
}

const CF_CSP = [
  "default-src 'self'",
  "script-src 'self' 'unsafe-inline'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data:",
  "font-src 'self'",
  connectSrc,
  "object-src 'none'",
  "frame-ancestors 'none'",
  "base-uri 'none'",
  "form-action 'self'",
].join("; ");

const securityHeaders = [
  `Content-Security-Policy: ${CF_CSP}`,
  "Strict-Transport-Security: max-age=31536000; includeSubDomains",
  "X-Content-Type-Options: nosniff",
  "Referrer-Policy: strict-origin-when-cross-origin",
  "Permissions-Policy: camera=(), microphone=(), geolocation=(), payment=(), usb=()",
];

writeFileSync(
  join(client, "_headers"),
  [
    "/*",
    ...securityHeaders.map((h) => `  ${h}`),
    "/install",
    "  Content-Type: text/plain; charset=utf-8",
    "  Cache-Control: public, max-age=300",
    "",
  ].join("\n"),
);

// 已删除页面的旧地址：301 到接替它的页面，中文与 /en 各一条。
const moved = JSON.parse(readFileSync(fileURLToPath(new URL("../app/lib/moved.json", import.meta.url)), "utf8"));
writeFileSync(
  join(client, "_redirects"),
  moved.flatMap(([from, to]) => [`${from} ${to} 301`, `/en${from} /en${to} 301`]).join("\n") + "\n",
);

const INLINE = /<script(?![^>]*\bsrc=)[^>]*>([\s\S]*?)<\/script>/g;
const sha = (s) => `'sha256-${createHash("sha256").update(s, "utf8").digest("base64")}'`;

const pages = [];
const walk = (dir) => {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) walk(path);
    else if (name.endsWith(".html")) pages.push(path);
  }
};
walk(client);

const urlFor = (file) => {
  const rel = relative(client, file).replace(/\\/g, "/");
  const noIndex = rel.replace(/index\.html$/, "").replace(/\.html$/, "");
  return `${origin}/${noIndex}`.replace(/\/+$/, "") + (noIndex === "" ? "/" : "");
};

const isErrorPage = (file) => file.endsWith("404.html") || file.includes("/404/") || file.includes("__spa-fallback");

let touched = 0;
for (const file of pages) {
  let html = readFileSync(file, "utf8");
  const hashes = new Set();
  for (const match of html.matchAll(INLINE)) hashes.add(sha(match[1] ?? ""));
  const csp = [
    "default-src 'self'",
    `script-src 'self' ${[...hashes].join(" ")}`.trim(),
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self' data:",
    "font-src 'self'",
    connectSrc,
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'self'",
  ].join("; ");
  const meta = `<meta http-equiv="Content-Security-Policy" content="${csp}">`;
  html = html.replace(/<head>/i, `<head>${meta}`);
  if (!isErrorPage(file)) {
    html = html.replace(/<\/head>/i, `<link rel="canonical" href="${urlFor(file)}"></head>`);
  }
  writeFileSync(file, html);
  touched += 1;
}

const system = fileURLToPath(new URL("../../packages/design-system", import.meta.url));
for (const license of ["LICENSE-jetbrains-mono.txt", "LICENSE-sora.txt"]) {
  copyFileSync(join(system, "fonts", license), join(client, "assets", license));
}

const urls = pages
  .filter((f) => !isErrorPage(f))
  .map(urlFor)
  .sort();
const sitemap = [
  '<?xml version="1.0" encoding="UTF-8"?>',
  '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">',
  ...urls.map((u) => `  <url><loc>${u}</loc></url>`),
  "</urlset>",
  "",
].join("\n");
writeFileSync(join(client, "sitemap.xml"), sitemap);
writeFileSync(join(client, "robots.txt"), `User-agent: *\nAllow: /\nSitemap: ${origin}/sitemap.xml\n`);

console.log(`postbuild: ${touched} pages got a per-page CSP, ${urls.length} URLs in sitemap.xml, ${moved.length * 2} redirects`);

// Pages 会把 _worker.js 当作可执行入口；只接受预渲染页面和本站实际使用的静态资源。
if (standalone) {
  const allowed = /^(?:_headers|_redirects|favicon\.(?:svg|ico)|apple-touch-icon\.png|icon-(?:192|512|maskable-512)\.png|manifest\.webmanifest|install|release\.css|robots\.txt|sitemap\.xml|__spa-fallback\.html|(?:en\/)?404\.html|(?:[a-z0-9-]+\/)*index\.html|assets\/LICENSE-(?:jetbrains-mono|sora)\.txt|assets\/(?:entry\.client|[\w-]+)-[\w-]+\.(?:css|js|woff2))$/;
  for (const entry of readdirSync(client, { recursive: true, withFileTypes: true })) {
    const path = relative(client, join(entry.parentPath, entry.name));
    if (entry.isDirectory() && /^(?:assets|en|docs|download|about|terms|privacy|404)(?:\/[a-z0-9-]+)*$/.test(path)) continue;
    if (!entry.isFile() || !allowed.test(path)) throw new Error(`Unexpected Pages artifact: ${path}`);
  }
  console.log(`Pages static upload directory: ${client}`);
}
