// 工具：每个工具先是六个开关（它看得到哪几类、能不能记），再是四格检查——送核心、送往事、收新事、压缩后不丢。
// 状态都写成字：通的说一句现状，不通的说下一步怎么做。
import type { AccessCategory, Giving, HostCheck, HostCheckKey, HostView, HostsView as HostsPayload, ProductAct, ProductRow, ProductsView, StandingView } from "../api/types.js";
import { viewInfo } from "../shell/routes.js";
import { byData, cls, h, redraw, uniqueId, type Child } from "../ui/dom.js";
import { command, stateWord } from "../ui/marks.js";
import { formatDateTime } from "../ui/format.js";
import { commandBlock, describeError, situation } from "../ui/situation.js";
import { BaseView, type ViewContext } from "./base.js";
import { standingBlock, type RatingDraft } from "./standing.js";

interface CheckInfo {
  key: HostCheckKey;
  label: string;
  /** 这一项查的是什么。 */
  meaning: string;
}

/** 四项的顺序固定：先送进去，再收回来，最后看压缩之后还在不在。 */
export const HOST_CHECKS: readonly CheckInfo[] = [
  { key: "core", label: "送核心", meaning: "每次模型调用之前，把他的核心和你的底线送进去。" },
  { key: "recall", label: "送往事", meaning: "把和眼前这件事相关的往事送进去。" },
  { key: "signal", label: "收新事", meaning: "聊完一轮，把新的事收回来。" },
  { key: "compaction", label: "压缩后不丢", meaning: "编程工具压缩上下文之后，他的核心和往事仍然在。" },
];

const SEEN: readonly { key: AccessCategory; label: string }[] = [
  { key: "myself", label: "他是谁" },
  { key: "about_you", label: "关于你的" },
  { key: "us", label: "你们之间的" },
  { key: "past", label: "往事" },
  { key: "products", label: "SayIt 与 JellIt 来的" },
];
const WRITE: { key: AccessCategory; label: string } = { key: "write", label: "记下新的" };
/** 交回给产品的只有这几类：产品自己的内容不必绕一圈送回去，它也不往这里写。 */
const GIVEN = SEEN.filter(({ key }) => key !== "products");

type Page = HostsPayload & ProductsView & { standing: StandingView };

/** 按了就要去浏览器里同意的几个。 */
const CONSENTS: readonly ProductAct[] = ["login", "connect", "renew", "disconnect"];
const POLL_MS = 2_000;

interface Picked {
  host: string;
  key: HostCheckKey;
}

export class HostsView extends BaseView<Page> {
  #picked: Picked | null = null;
  #failure: { host: string; text: string } | null = null;
  #draft: RatingDraft | null = null;
  #refreshProblem: string | null = null;
  #productProblem: { product: string; text: string } | null = null;
  #poll: ReturnType<typeof setTimeout> | null = null;

  constructor(ctx: ViewContext) {
    super(ctx, viewInfo("hosts"));
  }

  protected async fetch(): Promise<Page> {
    const [hosts, products, standing] = await Promise.all([
      this.ctx.api.hosts(),
      this.ctx.api.products(),
      this.ctx.api.standing(false),
    ]);
    return { ...hosts, ...products, standing };
  }

  protected render(): void {
    const data = this.data;
    if (!data) return;
    this.#watch(data);
    if (data.hosts.length === 0) {
      this.setState(stateWord("amber", "还没有接上"));
      this.#picked = null;
      redraw(this.body, [
        situation({
          kind: "hosts-empty",
          tone: "amber",
          word: "还没有接上",
          title: "还没有接上任何编程工具",
          body: "编程工具是你已经在用的工具。聊天和思考都在那里；每次开口前把该记得的带进去，聊完再把新的收回来。",
          steps: [
            { title: "装一个编程工具", text: "Claude Code、Codex、OpenCode 都可以。已经在用的那个最好。" },
            { title: "接上一个", text: "在终端运行 glit connect。" },
            { title: "回来看四项", text: "每个编程工具会在这里列出四项检查，逐项写明通不通。" },
          ],
          command: { label: "在终端接上这台机器的编程工具：", text: "glit connect" },
        }),
        this.#products(data.products),
      ]);
      this.defaultProvenance();
      return;
    }

    const failing = data.hosts.reduce(
      (count, host) =>
        count + (host.connected ? this.#checks(host).filter((check) => check.result?.ok === false).length : 0),
      0,
    );
    this.setState(
      failing === 0 ? stateWord("ice", "每一步都通") : stateWord("amber", `${failing} 步不通`),
    );
    redraw(this.body, [
      this.#products(data.products),
      ...data.hosts.map((host) => this.#host(host, data.standing)),
      this.#ratings(data.standing),
      h(
        "section",
        { class: "gleanit-view-section", "data-gleanit-lit": true, "aria-labelledby": "sea-hosts-doctor" },
        h(
          "div",
          { class: "gleanit-view-section-head" },
          h("h2", { class: "gleanit-view-section-title is-minor", id: "sea-hosts-doctor" }, "重新体检"),
          h("p", { class: "gleanit-view-section-note" }, "改过编程工具的配置之后，在终端再查一遍。"),
        ),
        commandBlock("逐个编程工具查这四项：", "glit doctor"),
      ),
    ]);
    this.#updateProvenance();
  }

  #checks(host: HostView): Array<{ info: CheckInfo; result: HostCheck | null }> {
    return HOST_CHECKS.map((info) => ({
      info,
      result: host.checks.find((check) => check.key === info.key) ?? null,
    }));
  }

  #host(host: HostView, standing: StandingView): HTMLElement {
    const agent = standing.agents.find((item) => item.id === host.host);
    const headingId = uniqueId("host");
    const state = !host.installed
      ? stateWord("neutral", "未安装")
      : host.connected
        ? stateWord("ice", "已接上")
        : stateWord("amber", "未接上");
    return h(
      "section",
      {
        class: "gleanit-rail-group",
        "data-host": host.host,
        "data-installed": String(host.installed),
        "aria-labelledby": headingId,
      },
      h(
        "div",
        { class: "gleanit-rail-head" },
        h("h2", { class: "gleanit-rail-title", id: headingId }, host.name),
        state,
        host.version === null ? null : h("span", { class: "gleanit-meta", dir: "ltr" }, host.version),
      ),
      host.connected || host.access.origin === "chosen" ? this.#access(host) : null,
      // 没接上时四项都不通、原因相同：只说一句该做什么，不铺四格一样的「不通」。
      host.giving !== null
        ? this.#giving(host.name, host.giving)
        : host.connected && host.checks.length === 0
        ? h(
            "p",
            { class: "gleanit-rail-group-note", "data-role": "host-unlisted" },
            "它自己连上来的，不在 glit connect 的名单里，所以没有检查可看。",
          )
        : host.connected
        ? h(
            "div",
            { class: "gleanit-rail is-grid", "data-role": "host-checks" },
            ...this.#checks(host).map(({ info, result }) => this.#check(host, info, result)),
          )
        : h(
            "p",
            { class: "gleanit-rail-group-note", "data-role": host.installed ? "host-not-connected" : "host-not-installed" },
            host.installed ? "装了，还没接上。在终端运行 " : "这台设备上没有装它。装上之后在终端运行 ",
            command("glit connect"),
            "，四项检查会列在这里。",
          ),
      agent === undefined
        ? null
        : standingBlock(
            {
              ctx: this.ctx,
              view: standing,
              draft: this.#draft,
              edit: (draft) => {
                this.#draft = draft;
                this.render();
              },
              send: (draft) => void this.#rate(draft),
              withhold: (id) => void this.#withhold(id),
            },
            agent,
          ),
    );
  }

  /** 从你的产品接：每款一行，点一下就去浏览器里同意，回来在这里核对。 */
  #products(rows: ProductRow[]): HTMLElement {
    return h(
      "section",
      { class: "gleanit-rail-group", "aria-labelledby": "sea-hosts-products", "data-role": "products" },
      h(
        "div",
        { class: "gleanit-rail-head" },
        h("h2", { class: "gleanit-rail-title", id: "sea-hosts-products" }, "接你的产品"),
      ),
      h("div", { class: "gleanit-rail is-grid" }, ...rows.map((row) => this.#product(row))),
    );
  }

  #product(row: ProductRow): HTMLElement {
    const problem = this.#productProblem?.product === row.product ? this.#productProblem.text : row.problem;
    const tone = row.connected ? "ice" : row.state === "没接" ? "neutral" : "amber";
    return h(
      "div",
      { class: "gleanit-cell", "data-product": row.product, "data-connected": String(row.connected) },
      h(
        "div",
        { class: "gleanit-cell-head" },
        h("h3", { class: "gleanit-cell-title" }, row.name),
        stateWord(tone, row.state),
      ),
      h("p", { "data-role": "product-note" }, row.note),
      row.code === null
        ? null
        : h(
            "output",
            { class: "gleanit-title", dir: "ltr", "data-role": "product-code" },
            row.code.replace(/(\d{3})(?=\d)/u, "$1 "),
          ),
      problem === null ? null : h("p", { class: "gleanit-field-hint is-amber", "data-role": "product-problem" }, problem),
      h(
        "div",
        { class: "gleanit-actions" },
        ...row.buttons.map(({ act, label, url }) =>
          act === "open"
            ? h("a", { class: "gleanit-btn-text", href: url ?? "", target: "_blank", rel: "noopener", "data-act": act }, label)
            : this.ctx.guard(
                h(
                  "button",
                  {
                    type: "button",
                    class: "gleanit-btn-outline is-compact",
                    "data-act": act,
                    "data-focus-key": `product:${row.product}:${act}`,
                    onclick: () => void this.#act(row, act),
                  },
                  label,
                ),
              ),
        ),
      ),
    );
  }

  async #act(row: ProductRow, act: ProductAct): Promise<void> {
    // 先在点的当下开好一页，再填地址：等答复回来才开，浏览器会当成弹窗拦下。
    const tab = CONSENTS.includes(act) ? window.open("", "_blank") : null;
    if (tab) tab.opener = null;
    try {
      const view = await this.ctx.api.productAct(row.product, act);
      if (view.open !== null && tab) tab.location.href = view.open;
      else tab?.close();
      this.#productProblem = null;
      this.#take(view);
      const now = view.products.find((item) => item.product === row.product);
      if (now) this.ctx.say(`${now.name}：${now.state}。${now.note}`);
    } catch (error) {
      tab?.close();
      this.#productProblem = { product: row.product, text: describeError(error) };
      this.ctx.alert(this.#productProblem.text);
      this.render();
    }
  }

  #take(view: ProductsView): void {
    if (!this.data) return;
    this.data = { ...this.data, ...view };
    this.render();
  }

  /** 在等你同意、等你核对的时候，隔两秒看一次；离开这一页就停。 */
  #watch(data: Page): void {
    if (this.#poll !== null) clearTimeout(this.#poll);
    this.#poll = null;
    if (!data.products.some((row) => row.waiting)) return;
    this.#poll = setTimeout(() => {
      this.#poll = null;
      if (!this.element.isConnected) return;
      const before = JSON.stringify(this.data?.products);
      this.ctx.api.products().then(
        (view) => {
          if (!this.data) return;
          if (JSON.stringify(view.products) === before) this.#watch(this.data);
          else if (view.products.some((row) => row.waiting)) this.#take(view);
          else this.reload();
        },
        () => {
          if (this.data) this.#watch(this.data);
        },
      );
    }, POLL_MS);
  }

  /** 评分只在点的时候去取。 */
  #ratings(standing: StandingView): HTMLElement {
    return h(
      "section",
      { class: "gleanit-view-section", "aria-labelledby": "sea-hosts-ratings" },
      h(
        "div",
        { class: "gleanit-view-section-head" },
        h("h2", { class: "gleanit-view-section-title is-minor", id: "sea-hosts-ratings" }, "大家的评分"),
        h(
          "p",
          { class: "gleanit-view-section-note", "data-role": "ratings-fetched" },
          standing.fetched_ms === null ? "还没有取过。" : `${formatDateTime(standing.fetched_ms)} 取的。`,
        ),
      ),
      h(
        "div",
        { class: "gleanit-actions" },
        this.ctx.guard(
          h(
            "button",
            {
              type: "button",
              class: "gleanit-btn-outline is-compact",
              "data-action": "ratings-refresh",
              "data-focus-key": "ratings-refresh",
              onclick: () => void this.#refresh(),
            },
            "取最新的",
          ),
        ),
      ),
      this.#refreshProblem === null
        ? null
        : h("p", { class: "gleanit-field-hint is-amber", "data-role": "ratings-error" }, this.#refreshProblem),
    );
  }

  async #refresh(): Promise<void> {
    try {
      this.#show(await this.ctx.api.standing(true));
      this.#refreshProblem = null;
      this.ctx.say("取到了最新的评分。");
    } catch (error) {
      this.#refreshProblem = describeError(error);
      this.ctx.alert(this.#refreshProblem);
    }
    this.render();
  }

  #show(standing: StandingView): void {
    if (this.data) this.data = { ...this.data, standing };
  }

  async #rate(draft: RatingDraft): Promise<void> {
    if (draft.score === null) {
      this.#draft = { ...draft, problem: "先选几分。" };
      this.ctx.alert("先选几分。");
      this.render();
      return;
    }
    try {
      this.#show(await this.ctx.api.agentRate(draft.agent, draft.score, draft.reasons));
      this.#draft = null;
      this.ctx.say("记下了，晚一点匿名送出。");
    } catch (error) {
      const problem = describeError(error);
      this.#draft = { ...draft, problem };
      this.ctx.alert(problem);
    }
    this.render();
  }

  async #withhold(agent: string): Promise<void> {
    try {
      this.#show(await this.ctx.api.agentRateWithhold(agent));
      this.ctx.say("这一份不送了。");
    } catch (error) {
      this.ctx.alert(describeError(error));
    }
    this.render();
  }

  /** 会交回去的每一条原文，和还差的那一步。 */
  #giving(name: string, giving: Giving): HTMLElement {
    const items = giving.items.filter((item) => !item.refused);
    return h(
      "div",
      { class: "gleanit-rail-group-note", "data-role": "host-giving" },
      giving.paired
        ? null
        : h(
            "p",
            { class: "gleanit-sentence", "data-role": "giving-pair" },
            stateWord("amber", giving.stopped ? `${name} 换过钥匙，要重新接一下` : "还差一步"),
            "核对过六位数才开始送，在上面点「核对六位数」。",
          ),
      giving.paused ? h("p", null, `你在 ${name} 里停用了，现在什么都不送。`) : null,
      h(
        "p",
        null,
        items.length === 0
          ? "照现在的开关，没有要交回的。"
          : `照现在的开关，会交回这 ${items.length} 条。送之前在本机封好，只有你的 ${name} 设备打得开。`,
      ),
      items.length === 0
        ? null
        : h("ul", { class: "gleanit-signals", "data-role": "giving-items" }, ...items.map((item) => h("li", null, item.text))),
      giving.refused > 0 ? h("p", null, `你在 ${name} 里删过的不再送。`) : null,
    );
  }

  /** 六个开关，和它们合起来的那句话。状态写在字里，不只靠颜色。 */
  #access(host: HostView): HTMLElement {
    const { access, giving } = host;
    const kinds = giving === null ? SEEN : GIVEN;
    const seen = kinds.filter(({ key }) => access[key]).map(({ label }) => label);
    const unseen = kinds.filter(({ key }) => !access[key]).map(({ label }) => label);
    const labelId = uniqueId("access");
    return h(
      "div",
      { class: "gleanit-rail-group-note", "data-role": "host-access", "data-origin": access.origin },
      h(
        "p",
        { id: labelId, "data-role": "access-summary" },
        giving !== null
          ? [
              seen.length > 0 ? `交回去：${seen.join("、")}。` : "什么都不交回去。",
              unseen.length > 0 ? `不交：${unseen.join("、")}。` : "",
            ].join("")
          : [
          seen.length > 0 ? `看得到：${seen.join("、")}。` : "什么都看不到。",
          unseen.length > 0 ? `看不到：${unseen.join("、")}。` : "",
          access.write ? "能记下新的。" : "不能记下新的。",
        ].join(""),
      ),
      h(
        "div",
        { class: "gleanit-actions", role: "group", "aria-labelledby": labelId },
        ...(giving === null ? [...SEEN, WRITE] : GIVEN).map(({ key, label }) =>
          this.ctx.guard(
            h(
              "button",
              {
                type: "button",
                class: "gleanit-btn-outline is-compact",
                "aria-pressed": access[key],
                "data-access": key,
                "data-focus-key": `access:${host.host}:${key}`,
                onclick: () => void this.#setAccess(host, key, !access[key], label),
              },
              label,
            ),
          ),
        ),
      ),
      access.origin === "carried_over"
        ? h(
            "p",
            { class: "gleanit-sentence", "data-role": "access-carried" },
            stateWord("amber", "沿用以前的范围"),
            "有这些开关之前它就接上了，所以全开着。",
            this.ctx.guard(
              h(
                "button",
                {
                  type: "button",
                  class: "gleanit-btn-text",
                  "data-action": "access-keep",
                  "data-focus-key": `access-keep:${host.host}`,
                  onclick: () => void this.#setAccess(host, null, true, ""),
                },
                "就这样",
              ),
            ),
          )
        : null,
      this.#failure?.host === host.host
        ? h("p", { class: "gleanit-field-hint is-amber", "data-role": "access-error" }, this.#failure.text)
        : null,
    );
  }

  async #setAccess(
    host: HostView,
    category: AccessCategory | null,
    allowed: boolean,
    label: string,
  ): Promise<void> {
    try {
      const hosts = await this.ctx.api.hostAccessSet(host.host, category, allowed);
      if (this.data) this.data = { ...this.data, ...hosts };
      this.#failure = null;
      this.ctx.say(
        category === null
          ? `${host.name} 的范围就这样。`
          : `${host.name}：${label}，${allowed ? "打开了" : "关上了"}。`,
      );
    } catch (error) {
      this.#failure = { host: host.host, text: `没有改成：${describeError(error)}` };
      this.ctx.alert(this.#failure.text);
    }
    this.render();
  }

  #check(host: HostView, info: CheckInfo, result: HostCheck | null): HTMLElement {
    const current = this.#picked?.host === host.host && this.#picked.key === info.key;
    let state: Node;
    let sentence: Child;
    if (result === null) {
      state = stateWord("neutral", "没有检查");
      sentence = "后台程序没有报告这一项。";
    } else if (result.ok) {
      state = stateWord("ice", "通");
      sentence = result.detail;
    } else {
      state = stateWord("amber", "不通");
      sentence = result.detail;
    }
    return h(
      "div",
      {
        class: cls("gleanit-cell is-pickable", current && "is-current"),
        "data-entry": `${host.host}:${info.key}`,
        "data-check": info.key,
        "data-ok": result === null ? "unknown" : String(result.ok),
      },
      h(
        "div",
        { class: "gleanit-cell-head" },
        h(
          "h3",
          { class: "gleanit-cell-title" },
          h(
            "button",
            {
              type: "button",
              class: "gleanit-pick",
              "aria-current": current ? "true" : null,
              "data-focus-key": `check:${host.host}:${info.key}`,
              onclick: () => {
                this.#picked = current ? null : { host: host.host, key: info.key };
                this.render();
              },
            },
            info.label,
          ),
        ),
        state,
      ),
      h("p", null, sentence),
    );
  }

  #updateProvenance(): void {
    const data = this.data;
    const picked = this.#picked;
    const host = picked ? data?.hosts.find((item) => item.host === picked.host) : undefined;
    const info = picked ? HOST_CHECKS.find((item) => item.key === picked.key) : undefined;
    if (!picked || !host || !info) {
      this.#picked = null;
      this.defaultProvenance();
      return;
    }
    const result = host.checks.find((check) => check.key === info.key) ?? null;
    const outcome = result === null ? "没有检查" : result.ok ? "通" : "不通";
    this.ctx.provenance(
      {
        title: `${host.name} · ${info.label}`,
        lead: info.meaning,
        facts: [
          { term: "结果", value: outcome },
          { term: "工具", value: host.name },
          { term: "版本", value: host.version ?? "未知", mono: true },
          { term: "接上", value: host.connected ? "是" : "否" },
        ],
        list:
          result === null
            ? undefined
            : { label: result.ok ? "后台程序报告" : "下一步", items: [result.detail] },
      },
      byData(this.body, "entry", `${host.host}:${info.key}`),
    );
  }
}
