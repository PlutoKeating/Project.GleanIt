// 我们：先是约定与共同经历，可以亲手写一条；再是共同的承诺；最后是一根横向的刻度——左端「他自己」，右端「我们」，
// 一个可拖动的刻度标记当前位置，下限处有一条不可越过的线。这是全站唯一的滑杆。
import type { Focus, MemoryItem, Relation, SeaUs } from "../api/types.js";
import { SeaError } from "../api/client.js";
import { hrefFor, viewInfo } from "../shell/routes.js";
import { byData, cls, h, redraw, type Child } from "../ui/dom.js";
import { formatDate, ordinal, percent } from "../ui/format.js";
import { mutedMark, ownerMark } from "../ui/marks.js";
import { describeError, situation } from "../ui/situation.js";
import { writer } from "../ui/writer.js";
import { BaseView, type ViewContext } from "./base.js";
import { entryActions, entryProvenance, sourceLabel, type DetailState } from "./entry.js";

const COMMIT_DELAY_MS = 350;

interface Picked {
  relationId: string;
  index: number;
}

export class UsView extends BaseView<SeaUs> {
  #picked: Picked | null = null;
  #moment: string | null = null;
  readonly #details = new Map<string, DetailState>();
  #recent: string | null = null;
  #failure: string | null = null;
  #commitTimer: ReturnType<typeof setTimeout> | null = null;

  /** 同一个文本框一直留着：别处重绘时，写到一半的字还在。 */
  #writer: HTMLElement;

  constructor(ctx: ViewContext) {
    super(ctx, viewInfo("us"));
    this.#writer = this.#newWriter();
  }

  #newWriter(): HTMLElement {
    return writer({
      ctx: this.ctx,
      role: "us-writer",
      label: "写一条你们的事",
      submit: "写下",
      whenEmpty: "写一句再点。",
      save: async (text) => {
        const written = await this.ctx.api.entryAdd("us", text);
        this.#writer = this.#newWriter();
        this.#moment = written.id;
        await this.#reread("刚刚由你写下");
        this.ctx.say("写下了。");
      },
    });
  }

  protected fetch(): Promise<SeaUs> {
    return this.ctx.api.us();
  }

  protected render(): void {
    const data = this.data;
    if (!data) return;
    redraw(this.body, [
      this.#moments(data.moments),
      this.#commitments(data.relations),
      this.#scaleSection(data.focus),
    ]);
    this.#updateProvenance();
  }

  /** 约定、共同经历与默契：他回想时记下的，和你亲手写的，都在这里。 */
  #moments(moments: readonly MemoryItem[]): HTMLElement {
    return h(
      "section",
      { "aria-labelledby": "sea-us-moments", "data-section": "moments" },
      h(
        "div",
        { class: "gleanit-view-section-head" },
        h("h2", { class: "gleanit-view-section-title", id: "sea-us-moments" }, "一起走过的"),
        h("p", { class: "gleanit-view-section-note" }, "约定、共同经历、你们之间的默契。"),
      ),
      moments.length === 0
        ? h("p", { class: "gleanit-meta", "data-role": "moments-empty" }, "还没有。相处里值得记的他会写下，你也可以先写一条。")
        : h(
            "ul",
            { class: "gleanit-list", "data-roving": true, "aria-labelledby": "sea-us-moments" },
            ...moments.map((moment) => this.#momentRow(moment)),
          ),
      this.#writer,
    );
  }

  #momentRow(moment: MemoryItem): HTMLElement {
    const current = this.#moment === moment.id;
    return h(
      "li",
      { class: cls("gleanit-row", current && "is-current"), "data-entry": moment.id },
      h(
        "button",
        {
          type: "button",
          class: "gleanit-pick",
          "aria-current": current ? "true" : null,
          "aria-expanded": current,
          "data-focus-key": `entry:${moment.id}`,
          onclick: () => {
            this.#picked = null;
            this.#moment = current ? null : moment.id;
            this.render();
            if (this.#moment !== null) this.#loadDetail(this.#moment);
          },
        },
        h("span", { class: "gleanit-row-text" }, moment.text),
      ),
      h(
        "div",
        { class: "gleanit-row-meta" },
        h("span", { class: "gleanit-meta" }, `自 ${formatDate(moment.since_ms)} 起 · ${sourceLabel(moment)}`),
        moment.by_owner ? ownerMark() : null,
        moment.muted ? mutedMark() : null,
      ),
      current
        ? h(
            "div",
            { class: "gleanit-row-detail" },
            entryActions({
              ctx: this.ctx,
              id: moment.id,
              text: moment.text,
              muted: moment.muted,
              onUpdated: () => void this.#reread("刚刚由你修改"),
              onMuted: () => void this.#reread("刚刚由你修改"),
              onErased: () => void this.#reread("刚刚由你抹除"),
            }),
          )
        : null,
    );
  }

  /** 写过之后重读这一页：改过的那条换了编号，来历也变了。 */
  async #reread(recent: string): Promise<void> {
    this.#details.clear();
    this.#recent = recent;
    this.data = await this.ctx.api.us();
    this.ctx.overviewChanged();
    this.render();
  }

  #loadDetail(id: string): void {
    if (this.#details.has(id)) return;
    this.#details.set(id, "loading");
    this.#updateProvenance();
    this.ctx.api.memory(id).then(
      (detail) => {
        this.#details.set(id, detail);
        this.#updateProvenance();
      },
      (error: unknown) => {
        if (error instanceof SeaError) this.#details.set(id, "missing");
        else this.#details.delete(id);
        this.#updateProvenance();
      },
    );
  }

  #commitments(relations: readonly Relation[]): HTMLElement {
    const withCommitments = relations.filter((relation) => relation.commitments.length > 0);
    const content: Child[] =
      withCommitments.length === 0
        ? [
            situation({
              kind: "commitments-empty",
              tone: "neutral",
              word: "还没有",
              title: "你们还没有共同的承诺",
              body: "承诺是你们在相处里一起定下、双方都认的事。它不是你单方面的要求——那是底线；也不是他单方面的看法——那是他的核心。",
              compact: true,
              headingLevel: 3,
              link: { label: "先看他眼里的你", href: hrefFor("user") },
            }),
          ]
        : withCommitments.map((relation) =>
            h(
              "div",
              { class: "gleanit-rail-group", "data-relation": relation.id },
              h(
                "div",
                { class: "gleanit-rail-head" },
                h("h3", { class: "gleanit-rail-title" }, `和${relation.peer}`),
                h(
                  "span",
                  { class: "gleanit-meta" },
                  `${relation.commitments.length} 条承诺 · 信任 ${percent(relation.trust)}`,
                ),
              ),
              h(
                "div",
                { class: "gleanit-rail is-grid is-2", "data-role": "commitments" },
              ...relation.commitments.map((commitment, index) => {
                const current =
                  this.#picked?.relationId === relation.id && this.#picked.index === index;
                return h(
                  "div",
                  {
                    class: cls("gleanit-cell is-pickable", current && "is-current"),
                    "data-entry": `${relation.id}:${index}`,
                  },
                  h("span", { class: "gleanit-cell-num" }, ordinal(index)),
                  h(
                    "p",
                    { class: "gleanit-cell-title" },
                    h(
                      "button",
                      {
                        type: "button",
                        class: "gleanit-pick",
                        "aria-current": current ? "true" : null,
                        "data-focus-key": `commitment:${relation.id}:${index}`,
                        onclick: () => {
                          this.#moment = null;
                          this.#picked = current ? null : { relationId: relation.id, index };
                          this.render();
                        },
                      },
                      commitment,
                    ),
                  ),
                );
              }),
              ),
            ),
          );
    return h(
      "section",
      { class: "gleanit-view-section", "data-gleanit-lit": true, "aria-labelledby": "sea-us-commitments", "data-section": "commitments" },
      h(
        "div",
        { class: "gleanit-view-section-head" },
        h("h2", { class: "gleanit-view-section-title", id: "sea-us-commitments" }, "共同的承诺"),
        h("p", { class: "gleanit-view-section-note" }, "一起定下、双方都认的事。"),
      ),
      ...content,
    );
  }

  #scaleSection(focus: Focus): HTMLElement {
    const limit = percent(1 - focus.floor_self);
    const value = Math.min(percent(focus.us_weight), limit);
    const readout = h("p", { class: "gleanit-meta-line", "data-role": "focus-readout" });
    const describe = (position: number): string =>
      `他自己 ${100 - position}，我们 ${position}`;
    const paint = (position: number): void => {
      readout.replaceChildren(
        h("span", null, `他自己 ${100 - position}`),
        h("span", { "aria-hidden": "true" }, "·"),
        h("span", null, `我们 ${position}`),
      );
    };
    paint(value);

    const input = this.ctx.guard(
      h("input", {
        type: "range",
        class: "gleanit-scale-input",
        min: 0,
        max: limit,
        step: 1,
        value,
        "aria-label": "他迎合的对象：往左是他自己，往右是我们",
        "aria-valuetext": describe(value),
        "aria-describedby": "sea-us-floor",
        "data-role": "focus-scale",
        "data-focus-key": "focus-scale",
      }),
      limit === 0,
    );
    input.addEventListener("input", () => {
      const position = input.valueAsNumber;
      input.setAttribute("aria-valuetext", describe(position));
      paint(position);
    });
    input.addEventListener("change", () => this.#scheduleCommit(input.valueAsNumber));

    const scale = h(
      "div",
      { class: "gleanit-scale", "data-role": "scale" },
      h(
        "div",
        { class: "gleanit-scale-ends", "aria-hidden": "true" },
        h("span", null, "他自己"),
        h("span", null, "我们"),
      ),
      h(
        "div",
        { class: "gleanit-scale-track" },
        h("div", { class: "gleanit-scale-ticks", "aria-hidden": "true" }),
        h("div", { class: "gleanit-scale-limit", "aria-hidden": "true", "data-role": "scale-limit" }),
        input,
      ),
      h(
        "div",
        { class: "gleanit-scale-legend" },
        readout,
        h(
          "p",
          { class: "gleanit-meta", id: "sea-us-floor", "data-role": "focus-floor" },
          focus.floor_locked
            ? `下限：他至少留 ${percent(focus.floor_self)} 给自己 · 已锁定`
            : `下限：他至少留 ${percent(focus.floor_self)} 给自己`,
        ),
      ),
    );
    // 下限的位置是数据，不是样式：经 CSSOM 写进自定义属性，不产生内联样式属性。
    scale.style.setProperty("--gleanit-scale-limit", String(limit));

    return h(
      "section",
      { class: "gleanit-view-section", "data-gleanit-lit": true, "aria-labelledby": "sea-us-focus", "data-section": "focus" },
      h(
        "div",
        { class: "gleanit-view-section-head" },
        h("h2", { class: "gleanit-view-section-title", id: "sea-us-focus" }, "他迎合谁"),
        h(
          "p",
          { class: "gleanit-view-section-note" },
          "往左，他更坚持自己的判断；往右，他更顺着你们的共识。竖线右边是他不会去的地方。",
        ),
      ),
      scale,
      this.#failure === null
        ? null
        : h("p", { class: "gleanit-field-hint is-amber", "data-role": "focus-error" }, this.#failure),
    );
  }

  #scheduleCommit(position: number): void {
    if (this.#commitTimer !== null) clearTimeout(this.#commitTimer);
    this.#commitTimer = setTimeout(() => {
      this.#commitTimer = null;
      void this.#commit(position);
    }, COMMIT_DELAY_MS);
  }

  async #commit(position: number): Promise<void> {
    const data = this.data;
    if (!data || position === percent(data.focus.us_weight)) return;
    try {
      this.data = await this.ctx.api.focusSet((100 - position) / 100);
      this.#failure = null;
      this.#recent = "刚刚由你调节";
      const settled = percent(this.data.focus.us_weight);
      this.ctx.say(`已调到：他自己 ${100 - settled}，我们 ${settled}。`);
    } catch (error) {
      // 没有调成：刻度回到守护进程里实际的位置。
      this.#failure = `没有调成：${describeError(error)}`;
      this.ctx.alert(this.#failure);
    }
    this.render();
  }

  #anchor(key: string): HTMLElement | null {
    return byData(this.body, "entry", key);
  }

  #updateProvenance(): void {
    const data = this.data;
    if (!data) return;
    const moment = data.moments.find((item) => item.id === this.#moment);
    if (moment) {
      this.ctx.provenance(
        entryProvenance({
          text: moment.text,
          since_ms: moment.since_ms,
          by_owner: moment.by_owner,
          item: moment,
          detail: this.#details.get(moment.id) ?? null,
          recent: this.#recent,
          now: this.ctx.now(),
        }),
        this.#anchor(moment.id),
      );
      return;
    }
    this.#moment = null;
    const picked = this.#picked;
    const relation = picked ? data.relations.find((item) => item.id === picked.relationId) : undefined;
    const commitment = picked && relation ? relation.commitments[picked.index] : undefined;
    if (!picked || !relation || commitment === undefined) {
      this.#picked = null;
      this.defaultProvenance({
        facts: [
          { term: "他自己", value: String(percent(data.focus.self_weight)) },
          { term: "我们", value: String(percent(data.focus.us_weight)) },
          { term: "下限", value: `${percent(data.focus.floor_self)}${data.focus.floor_locked ? "，已锁定" : ""}` },
        ],
        recent: this.#recent,
      });
      return;
    }
    this.ctx.provenance(
      {
        title: commitment,
        lead: `这是他和${relation.peer}之间的承诺。`,
        facts: [
          { term: "关系", value: `和${relation.peer}` },
          { term: "信任", value: String(percent(relation.trust)) },
        ],
        list: { label: `他眼里的${relation.peer}`, items: relation.their_model },
        recent: this.#recent,
      },
      this.#anchor(`${relation.id}:${picked.index}`),
    );
  }
}
