import { reactRouter } from "@react-router/dev/vite";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";

const designSystem = fileURLToPath(new URL("../packages/design-system", import.meta.url));
const brand = fileURLToPath(new URL("../design/brand", import.meta.url));

// 纯静态站：所有页面在构建时预渲染；Worker 只接管 /dl/*、/api/*、/install*。
// 视觉语言只有一份：packages/design-system。样式、字体与光学脚本都在构建时从那里取，官网不另存副本。
export default defineConfig({
  plugins: [reactRouter()],
  // The shared daylight sheets also redesign the showcase. Import only their
  // palette into this product; leave every shared stylesheet on disk untouched.
  css: { postcss: { plugins: [{
    postcssPlugin: 'gleanit-site-palette',
    Once(root) {
      root.walkRules(rule => {
        if (!rule.selector.includes('[data-theme="morning"]')) return;
        if (rule.selector !== 'html[data-theme="morning"]') { rule.remove(); return; }
        rule.selector = 'html[data-theme="light"]';
        rule.walkDecls(decl => {
          if (decl.prop === '--gleanit-stage-glass') {
            decl.value = 'linear-gradient(180deg, var(--gleanit-glass-control) 0%, var(--gleanit-surface) 65%, transparent 100%)';
          } else if (!/^(?:color-scheme|--gleanit-(?:ink|void|line|glass|fill|surface|well|inline-code|hairline|border|ice|amber|focus|selection)(?:-[\w-]+)?)$/.test(decl.prop)) {
            decl.remove();
          }
        });
      });
    },
  }] } },
  resolve: {
    alias: {
      "~": fileURLToPath(new URL("./app", import.meta.url)),
      "@shared": fileURLToPath(new URL("./shared", import.meta.url)),
      "@design": designSystem,
      "@brand": brand,
    },
  },
  server: { fs: { allow: [fileURLToPath(new URL(".", import.meta.url)), designSystem, brand] } },
  build: { target: "es2022" },
});
