// 底线：他给自己立的几条，由他自己写，这里只看。选中一条，出处栏写明何时立下、为什么。
// 部署约束列在下方，也只读。
import type { Baseline, Directive } from "../api/types.js";
import { viewInfo } from "../shell/routes.js";
import { byData, cls, h, redraw, type Child } from "../ui/dom.js";
import { formatDate, ordinal } from "../ui/format.js";
import { situation } from "../ui/situation.js";
import { BaseView, type ViewContext } from "./base.js";

export class BaselineView extends BaseView<Baseline> {
  #selectedId: string | null = null;

  constructor(ctx: ViewContext) {
    super(ctx, viewInfo("baseline"));
  }

  protected fetch(): Promise<Baseline> {
    return this.ctx.api.baseline();
  }

  protected render(): void {
    const data = this.data;
    if (!data) return;
    const own: Child =
      data.directives.length === 0
        ? situation({
            kind: "baseline-empty",
            tone: "neutral",
            word: "还没有",
            title: "他还没有立下底线",
            body: "底线是他无论如何不做的几件事，由他自己想、自己写。你有想法，聊天时跟他说，听不听由他。",
          })
        : this.#document(data.directives);
    redraw(this.body, [own, this.#deployment(data.deployment)]);
    this.#updateProvenance(data);
  }

  #document(directives: readonly Directive[]): HTMLElement {
    return h(
      "section",
      { "aria-labelledby": "sea-baseline-own", "data-section": "directives" },
      h(
        "div",
        { class: "gleanit-view-section-head" },
        h("h2", { class: "gleanit-view-section-title", id: "sea-baseline-own" }, "他给自己立的"),
        h("p", { class: "gleanit-view-section-note" }, `${directives.length} 条`),
      ),
      h(
        "ol",
        { class: "gleanit-clauses", "data-role": "directives" },
        ...directives.map((item, index) => this.#clause(item, index)),
      ),
    );
  }

  #clause(item: Directive, index: number): HTMLElement {
    const current = this.#selectedId === item.id;
    return h(
      "li",
      { class: cls("gleanit-clause", current && "is-current"), "data-entry": item.id },
      h("span", { class: "gleanit-clause-no", "aria-hidden": "true" }, ordinal(index)),
      h(
        "div",
        null,
        h(
          "h3",
          { class: "gleanit-clause-title" },
          h(
            "button",
            {
              type: "button",
              class: "gleanit-pick",
              "aria-current": current ? "true" : null,
              "data-focus-key": `clause:${item.id}`,
              onclick: () => {
                this.#selectedId = current ? null : item.id;
                this.render();
              },
            },
            item.title,
          ),
        ),
        h("p", { class: "gleanit-clause-text" }, item.text),
      ),
    );
  }

  #deployment(items: readonly Directive[]): HTMLElement {
    const content: Child =
      items.length === 0
        ? situation({
            kind: "deployment-empty",
            tone: "neutral",
            word: "没有",
            title: "没有自带的约束",
            body: "这里没有，他只守自己的底线。",
            compact: true,
            headingLevel: 3,
          })
        : h(
            "div",
            { class: "gleanit-rail is-grid is-2", "data-role": "deployment" },
            ...items.map((item) =>
              h(
                "div",
                { class: "gleanit-cell", "data-entry": item.id },
                h("h3", { class: "gleanit-cell-title" }, item.title),
                h("p", null, item.text),
              ),
            ),
          );
    return h(
      "section",
      { class: "gleanit-view-section", "data-gleanit-lit": true, "aria-labelledby": "sea-baseline-deployment", "data-section": "deployment" },
      h(
        "div",
        { class: "gleanit-view-section-head" },
        h("h2", { class: "gleanit-view-section-title is-minor", id: "sea-baseline-deployment" }, "自带的约束"),
        h("p", { class: "gleanit-view-section-note" }, "装好就有的，他也不能改。"),
      ),
      content,
    );
  }

  #updateProvenance(data: Baseline): void {
    const item = data.directives.find((directive) => directive.id === this.#selectedId);
    if (!item) {
      this.#selectedId = null;
      this.defaultProvenance({
        facts: [
          { term: "条数", value: `他自己的 ${data.directives.length} 条，自带的 ${data.deployment.length} 条` },
        ],
      });
      return;
    }
    this.ctx.provenance(
      {
        title: item.title,
        lead: item.why === "" ? "他自己立下的。" : `他说：${item.why}`,
        facts: [{ term: "立下", value: formatDate(item.since_ms) }],
      },
      byData(this.body, "entry", item.id),
    );
  }
}
