import { describe, expect, it } from "vitest";
import { makeApp } from "../src/app";
import { DEFAULTS, stunServers, type Env } from "../src/config";

describe("公共 STUN 清单", () => {
  it("默认清单以 Cloudflare 开头，并按配置顺序下发", () => {
    expect(stunServers(undefined)[0]).toBe("stun.cloudflare.com:3478");
    expect(stunServers(undefined)).toEqual(DEFAULTS.STUN_SERVERS.split(","));
    expect(stunServers(" B.example.test:19302 , 198.51.100.7:3478 ")).toEqual([
      "b.example.test:19302",
      "198.51.100.7:3478",
    ]);
    expect(stunServers("")).toEqual([]);
  });

  it("任何一项无效、重复或超过 8 个时整份清单作废", () => {
    for (const bad of [
      "stun.example.test",
      "stun.example.test:0",
      "stun.example.test:03478",
      "stun.example.test:65536",
      ":3478",
      "https://stun.example.test:3478",
      "user@stun.example.test:3478",
      "-stun.example.test:3478",
      "stun.example.test.:3478",
      "[2001:db8::1]:3478",
    ])
      expect(stunServers(`stun.cloudflare.com:3478,${bad}`)).toEqual([]);
    expect(stunServers("a.example.test:3478,A.example.test:3478")).toEqual([]);
    const many = Array.from({ length: 9 }, (_, i) => `s${i}.example.test:3478`).join(",");
    expect(stunServers(many)).toEqual([]);
  });

  it("接口不要求登录，不缓存，只返回服务器地址", async () => {
    const env = { APP_ENV: "development", STUN_SERVERS: "stun.example.test:3478" } as unknown as Env;
    const response = await makeApp(env).request("http://localhost/api/stun", {}, env);
    expect(response.status).toBe(200);
    expect(response.headers.get("Cache-Control")).toBe("no-store");
    expect(await response.json()).toEqual({ servers: ["stun.example.test:3478"] });
  });
});
