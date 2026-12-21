// 从本目录的 SVG 源重出全部图标：官网 favicon 与网页清单图标、托盘 PNG/ICO/RGBA、
// Linux 桌面的 scalable SVG 与 freedesktop hicolor PNG。
// 用 surfaces/web 已装的 Playwright Chromium 渲染，不引入新依赖：
//   npm --prefix surfaces/web ci && node design/brand/build-icons.mjs
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "../..");
const { chromium } = createRequire(join(root, "surfaces/web/package.json"))("playwright");

const svg = (name) => readFileSync(join(here, name), "utf8");
const site = (name) => join(root, "website/public", name);
const tray = (name) => join(root, "crates/gleanit-tray/resources", name);
const hicolor = (size) => join(root, "surfaces/linux/resources/icons/hicolor", `${size}x${size}`, "apps");
const HICOLOR_SIZES = [16, 32, 48, 64, 128, 256, 512];

const browser = await chromium.launch();
const page = await browser.newPage();

/** 把 SVG 按 size×size 渲染，返回 PNG 字节与 RGBA 像素。 */
async function render(name, size) {
  const sized = svg(name).replace(/<svg\b([^>]*)>/u, (_, attrs) =>
    `<svg${attrs.replace(/\s(?:width|height)="[^"]*"/gu, "")} width="${size}" height="${size}">`,
  );
  await page.setViewportSize({ width: size, height: size });
  await page.setContent(`<html><body style="margin:0;background:transparent">${sized}</body></html>`);
  const png = await page.locator("svg").first().screenshot({ omitBackground: true });
  const rgba = await page.evaluate(async ({ data, size }) => {
    const image = await createImageBitmap(new Blob([new Uint8Array(data)], { type: "image/png" }));
    const canvas = new OffscreenCanvas(size, size);
    const context = canvas.getContext("2d");
    context.drawImage(image, 0, 0);
    return Array.from(context.getImageData(0, 0, size, size).data);
  }, { data: Array.from(png), size });
  return { png, rgba: Buffer.from(rgba) };
}

/** PNG 负载的 ICO：每一档直接存 PNG，体积小，Windows Vista 起都认。 */
function ico(entries) {
  const header = Buffer.alloc(6 + 16 * entries.length);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(entries.length, 4);
  let offset = header.length;
  entries.forEach(({ size, png }, index) => {
    const at = 6 + 16 * index;
    header.writeUInt8(size % 256, at);
    header.writeUInt8(size % 256, at + 1);
    header.writeUInt16LE(1, at + 4);
    header.writeUInt16LE(32, at + 6);
    header.writeUInt32LE(png.length, at + 8);
    header.writeUInt32LE(offset, at + 12);
    offset += png.length;
  });
  return Buffer.concat([header, ...entries.map((entry) => entry.png)]);
}

const app = {};
for (const size of [16, 20, 24, 32, 40, 48, 64, 128, 192, 256, 512]) {
  app[size] = await render("gleanit-rounded.svg", size);
}

writeFileSync(site("favicon.ico"), ico([16, 32, 48].map((size) => ({ size, png: app[size].png }))));
writeFileSync(site("icon-192.png"), app[192].png);
writeFileSync(site("icon-512.png"), app[512].png);
// apple-touch-icon 用满版：iOS 自己切圆角，透明角会被填成黑色。maskable 用扩展画布版，主体落在安全区内。
writeFileSync(site("apple-touch-icon.png"), (await render("gleanit-square.svg", 180)).png);
writeFileSync(site("icon-maskable-512.png"), (await render("gleanit-adaptive.svg", 512)).png);
copyFileSync(join(here, "gleanit-rounded.svg"), site("favicon.svg"));
copyFileSync(join(here, "gleanit-rounded.svg"), join(root, "surfaces/linux/resources/org.gleanit.Desktop.svg"));

writeFileSync(tray("gleanit-32.png"), app[32].png);
writeFileSync(tray("gleanit-64.png"), app[64].png);
writeFileSync(tray("gleanit-64.rgba"), app[64].rgba);
writeFileSync(
  tray("gleanit.ico"),
  ico([16, 20, 24, 32, 40, 48, 64, 256].map((size) => ({ size, png: app[size].png }))),
);

// freedesktop hicolor：安装器把这些 PNG 与 scalable 的 org.gleanit.Desktop.svg 放进 ~/.local/share/icons/hicolor。
for (const size of HICOLOR_SIZES) {
  mkdirSync(hicolor(size), { recursive: true });
  writeFileSync(join(hicolor(size), "org.gleanit.Desktop.png"), app[size].png);
}

await browser.close();
console.log("brand icons written");
