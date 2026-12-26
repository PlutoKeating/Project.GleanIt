// 归你的几处：每个工具的开关、「我们」里亲手写的一条、他的自述、不离开这台机器的词。
import { describe, expect, it } from "vitest";
import { FakeApi } from "./fake_api.js";
import { mount, press, settle, submit, type } from "./harness.js";

describe("看多少，你来拨", () => {
  it("状态写成一句话；拨一个就改一个，沿用的标记随之去掉", async () => {
    const ui = await mount({ hash: "#/hosts" });
    const panel = (): HTMLElement => ui.q('[data-host="claude-code"] [data-role="host-access"]');
    expect(panel().dataset["origin"]).toBe("carried_over");
    expect(panel().textContent).toContain("沿用以前的范围");
    press(ui.q('[data-host="claude-code"] [data-access="products"]'));
    await settle();
    expect(ui.api.callsTo("sea_host_access_set")).toEqual([
      { method: "sea_host_access_set", params: { host: "claude-code", category: "products", allowed: false } },
    ]);
    expect(panel().querySelector('[data-role="access-summary"]')?.textContent).toBe(
      "看得到：他是谁、关于你的、你们之间的、往事。看不到：SayIt 与 JellIt 来的。能记下新的。",
    );
    expect(panel().textContent).not.toContain("沿用以前的范围");
    expect(ui.said()).toContain("关上了");
  });

  it("「就这样」只确认，不改范围；没接上的工具不摆开关", async () => {
    const ui = await mount({ hash: "#/hosts" });
    press(ui.q('[data-action="access-keep"]'));
    await settle();
    expect(ui.api.callsTo("sea_host_access_set")[0]?.params).toEqual({ host: "claude-code", allowed: true });
    expect(ui.all('[data-role="access-carried"]')).toHaveLength(0);
    expect(ui.all('[data-host="opencode"] [data-role="host-access"]')).toHaveLength(0);
  });

  it("没有改成就写明原因，开关停在原处", async () => {
    const api = new FakeApi();
    const ui = await mount({ api, hash: "#/hosts" });
    api.failNext("sea_host_access_set", "STORAGE_ERROR", "写不进去。");
    press(ui.q('[data-host="claude-code"] [data-access="past"]'));
    await settle();
    expect(ui.q('[data-role="access-error"]').textContent).toBe("没有改成：写不进去。");
    expect(ui.q('[data-host="claude-code"] [data-access="past"]').getAttribute("aria-pressed")).toBe("true");
  });
});

describe("交回 SayIt 的", () => {
  it("逐条列出原文；没点同意时给出去 SayIt 的那一步；没有「它往这里写」的开关", async () => {
    const api = new FakeApi();
    api.data.hosts.hosts.push({
      host: "sayit",
      name: "SayIt",
      installed: true,
      version: null,
      connected: true,
      checks: [],
      access: { myself: true, about_you: true, us: false, past: false, products: false, write: false, origin: "default" },
      giving: {
        product: "sayit",
        allowed: true,
        paired: false,
        pairing_url: "https://sayit.example/app/now/gleanit#a.b",
        paused: false,
        last_given_ms: null,
        items: [
          { kind: "alias", text: "「薛哥」指的是陈雪", refused: false },
          { kind: "preference", text: "住在江边", refused: true },
        ],
        refused: 1,
      },
    });
    const ui = await mount({ api, hash: "#/hosts" });
    const sayit = ui.q('[data-host="sayit"]');
    expect(sayit.querySelector('[data-role="access-summary"]')?.textContent).toBe(
      "交回去：他是谁、关于你的。不交：你们之间的、往事。",
    );
    expect(sayit.querySelector('[data-access="write"]')).toBeNull();
    expect(sayit.querySelector('[data-role="giving-items"]')?.textContent).toBe("「薛哥」指的是陈雪");
    expect(sayit.querySelector("a")?.getAttribute("href")).toBe("https://sayit.example/app/now/gleanit#a.b");
    expect(sayit.querySelector('[data-role="host-unlisted"]')).toBeNull();
  });
});

describe("我们：亲手写一条", () => {
  it("写下以后就在列表里，选中着，来历写着是你写的", async () => {
    const ui = await mount({ hash: "#/us" });
    type(ui.q<HTMLTextAreaElement>('[data-role="us-writer-text"]'), "约好周五一起散步");
    submit(ui.q<HTMLFormElement>('[data-role="us-writer"]'));
    await settle();
    expect(ui.api.callsTo("sea_entry_add")[0]?.params).toEqual({ about: "us", text: "约好周五一起散步" });
    const row = ui.q('[data-section="moments"] .gleanit-row.is-current');
    expect(row.textContent).toContain("约好周五一起散步");
    expect(row.textContent).toContain("你在管理页写下的");
    expect(ui.q<HTMLTextAreaElement>('[data-role="us-writer-text"]').value).toBe("");
  });

  it("空着不写；没写成时字还在框里", async () => {
    const api = new FakeApi();
    const ui = await mount({ api, hash: "#/us" });
    submit(ui.q<HTMLFormElement>('[data-role="us-writer"]'));
    await settle();
    expect(api.callsTo("sea_entry_add")).toHaveLength(0);
    api.failNext("sea_entry_add", "STORAGE_ERROR", "写不进去。");
    type(ui.q<HTMLTextAreaElement>('[data-role="us-writer-text"]'), "一句话");
    submit(ui.q<HTMLFormElement>('[data-role="us-writer"]'));
    await settle();
    expect(ui.q('[data-role="us-writer-error"]').textContent).toBe("没有写成：写不进去。");
    expect(ui.q<HTMLTextAreaElement>('[data-role="us-writer-text"]').value).toBe("一句话");
  });
});

describe("他：自述能改，每条问得到来历", () => {
  it("改自述，旧文先放进框里；改完选中它，来历换成你", async () => {
    const ui = await mount({ hash: "#/self" });
    press(ui.q('[data-action="about-edit"]'));
    const box = ui.q<HTMLTextAreaElement>('[data-role="about-writer-text"]');
    expect(box.value).toBe("我说话直接，先说结论。");
    type(box, "我说话直接，也肯听人说。");
    submit(ui.q<HTMLFormElement>('[data-role="about-writer"]'));
    await settle();
    expect(ui.api.callsTo("sea_self_write")[0]?.params).toEqual({ about: "我说话直接，也肯听人说。" });
    expect(ui.q('[data-entry="soul"]').textContent).toBe("我说话直接，也肯听人说。");
    expect(ui.aside.textContent).toContain("你在管理页写下的");
  });

  it("核心价值的出处栏写着它从哪来", async () => {
    const ui = await mount({ hash: "#/self" });
    press(ui.q('[data-entry="cv-1"] .gleanit-pick'));
    expect(ui.aside.textContent).toContain("他回想你们的相处时写下的");
  });
});

describe("我：不离开这台机器的词", () => {
  it("能加能去", async () => {
    const ui = await mount({ hash: "#/user" });
    press(ui.q('[data-drop-term="栗子路"]'));
    await settle();
    expect(ui.all("[data-drop-term]")).toHaveLength(0);
    type(ui.q<HTMLTextAreaElement>('[data-role="private-writer-text"]'), "青鸟计划");
    submit(ui.q<HTMLFormElement>('[data-role="private-writer"]'));
    await settle();
    expect(ui.api.callsTo("sea_private_term_set").map((call) => call.params)).toEqual([
      { text: "栗子路", keep: false },
      { text: "青鸟计划", keep: true },
    ]);
    expect(ui.q("[data-drop-term]").dataset["dropTerm"]).toBe("青鸟计划");
  });
});
