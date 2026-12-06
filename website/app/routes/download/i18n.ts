import type { Lang } from "~/i18n/core";
import type { RailCell } from "~/lib/content";

export type Os = "linux" | "windows";

export type DownloadMessages = {
  metaTitle: string;
  metaDescription: string;
  /** 标题里品牌名前后的文字；品牌名本身用光谱字标 */
  title: { before: string; after: string };
  lead: string;
  os: Record<Os, string>;
  /** 命令条或安装包下面的一行说明，按选中的系统区分。 */
  under: Record<Os, string[]>;
  windows: { note: string; installer: string };
  steps: { title: string; lead: string; cells: RailCell[] };
  release: {
    channelNote: string;
    stable: string;
    preview: string;
    fallback: string;
    lead: string;
    loading: string;
    failed: string;
    none: string;
    retry: string;
    signed: string;
    archive: string;
    size: string;
    missing: string;
  };
  close: { title: string; note: string; connect: string };
};

const zh: DownloadMessages = {
  metaTitle: "下载",
  metaDescription: "选择 GleanIt 版本，在 Linux 上安装，再接入你常用的 AI 工具。稳定版与预览版分别提供安装命令。",
  title: { before: "下载 ", after: "" },
  lead: "选版本，复制命令安装，再接入你常用的 AI 工具。Linux 用户从这里开始。",
  os: { linux: "Linux", windows: "Windows" },
  under: {
    linux: ["x64 与 arm64 自动识别", "先验签，后安装"],
    windows: ["选择与你系统一致的架构", "先验签，后安装"],
  },
  windows: {
    note: "Windows 安装包目前未做 Authenticode 代码签名，SmartScreen 可能提示；校验下载后再运行。",
    installer: "下载 Windows 安装包",
  },
  steps: {
    title: "从安装到第一条记忆",
    lead: "对话仍在 Claude Code、Codex、OpenCode 等工具里进行。",
    cells: [
      { num: "01", title: "选择版本", text: "默认选 stable。要试 preview 的更新，请先切换上方频道；下面的命令会随之变化。" },
      { num: "02", title: "在终端安装", text: "复制上方命令，在 Linux 终端运行。安装器会识别 x64 或 arm64，并校验下载内容。", href: "/docs/start/install" },
      {
        num: "03",
        tone: "ice",
        title: "确认工具接入",
        text: "按接入指南检查你常用的工具，完成它要求的信任确认，再开一个新会话。",
        href: "/docs/start/connect",
        accent: true,
      },
    ],
  },
  release: {
    channelNote: "默认安装 stable，不一定是最新发布。想试较新的 preview，请先切换频道；当前所选版本显示在下方。",
    stable: "稳定版（推荐）",
    preview: "预览版",
    fallback: "稳定版暂无该架构安装包，本次提供预览版",
    lead: "仅列出已签名发布。CI 发布不等于每台设备都已实测；安装后请确认后台运行与记忆读写，自动自启和工具接入也需在你的环境检查。详见[安装说明](/docs/start/install)。",
    loading: "正在读取版本信息",
    failed: "暂时无法验证发行信息，请稍后重试。",
    none: "目前还没有带完整签名清单的发布。",
    retry: "重试",
    signed: "已签名",
    archive: "下载压缩包",
    size: "大小",
    missing: "这个版本没有这个架构的安装包。",
  },
  close: {
    title: "试着让 AI 记住一件小事",
    note: "接入后说“记住：回答先给结论”。新开会话再问一次，检查偏好是否被用上。",
    connect: "查看工具接入步骤",
  },
};

const en: DownloadMessages = {
  metaTitle: "Download",
  metaDescription:
    "Choose a GleanIt release, install on Linux, then connect your usual AI tool. Stable and preview have separate install commands.",
  title: { before: "Download ", after: "" },
  lead: "Choose a release, run the install command, then connect your usual AI tool. Start here on Linux.",
  os: { linux: "Linux", windows: "Windows" },
  under: {
    linux: ["x64 and arm64 detected for you", "verified before it installs"],
    windows: ["choose the build for your PC", "verified before it installs"],
  },
  windows: {
    note: "The Windows installer is not Authenticode-signed yet, so SmartScreen may warn; check the download before running it.",
    installer: "Download the Windows installer",
  },
  steps: {
    title: "From installation to your first memory",
    lead: "Keep chatting in tools such as Claude Code, Codex and OpenCode.",
    cells: [
      {
        num: "01",
        title: "Choose a release",
        text: "The default is stable. To try preview updates, switch the channel above first; the command changes with it.",
      },
      {
        num: "02",
        title: "Install in your terminal",
        text: "Copy the command above and run it in a Linux terminal. The installer detects x64 or arm64 and verifies the download.",
        href: "/docs/start/install",
      },
      {
        num: "03",
        tone: "ice",
        title: "Check your tool connection",
        text: "Follow the connection guide for your usual tool, complete any trust confirmation it requires, then start a new session.",
        href: "/docs/start/connect",
        accent: true,
      },
    ],
  },
  release: {
    channelNote: "The default installs stable, which may not be the newest release. Switch to preview to try newer updates. The selected version appears below.",
    stable: "Stable (recommended)",
    preview: "Preview",
    fallback: "No stable package for this architecture. Offering preview",
    lead: "Only signed releases are listed. Publication by CI is not a test on every device. After installation, check background operation and memory reads and writes, plus autostart and tool connections in your environment. See the [installation guide](/docs/start/install).",
    loading: "Reading release information",
    failed: "Release information could not be verified. Please retry later.",
    none: "There is no release with a complete signed manifest yet.",
    retry: "Retry",
    signed: "signed",
    archive: "Download the archive",
    size: "Size",
    missing: "This release has no package for this architecture.",
  },
  close: {
    title: "Try one small thing to remember",
    note: "Once connected, say “Remember: lead with the conclusion.” Ask again in a new session and check whether the preference is used.",
    connect: "See tool connection steps",
  },
};

export const messages: Record<Lang, DownloadMessages> = { zh, en };
