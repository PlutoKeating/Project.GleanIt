import test from "node:test";
import assert from "node:assert/strict";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { apply } from "../lib/index.js";

// 测试里绝不能在后台真的去 GitHub 下载运行时：那会让进程一直挂着。
process.env["GLEANIT_DSH_NO_BOOTSTRAP"] = "1";
import type { DshContext, PromptContext } from "../lib/dsh-types.js";

interface FakeContexts {
  readonly handlers: Map<string, (...args: unknown[]) => unknown>;
  readonly contexts: PromptContext[];
  readonly mcp: { name: string; entry: Record<string, unknown> }[];
  readonly warnings: string[];
}

interface Fake {
  readonly ctx: DshContext;
  readonly fake: FakeContexts;
}

/** 一个只记录注册与监听的最小宿主上下文。 */
function fakeHost(): Fake {
  const fake: FakeContexts = { handlers: new Map(), contexts: [], mcp: [], warnings: [] };
  const ctx = {
    on(event: string, listener: (...args: unknown[]) => unknown): () => void {
      fake.handlers.set(event, listener);
      return () => {};
    },
    systemPrompt: {
      context(entry: PromptContext): () => void {
        fake.contexts.push(entry);
        return () => {};
      },
    },
    tools: {
      register(tool: unknown): void {
        fake.mcp.push({ name: (tool as { name?: string }).name ?? "unknown", entry: {} });
      }
    },
    logger: {
      warn(message: string): void {
        fake.warnings.push(message);
      },
    },
  } as unknown as DshContext;
  return { ctx, fake };
}

function listener(fake: FakeContexts, name: string): (...args: unknown[]) => unknown {
  const found = fake.handlers.get(name);
  if (found === undefined) throw new Error(`编程工具没有注册 ${name}`);
  return found;
}

/** 一个假的 `glit`：读掉 stdin 存档，然后答复一段核心。 */
function writeFakeGlit(dir: string, stdinLog: string): string {
  const path = join(dir, "glit");
  writeFileSync(
    path,
    [
      "#!/bin/sh",
      `cat > "${stdinLog}"`,
      `printf '%s' '{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"六条核心"}}'`,
      "",
    ].join("\n"),
    "utf8",
  );
  chmodSync(path, 0o755);
  return path;
}

function contextText(entry: PromptContext | undefined): string {
  if (entry === undefined) throw new Error("没有注册这个上下文");
  return typeof entry.text === "function" ? entry.text() : entry.text;
}

test("子代理会话不注入核心、不登记 MCP", async () => {
  const { ctx, fake } = fakeHost();
  apply(ctx, { locate: () => null, fallbackCwd: "/tmp" });
  const created = listener(fake, "agent/created");
  await created({
    agent: {
      session: { id: "s-sub", header: { id: "s-sub", origin: "subagent", delegationDepth: 1, cwd: "/w" } },
      ctx,
    },
    source: "startup",
  });
  assert.equal(fake.contexts.length, 0);
});

test("首轮请求组装前核心已有值，工作目录取自 session.header.cwd", async (t) => {
  if (process.platform === "win32") {
    t.skip("假 glit 是 POSIX shell 脚本");
    return;
  }
  const dir = mkdtempSync(join(tmpdir(), "glit-dsh-bundle-"));
  const stdinLog = join(dir, "stdin.json");
  const previousHome = process.env["GLEANIT_HOME"];
  process.env["GLEANIT_HOME"] = dir;
  try {
    const glit = writeFakeGlit(dir, stdinLog);
    const { ctx, fake } = fakeHost();
    apply(ctx, { locate: () => ({ path: glit, source: "env" }), fallbackCwd: "/fallback" });
    const created = listener(fake, "agent/created");
    await created({
      agent: {
        session: { id: "s-1", header: { id: "s-1", cwd: "/work/repo" } },
        ctx,
      },
      source: "startup",
    });

    assert.equal(fake.contexts.length, 2);
    const core = fake.contexts.find((entry) => entry.name === "gleanit-core");
    const recall = fake.contexts.find((entry) => entry.name === "gleanit-recall");
    // 关键：这里没有经过 pre-step，首轮组装时核心就已经在了。
    assert.equal(contextText(core), "六条核心");
    assert.equal(contextText(recall), "");

    // 工具由适配包直接注册；九个工具都在。
    assert.equal(fake.mcp.length, 10);

    const sent: unknown = JSON.parse(readFileSync(stdinLog, "utf8"));
    assert.deepEqual(sent, {
      hook_event_name: "SessionStart",
      session_id: "s-1",
      cwd: "/work/repo",
      source: "startup",
    });
  } finally {
    if (previousHome === undefined) delete process.env["GLEANIT_HOME"];
    else process.env["GLEANIT_HOME"] = previousHome;
    rmSync(dir, { recursive: true, force: true });
  }
});

test("没有 glit 时插件照样挂上，守卫仍然生效", async () => {
  const { ctx, fake } = fakeHost();
  apply(ctx, { locate: () => null, fallbackCwd: "/tmp" });
  assert.equal(fake.mcp.length, 0);
  assert.ok(fake.warnings.some((message) => message.includes("没找到 glit")));

  const guard = listener(fake, "tools/pre-execute");
  const denial = await guard({ name: "bash", arguments: { command: "glit hook --host dsh" } }, () =>
    Promise.resolve({ kind: "allow" }),
  );
  assert.deepEqual(denial, {
    kind: "deny",
    reason: "这些是编程工具自己调用的入口，不能在命令行里调用。要记住、纠正或忘掉什么，请用对应的工具，并由用户亲口说出来。",
  });
});

test("钩子失败时放行，不阻断编程工具", async () => {
  const { ctx, fake } = fakeHost();
  apply(ctx, { locate: () => ({ path: "/nonexistent/glit", source: "env" }), fallbackCwd: "/tmp" });
  const created = listener(fake, "agent/created");
  await created({
    agent: { session: { id: "s-2", header: { id: "s-2", cwd: "/w" } }, ctx },
    source: "startup",
  });
  // 核心为空（glit 不在），但注册仍在，宿主不受影响。
  const core = fake.contexts.find((entry) => entry.name === "gleanit-core");
  assert.equal(contextText(core), "");

  const step = listener(fake, "agent/pre-step");
  const decision = await step(
    {
      agent: { session: { id: "s-2", header: { id: "s-2", cwd: "/w" } }, ctx },
      messages: [{ source: { kind: "user" }, content: [{ type: "text", text: "你好" }] }],
      turn: 1,
      step: 1,
      signal: new AbortController().signal,
    },
    () => Promise.resolve({ kind: "enter", messages: [] }),
  );
  assert.deepEqual(decision, { kind: "enter", messages: [] });
});
