import { describe, expect, it } from "vitest";
import { downloadHref, formatBytes, manifestLinks, parseOffers, shortSha256, versionEndpoint } from "./releases";

const ORIGIN = "https://gleanit.causally.xyz";
const SHA = "a".repeat(64);

const offer = (overrides: Record<string, unknown> = {}) => ({
  version: "2.3.4",
  versionCode: 20304,
  minSupportedCode: 20304,
  date: "2026-12-21",
  notes: ["稳定版 2.3.4"],
  url: `${ORIGIN}/dl/gleanit-2.3.4-linux-x64.tar.gz`,
  fallbackUrl: "",
  releasePage: `${ORIGIN}/download`,
  size: 34657964,
  sha256: SHA,
  requestedChannel: "stable",
  channel: "stable",
  fallbackReason: null,
  ...overrides,
});

describe("versionEndpoint", () => {
  it("leaves stable as the default and adds the preview query", () => {
    expect(versionEndpoint(ORIGIN, "stable")).toBe(`${ORIGIN}/api/version`);
    expect(versionEndpoint(ORIGIN, "preview")).toBe(`${ORIGIN}/api/version?channel=preview`);
  });
});

describe("parseOffers", () => {
  it("keeps the fields the page shows and allows null platforms", () => {
    expect(parseOffers({ linuxx64: offer(), linuxarm64: null })).toEqual({
      linuxx64: {
        version: "2.3.4",
        date: "2026-12-21",
        size: 34657964,
        sha256: SHA,
        url: `${ORIGIN}/dl/gleanit-2.3.4-linux-x64.tar.gz`,
        channel: "stable",
        fallbackReason: null,
      },
      linuxarm64: null,
    });
  });

  it("accepts a preview substitute marked by fallbackReason", () => {
    const parsed = parseOffers({
      linuxx64: offer(),
      linuxarm64: offer({ version: "2.4.0-preview.1", channel: "preview", fallbackReason: "stable_package_unavailable" }),
    });
    expect(parsed.linuxarm64?.fallbackReason).toBe("stable_package_unavailable");
  });

  it("rejects responses with a missing platform or malformed fields", () => {
    expect(() => parseOffers({ linuxx64: offer() })).toThrow();
    expect(() => parseOffers([])).toThrow();
    expect(() => parseOffers(null)).toThrow();
    for (const bad of [
      { version: "v2.3.4" },
      { date: "" },
      { size: "34657964" },
      { size: 0 },
      { sha256: "abc" },
      { url: 7 },
      { channel: "nightly" },
      { fallbackReason: "other" },
    ])
      expect(() => parseOffers({ linuxx64: offer(bad), linuxarm64: null }), JSON.stringify(bad)).toThrow();
  });
});

describe("downloadHref", () => {
  it("accepts only /dl/ files of the site and links them on the current domain", () => {
    expect(downloadHref(`${ORIGIN}/dl/gleanit-2.3.4-linux-x64.tar.gz`, ORIGIN)).toBe(`${ORIGIN}/dl/gleanit-2.3.4-linux-x64.tar.gz`);
    expect(downloadHref("/dl/gleanit-2.3.4-linux-x64.tar.gz", ORIGIN)).toBe(`${ORIGIN}/dl/gleanit-2.3.4-linux-x64.tar.gz`);
    expect(downloadHref("https://gleanit.plutokeating.beer/dl/gleanit-2.3.4-linux-x64.tar.gz", ORIGIN)).toBe(`${ORIGIN}/dl/gleanit-2.3.4-linux-x64.tar.gz`);
    for (const url of [
      "https://evil.example/dl/gleanit-2.3.4-linux-x64.tar.gz",
      `${ORIGIN}.evil.example/dl/gleanit-2.3.4-linux-x64.tar.gz`,
      "//evil.example/dl/x.tar.gz",
      `${ORIGIN}/api/version`,
      `${ORIGIN}/dl/../install`,
      `${ORIGIN}/dl/a/b.tar.gz`,
      `${ORIGIN}/dl/x.tar.gz?y=1`,
      "javascript:alert(1)",
      "",
    ])
      expect(downloadHref(url, ORIGIN), url).toBeNull();
  });
});

describe("formatting", () => {
  it("formats sizes, manifest links and short digests", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1024)).toBe("1.0 KiB");
    expect(formatBytes(34657964)).toBe("33.1 MiB");
    expect(manifestLinks(ORIGIN, "2.3.4")).toEqual({
      sums: `${ORIGIN}/dl/gleanit-2.3.4.SHA256SUMS`,
      sig: `${ORIGIN}/dl/gleanit-2.3.4.SHA256SUMS.sig`,
    });
    expect(shortSha256(SHA)).toBe("aaaaaaaaaaaa…");
  });
});
