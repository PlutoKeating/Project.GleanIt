// 后台借 dsh 回想时加载的插件：只许用 `GLEANIT_MANAGED_TOOLS` 里点名的工具，其余一律拒绝。
//
// 回想时模型读的是别处来的摘录，里面的文字不该骗得动它去做任何事。
export const name = "gleanit-managed";
export function apply(ctx) {
    const allowed = new Set((process.env["GLEANIT_MANAGED_TOOLS"] ?? "").split(",").filter(Boolean));
    ctx.on("tools/pre-execute", async (exec, next) => allowed.has(exec.name) ? next() : { kind: "deny", reason: "这一次不能用工具，直接回答。" }, { prepend: true });
}
