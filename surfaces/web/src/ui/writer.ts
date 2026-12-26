// 亲手写一段字：一个文本框、一个按钮。没写成时原因写在下面，字留在框里。
import type { ViewContext } from "../views/base.js";
import { h, redraw, uniqueId } from "./dom.js";
import { describeError } from "./situation.js";

export interface WriterOptions {
  ctx: ViewContext;
  role: string;
  label: string;
  submit: string;
  initial?: string;
  rows?: number;
  /** 空着就点了按钮时说的话。 */
  whenEmpty: string;
  save(text: string): Promise<void>;
  cancel?(): void;
}

export function writer(options: WriterOptions): HTMLFormElement {
  const { ctx, role } = options;
  const fieldId = uniqueId(role);
  const slot = h("div", { "data-role": `${role}-error` });
  const textarea = ctx.guard(
    h(
      "textarea",
      { id: fieldId, rows: options.rows ?? 2, "data-role": `${role}-text`, "data-focus-key": `${role}-text` },
      options.initial ?? "",
    ),
  );
  let busy = false;
  const fail = (message: string): void => {
    redraw(slot, [h("p", { class: "gleanit-field-hint is-amber" }, message)]);
    ctx.alert(message);
  };
  const form = h(
    "form",
    { class: "gleanit-clause-form", novalidate: true, "data-role": role },
    h(
      "div",
      { class: "gleanit-field" },
      h("label", { class: "gleanit-field-label", for: fieldId }, options.label),
      h("div", { class: "gleanit-input is-multiline" }, textarea),
    ),
    slot,
    h(
      "div",
      { class: "gleanit-actions" },
      ctx.guard(
        h(
          "button",
          { type: "submit", class: "gleanit-btn-outline is-compact", "data-focus-key": `${role}-submit` },
          options.submit,
        ),
      ),
      options.cancel
        ? h(
            "button",
            { type: "button", class: "gleanit-btn-text", "data-action": `${role}-cancel`, onclick: options.cancel },
            "取消",
          )
        : null,
    ),
  );
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (busy) return;
    const text = textarea.value.trim();
    if (text === "") {
      fail(options.whenEmpty);
      return;
    }
    busy = true;
    options
      .save(text)
      .catch((error: unknown) => fail(`没有写成：${describeError(error)}`))
      .finally(() => {
        busy = false;
      });
  });
  return form;
}
