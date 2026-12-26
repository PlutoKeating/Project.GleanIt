import type { Feat } from "~/components/Family";
import type { Lang } from "~/i18n/core";

export type DownloadMessages = {
  metaTitle: string;
  metaDescription: string;
  title: string;
  lead: string;
  install: { title: string; text: string; channel: string };
  packages: { title: string; text: string };
  steps: { title: string; cells: Feat[] };
  release: {
    stable: string;
    preview: string;
    fallback: string;
    loading: string;
    failed: string;
    retry: string;
    archive: string;
    version: string;
    size: string;
    missing: string;
  };
};

const zh: DownloadMessages = {
  metaTitle: "下载",
  metaDescription: "在 Linux 上安装 GleanIt，再接入你常用的 AI 工具。稳定版与预览版各有安装命令。免费，源码公开。",
  title: "下载",
  lead: "在 Linux 终端运行一行命令。安装器会识别 x64 或 arm64，先核对签名，再写入文件。免费，源码公开。",
  install: {
    title: "用一条命令安装",
    text: "默认安装稳定版。想先试较新的改动，切换到预览版，下面的命令会随之变化。",
    channel: "版本频道",
  },
  packages: {
    title: "或者自己下载安装包",
    text: "两个架构各一份，都附签名与校验值。多台设备请都升到同一个版本。",
  },
  steps: {
    title: "装好以后",
    cells: [
      { title: "确认工具接入", text: "本机上找得到的编程工具已经接好。后来又装了新工具，运行 `glit connect`。", link: { text: "接上你的工具", href: "/docs/start/connect" } },
      { title: "说一句「记住」", text: "照常打开编程工具，说「记住：回答先给结论」。", link: { text: "在工具里怎么用", href: "/docs/guide/in-host" } },
      { title: "新开会话问一问", text: "换个会话再问一次，看看这条偏好用上了没有。", link: { text: "完整的安装说明", href: "/docs/start/install" } },
    ],
  },
  release: {
    stable: "稳定版（推荐）",
    preview: "预览版",
    fallback: "稳定版暂无该架构安装包，本次提供预览版",
    loading: "正在读取版本信息",
    failed: "暂时无法验证发行信息，请稍后重试。",
    retry: "重试",
    archive: "下载压缩包",
    version: "版本",
    size: "大小",
    missing: "所选频道暂时没有这个架构的安装包。",
  },
};

const en: DownloadMessages = {
  metaTitle: "Download",
  metaDescription: "Install GleanIt on Linux, then connect your usual AI tool. Stable and preview each have an install command. Free, with public source code.",
  title: "Download",
  lead: "Run one command in a Linux terminal. The installer detects x64 or arm64 and checks the signature before it writes anything. Free, with public source code.",
  install: {
    title: "Install with one command",
    text: "The default installs the stable release. To try newer changes first, switch to preview and the command changes with it.",
    channel: "Release channel",
  },
  packages: {
    title: "Or download a package yourself",
    text: "One for each architecture, with a signature and checksums. Keep all your devices on the same version.",
  },
  steps: {
    title: "Once it is installed",
    cells: [
      { title: "Check your tool connection", text: "Coding tools found on your computer are already connected. If you install another later, run `glit connect`.", link: { text: "Connect your tool", href: "/docs/start/connect" } },
      { title: "Say “remember”", text: "Open your coding tool as usual and say “Remember: lead with the conclusion.”", link: { text: "Using it in your tool", href: "/docs/guide/in-host" } },
      { title: "Ask in a new session", text: "Start another session, ask again, and see whether the preference is used.", link: { text: "Full installation guide", href: "/docs/start/install" } },
    ],
  },
  release: {
    stable: "Stable (recommended)",
    preview: "Preview",
    fallback: "No stable package for this architecture. Offering preview",
    loading: "Reading release information",
    failed: "Release information could not be verified. Please retry later.",
    retry: "Retry",
    archive: "Download the archive",
    version: "Version",
    size: "Size",
    missing: "The selected channel has no package for this architecture yet.",
  },
};

export const messages: Record<Lang, DownloadMessages> = { zh, en };
