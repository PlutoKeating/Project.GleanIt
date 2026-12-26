import { NEXT } from "~/i18n/core";
import { GITHUB_URL, type Lang } from "~/i18n/core";
import type { RailCell } from "~/lib/content";
import type { FOOTER_PAGES } from "~/lib/pages";

type Info = { title: string; lead: string; sections: RailCell[]; further: string };
export const messages: Record<(typeof FOOTER_PAGES)[number]["path"], Record<Lang, Info>> = {
  "/about": {
    zh: { title: "关于我们", lead: "GleanIt 是 PlutoKeating 个人开发和维护的源码可见项目，免费使用。它让你的 AI 助手记住偏好和项目背景，换个会话也能接着做事。", sections: [
      { title: "在熟悉的编程工具里使用", text: "你仍在原来的工具里对话。GleanIt 把获准使用的记忆交给编程工具，供它在回应时参考。", href: "/docs/guide/in-host" },
      { title: "自己看，自己改", text: "在仪表盘上查看记忆、了解变化，改掉记错的事。", href: "/docs/guide/governance" },
    ], further: `[查看项目源代码](${GITHUB_URL})` },
    en: { title: "About Us", lead: "GleanIt is a free, source-available personal project created and maintained by PlutoKeating. It helps your AI assistant remember preferences and project context across sessions.", sections: [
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
    zh: { title: "隐私政策", lead: "GleanIt 由 PlutoKeating 个人维护。记忆的正文在你的设备上，我们的服务器没有能读的一份。下面写明什么时候会有东西离开你的设备，是什么，交给谁。", sections: [
      { title: "浏览官网", text: "不用登录。Cloudflare 接收提供网页和下载所需的网络请求，包括 IP 地址和请求路径。浏览器在本地保存你选择的主题，清除本站数据即可移除。" },
      { title: "交给你接上的工具", text: `你在编程工具里说话时，相关的记忆会一起交给它和它用的模型。${NEXT} 起，开场交代的和自动带进去的，先在本机把认得出的姓名、电话、邮箱、证件号、卡号、地址、密码换成代号；更早的版本交出去的是原文。你或它主动查一条往事时，给的是原文。${NEXT} 起，每个工具看得到哪几类，由你在仪表盘的「工具」里拨。工具和模型怎么处理收到的内容，看你的配置和它们自己的隐私政策。`, href: "/docs/guide/governance" },
      { title: "回想与探索", text: `你离开一阵之后，后台会用你自己装好的编程工具回想最近的相处。${NEXT} 起，送出去的文字先在本机抹掉认得出的姓名、电话、邮箱、地址和密码，回来再还原；密码只抹掉，不还原。靠写法认，总有认不出的。更早的版本送出去的是原文。你可以写下另外不想送出的词。这项开销记在你自己的工具账号上。` },
      { title: "连接多台设备", text: "启用设备同步后，协调服务处理账号标识、设备登记和连接信息。地址发现服务可看到公网 IP 和端口。记忆正文通过端到端加密的设备直连传输，协调服务不存储正文，也不保留每次请求的调用日志；出错时只记错误本身，不记 IP。", href: "/docs/guide/devices" },
      { title: "连上 SayIt", text: "你点过同意之后才读 SayIt 里的记录。随时可以断开。" },
      { title: `给工具打分（${NEXT} 起）`, text: `只在你点「匿名送出」之后发生。先用账号领一张票，票面盲化过，领票的一方看不见；半天之内再不带账号地投出去，只含工具、分数和你勾的理由。云端记得你的账号这一季领过票，不记哪一份是你打的；打的人很少时，凭时间先后可能猜得出来，所以不足 20 份不公布。打分和看评分时按来源 IP 限次，只在那一分钟里计数，不保存。注销账号时领票记录一起删除，投出去的评分对不上任何人，会留在总数里。` },
      { title: "说说用得怎么样", text: "GleanIt 默认不上报任何东西。你点了「发送」，表单上看得到的内容才会发给 Causally Inc. 的反馈接口；看不到的只有格式版本和一个防止重复入库的随机编号。内容 180 天后删除，你留的邮箱 90 天后删除，数据库的恢复记录最多再留 30 天。网络传输经过 Cloudflare，它在传输时会用到 IP，我们不保存。" },
      { title: "导出的文件", text: "导出包里，人能读的那几份没有加密，谁拿到都读得到；另一份用你设的口令锁住。两份都只写到你指定的位置，不经过云端。", href: "/docs/guide/export" },
    ], further: `代码公开，以上每一条都可以在[源码](${GITHUB_URL})里核对。` },
    en: { title: "Privacy Policy", lead: "GleanIt is a personal project maintained by PlutoKeating. The content of your memories stays on your devices. Our servers hold no copy they can read. This page says when something leaves your device, what it is, and who receives it.", sections: [
      { title: "Visiting this site", text: "No sign-in. Cloudflare receives the requests needed to deliver pages and downloads, including your IP address and requested path. Your browser saves your theme locally. Clear site data to remove it." },
      { title: "What your connected tools receive", text: `When you talk in a coding tool, relevant memories go to that tool and the model it uses. From ${NEXT}, the names, phone numbers, email addresses, ID and card numbers, street addresses and passwords it can recognize are first replaced with placeholders on your device, both in the opening introduction and in memories brought in automatically. Earlier versions send the original text. When you or the agent looks a memory up on purpose, the original text is given. From ${NEXT} you choose which kinds of memory each tool may see on the dashboard's Tools page. Your settings and the privacy policies of those tools and their model providers govern how they handle what they receive.`, href: "/docs/guide/governance" },
      { title: "Reflection and exploration", text: `After you have been away for a while, the background service uses the coding tool you already installed to look back on recent sessions. From ${NEXT}, the names, phone numbers, email addresses, street addresses and passwords it can recognize are removed on your device before anything is sent and restored when the answer returns, except passwords, which are never put back. It works by patterns, so some will be missed. Earlier versions send the original text. You can list other words to keep back. Usage counts against your own account with that tool.` },
      { title: "Connecting devices", text: "When you enable sync, the coordination service processes account identifiers, device registrations and connection details. Address discovery services can see your public IP address and port. Memory content travels directly between devices with end-to-end encryption. The coordination service does not store that content and keeps no per-request invocation logs. When something fails it records the error itself, not your IP address.", href: "/docs/guide/devices" },
      { title: "Connecting SayIt", text: "Your SayIt records are read only after you approve it. You can disconnect at any time." },
      { title: `Rating a tool (from ${NEXT})`, text: `This happens only after you choose to send a rating. Your account first collects a ticket that is blinded, so the issuer cannot see it. Within half a day the rating is sent without your account and contains only the tool, the score and the reasons you ticked. The cloud remembers that your account collected a ticket this season but does not record which rating is yours. When very few people rate, timing could hint at who did, so nothing is published below 20 ratings. Requests are limited per IP address; the count lasts one minute and is not stored. Deleting your account deletes the ticket record. Ratings already sent match nobody and stay in the totals.` },
      { title: "Telling us how it feels", text: "GleanIt reports nothing by default. Only when you press Send does the form go to the feedback service run by Causally Inc. Apart from what you see on the form, it carries a format version and a random number that prevents duplicates. We delete the content after 180 days and any email address you left after 90 days. Database recovery records may last up to 30 more days. The transfer goes through Cloudflare, which uses your IP address in transit. We do not keep it." },
      { title: "Files you export", text: "The readable files in an export are not encrypted, so anyone who has them can read them. The restorable copy is locked with your passphrase. Both are written only where you choose and never pass through a cloud service.", href: "/docs/guide/export" },
    ], further: `The code is public. You can check every statement above in the [source](${GITHUB_URL}).` },
  },
};
