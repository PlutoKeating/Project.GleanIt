import type { Lang } from "~/i18n/core";
import type { RailCell } from "~/lib/content";

export type HomeMessages = {
  metaTitle: string;
  metaDescription: string;
  hero: { title: string; lead: string; start: string; docs: string; meta: string };
  stage: { label: string; cells: RailCell[] };
  examples: { title: string; lead: string; cells: RailCell[] };
  control: { title: string; lead: string; cells: RailCell[]; all: string };
  close: { title: string; note: string; install: string; download: string };
};

const zh: HomeMessages = {
  metaTitle: "GleanIt · 少重复交代背景",
  metaDescription: "让你常用的 AI 工具记住重要偏好，换个会话也能接着做事。GleanIt 接入 Claude Code、Codex、OpenCode，你仍在那里对话。",
  hero: {
    title: "少重复交代背景",
    lead: "让 AI 记住重要偏好，换个会话也能接着做事。GleanIt 接入你已有的 Claude Code、Codex、OpenCode 等工具，你仍在那里对话。",
    start: "在 Linux 上开始",
    docs: "阅读使用指南",
    meta: "先安装，再接入你常用的 AI 工具",
  },
  stage: {
    label: "示例：记住一次，下次用上",
    cells: [
      { title: "这次，告诉 AI", text: "记住：给我写邮件时，先说结论，控制在三段以内。", line: { kind: "note", text: "使用示例 · 在已接入的工具里" } },
      { title: "下次，不必重新交代", text: "新开会话说“帮我回复这封邮件”，AI 可以带着这条偏好起草，你少改一遍格式。", accent: true, line: { kind: "note", text: "示意结果，仍需你检查内容" } },
    ],
  },
  examples: {
    title: "把时间留给更重要的事",
    lead: "以下是使用示例，不是客户实测。保存相关记忆后，下次对话可以用上；具体回答仍取决于你使用的工具和模型。",
    cells: [
      { title: "写作，少改一遍", text: "告诉 AI：“记住：周报按进展、阻碍、下一步来写。”", line: { kind: "note", text: "下次写周报 → 沿用你的结构，把精力放在内容上。" } },
      { title: "项目，接着往下做", text: "告诉 AI：“记住：这次网站改版先做中文，英文等文案确认后再做。”", line: { kind: "note", text: "下次继续改版 → 带上已定的顺序，不必从头解释。" } },
      { title: "计划，顾及你的习惯", text: "告诉 AI：“记住：周四下午留给专注工作，不排会。”", line: { kind: "note", text: "下次讨论一周安排 → 可以参考这个偏好；不会替你自动改日历。" } },
    ],
  },
  control: {
    title: "记住什么，你说了算",
    lead: "记忆保存在你的设备上。用于回答的相关内容会交给你接入的 AI 工具，后续如何处理也取决于该工具和模型服务。",
    cells: [
      { title: "可以改口", text: "偏好变了就说“纠正一下”；不想再聊可以说“别再提”，也可以要求忘掉。", href: "/docs/guide/in-host" },
      { title: "可以追问", text: "问“你凭什么这么说”，查看记忆的来源。记错的内容不必一直沿用。", href: "/docs/guide/governance" },
      { title: "可以带走", text: "导出可读的记忆副本，自己保存。换设备前先看迁移说明与当前支持范围。", href: "/docs/guide/export" },
    ],
    all: "查看记忆管理指南",
  },
  close: {
    title: "先从一条偏好开始",
    note: "选择 Linux 版本并安装，按指南确认工具接入，再说一句“记住”。新开会话问一问，看看这条偏好是否用上了。",
    install: "查看安装步骤",
    download: "选择版本",
  },
};

const en: HomeMessages = {
  metaTitle: "GleanIt · Less explaining, more continuity",
  metaDescription: "Let your AI tools remember important preferences and pick up where you left off. GleanIt connects to Claude Code, Codex and OpenCode. You keep chatting there.",
  hero: {
    title: "Less explaining. More continuity.",
    lead: "Let AI remember important preferences and pick up where you left off in a new session. GleanIt connects to tools you already use, including Claude Code, Codex and OpenCode. You keep chatting there.",
    start: "Start on Linux",
    docs: "Read the guide",
    meta: "Install, then connect your usual AI tool",
  },
  stage: {
    label: "Example: remember it once, use it next time",
    cells: [
      { title: "This time, tell AI", text: "Remember: when drafting emails for me, lead with the conclusion and keep it under three paragraphs.", line: { kind: "note", text: "Example · in a connected tool" } },
      { title: "Next time, skip the recap", text: "Start a new session with “Help me reply to this email.” AI can use that preference in its draft, saving you a formatting pass.", accent: true, line: { kind: "note", text: "Illustrative result; still review the content" } },
    ],
  },
  examples: {
    title: "Spend less time repeating yourself",
    lead: "Examples, not customer test results. Once saved, relevant memories can help in your next conversation. The actual answer still depends on your tool and model.",
    cells: [
      { title: "Writing, with fewer edits", text: "Tell AI: “Remember: structure my weekly report as progress, blockers and next steps.”", line: { kind: "note", text: "Next time you write a report → reuse your structure and focus on the content." } },
      { title: "Projects, without the recap", text: "Tell AI: “Remember: for this website update, do Chinese first. English comes after the copy is approved.”", line: { kind: "note", text: "Next time you resume → bring back the agreed order instead of explaining it again." } },
      { title: "Plans that fit your habits", text: "Tell AI: “Remember: keep Thursday afternoons free of meetings for focused work.”", line: { kind: "note", text: "Next time you discuss your week → use this preference; it does not change your calendar for you." } },
    ],
  },
  control: {
    title: "You decide what stays",
    lead: "Memories live on your devices. Relevant content used in an answer is shared with your connected AI tool; its handling also depends on that tool and model service.",
    cells: [
      { title: "Change your mind", text: "Say “correct that” when a preference changes. Ask it to stop bringing something up, or to forget it.", href: "/docs/guide/in-host" },
      { title: "Ask where it came from", text: "Ask “Why do you say that?” to see the memory's source. A mistaken memory need not keep shaping your answers.", href: "/docs/guide/governance" },
      { title: "Take a copy with you", text: "You can export a readable copy of your memories. Before switching devices, check the migration guide and current support.", href: "/docs/guide/export" },
    ],
    all: "Read about managing memories",
  },
  close: {
    title: "Start with one preference",
    note: "Choose a Linux release and install it. Follow the guide to check your tool connection, then say “remember”. Ask in a new session to see whether the preference is used.",
    install: "See installation steps",
    download: "Choose a release",
  },
};

export const messages: Record<Lang, HomeMessages> = { zh, en };
