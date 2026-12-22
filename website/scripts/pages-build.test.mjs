import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import test from 'node:test';

const output = new URL('../pages-build/client/', import.meta.url);
const read = (name) => readFileSync(new URL(name, output), 'utf8');
const canonical = 'https://gleanit.plutokeating.beer';

test('the shipped styles contain only the explicit light palette and glyph override', () => {
  const css = readdirSync(new URL('assets/', output)).filter(f => f.endsWith('.css')).map(f => read(`assets/${f}`)).join('\n');
  assert.doesNotMatch(css, /morning|prefers-color-scheme/i);
  const rules = [...css.matchAll(/([^{}]*\[data-theme[^{}]*)\{([^{}]*)\}/g)];
  assert.ok(rules.length >= 2);
  for (const [, selector, declarations] of rules) {
    assert.match(selector.trim(), /^html\[data-theme=["']?light["']?\](?: \.site-theme-glyph)?$/);
    for (const declaration of declarations.split(';').filter(Boolean)) {
      // Lightning CSS emits these two inert sentinels for color-scheme:light.
      if (!selector.includes('glyph') && /^--lightningcss-(?:light:initial|dark: )$/.test(declaration)) continue;
      assert.match(declaration, selector.includes('glyph') ? /^d:/ : /^(?:color-scheme|--gleanit-(?:ink|void|line|glass|stage-glass|fill|surface|well|inline-code|hairline|border|ice|amber|focus|selection|scroll-thumb)[\w-]*):/);
    }
  }
});

test('footer destinations and highlights exist in the static output in both languages', () => {
  for (const prefix of ['', 'en/']) {
    const home = read(`${prefix}index.html`);
    assert.ok(home.includes('<section id="highlights"'));
    for (const slug of ['about', 'terms', 'privacy']) {
      const path = `${prefix}${slug}`;
      const html = read(`${path}/index.html`);
      assert.ok(html.includes(`<link rel="canonical" href="${canonical}/${path}">`));
      assert.ok(read('sitemap.xml').includes(`<loc>${canonical}/${path}</loc>`));
      assert.ok(home.split('<footer')[1].includes(`href="/${path}"`));
    }
  }
});

test('Pages serves the standalone release-kit chooser stylesheet', () => {
  const { stylesheet } = JSON.parse(readFileSync(new URL('../../release-kit.json', import.meta.url), 'utf8'));
  assert.equal(stylesheet, '/release.css');
  assert.match(read('release.css'), /\.release-page\s*\{/);
});

test('only the deploy script publishes, and it publishes the Pages build to gleanit-site', () => {
  const { scripts } = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'));
  for (const [name, command] of Object.entries(scripts)) {
    if (name !== 'deploy') assert.doesNotMatch(command, /\bwrangler\s+(?:pages\s+)?deploy\b/);
  }
  assert.equal(scripts.deploy, 'npm run build:pages && wrangler pages deploy pages-build/client --project-name gleanit-site --branch main');
});

test('Pages serves the tracked installer with plaintext headers and permanent redirects', () => {
  assert.equal(read('install'), readFileSync(new URL('../../scripts/install.sh', import.meta.url), 'utf8'));
  assert.match(read('_headers'), /^\/install\n  Content-Type: text\/plain; charset=utf-8$/m);
  assert.match(read('_redirects'), /^\/docs\/advanced\/linux \/docs\/start\/install 301$/m);
});

test('download pages retain the canonical origin and permit requests to the release mirror', () => {
  for (const path of ['download', 'en/download']) {
    const html = read(`${path}/index.html`);
    assert.ok(html.includes(`<link rel="canonical" href="${canonical}/${path}">`));
    assert.ok(html.includes(`connect-src 'self' ${canonical}`));
    assert.ok(html.includes(path.startsWith('en/') ? 'Stable (recommended)' : '稳定版（推荐）'));
    assert.ok(html.includes(path.startsWith('en/') ? 'Preview' : '预览版'));
  }
  assert.ok(read('_headers').includes(`connect-src 'self' ${canonical}`));
  const js = readdirSync(new URL('assets/', output)).filter(file => file.endsWith('.js')).map(file => read(`assets/${file}`)).join('\n');
  assert.doesNotMatch(js, /api\.github\.com|registry\.npmjs\.org|quetzal\.plutokeating\.beer\/api\/releases/);
});

const pages = readdirSync(output, { recursive: true }).filter(name => name.endsWith('.html'));
const system = new URL('../../packages/design-system/', import.meta.url);

test('every inline script is covered by its page CSP', () => {
  const sha = (body) => `'sha256-${createHash('sha256').update(body, 'utf8').digest('base64')}'`;
  for (const name of pages) {
    const html = read(name);
    const csp = html.match(/<meta http-equiv="Content-Security-Policy" content="([^"]*)">/)?.[1] ?? '';
    for (const [, body] of html.matchAll(/<script(?![^>]*\bsrc=)[^>]*>([\s\S]*?)<\/script>/g)) {
      assert.ok(csp.includes(sha(body ?? '')), `inline script on ${name} is outside the CSP`);
    }
  }
});

test('every page follows the design-system shell and names', () => {
  for (const name of pages.filter(n => !n.includes('__spa-fallback'))) {
    const html = read(name);
    assert.match(html, /<body[^>]*><div class="gleanit-grain" aria-hidden="true"><\/div><div class="gleanit-page/, name);
    assert.doesNotMatch(html, /gleanit-optical-horizon|gleanit-dusk/, name);
    assert.ok((html.match(/class="gleanit-btn-white/g) ?? []).length <= 1, `${name} has more than one white primary button`);
    assert.match(html, /<script src="\/assets\/optics-[\w-]+\.js" defer=""><\/script>/, name);
    assert.doesNotMatch(html, /glit chat/, name);
    const title = html.match(/<title>([^<]*)<\/title>/i)?.[1] ?? '';
    assert.ok(title.includes('GleanIt') && !title.includes('Quetzalcoatl'), `${name} title ${title}`);
    assert.equal(html.match(/<meta property="og:site_name" content="([^"]*)"/i)?.[1], 'GleanIt', name);
  }
});

test('optics script, fonts and favicon are the design system\'s own copies', () => {
  const assets = readdirSync(new URL('assets/', output));
  const bytes = (url) => readFileSync(url);
  const optics = assets.find(name => /^optics-[\w-]+\.js$/.test(name));
  assert.ok(optics && bytes(new URL(`assets/${optics}`, output)).equals(bytes(new URL('scripts/optics.js', system))));
  for (const font of readdirSync(new URL('fonts/', system)).filter(name => name.endsWith('.woff2'))) {
    const built = assets.find(name => name.startsWith(`${font.replace(/\.woff2$/, '')}-`) && name.endsWith('.woff2'));
    assert.ok(built && bytes(new URL(`assets/${built}`, output)).equals(bytes(new URL(`fonts/${font}`, system))), font);
  }
  const favicon = read('favicon.svg');
  assert.ok(favicon.includes('aria-label="GleanIt"') && !favicon.includes('Quetzalcoatl'));
  assert.ok(bytes(new URL('favicon.svg', output)).equals(bytes(new URL('../../design/brand/gleanit-rounded.svg', system))));
  const manifest = JSON.parse(read('manifest.webmanifest'));
  for (const icon of manifest.icons) assert.ok(bytes(new URL(icon.src.slice(1), output)).length > 0, icon.src);
  for (const name of ['favicon.ico', 'apple-touch-icon.png']) assert.ok(bytes(new URL(name, output)).length > 0, name);
});
