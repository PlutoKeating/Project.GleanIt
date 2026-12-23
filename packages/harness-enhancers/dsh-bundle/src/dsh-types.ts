// DeepSeek Harness（dsh）宿主接口里本包用到的部分，按 dsh 0.3.0-rc.2 的公开声明手写。

/** 一条消息内容块；只读取文字块。 */
export interface ContentBlock {
  readonly type: string;
  readonly text?: string;
}

/** 用户身份的消息。用户亲手输入的来源是 `user`，其余来源一律不算。 */
export interface UserMessage {
  readonly id?: string;
  readonly role?: "user";
  readonly content: readonly ContentBlock[];
  readonly source?: { readonly kind?: string; readonly form?: string };
}

/** 会话头：工作目录、来源与委派深度。 */
export interface SessionHeader {
  readonly id?: string;
  readonly cwd?: string;
  readonly origin?: string;
  readonly delegationDepth?: number;
}

export interface Session {
  readonly id?: string;
  readonly header: SessionHeader;
}

export interface Agent {
  readonly session: Session;
  /** agent 作用域上下文：在这里注册的提示词随 agent 释放。 */
  readonly ctx: DshContext;
  /** 排一句新的用户消息，并让模型开始处理。 */
  followup(message: UserMessage): void;
}

export interface PromptContext {
  readonly name: string;
  readonly order: number;
  /** `false` 表示按字面送出，不解析提示词变量。 */
  readonly interpolate?: boolean;
  readonly text: string | (() => string);
}

/** 一次工具调用。 */
export interface ToolExecution {
  readonly name: string;
  readonly arguments: unknown;
  readonly agent?: Agent;
}

export type PreToolDecision =
  | { readonly kind: "allow" }
  | { readonly kind: "deny"; readonly reason: string };

export type PreStepDecision =
  | { readonly kind: "reject" }
  | {
      readonly kind: "enter";
      readonly messages: readonly UserMessage[];
      readonly startsRequestSeries?: true;
    };

export interface AgentCreatedPayload {
  readonly agent: Agent;
  /** `startup`、`resume`、`clear` 或 `compact`。 */
  readonly source: string;
}

export interface PreStepPayload {
  readonly agent: Agent;
  readonly messages: readonly UserMessage[];
}

export interface TurnStoppingPayload {
  readonly agent: Agent;
}

export interface CommandInvocation {
  readonly agent: Agent;
  /** 命令名之后的原文，含分隔用的空白。 */
  readonly rawInput: string;
}

export interface CommandDefinition {
  readonly name: string;
  readonly description: string;
  readonly input?: { readonly hint: string };
  readonly handler: (invocation: CommandInvocation) => { readonly kind: "success" };
}

export interface DshContext {
  on(event: "agent/created", listener: (payload: AgentCreatedPayload) => Promise<void>): unknown;
  on(
    event: "agent/pre-step",
    listener: (payload: PreStepPayload, next: () => Promise<PreStepDecision>) => Promise<PreStepDecision>,
  ): unknown;
  on(event: "agent/turn-stopping", listener: (payload: TurnStoppingPayload) => Promise<void>): unknown;
  on(
    event: "tools/pre-execute",
    listener: (exec: ToolExecution, next: () => Promise<PreToolDecision>) => Promise<PreToolDecision>,
    options?: { readonly prepend?: boolean },
  ): unknown;
  /** 在当前插件之下挂一个子插件。 */
  plugin(plugin: unknown, config: unknown): PromiseLike<unknown>;
  readonly systemPrompt: { context(context: PromptContext): unknown };
  readonly commands: { register(command: CommandDefinition): unknown };
  readonly sessionPersistence: {
    stat(id: string): Promise<{ readonly location?: { readonly kind: string; readonly path?: string } } | undefined>;
  };
  readonly logger: { warn(message: string): void };
}
