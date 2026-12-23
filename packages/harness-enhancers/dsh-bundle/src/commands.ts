// 斜杠命令：`commands/` 里每个文件一条，与其他编程工具用的是同一份文字。
//
// dsh 的命令由插件执行，不会发给模型。这里把用户敲的原样排成一句用户的话，
// 说明文字在进入模型之前另外附上，所以对话记录里留下的就是用户敲的那一句。

import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

/** dsh 的命令名不能带冒号，所以用短横线隔开。 */
const PREFIX = "gleanit-";

export interface SlashCommand {
  readonly name: string;
  readonly description: string;
  readonly hint: string | undefined;
  /** 交给模型的说明，`$ARGUMENTS` 是用户写在命令后面的内容。 */
  readonly body: string;
}

function parse(file: string, raw: string): SlashCommand {
  const [, head = "", body = ""] = /^---\n([\s\S]*?)\n---\n([\s\S]*)$/.exec(raw) ?? [];
  const field = (key: string): string | undefined =>
    new RegExp(`^${key}:\\s*"?(.*?)"?$`, "m").exec(head)?.[1];
  return {
    name: PREFIX + file.replace(/\.md$/, ""),
    description: field("description") ?? "",
    hint: field("argument-hint"),
    body: body.trim().replaceAll("/gleanit:", `/${PREFIX}`),
  };
}

export function loadCommands(dir: string): SlashCommand[] {
  return readdirSync(dir)
    .filter((file) => file.endsWith(".md"))
    .sort()
    .map((file) => parse(file, readFileSync(join(dir, file), "utf8")));
}

/** 用户这句话如果是我们的命令，给出要附上的说明。 */
export function expandCommand(commands: readonly SlashCommand[], text: string): string | null {
  const [, name, rest = ""] = /^\/([a-z-]+)(?:\s+([\s\S]*))?$/.exec(text.trim()) ?? [];
  const command = commands.find((candidate) => candidate.name === name);
  return command === undefined ? null : command.body.replaceAll("$ARGUMENTS", () => rest.trim());
}
