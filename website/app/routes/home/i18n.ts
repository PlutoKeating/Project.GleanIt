import type { Feat } from "~/components/Family";
import type { Lang } from "~/i18n/core";

type Head = { eyebrow: string; title: string; text: string };

export type HomeMessages = {
  metaTitle: string;
  metaDescription: string;
  hero: { title: string; lead: string; download: string; docs: string; meta: string };
  how: Head & {
    saidLabel: string;
    said: string;
    quote: [string, string];
    gotLabel: string;
    project: string;
    ask: string;
    rows: [string, string][];
    moreLabel: string;
    more: [string, string][];
  };
  features: Head & { cells: Feat[] };
  control: Head & { cells: Feat[] };
  faq: Head & { items: [string, string][] };
  start: { eyebrow: string; title: string; text: string; extra: string };
};

const zh: HomeMessages = {
  metaTitle: "GleanIt · 少重复交代背景",
  metaDescription: "让你常用的 AI 工具记住重要偏好，换个会话也能接着做事。GleanIt 接入 Claude Code、Codex、OpenCode，你仍在那里对话。",
  hero: {
    title: "少重复交代背景",
    lead: "让 AI 记住重要偏好，换个会话也能接着做事。你仍在 Claude Code、Codex、OpenCode 里对话。",
    download: "下载",
    docs: "使用指南",
    meta: "免费，源码公开 · Linux x64 与 arm64 · 记忆存在你自己的设备上",
  },
  how: {
    eyebrow: "怎么用",
    title: "说一次，下次用上",
    text: "在你平时用的工具里说一句「记住」。换个会话，它会带着这条偏好做事。",
    saidLabel: "这次，你说",
    said: "记住：给我写邮件时，先说结论，控制在三段以内。",
    quote: ["「", "」"],
    gotLabel: "下次，新开一个会话",
    project: "使用示例",
    ask: "帮我回复这封邮件",
    rows: [["带上的", "先说结论，控制在三段以内。"], ["做出的", "一封结论在前的草稿，你少改一遍格式。"]],
    moreLabel: "想法变了，接着说一句",
    more: [["纠正一下", "换成新的说法，旧的留作历史"], ["别再提", "以后不再主动提起"], ["忘掉这条", "彻底抹掉，不能恢复"]],
  },
  features: {
    eyebrow: "能做什么",
    title: "把时间留给更重要的事",
    text: "写作、项目和计划三张是使用示例。具体回答仍取决于你使用的工具和模型。",
    cells: [
      { title: "写作，少改一遍", text: "「记住：周报按进展、阻碍、下一步来写。」下次写周报，沿用你的结构，把精力放在内容上。" },
      { title: "项目，接着往下做", text: "「记住：这次网站改版先做中文，英文等文案确认后再做。」下次继续，不必从头解释。" },
      { title: "计划，顾及你的习惯", text: "「记住：周四下午留给专注工作，不排会。」下次讨论一周安排可以参考；不会替你自动改日历。" },
      { title: "接上你已经在用的工具", text: "Claude Code、Codex、OpenCode 和 DeepSeek Harness 共用同一份记忆，换个工具也带得走。" },
      { title: "几台设备，同一份记忆", text: "设备之间直接连接，端到端加密。我们的服务器没有能读的一份。" },
      { title: "自己越长越懂你", text: "你离开一阵之后，它会回想最近的相处，把值得留的记下来。" },
    ],
  },
  control: {
    eyebrow: "记忆怎么管",
    title: "记住什么，你说了算",
    text: "记忆保存在你的设备上。用于回答的相关内容会交给你接入的 AI 工具，后续如何处理也取决于该工具和模型服务。",
    cells: [
      { title: "可以改口", text: "偏好变了就说「纠正一下」；不想再聊可以说「别再提」，也可以要求忘掉。", link: { text: "在工具里怎么说", href: "/docs/guide/in-host" } },
      { title: "可以追问", text: "问「你凭什么这么说」，查看记忆的来源。记错的内容不必一直沿用。", link: { text: "在仪表盘里查看", href: "/docs/guide/governance" } },
      { title: "可以带走", text: "导出可读的记忆副本，自己保存，也能从那一份恢复。", link: { text: "怎样带走与恢复", href: "/docs/guide/export" } },
    ],
  },
  faq: {
    eyebrow: "常见问题",
    title: "常见问题",
    text: "没找到答案？页面底部有使用文档、隐私政策和条款与条件。",
    items: [
      ["要花钱吗？", "GleanIt 免费，源码公开，由 Causally Inc. 开发和运营。它借用你已经装好的 AI 工具，模型的费用由你和它的服务商结算。"],
      ["记忆存在哪里？你们看得到吗？", "存在你自己的设备上。我们的服务器只有账号、设备和连接需要的信息，没有记忆正文，见[隐私政策](/privacy)。"],
      ["哪些内容会交给 AI 工具？", "和你当前这句话相关的那几条。认得出的姓名、电话、邮箱、地址和密码会先在本机换成代号；你主动查一条往事时，给的是原文。"],
      ["需要注册账号吗？", "只在一台电脑上用，不需要。要在几台设备之间同步，再用 Causally 账号登录。"],
      ["能在哪些系统上用？", "现在有 Linux x64 和 arm64 的安装包，一行命令装好。"],
    ],
  },
  start: {
    eyebrow: "开始用",
    title: "先从一条偏好开始",
    text: "装好之后说一句「记住」，新开会话问一问，看看它用上了没有。",
    extra: "怎样接上你的工具",
  },
};

const en: HomeMessages = {
  metaTitle: "GleanIt · Less explaining, more continuity",
  metaDescription: "Let your AI tools remember important preferences and pick up where you left off. GleanIt connects to Claude Code, Codex and OpenCode. You keep chatting there.",
  hero: {
    title: "Less explaining. More continuity.",
    lead: "Let AI remember what matters to you and pick up where you left off in a new session. You keep chatting in Claude Code, Codex or OpenCode.",
    download: "Download",
    docs: "Read the guide",
    meta: "Free, with public source code · Linux x64 and arm64 · Memories live on your own devices",
  },
  how: {
    eyebrow: "How it works",
    title: "Say it once, use it next time",
    text: "Say “remember” in the tool you already use. In a new session, it works with that preference in mind.",
    saidLabel: "This time, you say",
    said: "Remember: when drafting emails for me, lead with the conclusion and keep it under three paragraphs.",
    quote: ["“", "”"],
    gotLabel: "Next time, in a new session",
    project: "Example",
    ask: "Help me reply to this email",
    rows: [["Brings", "Lead with the conclusion, under three paragraphs."], ["Makes", "A draft that opens with the point, saving you a formatting pass."]],
    moreLabel: "Changed your mind? Just say so",
    more: [["Correct that", "The new wording takes over, the old one stays as history"], ["Drop it", "It no longer brings this up on its own"], ["Forget this", "Erased for good, with no way back"]],
  },
  features: {
    eyebrow: "Features",
    title: "Spend less time repeating yourself",
    text: "Examples of writing, projects and plans come first. The actual answer still depends on your tool and model.",
    cells: [
      { title: "Writing, with fewer edits", text: "“Remember: structure my weekly report as progress, blockers and next steps.” Next time, reuse your structure and focus on the content." },
      { title: "Projects, without the recap", text: "“Remember: for this website update, do Chinese first. English comes after the copy is approved.” Pick up later without explaining again." },
      { title: "Plans that fit your habits", text: "“Remember: keep Thursday afternoons free for focused work.” It can use this when you discuss your week; it does not change your calendar for you." },
      { title: "For the tools you already use", text: "Claude Code, Codex, OpenCode and DeepSeek Harness share the same memories, so they come along when you switch." },
      { title: "One memory, several devices", text: "Devices connect directly to each other with end-to-end encryption. Our servers hold no copy they can read." },
      { title: "Knows you better over time", text: "After you have been away for a while, it looks back on recent sessions and keeps what is worth keeping." },
    ],
  },
  control: {
    eyebrow: "Your memories",
    title: "You decide what stays",
    text: "Memories live on your devices. Relevant content used in an answer is shared with your connected AI tool; its handling also depends on that tool and model service.",
    cells: [
      { title: "Change your mind", text: "Say “correct that” when a preference changes. Ask it to stop bringing something up, or to forget it.", link: { text: "What to say in your tool", href: "/docs/guide/in-host" } },
      { title: "Ask where it came from", text: "Ask “Why do you say that?” to see the memory's source. A mistaken memory need not keep shaping your answers.", link: { text: "See it on the dashboard", href: "/docs/guide/governance" } },
      { title: "Take a copy with you", text: "You can export a readable copy of your memories, keep it yourself, and restore from it.", link: { text: "Export and restore", href: "/docs/guide/export" } },
    ],
  },
  faq: {
    eyebrow: "FAQ",
    title: "Questions",
    text: "Not answered here? The docs, the Privacy Policy and the Terms & Conditions are linked at the bottom of the page.",
    items: [
      ["Does it cost anything?", "GleanIt is free and its source is public. Causally Inc. develops and runs it. It works through the AI tools you already installed, and you settle the cost of the model with its provider."],
      ["Where are my memories? Can you see them?", "They live on your own devices. Our servers hold only what accounts, devices and connections need, never the content of a memory. See the [Privacy Policy](/privacy)."],
      ["What is shared with my AI tool?", "The few memories that relate to what you just said. Names, phone numbers, email addresses, street addresses and passwords it can recognize are first replaced with placeholders on your device. When you look a memory up on purpose, the original text is given."],
      ["Do I need an account?", "Not on a single computer. To sync between devices, sign in with a Causally account."],
      ["Which systems does it run on?", "There are packages for Linux x64 and arm64 today, installed with a single command."],
    ],
  },
  start: {
    eyebrow: "Get started",
    title: "Start with one preference",
    text: "Once it is installed, say “remember”. Ask in a new session to see whether the preference is used.",
    extra: "How to connect your tool",
  },
};

export const messages: Record<Lang, HomeMessages> = { zh, en };
