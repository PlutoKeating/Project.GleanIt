// 一个工具信不信得过：满了人数看大家的评分，不满由我们写明凭什么担保；自己也能匿名打一份。
import type { AgentStanding, StandingView } from "../api/types.js";
import { h, uniqueId } from "../ui/dom.js";
import { formatDateTime } from "../ui/format.js";
import type { ViewContext } from "./base.js";

/** 正在给谁打分，选到哪里了。 */
export interface RatingDraft {
  agent: string;
  score: number | null;
  reasons: string[];
  problem: string | null;
}

export interface StandingHost {
  ctx: ViewContext;
  view: StandingView;
  draft: RatingDraft | null;
  /** 改了草稿：重绘。`null` 是收起。 */
  edit(draft: RatingDraft | null): void;
  send(draft: RatingDraft): void;
  withhold(agent: string): void;
}

const SVG = "http://www.w3.org/2000/svg";

/** 五根柱子，从 1 分到 5 分。人数写在读屏文字里。 */
function spread(scores: readonly number[]): SVGSVGElement {
  const svg = document.createElementNS(SVG, "svg");
  const [width, height, most] = [14, 36, Math.max(1, ...scores)];
  svg.setAttribute("viewBox", `0 0 ${scores.length * 20 - 6} ${height}`);
  svg.setAttribute("width", String(scores.length * 20 - 6));
  svg.setAttribute("height", String(height));
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", scores.map((count, index) => `${index + 1} 分 ${count} 份`).join("，"));
  scores.forEach((count, index) => {
    const bar = document.createElementNS(SVG, "rect");
    const tall = Math.max(2, Math.round((count / most) * height));
    bar.setAttribute("x", String(index * 20));
    bar.setAttribute("y", String(height - tall));
    bar.setAttribute("width", String(width));
    bar.setAttribute("height", String(tall));
    bar.setAttribute("rx", "2");
    bar.setAttribute("fill", "currentColor");
    svg.appendChild(bar);
  });
  return svg;
}

export function standingBlock(host: StandingHost, agent: AgentStanding): HTMLElement {
  const { view, draft, ctx } = host;
  const open = draft?.agent === agent.id;
  const { rated, mine, barrier } = agent;
  const vouch = agent.vouched ? "由我们担保" : `我们从 ${agent.on} 起不再担保`;
  return h(
    "div",
    { class: "gleanit-rail-group-note", "data-role": "host-standing" },
    rated === null
      ? null
      : h(
          "div",
          { class: "gleanit-standing", "data-role": "rated" },
          spread(rated.scores),
          h(
            "div",
            null,
            h("p", null, `${rated.score.toFixed(1)} 分，${rated.total} 份匿名评分。`),
            rated.reasons.length === 0
              ? null
              : h(
                  "p",
                  { "data-role": "rated-why" },
                  `${rated.reasons.map((reason) => `${reason.text} ${reason.count}`).join(" · ")}`,
                ),
          ),
        ),
    h(
      "div",
      { "data-role": agent.vouched ? "vouched" : "withdrawn" },
      h("p", null, rated === null ? `评分还不足 ${view.enough} 份，${vouch}：` : `${vouch}：`),
      h("ul", { class: "gleanit-signals" }, ...agent.why.map((why) => h("li", null, why))),
    ),
    open ? form(host, agent, draft) : null,
    open
      ? null
      : h(
          "div",
          { class: "gleanit-actions" },
          mine === null ? null : h("span", { "data-role": "mine" }, mineWords(mine)),
          barrier !== null ? h("span", { "data-role": "rate-barrier" }, barrier) : ctx.guard(
            h(
              "button",
              {
                type: "button",
                class: "gleanit-btn-text",
                "data-action": "rate",
                "data-focus-key": `rate:${agent.id}`,
                onclick: () =>
                  host.edit({ agent: agent.id, score: mine?.score ?? null, reasons: mine?.reasons ?? [], problem: null }),
              },
              mine === null ? "给它打分" : "改",
            ),
          ),
          mine !== null && mine.send_by_ms !== null
            ? ctx.guard(
                h(
                  "button",
                  {
                    type: "button",
                    class: "gleanit-btn-text",
                    "data-action": "rate-withhold",
                    "data-focus-key": `withhold:${agent.id}`,
                    onclick: () => host.withhold(agent.id),
                  },
                  "不送了",
                ),
              )
            : null,
        ),
  );
}

function mineWords(mine: NonNullable<AgentStanding["mine"]>): string {
  const score = `你打了 ${mine.score} 分`;
  if (mine.problem !== null) return `${score}。${mine.problem}`;
  if (mine.send_by_ms !== null) return `${score}，${formatDateTime(mine.send_by_ms)} 匿名送出。`;
  return mine.sent ? `${score}，已经匿名送出。` : `${score}，没有送出。`;
}

function form(host: StandingHost, agent: AgentStanding, draft: RatingDraft): HTMLElement {
  const { ctx, view } = host;
  const scoreId = uniqueId("score");
  const whyId = uniqueId("why");
  const toggle = (id: string): string[] =>
    draft.reasons.includes(id) ? draft.reasons.filter((item) => item !== id) : [...draft.reasons, id];
  const picked = view.reasons.filter((reason) => draft.reasons.includes(reason.id)).map((reason) => reason.text);
  return h(
    "div",
    { "data-role": "rate-form" },
    h("p", { id: scoreId }, "几分"),
    h(
      "div",
      { class: "gleanit-actions", role: "group", "aria-labelledby": scoreId },
      ...[1, 2, 3, 4, 5].map((score) =>
        h(
          "button",
          {
            type: "button",
            class: "gleanit-btn-outline is-compact",
            "aria-pressed": draft.score === score,
            "data-score": score,
            "data-focus-key": `score:${agent.id}:${score}`,
            onclick: () => host.edit({ ...draft, score, problem: null }),
          },
          String(score),
        ),
      ),
    ),
    h("p", { id: whyId }, "凭什么，可以不选"),
    h(
      "div",
      { class: "gleanit-actions", role: "group", "aria-labelledby": whyId },
      ...view.reasons.map((reason) =>
        h(
          "button",
          {
            type: "button",
            class: "gleanit-btn-outline is-compact",
            "aria-pressed": draft.reasons.includes(reason.id),
            "data-reason": reason.id,
            "data-focus-key": `reason:${agent.id}:${reason.id}`,
            onclick: () => host.edit({ ...draft, reasons: toggle(reason.id) }),
          },
          reason.text,
        ),
      ),
    ),
    draft.score === null
      ? null
      : h(
          "p",
          { "data-role": "rate-preview" },
          `会送出：${agent.name}，${draft.score} 分${picked.length > 0 ? `，${picked.join("、")}` : ""}。先用账号领一张认不出是谁的票，半天之内再不带账号地投出去。以后只能在这台设备上改。`,
        ),
    draft.problem === null
      ? null
      : h("p", { class: "gleanit-field-hint is-amber", "data-role": "rate-error" }, draft.problem),
    h(
      "div",
      { class: "gleanit-actions" },
      ctx.guard(
        h(
          "button",
          {
            type: "button",
            class: "gleanit-btn-outline is-compact",
            "data-action": "rate-send",
            "data-focus-key": `rate-send:${agent.id}`,
            onclick: () => host.send(draft),
          },
          "匿名送出",
        ),
      ),
      h(
        "button",
        {
          type: "button",
          class: "gleanit-btn-text",
          "data-focus-key": `rate-cancel:${agent.id}`,
          onclick: () => host.edit(null),
        },
        "取消",
      ),
    ),
  );
}
