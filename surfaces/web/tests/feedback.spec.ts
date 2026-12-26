// 匿名反馈（合同第 7 节的用例）：请求全用替身接，测试不打真接口。
import { describe, expect, it } from "vitest";
import { FEEDBACK_URL, feedbackSection, platformOf } from "../src/ui/feedback.js";
import { press, settle, submit, type } from "./harness.js";

interface Sent {
  url: string;
  init: RequestInit;
  body: Record<string, unknown>;
}

function setup(replies: Array<Response | Error> = []): {
  root: HTMLElement;
  sent: Sent[];
  q<T extends HTMLElement = HTMLElement>(selector: string): T;
  send(): Promise<void>;
} {
  const sent: Sent[] = [];
  const fetcher = ((url: string, init: RequestInit) => {
    sent.push({ url, init, body: JSON.parse(String(init.body)) as Record<string, unknown> });
    const reply = replies.shift() ?? new Response('{"ok":true}', { status: 201 });
    return reply instanceof Error ? Promise.reject(reply) : Promise.resolve(reply);
  }) as unknown as typeof fetch;
  const quiet = { say: () => undefined, alert: () => undefined };
  const root = feedbackSection(quiet, { platform: "linux", app: () => "4.2.0", fetcher });
  document.body.append(root);
  const q = <T extends HTMLElement = HTMLElement>(selector: string): T => {
    const found = root.querySelector<T>(selector);
    if (!found) throw new Error(`找不到 ${selector}`);
    return found;
  };
  return {
    root,
    sent,
    q,
    async send() {
      submit(q<HTMLFormElement>('[data-role="feedback-form"]'));
      await settle();
    },
  };
}

const ALLOWED = ["v", "id", "product", "platform", "app", "feeling", "message", "contact"];

describe("说说用得怎么样", () => {
  it("只带表单上看得见的，加上 v 和随机 id；不带身份与会话头", async () => {
    const ui = setup();
    press(ui.q('[data-action="feedback-open"]'));
    press(ui.q('[data-choice="rough"]'));
    type(ui.q<HTMLTextAreaElement>('[data-role="feedback-message"]'), "  第一次打开不知道从哪开始。 ");
    await ui.send();
    expect(ui.sent).toHaveLength(1);
    const [request] = ui.sent;
    expect(request?.url).toBe(FEEDBACK_URL);
    expect(Object.keys(request?.body ?? {}).every((key) => ALLOWED.includes(key))).toBe(true);
    expect(request?.body).toMatchObject({
      v: 1,
      product: "gleanit",
      platform: "linux",
      app: "4.2.0",
      feeling: "rough",
      message: "第一次打开不知道从哪开始。",
    });
    expect(request?.body).not.toHaveProperty("contact");
    const headers = new Headers(request?.init.headers);
    for (const name of ["authorization", "cookie", "dpop", "x-client"]) expect(headers.has(name)).toBe(false);
    expect(request?.init.credentials).toBe("omit");
    expect(request?.init.referrerPolicy).toBe("no-referrer");
    expect(ui.q('[data-role="feedback-sent"]').textContent).toBe("收到了，谢谢。");
  });

  it("不点发送就没有请求；断网后再点还是同一个 id，字一直在", async () => {
    const ui = setup([new Error("offline"), new Response(null, { status: 503 }), new Response("{}", { status: 429 })]);
    press(ui.q('[data-action="feedback-open"]'));
    type(ui.q<HTMLTextAreaElement>('[data-role="feedback-message"]'), "想要手机版");
    press(ui.q('[data-choice="wish"]'));
    expect(ui.sent).toHaveLength(0);
    for (const said of ["没发出去，字还在。", "没发出去，字还在。", "现在有点挤，过会儿再发。"]) {
      await ui.send();
      expect(ui.q('[data-role="feedback-error"]').textContent).toBe(said);
      expect(ui.q<HTMLTextAreaElement>('[data-role="feedback-message"]').value).toBe("想要手机版");
    }
    await ui.send();
    expect(ui.sent).toHaveLength(4);
    expect(new Set(ui.sent.map((request) => request.body["id"])).size).toBe(1);
  });

  it("点掉平台与版本以后，请求里没有这两个键", async () => {
    const ui = setup();
    press(ui.q('[data-action="feedback-open"]'));
    press(ui.q('[data-drop="platform"]'));
    press(ui.q('[data-drop="app"]'));
    expect(ui.q('[data-role="feedback-extras"]').textContent).toBe("一起发：GleanIt");
    press(ui.q('[data-choice="good"]'));
    await ui.send();
    expect(ui.sent[0]?.body).not.toHaveProperty("platform");
    expect(ui.sent[0]?.body).not.toHaveProperty("app");
  });

  it("连写两份，两个 id 不同；什么都没写就不发", async () => {
    const ui = setup();
    for (let round = 0; round < 2; round += 1) {
      press(ui.q('[data-action="feedback-open"]'));
      press(ui.q('[data-choice="good"]'));
      await ui.send();
    }
    expect(ui.sent[0]?.body["id"]).not.toBe(ui.sent[1]?.body["id"]);
    press(ui.q('[data-action="feedback-open"]'));
    await ui.send();
    expect(ui.sent).toHaveLength(2);
  });

  it("系统只认三种，认不出就不带", () => {
    expect(platformOf("Mozilla/5.0 (X11; Linux x86_64)")).toBe("linux");
    expect(platformOf("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)")).toBe("macos");
    expect(platformOf("Mozilla/5.0 (Windows NT 10.0; Win64; x64)")).toBe("windows");
    expect(platformOf("something else")).toBeNull();
  });
});
