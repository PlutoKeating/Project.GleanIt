import test from "node:test";
import assert from "node:assert/strict";
import { chmodSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { apply } from "../lib/index.js";
import { apply as applyManaged } from "../lib/managed.js";
import type { CommandDefinition, DshContext, PromptContext, UserMessage } from "../src/dsh-types.ts";

const commandsDir = fileURLToPath(new URL("../../claude-code-plugin/plugin/commands", import.meta.url));

type Listener = (...args: unknown[]) => Promise<unknown>;

/** 只记录注册与监听的最小 dsh。 */
function fakeDsh() {
  const handlers = new Map<string, Listener>();
  const prompts: PromptContext[] = [];
  const commands: CommandDefinition[] = [];
  const plugins: Record<string, unknown>[] = [];
  const warnings: string[] = [];
  const ctx = {
    on: (event: string, listener: Listener) => handlers.set(event, listener),
    plugin: async (_plugin: unknown, config: Record<string, unknown>) => plugins.push(config),
    systemPrompt: { context: (entry: PromptContext) => prompts.push(entry) },
    commands: { register: (command: CommandDefinition) => commands.push(command) },
    sessionPersistence: {
      stat: async (id: string) => ({ location: { kind: "jsonl", path: `/sessions/${id}.zstd` } }),
    },
    logger: { warn: (message: string) => warnings.push(message) },
  } as unknown as DshContext;
  const fire = (event: string, ...args: unknown[]): Promise<unknown> => {
    const listener = handlers.get(event);
    assert.ok(listener, `没有挂上 ${event}`);
    return listener(...args);
  };
  return { ctx, handlers, prompts, commands, plugins, warnings, fire };
}

/** 假 `glit`：把收到的事件逐行记下，按事件名答复。 */
function fakeGlit(): { path: string; events: () => Record<string, unknown>[] } {
  const dir = mkdtempSync(join(tmpdir(), "glit-dsh-"));
  const log = join(dir, "events");
  const path = join(dir, "glit");
  writeFileSync(
    path,
    `#!/bin/sh
event=$(cat)
printf '%s\\n' "$event" >> '${log}'
case "$event" in
  *SessionStart*) printf '%s' '{"hookSpecificOutput":{"additionalContext":"他是谁"}}' ;;
  *UserPromptSubmit*) printf '%s' '{"hookSpecificOutput":{"additionalContext":"相关的往事"}}' ;;
esac
`,
  );
  chmodSync(path, 0o755);
  return {
    path,
    events: () =>
      readFileSync(log, "utf8")
        .trim()
        .split("\n")
        .map((line) => JSON.parse(line) as Record<string, unknown>),
  };
}

const said = (text: string, kind = "user"): UserMessage => ({
  content: [{ type: "text", text }],
  source: { kind },
});

function agentOn(ctx: DshContext, header: Record<string, unknown> = {}) {
  const followups: UserMessage[] = [];
  const agent = {
    session: { id: "s-1", header: { id: "s-1", cwd: "/work/repo", ...header } },
    ctx,
    followup: (message: UserMessage) => followups.push(message),
  };
  return { agent, followups };
}

const step = async (dsh: ReturnType<typeof fakeDsh>, agent: unknown, messages: UserMessage[]) =>
  (await dsh.fire("agent/pre-step", { agent, messages }, async () => ({ kind: "enter", messages }))) as {
    messages: UserMessage[];
  };

const options = (glit: string) => ({ glit, commandsDir, mcpClient: async () => ({}) });

test("一轮对话：核心在开场就有，往事跟着用户那句话，记录位置一起交出去", async () => {
  const dsh = fakeDsh();
  const glit = fakeGlit();
  await apply(dsh.ctx, options(glit.path));
  const { agent } = agentOn(dsh.ctx);

  await dsh.fire("agent/created", { agent, source: "resume" });
  const core = dsh.prompts[0]?.text;
  assert.equal(typeof core === "function" ? core() : core, "他是谁");

  const entered = await step(dsh, agent, [said("我下周搬家")]);
  assert.deepEqual(
    entered.messages.map((m) => [m.source?.kind, m.content[0]?.text]),
    [
      ["user", "我下周搬家"],
      ["gleanit", "相关的往事"],
    ],
  );
  // 模型自己接着干活的步骤里没有用户的话，什么都不加。
  assert.equal((await step(dsh, agent, [said("后台通知", "job")])).messages.length, 1);
  await dsh.fire("agent/turn-stopping", { agent });

  assert.deepEqual(
    glit.events().map((e) => [e["hook_event_name"], e["source"] ?? e["transcript_path"]]),
    [
      ["SessionStart", "resume"],
      ["UserPromptSubmit", "/sessions/s-1.zstd"],
      ["Stop", "/sessions/s-1.zstd"],
    ],
  );
  assert.deepEqual(dsh.plugins[0]?.["args"], ["mcp", "--host", "dsh"]);
});

test("斜杠命令：对话里留下用户敲的原样，说明另外附上", async () => {
  const dsh = fakeDsh();
  await apply(dsh.ctx, options(fakeGlit().path));
  const { agent, followups } = agentOn(dsh.ctx);
  await dsh.fire("agent/created", { agent, source: "startup" });
  assert.equal(dsh.commands.length, 10);
  const remember = dsh.commands.find((c) => c.name === "gleanit-remember");
  assert.equal(remember?.input?.hint, "<要记住的事>");
  remember?.handler({ agent: agent as never, rawInput: " 发布日是周四 $& " });
  assert.equal(followups[0]?.content[0]?.text, "/gleanit-remember 发布日是周四 $&");
  assert.equal(followups[0]?.source?.kind, "user");

  const entered = await step(dsh, agent, followups);
  const added = entered.messages.at(-1);
  assert.equal(added?.source?.kind, "gleanit");
  assert.match(added?.content[0]?.text ?? "", /要记住的事：发布日是周四 \$&$/);
});

test("子代理里什么都不做", async () => {
  const dsh = fakeDsh();
  await apply(dsh.ctx, options("/nonexistent/glit"));
  const { agent } = agentOn(dsh.ctx, { origin: "subagent", delegationDepth: 1 });
  await dsh.fire("agent/created", { agent, source: "startup" });
  assert.equal(dsh.prompts.length, 0);
  assert.equal((await step(dsh, agent, [said("你好")])).messages.length, 1);
});

test("glit 不在时 dsh 照常工作，命令行守卫仍然成立", async () => {
  const dsh = fakeDsh();
  await apply(dsh.ctx, {
    ...options("/nonexistent/glit"),
    mcpClient: async () => {
      throw new Error("没有");
    },
  });
  assert.equal(dsh.warnings.length, 1);
  const { agent } = agentOn(dsh.ctx);
  await dsh.fire("agent/created", { agent, source: "startup" });
  assert.equal((await step(dsh, agent, [said("你好")])).messages.length, 1);
  const allow = async () => ({ kind: "allow" });
  const denied = await dsh.fire(
    "tools/pre-execute",
    { name: "bash", arguments: { command: "glit hook --host dsh" }, agent },
    allow,
  );
  assert.equal((denied as { kind: string }).kind, "deny");
  const passed = await dsh.fire("tools/pre-execute", { name: "bash", arguments: { command: "ls" }, agent }, allow);
  assert.deepEqual(passed, { kind: "allow" });
});

test("后台借用时不挂任何东西，工具只放行点名的", async () => {
  process.env["GLEANIT_MANAGED_RUN"] = "reflection";
  process.env["GLEANIT_MANAGED_TOOLS"] = "web_search";
  try {
    const dsh = fakeDsh();
    await apply(dsh.ctx, options("/nonexistent/glit"));
    assert.equal(dsh.handlers.size, 0);
    applyManaged(dsh.ctx);
    const allow = async () => ({ kind: "allow" });
    const ask = async (name: string) =>
      ((await dsh.fire("tools/pre-execute", { name, arguments: {} }, allow)) as { kind: string }).kind;
    assert.equal(await ask("web_search"), "allow");
    assert.equal(await ask("bash"), "deny");
  } finally {
    delete process.env["GLEANIT_MANAGED_RUN"];
    delete process.env["GLEANIT_MANAGED_TOOLS"];
  }
});
