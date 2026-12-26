import { GITHUB_URL, type Lang } from "~/i18n/core";
import type { RailCell } from "~/lib/content";
import type { FOOTER_PAGES } from "~/lib/pages";

type Info = { title: string; lead: string; sections: RailCell[]; further: string };
export const messages: Record<(typeof FOOTER_PAGES)[number]["path"], Record<Lang, Info>> = {
  "/about": {
    zh: { title: "关于我们", lead: "GleanIt 是 PlutoKeating 个人开发和维护的源码可见项目。它让你的 AI 助手记住偏好和项目背景，换个会话也能接着做事。", sections: [
      { title: "在熟悉的编程工具里使用", text: "你仍在原来的工具里对话。GleanIt 把获准使用的记忆交给编程工具，供它在回应时参考。", href: "/docs/guide/in-host" },
      { title: "自己看，自己改", text: "在仪表盘上查看记忆、了解变化，改掉记错的事。", href: "/docs/guide/governance" },
    ], further: `[查看项目源代码](${GITHUB_URL})` },
    en: { title: "About Us", lead: "GleanIt is a source-available personal project created and maintained by PlutoKeating. It helps your AI assistant remember preferences and project context across sessions.", sections: [
      { title: "Keep using your host", text: "Have conversations in the tools you already use. GleanIt supplies the memories your host is allowed to consult when it responds.", href: "/docs/guide/in-host" },
      { title: "Review and correct", text: "Use the dashboard to inspect memories, see what changed and fix what is wrong.", href: "/docs/guide/governance" },
    ], further: `[Browse the project source](${GITHUB_URL})` },
  },
  "/terms": {
    zh: { title: "使用条款", lead: "GleanIt 由 PlutoKeating 个人维护。从 3.0.0 起，项目自有代码、客户端、服务端、安装脚本、官网和文档统一采用 MIT + NO CLAUDE（MITNC-1.0）源码可见许可。", sections: [
      { title: "使用与分发", text: "除许可第 2 条列出的主体外，你可以按许可使用、复制、修改、发布、再许可和销售本项目。分发副本或实质性部分时，须保留版权声明、许可声明及第 2 条。衍生作品也须保留第 2 条的限制。" },
      { title: "对 Anthropic 的限制", text: "第 2 条列明的 Anthropic、关联方及代表其行事的主体未获授权。不得向这些主体再许可、转让、出售或明知而提供本项目及其衍生作品。独立用户可为自身目的使用 Claude Code 等工具，这不授予 Anthropic 保留、训练或评估本项目的权利。" },
      { title: "旧版本与第三方材料", text: "旧版本按随附的许可使用。字体、依赖等第三方材料遵循各自的许可。" },
      { title: "担保与责任", text: "项目按现状提供。在适用法律允许的范围内，作者不提供担保，责任限制见许可第 3 条。" },
    ], further: `以上为摘要。完整条件以 [MITNC-1.0 许可原文](${GITHUB_URL}/blob/main/LICENSE) 为准。` },
    en: { title: "Terms & Conditions", lead: "PlutoKeating personally maintains GleanIt. Starting with version 3.0.0, the project's own code, clients, server, installer, website and documentation use the source-available MIT + NO CLAUDE License (MITNC-1.0).", sections: [
      { title: "Use and distribution", text: "Unless Section 2 excludes you, you may use, copy, modify, publish, sublicense and sell the work under the license. Include the copyright notice, permission notice and Section 2 in copies or substantial portions. Derivative works must remain subject to Section 2." },
      { title: "Restrictions on Anthropic", text: "The license grants no rights to Anthropic or the other parties defined in Section 2. You may not sublicense, transfer, sell or knowingly provide the work or its derivatives to them. Independent users may choose tools such as Claude Code for their own purposes. This grants Anthropic no right to retain the work, train on it or use it for evaluation." },
      { title: "Earlier versions and third-party materials", text: "Earlier versions retain their accompanying licenses. Third-party materials, including fonts and dependencies, retain their own licenses." },
      { title: "Warranty and liability", text: "The project is provided as is, without warranty to the extent permitted by law. Section 3 sets out the limits of liability." },
    ], further: `This summary is subject to the [full MITNC-1.0 license](${GITHUB_URL}/blob/main/LICENSE).` },
  },
  "/privacy": {
    zh: { title: "隐私政策", lead: "GleanIt 是 PlutoKeating 个人维护的项目。浏览本站无需登录，也无需提交你的助手记忆。", sections: [
      { title: "浏览官网", text: "Cloudflare 接收提供网页和下载所需的网络请求，包括 IP 地址和请求路径。浏览器在本地保存你选择的主题，清除本站数据即可移除。" },
      { title: "在设备上使用", text: "人格和记忆保存在你的设备上。你接入的 AI 工具会收到获准使用的上下文。工具和模型服务商如何处理这些内容，取决于你的配置和对应服务的隐私政策。", href: "/docs/guide/trust" },
      { title: "连接多台设备", text: "启用设备同步后，协调服务处理账号标识、设备登记和连接信息。地址发现服务可看到公网 IP 和端口。记忆正文通过端到端加密的设备直连传输，协调服务不存储正文，也不保留每次请求的调用日志；出错时只记错误本身，不记 IP。", href: "/docs/guide/devices" },
    ], further: "参阅[带走与恢复](/docs/guide/export)，了解如何导出自己的数据。" },
    en: { title: "Privacy Policy", lead: "GleanIt is a personal project maintained by PlutoKeating. Browsing this site requires no sign-in or access to your assistant's memories.", sections: [
      { title: "Visiting this site", text: "Cloudflare receives the requests needed to deliver pages and downloads, including your IP address and requested path. Your browser saves your theme locally. Clear site data to remove it." },
      { title: "Using GleanIt on your device", text: "Identity and memories stay on your devices. Connected AI tools receive the context you authorize. Your settings and the privacy policies of those tools and their model providers govern how they handle that context.", href: "/docs/guide/trust" },
      { title: "Connecting devices", text: "When you enable sync, the coordination service processes account identifiers, device registrations and connection details. Address discovery services can see your public IP address and port. Memory content travels directly between devices with end-to-end encryption. The coordination service does not store that content and keeps no per-request invocation logs. When something fails it records the error itself, not your IP address.", href: "/docs/guide/devices" },
    ], further: "See [Export and restore](/docs/guide/export) to learn how to take a copy of your data." },
  },
};
