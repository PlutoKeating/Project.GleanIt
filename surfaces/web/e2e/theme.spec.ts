import { expect, test } from "@playwright/test";

test.use({ colorScheme: "light", reducedMotion: "reduce", viewport: { width: 320, height: 720 } });

const THEME_KEY = "gleanit.loopback-governance.theme";
const LEGACY_THEME_KEY = "gleanit.theme";
const SUN_PATH = "M16 12a4 4 0 1 1-8 0 4 4 0 1 1 8 0ZM12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5";
const MOON_PATH = "M20.5 14.3A9 9 0 0 1 9.7 3.5a9 9 0 1 0 10.8 10.8Z";

test("设备深链离线用本地字体；日月按钮原页切换深浅色并跨刷新保留", async ({ page, baseURL }, info) => {
  const foreign: string[] = [];
  const origin = new URL(baseURL!).origin;
  await page.route(/^https?:/, route => {
    if (new URL(route.request().url()).origin === origin) return route.continue();
    foreign.push(route.request().url());
    return route.abort();
  });
  await page.goto("/#/devices");
  const theme = page.getByRole("button", { name: "晨光主题" });
  const glyph = theme.locator('[data-role="theme-glyph"]');
  const body = page.locator("body");
  await expect(page.getByRole("heading", { level: 2, name: "这台设备", exact: true })).toBeVisible();
  await expect(theme).toHaveAttribute("aria-pressed", "false");
  await expect(glyph).toHaveAttribute("d", SUN_PATH);
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await expect(body).toHaveCSS("background-color", "rgb(22, 24, 39)");
  expect(await page.evaluate(async () => (await document.fonts.load('400 16px "Sora"', 'GleanIt')).length)).toBeGreaterThan(0);
  await info.attach("devices-dark", { body: await page.screenshot(), contentType: "image/png" });
  await theme.click();
  await expect(theme).toHaveAttribute("aria-pressed", "true");
  await expect(glyph).toHaveAttribute("d", MOON_PATH);
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
  expect(await page.evaluate(key => localStorage.getItem(key), THEME_KEY)).toBe("morning");
  await expect(body).toHaveCSS("background-color", "rgb(246, 245, 241)");
  await expect(body).toHaveCSS("color", "rgb(27, 26, 23)");
  await page.emulateMedia({ colorScheme: "dark" });
  await page.reload();
  await expect(theme).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
  await expect(body).toHaveCSS("background-color", "rgb(246, 245, 241)");
  await expect(body).toHaveCSS("color", "rgb(27, 26, 23)");
  await expect(page.getByRole("heading", { level: 2, name: "这台设备", exact: true })).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(320);
  await info.attach("devices-light", { body: await page.screenshot(), contentType: "image/png" });
  await theme.click();
  await expect(theme).toHaveAttribute("aria-pressed", "false");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await page.reload();
  await expect(theme).toHaveAttribute("aria-pressed", "false");
  await expect(body).toHaveCSS("background-color", "rgb(22, 24, 39)");
  expect(foreign).toEqual([]);
});

test("未知外观回深色，禁用持久化仍可手动切换", async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem("gleanit.theme", "unknown");
    Storage.prototype.setItem = () => { throw new DOMException("blocked", "SecurityError"); };
  });
  await page.goto("/#/devices");
  const theme = page.getByRole("button", { name: "晨光主题" });
  await expect(theme).toHaveAttribute("aria-pressed", "false");
  await theme.click();
  await expect(theme).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator("body")).toHaveCSS("background-color", "rgb(246, 245, 241)");
  await theme.click();
  await expect(theme).toHaveAttribute("aria-pressed", "false");
  await expect(page.locator("body")).toHaveCSS("background-color", "rgb(22, 24, 39)");
});

test("旧 light 偏好首次读取即迁移到管理页自己的 morning 命名空间", async ({ page }) => {
  await page.addInitScript(({ legacyKey }) => localStorage.setItem(legacyKey, "light"), {
    legacyKey: LEGACY_THEME_KEY,
  });
  await page.goto("/#/devices");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
  await expect(page.getByRole("button", { name: "晨光主题" })).toHaveAttribute("aria-pressed", "true");
  expect(
    await page.evaluate(
      ({ key, legacyKey }) => ({ current: localStorage.getItem(key), legacy: localStorage.getItem(legacyKey) }),
      { key: THEME_KEY, legacyKey: LEGACY_THEME_KEY },
    ),
  ).toEqual({ current: "morning", legacy: null });
});

test("网站与回环管理页的浏览器来源不共享显式选择", async ({ page, baseURL }) => {
  await page.goto("/#/devices");
  await page.getByRole("button", { name: "晨光主题" }).click();
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");

  const alternateOrigin = new URL(baseURL!);
  alternateOrigin.hostname = alternateOrigin.hostname === "127.0.0.1" ? "localhost" : "127.0.0.1";
  await page.goto(new URL("/#/devices", alternateOrigin).href);
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  expect(await page.evaluate(key => localStorage.getItem(key), THEME_KEY)).toBeNull();

  await page.goto("/#/devices");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
  expect(await page.evaluate(key => localStorage.getItem(key), THEME_KEY)).toBe("morning");
});

test("深浅主题之间只改变颜色、阴影与日月 glyph", async ({ page }) => {
  await page.goto("/#/devices");
  await page.evaluate(() => document.fonts.ready);
  await expect(page.locator(".gleanit-optical-horizon")).toHaveCount(0);
  const ground = () => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  expect(await ground()).toBe("rgb(22, 24, 39)");
  const inspect = () =>
    page.evaluate(() =>
      Array.from(document.querySelectorAll<HTMLElement>("html, body, body *")).map((element, index) => {
        const style = getComputedStyle(element);
        const stable: Record<string, string> = {};
        for (const property of style) {
          if (
            property.startsWith("--") ||
            /color|shadow|fill|stroke|filter/u.test(property) ||
            (property === "d" && element.matches('[data-role="theme-glyph"]'))
          ) {
            continue;
          }
          stable[property] = style.getPropertyValue(property).replace(/\b(?:rgba?|color)\([^)]*\)/gu, "<color>");
        }
        const { x, y, width, height } = element.getBoundingClientRect();
        return {
          node: `${index}:${element.localName}.${element.className}`,
          box: element.matches('[data-role="theme-glyph"]') ? "glyph" : { x, y, width, height },
          stable,
        };
      }),
    );

  const dark = await inspect();
  await page.getByRole("button", { name: "晨光主题" }).click();
  expect(await inspect()).toEqual(dark);
  expect(await ground()).toBe("rgb(246, 245, 241)");
  expect(await page.evaluate(() => getComputedStyle(document.body).backgroundImage)).toBe("none");
});

test("辅助管理页只经回环 sea 接口读取且没有对话输入", async ({ page, baseURL }) => {
  const origin = new URL(baseURL!).origin;
  await page.addInitScript(() => {
    const attempts: Array<{ transport: string; url: string }> = [];
    Object.defineProperty(window, "__gleanitNetworkAttempts", { value: attempts });
    const record = (transport: string, value: string | URL): void => {
      attempts.push({ transport, url: new URL(String(value), location.href).href });
    };
    const nativeFetch = window.fetch;
    window.fetch = ((input: RequestInfo | URL, init?: RequestInit) => {
      record("fetch", input instanceof Request ? input.url : input);
      return nativeFetch(input, init);
    }) as typeof window.fetch;
    const nativeOpen = XMLHttpRequest.prototype.open;
    const instrumentedOpen = function (this: XMLHttpRequest, ...args: unknown[]): void {
      record("xhr", String(args[1]));
      Reflect.apply(nativeOpen, this, args);
    };
    XMLHttpRequest.prototype.open = instrumentedOpen as typeof nativeOpen;
    const nativeBeacon = navigator.sendBeacon.bind(navigator);
    navigator.sendBeacon = (url, data) => {
      record("beacon", url);
      return nativeBeacon(url, data);
    };
    const NativeWebSocket = window.WebSocket;
    window.WebSocket = new Proxy(NativeWebSocket, {
      construct(target, args) {
        record("websocket", String(args[0]));
        return Reflect.construct(target, args);
      },
    });
  });
  const seaReads = new Set([
    "sea_overview",
    "sea_self",
    "sea_user",
    "sea_us",
    "sea_memories",
    "sea_memory",
    "sea_baseline",
    "sea_hosts",
    "sea_devices",
    "sea_audit",
    "sea_private_terms",
    "sea_products",
    "sea_sent",
    "sea_standing",
  ]);
  const violations: string[] = [];
  page.on("request", request => {
    const url = new URL(request.url());
    if (url.protocol === "data:") return;
    const staticResource =
      request.method() === "GET" &&
      (url.pathname === "/" ||
        /^\/assets\/(?:app|theme|optics)\.js$/u.test(url.pathname) ||
        url.pathname === "/assets/styles.css" ||
        url.pathname === "/assets/favicon.svg" ||
        /^\/assets\/fonts\/(?:[a-z0-9-]+\.woff2|LICENSE-[a-z0-9-]+\.txt)$/u.test(url.pathname));
    if (url.origin === origin && staticResource) return;
    if (url.origin === origin && url.pathname === "/auth/local" && request.method() === "POST") return;
    if (url.origin === origin && url.pathname === "/rpc" && request.method() === "POST") {
      const body = request.postDataJSON() as { method?: unknown; params?: unknown };
      const keys = Object.keys(body).sort();
      if (
        typeof body.method === "string" &&
        seaReads.has(body.method) &&
        keys.every(key => key === "method" || key === "params")
      ) {
        return;
      }
    }
    violations.push(`request:${request.method()}:${request.url()}`);
  });
  page.on("websocket", socket => violations.push(`websocket:${socket.url()}`));

  await page.goto("/#/devices");
  for (const view of ["self", "user", "us", "memories", "baseline", "hosts", "devices", "audit"]) {
    await page.evaluate(hash => {
      location.hash = hash;
    }, `#/${view}`);
    await expect(page.locator(`#app[data-view="${view}"]`)).toBeVisible();
  }

  expect(violations).toEqual([]);
  const initialAttempts = await page.evaluate(
    () =>
      (window as unknown as Window & { __gleanitNetworkAttempts: Array<{ transport: string; url: string }> })
        .__gleanitNetworkAttempts,
  );
  expect(initialAttempts.length).toBeGreaterThan(8);
  expect(
    initialAttempts.every(
      attempt =>
        attempt.transport === "fetch" &&
        new URL(attempt.url).origin === origin &&
        ["/auth/local", "/rpc"].includes(new URL(attempt.url).pathname),
    ),
  ).toBe(true);
  await expect(page.getByRole("textbox", { name: /聊天|消息|发给|对话/u })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "晨光主题" })).toHaveAttribute("aria-pressed", /^(?:true|false)$/u);

  await page.route("**/__network-probe/**", route => route.abort());
  await page.evaluate(probeOrigin => {
    void fetch(`${probeOrigin}/__network-probe/fetch`).catch(() => undefined);
    void fetch("https://example.invalid/__network-probe/cross-origin").catch(() => undefined);
    const xhr = new XMLHttpRequest();
    xhr.open("GET", `${probeOrigin}/__network-probe/xhr`);
    xhr.send();
    navigator.sendBeacon(`${probeOrigin}/__network-probe/beacon`, "synthetic");
    const wsOrigin = probeOrigin.replace(/^http/u, "ws");
    const socket = new WebSocket(`${wsOrigin}/__network-probe/websocket`);
    socket.addEventListener("error", () => undefined, { once: true });
  }, origin);
  await expect
    .poll(() => violations.map(entry => entry.replace(origin, "<origin>")).sort())
    .toEqual([
      "request:GET:<origin>/__network-probe/fetch",
      "request:GET:<origin>/__network-probe/xhr",
      "request:POST:<origin>/__network-probe/beacon",
      "websocket:ws://127.0.0.1:43117/__network-probe/websocket",
    ]);
  const probes = await page.evaluate(
    () =>
      (window as unknown as Window & { __gleanitNetworkAttempts: Array<{ transport: string; url: string }> })
        .__gleanitNetworkAttempts.filter(attempt => attempt.url.includes("/__network-probe/"))
        .map(attempt => `${attempt.transport}:${attempt.url}`)
        .sort(),
  );
  expect(probes).toEqual([
    `beacon:${origin}/__network-probe/beacon`,
    `fetch:${origin}/__network-probe/fetch`,
    "fetch:https://example.invalid/__network-probe/cross-origin",
    `websocket:${origin.replace(/^http/u, "ws")}/__network-probe/websocket`,
    `xhr:${origin}/__network-probe/xhr`,
  ]);
});
