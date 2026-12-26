// 匿名反馈：说说用得怎么样。
// 只在点「发送」时发一个请求，请求里除了 v 和随机 id，全都写在这张表单上。
// 失败时字留在框里，由用户自己再点；不自动重试，不排队。
import { cls, h, redraw, uniqueId } from "./dom.js";

export const FEEDBACK_URL = "https://id.causally.xyz/v1/experience";

export type Feeling = "good" | "rough" | "wish";

export interface FeedbackOptions {
  platform?: string | null;
  /** 正在运行的版本，打开表单时才问。 */
  app?: () => string | null;
  fetcher?: typeof fetch;
}

const FEELINGS: readonly { key: Feeling; label: string }[] = [
  { key: "good", label: "顺手" },
  { key: "rough", label: "别扭" },
  { key: "wish", label: "想要" },
];

const PLATFORM_NAME: Record<string, string> = { linux: "Linux", macos: "macOS", windows: "Windows" };
const MAX_MESSAGE = 2000;

export interface FeedbackHost {
  say(message: string): void;
  alert(message: string): void;
}

export function feedbackSection(host: FeedbackHost, options: FeedbackOptions): HTMLElement {
  const container = h("section", { class: "gleanit-view-section", "data-section": "feedback" });
  const fetcher = options.fetcher ?? ((...args: Parameters<typeof fetch>) => fetch(...args));
  let open = false;
  let sent = false;
  let busy = false;
  let failure: string | null = null;
  let id = "";
  let feeling: Feeling | null = null;
  let message = "";
  let contact = "";
  let platform = options.platform ?? null;
  let app: string | null = null;

  const fresh = (): void => {
    id = crypto.randomUUID();
    feeling = null;
    message = "";
    contact = "";
    failure = null;
    platform = options.platform ?? null;
    app = options.app?.() ?? null;
  };

  const fail = (text: string): void => {
    failure = text;
    host.alert(text);
  };

  const send = async (): Promise<void> => {
    if (busy) return;
    const text = message.trim();
    if (feeling === null && text === "") {
      fail("选一个，或者写几个字。");
      draw();
      return;
    }
    if (Array.from(text).length > MAX_MESSAGE) {
      fail(`最多 ${MAX_MESSAGE} 个字。`);
      draw();
      return;
    }
    busy = true;
    failure = null;
    const body = {
      v: 1,
      id,
      product: "gleanit",
      ...(platform === null ? {} : { platform }),
      ...(app === null ? {} : { app }),
      ...(feeling === null ? {} : { feeling }),
      ...(text === "" ? {} : { message: text }),
      ...(contact.trim() === "" ? {} : { contact: contact.trim() }),
    };
    try {
      const response = await fetcher(FEEDBACK_URL, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
        credentials: "omit",
        referrerPolicy: "no-referrer",
      });
      if (response.status === 201) {
        sent = true;
        open = false;
        host.say("收到了，谢谢。");
      } else if (response.status === 429) {
        fail("现在有点挤，过会儿再发。");
      } else if (response.status >= 400 && response.status < 500) {
        const answer = (await response.json().catch(() => null)) as { message?: unknown } | null;
        fail(typeof answer?.message === "string" ? answer.message : "没发出去，字还在。");
      } else {
        fail("没发出去，字还在。");
      }
    } catch {
      fail("没发出去，字还在。");
    } finally {
      busy = false;
    }
    draw();
  };

  const entry = (): Node[] => [
    ...(sent ? [h("p", { class: "gleanit-meta", "data-role": "feedback-sent" }, "收到了，谢谢。")] : []),
    h(
      "button",
      {
        type: "button",
        class: "gleanit-btn-text",
        "data-action": "feedback-open",
        onclick: () => {
          fresh();
          sent = false;
          open = true;
          draw();
          container.querySelector<HTMLElement>('[role="radio"]')?.focus();
        },
      },
      "说说用得怎么样",
    ),
  ];

  /** 一起发的平台与版本：各是一个可以点掉的词，去掉就不进请求。 */
  const extras = (): HTMLElement => {
    const drop = (key: string, text: string, off: () => void): HTMLElement =>
      h(
        "button",
        {
          type: "button",
          class: "gleanit-btn-text",
          "aria-label": `${text}，点一下就不发它`,
          "data-drop": key,
          onclick: () => {
            off();
            draw();
          },
        },
        text,
      );
    return h(
      "p",
      { class: "gleanit-sentence", "data-role": "feedback-extras" },
      "一起发：GleanIt",
      platform === null
        ? null
        : drop("platform", PLATFORM_NAME[platform] ?? platform, () => {
            platform = null;
          }),
      app === null
        ? null
        : drop("app", app, () => {
            app = null;
          }),
    );
  };

  const form = (): Node[] => {
    const fieldId = uniqueId("feedback-message");
    const contactId = uniqueId("feedback-contact");
    const headingId = uniqueId("feedback-heading");
    const textarea = h(
      "textarea",
      {
        id: fieldId,
        rows: 4,
        placeholder: "想到什么写什么",
        "aria-label": "想到什么写什么",
        "data-role": "feedback-message",
        "data-focus-key": "feedback-message",
        oninput: () => {
          message = textarea.value;
        },
      },
      message,
    );
    const email = h("input", {
      id: contactId,
      type: "text",
      inputmode: "email",
      autocomplete: "off",
      maxlength: 200,
      value: contact,
      "data-role": "feedback-contact",
      "data-focus-key": "feedback-contact",
      oninput: () => {
        contact = email.value;
      },
    });
    const built = h(
      "form",
      { class: "gleanit-clause-form", novalidate: true, "data-role": "feedback-form", "aria-labelledby": headingId },
      h("h2", { class: "gleanit-view-section-title is-minor", id: headingId }, "说说用得怎么样"),
      h(
        "div",
        { class: "gleanit-segmented", role: "radiogroup", "aria-labelledby": headingId },
        ...FEELINGS.map((option) =>
          h(
            "button",
            {
              type: "button",
              role: "radio",
              class: cls("gleanit-segment", option.key === feeling && "is-active"),
              "aria-checked": option.key === feeling,
              "data-choice": option.key,
              "data-focus-key": `feedback:${option.key}`,
              onclick: () => {
                feeling = option.key;
                draw();
              },
            },
            option.label,
          ),
        ),
      ),
      h("div", { class: "gleanit-input is-multiline" }, textarea),
      h(
        "div",
        { class: "gleanit-field" },
        h("label", { class: "gleanit-field-label", for: contactId }, "邮箱（想收到回复才填，填了就不是匿名）"),
        h("div", { class: "gleanit-input" }, email),
      ),
      extras(),
      h("p", { class: "gleanit-field-hint" }, "只发上面这些。不带账号，我们不保存你的 IP。"),
      failure === null
        ? null
        : h("p", { class: "gleanit-field-hint is-amber", "data-role": "feedback-error" }, failure),
      h(
        "div",
        { class: "gleanit-actions" },
        h(
          "button",
          { type: "submit", class: "gleanit-btn-outline is-compact", "data-focus-key": "feedback-send" },
          "发送",
        ),
        h(
          "button",
          {
            type: "button",
            class: "gleanit-btn-text",
            "data-action": "feedback-close",
            onclick: () => {
              open = false;
              draw();
            },
          },
          "取消",
        ),
      ),
    );
    built.addEventListener("submit", (event) => {
      event.preventDefault();
      void send();
    });
    return [built];
  };

  function draw(): void {
    redraw(container, open ? form() : entry());
  }

  draw();
  return container;
}

/** 这台机器的系统；认不出就不带这一项。 */
export function platformOf(userAgent: string): string | null {
  if (/Windows/u.test(userAgent)) return "windows";
  if (/Mac OS X|Macintosh/u.test(userAgent)) return "macos";
  if (/Linux/u.test(userAgent)) return "linux";
  return null;
}
