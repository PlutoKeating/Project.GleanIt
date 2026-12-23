import type { Messages } from "~/lib/content";

export const messages: Messages = {
  zh: {
    metaTitle: "接上编程工具",
    doc: {
      title: "接上编程工具",
      lead: "让你已经在用的工具从此认识你。接上是一条命令，撤销也是一条。",
      blocks: [
        { kind: "figure", id: "session" },
        { kind: "h2", id: "connect", step: 1, text: "接上" },
        { kind: "p", text: "安装器会尝试接入本机已有的工具。要检查接入、新增工具或重新接入，运行：" },
        { kind: "cmd", head: "Terminal", text: "glit connect" },
        {
          kind: "p",
          text: "目前支持 Claude Code、Codex、OpenCode 与 DeepSeek Harness，本机装了哪个就接哪个。",
        },
        {
          kind: "p",
          text: "Codex 会把新装的钩子标为未信任：第一次打开 Codex 时，在 /hooks 里信任 GleanIt 的钩子。OpenCode 的插件放进它自己的配置目录，由它的后台服务加载，不改你的配置文件。",
        },
        {
          kind: "p",
          text: "DeepSeek Harness 以标准 dsh 适配包的形式接上：`glit connect` 会让 dsh 在一个 profile 里安装 `gleanit-dsh-bundle`。它不碰你的补丁文件。已经开着的 dsh 重启后生效。默认的 profile 是 `web`；桌面版要用 `--profile desktop`：",
        },
        { kind: "cmd", head: "Terminal", text: "glit connect --profile desktop" },
        { kind: "h2", id: "use", step: 2, text: "照常启动编程工具" },
        { kind: "p", text: "接上之后，照常使用编程工具。新增四件事：" },
        {
          kind: "rail",
          cols: 2,
          cells: [
            { num: "01", title: "会话开始", text: "带入他的核心。" },
            { num: "02", title: "每次提交", text: "带入与这句话相关的往事。" },
            { num: "03", title: "编程工具压缩对话后", text: "核心还在。" },
            { num: "04", title: "状态栏", text: "有他的名字。" },
          ],
        },
        { kind: "h2", id: "check", step: 3, text: "确认" },
        {
          kind: "p",
          text: "查看工具里的接入状态，再保存一条测试偏好，并在新会话里询问它。确认能读到这条记忆后，再开始日常使用。",
        },
        { kind: "h2", id: "failure", text: "接不上的时候" },
        { kind: "p", text: "它出故障时，编程工具照常工作。可以在托盘的右键菜单里重新启动后台程序。" },
        { kind: "h2", id: "undo", text: "撤销" },
        {
          kind: "p",
          text: "一步撤销，编程工具回到接上之前的样子。DeepSeek Harness 那边只从 profile 里移除适配包，你自己的 `cordis.patch.yml` 一个字都不动。",
        },
        { kind: "cmd", head: "Terminal", text: "glit connect --undo" },
      ],
    },
  },
  en: {
    metaTitle: "Connect a host",
    doc: {
      title: "Connect a host",
      lead: "Let the tool you already use know you from now on. One command connects it; one command undoes it.",
      blocks: [
        { kind: "figure", id: "session" },
        { kind: "h2", id: "connect", step: 1, text: "Connect" },
        { kind: "p", text: "The installer attempts to connect tools already on this machine. To check the connection, add a tool or reconnect, run:" },
        { kind: "cmd", head: "Terminal", text: "glit connect" },
        {
          kind: "p",
          text: "Claude Code, Codex, OpenCode and DeepSeek Harness are supported; whichever is installed gets connected.",
        },
        {
          kind: "p",
          text: "Codex marks newly installed hooks as untrusted: the first time you open Codex, trust the GleanIt hooks under /hooks. For OpenCode the plugin goes into its own config directory and its background service loads it, without touching your config file.",
        },
        {
          kind: "p",
          text: "DeepSeek Harness is connected as a standard dsh bundle: `glit connect` has dsh install `gleanit-dsh-bundle` into a profile. Your patch files are not touched. A running dsh picks it up after a restart. The default profile is `web`; for the desktop app use `--profile desktop`:",
        },
        { kind: "cmd", head: "Terminal", text: "glit connect --profile desktop" },
        { kind: "h2", id: "use", step: 2, text: "Start your host as usual" },
        { kind: "p", text: "Once connected, keep using your host as usual. Four things are added:" },
        {
          kind: "rail",
          cols: 2,
          cells: [
            { num: "01", title: "When a session starts", text: "The core goes in." },
            { num: "02", title: "On every submit", text: "Memories related to that line go in." },
            { num: "03", title: "After the host compacts", text: "The core is still there." },
            { num: "04", title: "In the status bar", text: "Your agent's name." },
          ],
        },
        { kind: "h2", id: "check", step: 3, text: "Confirm" },
        {
          kind: "p",
          text: "Check the connection status in your tool, save a test preference, then ask about it in a new session. Confirm it can be recalled before using it day to day.",
        },
        { kind: "h2", id: "failure", text: "When it cannot connect" },
        { kind: "p", text: "If it is unavailable, your host keeps working. You can restart the daemon from the tray menu." },
        { kind: "h2", id: "undo", text: "Undo" },
        {
          kind: "p",
          text: "One step undoes it, and the host is back to how it was before. For DeepSeek Harness, that only removes the bundle from the profile; your own `cordis.patch.yml` is untouched.",
        },
        { kind: "cmd", head: "Terminal", text: "glit connect --undo" },
      ],
    },
  },
};
