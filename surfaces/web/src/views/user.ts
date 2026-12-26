// 我：两栏对照——左是偏好（他据此调整做法），右是事实（他据此理解我）。
// 选中一条，它就地展开三个动作；出处栏写明它从哪次相处来、有没有被纠正过。
import { SeaError } from "../api/client.js";
import type { MemoryItem, SeaUser, SentView } from "../api/types.js";
import { hrefFor, viewInfo } from "../shell/routes.js";
import { byData, cls, h, redraw, type Child } from "../ui/dom.js";
import { formatAgo, formatDate } from "../ui/format.js";
import { mutedMark, ownerMark } from "../ui/marks.js";
import { describeError, situation } from "../ui/situation.js";
import { writer } from "../ui/writer.js";
import { BaseView, type ViewContext } from "./base.js";
import { entryActions, entryProvenance, type DetailState } from "./entry.js";

interface Entry {
  id: string;
  text: string;
  since_ms: number;
  by_owner: boolean;
  muted: boolean;
  /** 事实自带完整的条目；偏好只有陈述。 */
  item: MemoryItem | null;
}

interface Columns {
  preferences: Entry[];
  facts: Entry[];
}

export class UserView extends BaseView<SeaUser> {
  #columns: Columns = { preferences: [], facts: [] };
  #selectedId: string | null = null;
  readonly #details = new Map<string, DetailState>();
  readonly #recent = new Map<string, string>();
  #notice: string | null = null;

  readonly #private = h("section", {
    class: "gleanit-view-section",
    "data-gleanit-lit": true,
    "data-section": "private-terms",
    "aria-labelledby": "sea-user-private",
  });

  readonly #sent = h("section", {
    class: "gleanit-view-section",
    "data-gleanit-lit": true,
    "data-section": "sent",
    "aria-labelledby": "sea-user-sent",
  });
  #sentOpen = false;

  constructor(ctx: ViewContext) {
    super(ctx, viewInfo("user"));
  }

  override async show(param: string | null): Promise<void> {
    await Promise.all([super.show(param), this.#loadPrivate(), this.#loadSent()]);
  }

  async #loadSent(): Promise<void> {
    try {
      this.#drawSent(await this.ctx.api.sent());
    } catch {
      this.#sent.replaceChildren();
    }
  }

  /** 他回想时送给云端模型的：送之前抹不抹，以及上一次送出去的原样。 */
  #drawSent(view: SentView): void {
    const { hide, last } = view;
    const option = (on: boolean, label: string): Child =>
      this.ctx.guard(
        h(
          "button",
          {
            type: "button",
            role: "radio",
            class: cls("gleanit-segment", on === hide && "is-active"),
            "aria-checked": on === hide ? "true" : "false",
            "data-sent-hide": on ? "yes" : "no",
            onclick: () => void this.#setHide(on, view),
          },
          label,
        ),
      );
    redraw(this.#sent, [
      h(
        "div",
        { class: "gleanit-view-section-head" },
        h("h2", { class: "gleanit-view-section-title is-minor", id: "sea-user-sent" }, "送出去之前"),
        h(
          "p",
          { class: "gleanit-view-section-note" },
          "他回想时要用云端模型。认得出的人名、单位、地点和号码先在这台机器上换成代号，回来再换回去；难免有漏的。密码一类始终抹掉。",
        ),
      ),
      h(
        "p",
        { class: "gleanit-sentence" },
        h("span", { id: "sea-user-sent-choice" }, "你说过的话"),
        h(
          "span",
          { class: "gleanit-segmented", role: "radiogroup", "aria-labelledby": "sea-user-sent-choice" },
          option(true, "先抹掉再送"),
          option(false, "照原样送"),
        ),
      ),
      last === null
        ? h("p", { class: "gleanit-meta" }, "还没有送出去过。")
        : h(
            "button",
            {
              type: "button",
              class: "gleanit-btn-text",
              "data-role": "sent-open",
              "aria-expanded": this.#sentOpen ? "true" : "false",
              onclick: () => {
                this.#sentOpen = !this.#sentOpen;
                this.#drawSent(view);
              },
            },
            this.#sentOpen ? "收起" : `看上次送出去的样子（${formatAgo(last.at_ms, Date.now())}）`,
          ),
      last !== null && this.#sentOpen
        ? h("pre", { class: "gleanit-detail-text", "data-role": "sent-text", tabindex: "0" }, last.text)
        : null,
    ]);
  }

  async #setHide(hide: boolean, before: SentView): Promise<void> {
    if (hide === before.hide) return;
    try {
      this.#drawSent(await this.ctx.api.sentHideSet(hide));
      this.ctx.say(hide ? "以后先抹掉再送。" : "以后照原样送，密码一类仍会抹掉。");
    } catch (error) {
      this.ctx.alert(`没有改成：${describeError(error)}`);
    }
  }

  /** 不离开这台机器的词：送往云端模型之前先抹掉。读不到时这一段不出现，不影响上面。 */
  async #loadPrivate(): Promise<void> {
    try {
      this.#drawPrivate((await this.ctx.api.privateTerms()).terms);
    } catch {
      this.#private.replaceChildren();
    }
  }

  #drawPrivate(terms: readonly string[]): void {
    redraw(this.#private, [
      h(
        "div",
        { class: "gleanit-view-section-head" },
        h("h2", { class: "gleanit-view-section-title is-minor", id: "sea-user-private" }, "不离开这台机器的词"),
        h(
          "p",
          { class: "gleanit-view-section-note" },
          "他回想和出去读的时候，姓名、电话、邮箱、地址、证件号和密码会先抹掉。还有别的，写在这里。",
        ),
      ),
      terms.length === 0
        ? null
        : h(
            "ul",
            { class: "gleanit-signals", "data-role": "private-terms" },
            ...terms.map((term) =>
              h(
                "li",
                { class: "gleanit-signal" },
                h("span", null, term),
                this.ctx.guard(
                  h(
                    "button",
                    {
                      type: "button",
                      class: "gleanit-btn-text",
                      "aria-label": `去掉「${term}」`,
                      "data-drop-term": term,
                      onclick: () => void this.#dropTerm(term, terms),
                    },
                    "去掉",
                  ),
                ),
              ),
            ),
          ),
      writer({
        ctx: this.ctx,
        role: "private-writer",
        label: "一个词，例如公司名、项目代号、街道名",
        submit: "加上",
        rows: 1,
        whenEmpty: "写一个词再点。",
        save: async (text) => {
          this.#drawPrivate((await this.ctx.api.privateTermSet(text, true)).terms);
          this.ctx.say("加上了。");
        },
      }),
    ]);
  }

  async #dropTerm(term: string, terms: readonly string[]): Promise<void> {
    try {
      this.#drawPrivate((await this.ctx.api.privateTermSet(term, false)).terms);
      this.ctx.say("去掉了。");
    } catch (error) {
      this.#drawPrivate(terms);
      this.ctx.alert(`没有去掉：${describeError(error)}`);
    }
  }

  protected fetch(): Promise<SeaUser> {
    return this.ctx.api.user();
  }

  protected render(): void {
    const data = this.data;
    if (!data) return;
    this.#columns = {
      preferences: data.preferences.map((preference) => ({
        id: preference.id,
        text: preference.statement,
        since_ms: preference.since_ms,
        by_owner: preference.by_owner,
        // 契约里偏好没有 muted 字段：沿用这一次会话里已知的状态。
        muted: this.#find(preference.id)?.muted ?? false,
        item: null,
      })),
      facts: data.facts.map((fact) => ({
        id: fact.id,
        text: fact.text,
        since_ms: fact.since_ms,
        by_owner: fact.by_owner,
        muted: fact.muted,
        item: fact,
      })),
    };
    if (this.#selectedId !== null && !this.#find(this.#selectedId)) this.#selectedId = null;
    this.#draw();
  }

  #find(id: string): Entry | undefined {
    return (
      this.#columns.preferences.find((entry) => entry.id === id) ??
      this.#columns.facts.find((entry) => entry.id === id)
    );
  }

  #draw(): void {
    const { preferences, facts } = this.#columns;
    if (preferences.length === 0 && facts.length === 0) {
      redraw(this.body, [
        situation({
          kind: "user-empty",
          tone: "neutral",
          word: "还没有",
          title: "他还没有记下关于你的事",
          body: "偏好和事实都从相处里来：你怎么说话、在意什么、提到过什么。不用专门告诉他，也不用在这里填。",
          steps: [
            { title: "接上编程工具", text: "在终端运行 glit connect。" },
            { title: "照常用你的工具", text: "聊过的会收回来，审过一遍才写下。" },
            { title: "回来核对", text: "他记下的每一条都在这里，可以改、不主动提或抹除。" },
          ],
          link: { label: "看编程工具接上没有", href: hrefFor("hosts") },
        }),
        this.#sent,
        this.#private,
      ]);
      this.#updateProvenance();
      return;
    }
    redraw(this.body, [
      h(
        "div",
        { class: "gleanit-rail is-2", "data-role": "compare" },
        this.#column("preferences", "偏好", "他据此调整做法", preferences, {
          word: "还没有",
          title: "他还没有记下你的偏好",
          body: "你在相处里反复表现出的做法——怎么回答、多长、什么语气——会被记到这里。",
        }),
        this.#column("facts", "事实", "他据此理解你", facts, {
          word: "还没有",
          title: "他还没有记下关于你的事实",
          body: "你提到过的、关于你自己的事会被记到这里：你做什么、在意什么、正在经历什么。",
        }),
      ),
      this.#sent,
      this.#private,
    ]);
    this.#updateProvenance();
  }

  #column(
    key: string,
    title: string,
    sub: string,
    entries: readonly Entry[],
    empty: { word: string; title: string; body: string },
  ): HTMLElement {
    const headingId = `sea-user-${key}`;
    const content: Child =
      entries.length === 0
        ? situation({
            kind: `${key}-empty`,
            tone: "neutral",
            ...empty,
            compact: true,
            headingLevel: 3,
          })
        : h(
            "ul",
            { class: "gleanit-list", "data-roving": true, "aria-labelledby": headingId },
            ...entries.map((entry) => this.#row(entry)),
          );
    return h(
      "section",
      { class: "gleanit-cell", "data-column": key, "aria-labelledby": headingId },
      h(
        "div",
        { class: "gleanit-cell-head" },
        h("h2", { class: "gleanit-cell-title", id: headingId }, title),
        h("span", { class: "gleanit-meta" }, `${entries.length} 条`),
      ),
      h("p", { class: "gleanit-cell-sub" }, sub),
      content,
    );
  }

  #row(entry: Entry): HTMLElement {
    const current = entry.id === this.#selectedId;
    return h(
      "li",
      { class: cls("gleanit-row", current && "is-current"), "data-entry": entry.id },
      h(
        "button",
        {
          type: "button",
          class: "gleanit-pick",
          "aria-current": current ? "true" : null,
          "aria-expanded": current,
          "data-focus-key": `entry:${entry.id}`,
          onclick: () => this.#select(entry.id),
        },
        h("span", { class: "gleanit-row-text" }, entry.text),
      ),
      h(
        "div",
        { class: "gleanit-row-meta" },
        h("span", { class: "gleanit-meta" }, `自 ${formatDate(entry.since_ms)} 起`),
        entry.by_owner ? ownerMark() : null,
        entry.muted ? mutedMark() : null,
      ),
      current
        ? h(
            "div",
            { class: "gleanit-row-detail" },
            entryActions({
              ctx: this.ctx,
              id: entry.id,
              text: entry.text,
              muted: entry.muted,
              onUpdated: (text) => {
                entry.text = text;
                entry.by_owner = true;
                if (entry.item) entry.item = { ...entry.item, text, by_owner: true };
                this.#changed(entry.id);
              },
              onMuted: (muted) => {
                entry.muted = muted;
                if (entry.item) entry.item = { ...entry.item, muted };
                this.#changed(entry.id);
              },
              onErased: () => {
                const column = this.#columns.facts.includes(entry)
                  ? this.#columns.facts
                  : this.#columns.preferences;
                const index = column.indexOf(entry);
                const neighbour = column[index + 1] ?? column[index - 1];
                this.#columns = {
                  preferences: this.#columns.preferences.filter((item) => item.id !== entry.id),
                  facts: this.#columns.facts.filter((item) => item.id !== entry.id),
                };
                this.#selectedId = null;
                this.#details.delete(entry.id);
                this.#notice = "刚刚由你抹除";
                this.ctx.overviewChanged();
                this.#draw();
                // 被抹除的那一行不在了：焦点交给相邻的一条，没有就交给页面标题。
                const next = neighbour ? byData(this.body, "focus-key", `entry:${neighbour.id}`) : null;
                if (next) next.focus();
                else this.focusHeading();
              },
            }),
          )
        : null,
    );
  }

  /** 写操作成功：这一条就地更新，出处栏追加一行，再把它的来历重新读一遍。 */
  #changed(id: string): void {
    this.#recent.set(id, "刚刚由你修改");
    this.#details.delete(id);
    this.ctx.overviewChanged();
    this.#draw();
    this.#loadDetail(id);
  }

  #select(id: string): void {
    this.#notice = null;
    this.#selectedId = this.#selectedId === id ? null : id;
    this.#draw();
    if (this.#selectedId !== null) this.#loadDetail(this.#selectedId);
  }

  #loadDetail(id: string): void {
    if (this.#details.has(id)) return;
    this.#details.set(id, "loading");
    this.#updateProvenance();
    this.ctx.api.memory(id).then(
      (detail) => {
        this.#details.set(id, detail);
        if (this.#selectedId === id) this.#updateProvenance();
      },
      (error: unknown) => {
        // 这一条的来历读不出来不影响它本身：出处栏照常显示已经知道的部分。
        if (error instanceof SeaError) this.#details.set(id, "missing");
        else this.#details.delete(id);
        if (this.#selectedId === id) this.#updateProvenance();
      },
    );
  }

  #anchor(id: string): HTMLElement | null {
    return byData(this.body, "entry", id);
  }

  #updateProvenance(): void {
    const entry = this.#selectedId === null ? undefined : this.#find(this.#selectedId);
    if (!entry) {
      this.defaultProvenance({ recent: this.#notice });
      return;
    }
    this.ctx.provenance(
      entryProvenance({
        text: entry.text,
        since_ms: entry.since_ms,
        by_owner: entry.by_owner,
        item: entry.item,
        detail: this.#details.get(entry.id) ?? null,
        recent: this.#recent.get(entry.id) ?? null,
        now: this.ctx.now(),
      }),
      this.#anchor(entry.id),
    );
  }
}
