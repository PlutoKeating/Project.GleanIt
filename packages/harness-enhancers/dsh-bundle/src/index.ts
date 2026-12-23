// GleanIt 接进 DeepSeek Harness（dsh）。
//
// 插件里不写业务逻辑：每个挂点都把 dsh 的事件改写成 `glit hook --host dsh` 认得的样子交给 glit，
// 工具经 dsh 自带的 MCP 客户端接到 `glit mcp --host dsh`。
//
//   1. 任何失败都放行：后台程序不在、超时、答复畸形，dsh 照常工作；
//   2. 子代理与后台任务里什么都不做；
//   3. 命令行冒充守卫是本地纯函数，后台程序不在时仍然成立。

import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { expandCommand, loadCommands, type SlashCommand } from "./commands.js";
import type {
  Agent,
  DshContext,
  PreStepDecision,
  PreToolDecision,
  UserMessage,
} from "./dsh-types.js";
import {
  HOST_ONLY_DENIAL,
  denyReasonFor,
  hookSessionOf,
  isSubagentSession,
  ownToolName,
  sessionCwd,
  shellTargetsOf,
  typedText,
} from "./guard.js";
import { HOOK_TIMEOUT_MS, runHook, type HookReply } from "./hook.js";

export const name = "gleanit";
export const inject = ["systemPrompt", "tools", "commands", "sessionPersistence"];

const HOST = "dsh";
const MCP_CLIENT = "@deepseek-ai/dsh-mcp-client";
/** 核心放在常规提示词之后。 */
const CORE_ORDER = 9_000;

/** 测试时可以替换的部分。 */
export interface ApplyOptions {
  readonly glit?: string;
  readonly commandsDir?: string;
  readonly mcpClient?: () => Promise<unknown>;
  readonly hookTimeoutMs?: number;
}

type Json = Record<string, unknown>;

/** `glit connect` 写下的 glit 路径。 */
function connectedGlit(): string {
  const raw = readFileSync(new URL("../glit.json", import.meta.url), "utf8");
  return (JSON.parse(raw) as { glit_bin: string }).glit_bin;
}

function hookOutput(reply: HookReply | null): Json {
  const specific = reply?.["hookSpecificOutput"];
  return typeof specific === "object" && specific !== null ? (specific as Json) : {};
}

function additionalContext(reply: HookReply | null): string {
  const context = hookOutput(reply)["additionalContext"];
  return typeof context === "string" ? context : "";
}

function denialReason(reply: HookReply | null): string | null {
  const output = hookOutput(reply);
  if (output["permissionDecision"] !== "deny") return null;
  const reason = output["permissionDecisionReason"];
  return typeof reason === "string" && reason !== "" ? reason : HOST_ONLY_DENIAL;
}

function sessionIdOf(agent: Agent): string {
  return agent.session.id ?? agent.session.header.id ?? "";
}

/** 附在用户那句话后面、给模型看的内容。来源标明是我们，不算用户说的。 */
function contextMessage(text: string): UserMessage {
  return Object.freeze({
    id: randomUUID(),
    role: "user" as const,
    content: Object.freeze([Object.freeze({ type: "text", text })]),
    source: Object.freeze({ kind: name, form: "recall" }),
  });
}

function registerCommands(ctx: DshContext, commands: readonly SlashCommand[]): void {
  for (const command of commands) {
    ctx.commands.register({
      name: command.name,
      description: command.description,
      ...(command.hint === undefined ? {} : { input: { hint: command.hint } }),
      handler: ({ agent, rawInput }) => {
        agent.followup(
          Object.freeze({
            id: randomUUID(),
            role: "user" as const,
            content: Object.freeze([
              Object.freeze({ type: "text", text: `/${command.name}${rawInput}`.trimEnd() }),
            ]),
            source: Object.freeze({ kind: "user" }),
          }),
        );
        return { kind: "success" };
      },
    });
  }
}

export async function apply(ctx: DshContext, options?: ApplyOptions): Promise<void> {
  if ((process.env["GLEANIT_MANAGED_RUN"] ?? "") !== "") return;

  const glit = options?.glit ?? connectedGlit();
  const commands = loadCommands(
    options?.commandsDir ?? fileURLToPath(new URL("../commands", import.meta.url)),
  );
  const hook = (event: Json): Promise<HookReply | null> =>
    runHook(event, {
      command: glit,
      args: ["hook", "--host", HOST],
      timeoutMs: options?.hookTimeoutMs ?? HOOK_TIMEOUT_MS,
    });

  /** 每个会话的核心；空串表示还没取到，下一句话再试。 */
  const cores = new WeakMap<Agent, string>();
  const startSession = async (agent: Agent, source: string): Promise<void> => {
    const reply = await hook({
      hook_event_name: "SessionStart",
      session_id: sessionIdOf(agent),
      cwd: sessionCwd(agent.session.header, process.cwd()),
      source,
    });
    cores.set(agent, additionalContext(reply));
  };

  /** dsh 把这段对话记在哪个文件里；还没落盘时没有。 */
  const transcriptOf = async (agent: Agent): Promise<Json> => {
    try {
      const path = (await ctx.sessionPersistence.stat(sessionIdOf(agent)))?.location?.path;
      return path === undefined ? {} : { transcript_path: path };
    } catch {
      return {};
    }
  };

  ctx.on("agent/created", async ({ agent, source }) => {
    if (isSubagentSession(agent.session.header) || sessionIdOf(agent) === "") return;
    cores.set(agent, "");
    agent.ctx.systemPrompt.context({
      name: "gleanit-core",
      order: CORE_ORDER,
      interpolate: false,
      text: () => cores.get(agent) ?? "",
    });
    await startSession(agent, source);
  });

  ctx.on("agent/pre-step", async (payload, next): Promise<PreStepDecision> => {
    const decision = await next();
    const { agent } = payload;
    const core = cores.get(agent);
    if (decision.kind === "reject" || core === undefined) return decision;
    const text = typedText(decision.messages);
    if (text === "") return decision;
    if (core === "") await startSession(agent, "startup");
    const reply = await hook({
      hook_event_name: "UserPromptSubmit",
      session_id: sessionIdOf(agent),
      cwd: sessionCwd(agent.session.header, process.cwd()),
      prompt: text,
      ...(await transcriptOf(agent)),
    });
    // 往事跟着带来它的那句话留在对话里：之后每次请求都在同一个位置，前缀缓存一直命中。
    const added = [additionalContext(reply), expandCommand(commands, text) ?? ""]
      .filter((part) => part.trim() !== "")
      .map(contextMessage);
    return added.length === 0
      ? decision
      : { ...decision, messages: [...decision.messages, ...added] };
  });

  ctx.on("tools/pre-execute", async (exec, next): Promise<PreToolDecision> => {
    const denial = denyReasonFor(exec.name, exec.arguments);
    if (denial !== null) return { kind: "deny", reason: denial };
    const session = hookSessionOf(exec, process.cwd());
    const watched = ownToolName(exec.name) !== null || shellTargetsOf(exec.name, exec.arguments).length > 0;
    if (watched && session !== null) {
      const reason = denialReason(
        await hook({
          hook_event_name: "PreToolUse",
          session_id: session.id,
          cwd: session.cwd,
          tool_name: exec.name,
          tool_input: exec.arguments ?? {},
        }),
      );
      if (reason !== null) return { kind: "deny", reason };
    }
    return next();
  });

  ctx.on("agent/turn-stopping", async ({ agent }) => {
    if (!cores.has(agent)) return;
    await hook({
      hook_event_name: "Stop",
      session_id: sessionIdOf(agent),
      ...(await transcriptOf(agent)),
    });
  });

  registerCommands(ctx, commands);

  try {
    const client = await (options?.mcpClient ?? (() => import(MCP_CLIENT)))();
    const home = process.env["GLEANIT_HOME"];
    await ctx.plugin(client, {
      transport: "stdio",
      serverName: name,
      command: glit,
      args: ["mcp", "--host", HOST],
      ...(home === undefined ? {} : { env: { GLEANIT_HOME: home } }),
    });
  } catch (error: unknown) {
    ctx.logger.warn(`gleanit: 工具没有接上（其余照常）：${String(error)}`);
  }
}
