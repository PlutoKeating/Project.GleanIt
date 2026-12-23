// GleanIt 接进 OpenCode（v2 插件）。
//
// 插件里不写逻辑：每个挂点都把 OpenCode 的事件改写成 `glit hook --host opencode` 认得的样子交给 glit，
// 工具一律经 `glit mcp`。任何失败都放行——我们坏了，OpenCode 照常能用。
// 受管运行（守护进程自己拉起的宿主）与子代理会话里什么都不做。

import { spawn } from "node:child_process";

const GLIT_BIN = "{{GLIT_BIN_RAW}}";
const HOST = "opencode";
const HOOK_TIMEOUT_MS = 4_000;

type Json = Record<string, unknown>;

interface Registration {
  readonly dispose: () => Promise<void>;
}

interface SystemPart {
  type: "text";
  text: string;
}

interface PromptEvent {
  readonly sessionID: string;
  prompt: { text?: string };
  /** 随这条消息存进会话；之后每次请求都能从消息上读回来，不会发给模型。 */
  metadata?: Json;
}

interface RequestMessage {
  readonly role: string;
  readonly content: readonly unknown[];
  readonly metadata?: Json;
}

interface ContextEvent {
  readonly sessionID: string;
  system: SystemPart[];
  messages: RequestMessage[];
}

interface IdleEvent {
  readonly sessionID: string;
}

interface ToolBeforeEvent {
  tool: string;
  readonly sessionID: string;
  input: unknown;
}

interface McpEditor {
  set(name: string, config: { type: "local"; command: string[] }): void;
}

interface PluginContext {
  readonly location?: { readonly directory?: string };
  readonly session: {
    hook(name: "prompt", callback: (event: PromptEvent) => Promise<void>): Promise<Registration>;
    hook(name: "context", callback: (event: ContextEvent) => Promise<void>): Promise<Registration>;
    hook(name: "experimental.idle", callback: (event: IdleEvent) => Promise<void>): Promise<Registration>;
    get(input: { sessionID: string }): Promise<{ parentID?: string | null }>;
  };
  readonly tool: {
    hook(name: "execute.before", callback: (event: ToolBeforeEvent) => Promise<void>): Promise<Registration>;
  };
  readonly mcp: {
    transform(callback: (editor: McpEditor) => void): Promise<Registration>;
  };
}

/** 往事记在带来它的那条消息的 metadata 里，用这个名字。 */
const RECALL_KEY = "gleanit.recall";

function managed(): boolean {
  return (process.env["GLEANIT_MANAGED_RUN"] ?? "") !== "";
}

/** 把一个事件交给 `glit hook`，拿回它的答复；超时、出错、没有答复都当作没有。 */
function glitHook(event: Json): Promise<Json | null> {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (value: Json | null): void => {
      if (!settled) {
        settled = true;
        resolve(value);
      }
    };
    try {
      const child = spawn(GLIT_BIN, ["hook", "--host", HOST], { stdio: ["pipe", "pipe", "ignore"] });
      const timer = setTimeout(() => {
        child.kill();
        finish(null);
      }, HOOK_TIMEOUT_MS);
      let out = "";
      child.stdout.setEncoding("utf8");
      child.stdout.on("data", (chunk: string) => {
        out += chunk;
      });
      child.on("error", () => {
        clearTimeout(timer);
        finish(null);
      });
      child.on("close", () => {
        clearTimeout(timer);
        const text = out.trim();
        if (text === "") return finish(null);
        try {
          const parsed: unknown = JSON.parse(text);
          finish(typeof parsed === "object" && parsed !== null ? (parsed as Json) : null);
        } catch {
          finish(null);
        }
      });
      child.stdin.end(JSON.stringify(event));
    } catch {
      finish(null);
    }
  });
}

function additionalContext(reply: Json | null): string {
  const specific = reply?.["hookSpecificOutput"];
  if (typeof specific !== "object" || specific === null) return "";
  const context = (specific as Json)["additionalContext"];
  return typeof context === "string" ? context : "";
}

function denialReason(reply: Json | null): string | null {
  const specific = reply?.["hookSpecificOutput"];
  if (typeof specific !== "object" || specific === null) return null;
  const decision = (specific as Json)["permissionDecision"];
  const reason = (specific as Json)["permissionDecisionReason"];
  return decision === "deny" ? (typeof reason === "string" ? reason : "已拒绝") : null;
}

/** OpenCode 给 MCP 工具起的名字形如 `gleanit_recall`：改写成 glit 认得的 `mcp__gleanit__recall`。 */
function ownToolName(tool: string): string | null {
  for (const prefix of ["gleanit_", "mcp__gleanit__"]) {
    if (tool.startsWith(prefix) && tool.length > prefix.length) {
      return `mcp__gleanit__${tool.slice(prefix.length)}`;
    }
  }
  return null;
}

function commandOf(input: unknown): string | null {
  if (typeof input !== "object" || input === null) return null;
  const command = (input as Json)["command"];
  if (typeof command === "string") return command;
  if (Array.isArray(command)) return command.filter((part) => typeof part === "string").join(" ");
  return null;
}

export default {
  id: "gleanit",
  async setup(ctx: PluginContext): Promise<void> {
    if (managed()) return;
    const cwd = ctx.location?.directory ?? process.cwd();
    const sessions = new Map<string, string>();

    const isChild = async (sessionID: string): Promise<boolean> => {
      try {
        const session = await ctx.session.get({ sessionID });
        return Boolean(session.parentID);
      } catch {
        return false;
      }
    };

    try {
      await ctx.mcp.transform((editor) => {
        editor.set("gleanit", { type: "local", command: [GLIT_BIN, "mcp", "--host", HOST] });
      });
    } catch {
      // 工具接不上不影响其余挂点。
    }

    await ctx.session.hook("prompt", async (event) => {
      if (await isChild(event.sessionID)) return;
      if (!sessions.has(event.sessionID)) {
        const start = await glitHook({
          hook_event_name: "SessionStart",
          session_id: event.sessionID,
          cwd,
          source: "startup",
        });
        // 没拿到就不记，下一句话再试。
        const core = additionalContext(start);
        if (core.trim() !== "") sessions.set(event.sessionID, core);
      }
      const text = event.prompt.text ?? "";
      if (text.trim() === "") return;
      const submitted = await glitHook({
        hook_event_name: "UserPromptSubmit",
        session_id: event.sessionID,
        cwd,
        prompt: text,
      });
      const recall = additionalContext(submitted);
      if (recall.trim() !== "") event.metadata = { ...event.metadata, [RECALL_KEY]: recall };
    });

    // 核心放在 system 里，压缩丢不了，整个会话不变。往事跟着带来它的那条消息走：
    // 每次请求都在同一个位置、同样的内容，厂商按前缀匹配的缓存才一直命中。
    await ctx.session.hook("context", async (event) => {
      const core = sessions.get(event.sessionID);
      if (core !== undefined) event.system.push({ type: "text", text: core });
      event.messages = event.messages.map((message) => {
        const recall = message.metadata?.[RECALL_KEY];
        return message.role === "user" && typeof recall === "string"
          ? { ...message, content: [...message.content, { type: "text", text: recall }] }
          : message;
      });
    });

    await ctx.tool.hook("execute.before", async (event) => {
      const own = ownToolName(event.tool);
      const command = commandOf(event.input);
      if (own === null && command === null) return;
      const reply = await glitHook({
        hook_event_name: "PreToolUse",
        session_id: event.sessionID,
        cwd,
        tool_name: own ?? event.tool,
        tool_input: event.input ?? {},
      });
      const denied = denialReason(reply);
      if (denied !== null) throw new Error(denied);
    });

    await ctx.session.hook("experimental.idle", async (event) => {
      if (await isChild(event.sessionID)) return;
      await glitHook({ hook_event_name: "Stop", session_id: event.sessionID, cwd });
    });
  },
};
