import { describe, expect, it } from "vitest";
import {
  capReleases,
  compareVersions,
  isBrandRelease,
  isInstallableRelease,
  isPrerelease,
  pickLatest,
  sortReleases,
  type Release,
} from "./releases";

const asset = (name: string) => ({ name, size: 1, browser_download_url: `https://example.test/${name}` });

function release(tag: string, names: string[], prerelease = false): Release {
  return { tag_name: tag, draft: false, prerelease, assets: names.map(asset) };
}

/** 本产品的已签名发布：gleanit-* 资产 + 签名清单。 */
function signed(tag: string, prerelease = false): Release {
  const version = tag.replace(/^v/, "");
  return release(
    tag,
    [`gleanit-${version}-linux-x64.tar.gz`, "SHA256SUMS", "SHA256SUMS.sig"],
    prerelease,
  );
}

/** 非本产品发布：其他品牌资产带有签名清单。 */
function foreignRelease(tag = "v1.11.0"): Release {
  return release(tag, ["other-1.11.0-linux-x64.tar.gz", "SHA256SUMS", "SHA256SUMS.sig"]);
}

describe("release selection", () => {
  it("never resolves another product even when it is the only signed release", () => {
    const qualified = [foreignRelease()].filter(isInstallableRelease);
    expect(qualified).toHaveLength(0);
    expect(pickLatest(qualified)).toBeUndefined();
  });

  it("excludes a release with gleanit-* assets but no signature", () => {
    const unsigned = release("v2.0.0", ["gleanit-2.0.0-linux-x64.tar.gz"]);
    expect(isBrandRelease(unsigned)).toBe(true);
    expect(isInstallableRelease(unsigned)).toBe(false);

    const mixed = [unsigned, foreignRelease()].filter(isInstallableRelease);
    expect(mixed).toHaveLength(0);
  });

  it("falls back to the newest qualifying prerelease when no stable release exists", () => {
    const latest = pickLatest([foreignRelease(), signed("v2.0.0-alpha.1", true)].filter(isInstallableRelease));

    expect(latest?.tag_name).toBe("v2.0.0-alpha.1");
    expect(isPrerelease(latest as Release)).toBe(true);
  });

  it("prefers the newest stable release over a newer prerelease", () => {
    const stable = signed("v2.0.0");
    const beta = signed("v3.0.0-beta.1", true);
    expect(pickLatest([beta, stable])?.tag_name).toBe("v2.0.0");
  });

  it("picks the newest stable when several qualify", () => {
    expect(pickLatest([signed("v2.0.0"), signed("v2.0.1")])?.tag_name).toBe("v2.0.1");
  });

  it("treats the GitHub prerelease flag as authoritative", () => {
    const flagged = signed("v2.0.0", true);
    expect(isPrerelease(flagged)).toBe(true);
    expect(pickLatest([flagged])?.tag_name).toBe("v2.0.0");
  });

  it("also detects a prerelease from the tag suffix", () => {
    expect(isPrerelease(signed("v2.0.0-rc.1"))).toBe(true);
    expect(isPrerelease(signed("v2.0.0"))).toBe(false);
  });

  it("orders mixed releases newest first, stable before its own prerelease", () => {
    const order = sortReleases([
      signed("v2.0.0"),
      signed("v2.0.0-alpha.2", true),
      signed("v2.0.1"),
    ]).map((r) => String(r.tag_name));
    expect(order).toEqual(["v2.0.1", "v2.0.0", "v2.0.0-alpha.2"]);
  });

  it("orders multi-digit prerelease identifiers numerically", () => {
    const releases = [
      signed("v2.0.0-alpha.9", true),
      signed("v2.0.0-alpha.10", true),
      signed("v2.0.0-alpha.13", true),
      signed("v2.0.0-alpha.14", true),
    ];
    expect(sortReleases(releases).map((r) => String(r.tag_name))).toEqual([
      "v2.0.0-alpha.14",
      "v2.0.0-alpha.13",
      "v2.0.0-alpha.10",
      "v2.0.0-alpha.9",
    ]);
    expect(pickLatest(releases)?.tag_name).toBe("v2.0.0-alpha.14");
  });

  it("compares prerelease identifiers using SemVer rules", () => {
    expect(compareVersions("v2.0.0-alpha.2", "v2.0.0-alpha.10")).toBeLessThan(0);
    expect(compareVersions("v2.0.0-beta.11", "v2.0.0-rc.1")).toBeLessThan(0);
    expect(compareVersions("v2.0.0-alpha.1", "v2.0.0-alpha.1.1")).toBeLessThan(0);
    expect(compareVersions("v2.0.0", "v2.0.0-rc.1")).toBeGreaterThan(0);
  });

  it("does not cap when the npm package is missing", () => {
    expect(capReleases([signed("v2.0.0")], undefined)).toHaveLength(1);
  });
});
