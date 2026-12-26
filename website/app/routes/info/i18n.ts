import { GITHUB_URL, NEXT, type Lang } from "~/i18n/core";
import type { INFO_PAGES } from "~/lib/pages";

type Section = { title: string; text: string[] };
type Info = { description: string; intro: string[]; sections: Section[] };

const MAIL = "[support@causally.xyz](mailto:support@causally.xyz)";
const LICENSE = `${GITHUB_URL}/blob/main/LICENSE`;

/** 三页的章节顺序与 Causally Inc. 其他产品一致：条款十一节，隐私政策十节。改内容时同步改日期与版本。 */
export const messages: Record<(typeof INFO_PAGES)[number], Record<Lang, Info>> = {
  "/about": {
    zh: {
      description: "GleanIt 由 Causally Inc. 开发和运营，免费，源码公开。记忆存在你自己的设备上。",
      intro: [],
      sections: [
        { title: "说一次，下次用上", text: ["GleanIt 让你常用的 AI 工具记住重要偏好和项目背景，换个会话也能接着做事。你仍在原来的工具里对话，不用换地方。目前可以接上 [Claude Code、Codex、OpenCode 和 DeepSeek Harness](/docs/start/connect)。"] },
        { title: "谁在做", text: [`我们是 Causally Inc.，负责开发和运营 GleanIt。你可以通过 ${MAIL} 联系我们。`, `GleanIt 免费，[源码公开](${GITHUB_URL})，许可证是 [MIT + NO CLAUDE（MITNC-1.0）](${LICENSE})。`] },
        { title: "你的内容", text: ["记忆存在你自己的设备上，我们的服务器没有能读的一份。你可以在[仪表盘](/docs/guide/governance)上查看、改正和抹除，也可以[整个带走](/docs/guide/export)。我们不卖你的数据，也不用你的内容训练模型。详见[隐私政策](/privacy)。"] },
        { title: "与其他产品的关系", text: ["GleanIt 与 Anthropic、OpenAI、OpenCode、DeepSeek 及其所属公司没有隶属或合作关系。相关名称和商标归各自的所有者所有。"] },
      ],
    },
    en: {
      description: "GleanIt is developed and run by Causally Inc. Free, with public source code. Memories live on your own devices.",
      intro: [],
      sections: [
        { title: "Say it once, use it next time", text: ["GleanIt lets the AI tools you already use remember your preferences and project background, so you can pick up in a new session. You keep chatting in the same place. It connects to [Claude Code, Codex, OpenCode and DeepSeek Harness](/docs/start/connect)."] },
        { title: "Who we are", text: [`We’re Causally Inc. We develop and run GleanIt. You can reach us at ${MAIL}.`, `GleanIt is free and its [source is public](${GITHUB_URL}), under the [MIT + NO CLAUDE license (MITNC-1.0)](${LICENSE}).`] },
        { title: "Your content", text: ["Memories live on your own devices, and our servers hold no copy they can read. You can review, correct and erase them on the [dashboard](/docs/guide/governance), or [take everything with you](/docs/guide/export). We do not sell your data or use your content to train models. See our [Privacy Policy](/privacy)."] },
        { title: "Relationship to other products", text: ["GleanIt is not affiliated with or endorsed by Anthropic, OpenAI, OpenCode, DeepSeek or their parent companies. Their names and trademarks belong to their respective owners."] },
      ],
    },
  },
  "/privacy": {
    zh: {
      description: "GleanIt 的记忆存在你自己的设备上。这里写明什么时候会有东西离开设备、是什么、交给谁、留多久、怎样删除。",
      intro: [
        "本政策适用于 GleanIt 网站（gleanit.causally.xyz）、装在你设备上的 GleanIt，以及账号与设备目录服务。Causally Inc.（以下简称「我们」）提供它们。记忆的正文在你的设备上，我们的服务器没有能读的一份。",
        "最近更新 2026-12-27 · 版本 1.0",
      ],
      sections: [
        { title: "1. 网站", text: [
          "我们的网站使用静态页面，不用登录，不设置 Cookie，不加载第三方统计、广告或第三方字体。",
          "我们使用 Cloudflare 托管网站并提供安装包。Cloudflare 作为托管与网络服务商，会处理提供网页和下载所需的连接信息（例如 IP 地址和访问路径），见 [Cloudflare 隐私政策](https://www.cloudflare.com/privacypolicy/)。",
        ] },
        { title: "2. 设备上的数据", text: [
          "记忆、设置和密钥保存在你的设备上，默认位置是 `~/.gleanit`，只有你的系统账户能读写。GleanIt 不提供全盘加密，设备本身的安全请用系统的磁盘加密和锁屏来保护。",
          "你可以查看、改正和抹除记忆。抹除会删除正文和读取它的钥匙；已经导出的文件、你自己的备份和编程工具自己保存的对话记录不受影响。",
          "导出包里，人能读的那几份没有加密，谁拿到都读得到；另一份用你设的口令锁住。两份都只写到你指定的位置，不经过云端。",
        ] },
        { title: "3. 账号与云端数据", text: [
          "只在一台设备上使用，不需要账号。要在多台设备之间同步时，你用 Causally 账号登录。",
          "设备目录服务保存账号标识的哈希值，每台设备的编号、平台、公钥、名称、登记时间和最后在线时间，以及经过签名的设备名册和已撤销设备的指纹。配对信息保留 10 分钟，设备的连接地址保留 1 分钟。",
          "记忆正文通过端到端加密的设备直连传输，不经过也不存放在我们的服务器。服务不保留每次请求的调用日志；出错时只记错误本身，不记 IP。",
        ] },
        { title: "4. 模型处理与第三方", text: [
          `你接上的编程工具：你在里面说话时，相关的记忆会一起交给它和它用的模型。${NEXT} 起，开场交代的和自动带进去的，先在本机把认得出的姓名、电话、邮箱、证件号、卡号、地址、密码换成代号；更早的版本交出去的是原文。你或它主动查一条往事时，给的是原文。${NEXT} 起，每个工具看得到哪几类，由你在[仪表盘](/docs/guide/governance)里拨。工具和模型怎么处理收到的内容，看你的配置和它们自己的隐私政策。`,
          `回想与探索：你离开一阵之后，后台会用你自己装好的编程工具回想最近的相处。${NEXT} 起，送出去的文字先在本机抹掉认得出的姓名、电话、邮箱、地址和密码，回来再还原；密码只抹掉，不还原。靠写法认，总有认不出的。更早的版本送出去的是原文。你可以写下另外不想送出的词。这项开销记在你自己的工具账号上。`,
          "公共地址发现服务：设备要直接连上彼此，会先向 Cloudflare、小米和哔哩哔哩的公共 STUN 服务问自己的公网地址。它们看得到公网 IP 和端口，看不到你的账号和记忆。",
          "SayIt：你点过同意之后才读 SayIt 里的记录，只读不写，随时可以断开。",
        ] },
        { title: "5. 我们不收集的数据", text: [
          "GleanIt 默认不上报任何东西，程序里没有统计、埋点或广告。我们接触不到你的记忆正文、对话、文件和密钥。",
          "我们不出售你的数据，也不用你的内容训练模型。",
        ] },
        { title: "6. 保存与删除", text: [
          "设备上的数据由你掌管。卸载时加上 `--purge`，或者删除 `~/.gleanit` 目录，本机的记忆就全部清除。",
          "云端的账号与设备信息在你使用同步期间保留。注销账号后，我们删除设备登记、名册、撤销记录和配对数据，只留下一条防止旧设备重新登记的记录，内容是账号的哈希值和时间。需要帮助时，请发邮件给我们。",
          `给工具打分（${NEXT} 起）：只在你点「匿名送出」之后发生。先用账号领一张票，票面盲化过，领票的一方看不见；半天之内再不带账号地投出去，只含工具、分数和你勾的理由。云端记得你的账号这一季领过票，不记哪一份是你打的；打的人很少时，凭时间先后可能猜得出来，所以不足 20 份不公布。打分和看评分时按来源 IP 限次，只在那一分钟里计数，不保存。注销账号时领票记录一起删除，投出去的评分对不上任何人，会留在总数里。`,
          "反馈：你点了「发送」，表单上看得到的内容才会发给我们；看不到的只有格式版本和一个防止重复入库的随机编号。内容 180 天后删除，你留的邮箱 90 天后删除，数据库的恢复记录最多再留 30 天。网络传输经过 Cloudflare，它在传输时会用到 IP，我们不保存。",
        ] },
        { title: "7. 地区补充说明", text: [
          "欧盟、欧洲经济区与英国：对我们持有的你的个人数据，Causally Inc. 是控制者。我们处理数据的依据是：为提供你使用的服务所必需（登录与设备目录）；我们在保障服务安全、防止滥用方面的正当利益（限次与错误记录）；以及你的同意（反馈和邮箱，你随时可以撤回，撤回不影响此前处理的合法性）。你有权访问、更正、删除你的数据，取得数据副本，限制或反对处理。你也有权向你所在地的数据保护监管机构投诉，在英国是信息专员办公室（ICO）。",
          "你的数据可能在你所在地区以外处理，包括美国。数据从欧盟、欧洲经济区或英国传出时，我们采取适用法律要求的保障措施。",
          "美国：我们不出售你的个人信息，也不为跨情境行为广告共享你的个人信息。你可以要求了解我们收集了你的哪些个人信息、要求删除或更正；我们不会因为你行使这些权利而区别对待你。",
          "加拿大：你可以要求访问和更正我们持有的你的个人信息，并可以就我们的处理向加拿大隐私专员办公室投诉。",
          `行使上述权利，请发邮件到 ${MAIL}。我们会在核实你的身份后，在适用法律规定的期限内答复。`,
        ] },
        { title: "8. 未成年人", text: ["GleanIt 不面向 16 岁以下的未成年人，我们也不会有意收集其信息。"] },
        { title: "9. 变更", text: [`功能变化时，我们会先核对数据流再更新本页。更新后在本页发布即生效，页首标注日期与版本。代码公开，以上每一条都可以在[源码](${GITHUB_URL})里核对。`] },
        { title: "10. 联系", text: [`关于隐私的问题，请发邮件给我们：${MAIL}。`] },
      ],
    },
    en: {
      description: "GleanIt keeps memories on your own devices. When something leaves a device, what it is, who receives it, how long it is kept and how to delete it.",
      intro: [
        "This policy covers the GleanIt website (gleanit.causally.xyz), GleanIt as installed on your devices, and the account and device directory services. Causally Inc. (“we”) provides them. The content of your memories stays on your devices, and our servers hold no copy they can read.",
        "Last updated 2026-12-27 · Version 1.0",
      ],
      sections: [
        { title: "1. The website", text: [
          "Our website is a set of static pages. It requires no sign-in, sets no cookies, and loads no third-party analytics, advertising or fonts.",
          "We use Cloudflare to host the website and deliver the installation packages. As the hosting and network provider, Cloudflare processes the connection details needed for pages and downloads, such as your IP address and the path you visit. See the [Cloudflare Privacy Policy](https://www.cloudflare.com/privacypolicy/).",
        ] },
        { title: "2. Data on your device", text: [
          "Memories, settings and keys are stored on your device, in `~/.gleanit` by default, readable only by your system account. GleanIt does not encrypt the whole disk. Use your system’s disk encryption and screen lock to protect the device itself.",
          "You can review, correct and erase memories. Erasing deletes the content and the key that reads it. Files you already exported, your own backups and conversation records kept by your coding tools are not affected.",
          "The readable files in an export are not encrypted, so anyone who has them can read them. The restorable copy is locked with your passphrase. Both are written only where you choose and never pass through a cloud service.",
        ] },
        { title: "3. Your account and data in the cloud", text: [
          "You need no account on a single device. To sync between devices, you sign in with a Causally account.",
          "The device directory stores a hash of your account identifier; the number, platform, public key, name, registration time and last online time of each device; the signed list of your devices; and the fingerprints of devices you revoked. Pairing details are kept for 10 minutes and connection addresses for one minute.",
          "Memory content travels directly between devices with end-to-end encryption. It neither passes through nor rests on our servers. The service keeps no per-request invocation logs. When something fails it records the error itself, not your IP address.",
        ] },
        { title: "4. Model processing and third parties", text: [
          `The coding tools you connect: when you talk in one, relevant memories go to that tool and the model it uses. From ${NEXT}, the names, phone numbers, email addresses, ID and card numbers, street addresses and passwords it can recognize are first replaced with placeholders on your device, both in the opening introduction and in memories brought in automatically. Earlier versions send the original text. When you or the agent looks a memory up on purpose, the original text is given. From ${NEXT} you choose which kinds of memory each tool may see on the [dashboard](/docs/guide/governance). Your settings and the privacy policies of those tools and their model providers govern how they handle what they receive.`,
          `Reflection and exploration: after you have been away for a while, the background service uses the coding tool you already installed to look back on recent sessions. From ${NEXT}, the names, phone numbers, email addresses, street addresses and passwords it can recognize are removed on your device before anything is sent and restored when the answer returns, except passwords, which are never put back. It works by patterns, so some will be missed. Earlier versions send the original text. You can list other words to keep back. Usage counts against your own account with that tool.`,
          "Public address discovery services: to connect directly, a device first asks the public STUN services of Cloudflare, Xiaomi and Bilibili for its own public address. They can see the public IP address and port, but not your account or your memories.",
          "SayIt: your SayIt records are read only after you approve it. Nothing is written there, and you can disconnect at any time.",
        ] },
        { title: "5. What we do not collect", text: [
          "GleanIt reports nothing by default. The program contains no analytics, tracking or advertising. We cannot access the content of your memories, your conversations, files or keys.",
          "We do not sell your data or use your content to train models.",
        ] },
        { title: "6. Retention and deletion", text: [
          "You control the data on your devices. Uninstall with `--purge`, or delete the `~/.gleanit` directory, to remove every memory on that device.",
          "We keep account and device details in the cloud while you use sync. When your account is deleted, we delete the device registrations, the device list, the revocation records and the pairing data. One record remains to stop old devices from registering again; it holds a hash of the account and a time. Email us if you need help.",
          `Rating a tool (from ${NEXT}): this happens only after you choose to send a rating. Your account first collects a ticket that is blinded, so the issuer cannot see it. Within half a day the rating is sent without your account and contains only the tool, the score and the reasons you ticked. The cloud remembers that your account collected a ticket this season but does not record which rating is yours. When very few people rate, timing could hint at who did, so nothing is published below 20 ratings. Requests are limited per IP address; the count lasts one minute and is not stored. Deleting your account deletes the ticket record. Ratings already sent match nobody and stay in the totals.`,
          "Feedback: only when you press Send does the form go to us. Apart from what you see on the form, it carries a format version and a random number that prevents duplicates. We delete the content after 180 days and any email address you left after 90 days. Database recovery records may last up to 30 more days. The transfer goes through Cloudflare, which uses your IP address in transit. We do not keep it.",
        ] },
        { title: "7. Regional information", text: [
          "European Union, European Economic Area and United Kingdom: Causally Inc. is the controller of the personal data we hold about you. We process it because it is necessary to provide the service you use (sign-in and the device directory); for our legitimate interests in keeping the service secure and preventing abuse (request limits and error records); and with your consent (feedback and email addresses, which you can withdraw at any time without affecting processing before then). You have the right to access, correct and delete your data, to receive a copy of it, and to restrict or object to its processing. You may also complain to your local data protection authority; in the UK this is the Information Commissioner’s Office (ICO).",
          "Your data may be processed outside the region where you live, including in the United States. When data leaves the EU, the EEA or the UK, we apply the safeguards required by applicable law.",
          "United States: We do not sell your personal information or share it for cross-context behavioral advertising. You can ask to know what personal information we have collected about you and ask us to delete or correct it; we will not treat you differently for exercising these rights.",
          "Canada: You can ask to access and correct the personal information we hold about you, and you may complain about our handling of it to the Office of the Privacy Commissioner of Canada.",
          `To exercise these rights, email ${MAIL}. We will reply within the period required by applicable law after verifying your identity.`,
        ] },
        { title: "8. Children", text: ["GleanIt is not intended for anyone under 16, and we do not knowingly collect personal information from them."] },
        { title: "9. Changes", text: [`When features change, we check the data flows before updating this page. Updates take effect when published here, with the date and version at the top. The code is public, and you can check every statement above in the [source](${GITHUB_URL}).`] },
        { title: "10. Contact", text: [`For privacy questions, email us at ${MAIL}.`] },
      ],
    },
  },
  "/terms": {
    zh: {
      description: "使用 GleanIt 网站、软件与服务的条款：我们是谁、许可、可接受的使用、第三方服务、无担保、责任限制与适用法律。",
      intro: ["使用 GleanIt 网站（gleanit.causally.xyz）、软件或服务，即表示你接受以下条款。", "最近更新 2026-12-27 · 版本 1.0"],
      sections: [
        { title: "1. 服务与提供方", text: [
          `我们是 Causally Inc.，负责开发和运营 GleanIt。你可以通过 ${MAIL} 联系我们。`,
          "GleanIt 是运行在你自己设备上的软件，让你接上的 AI 工具记住你的偏好和项目背景。我们另外运营账号与设备目录服务，用来让你的几台设备找到彼此。",
        ] },
        { title: "2. 账号与安全", text: [
          "只在一台设备上使用不需要账号。登录之后，请妥善保管你的 Causally 账号、恢复口令和设备；用你的账号登记的设备由你负责。设备丢失时，请尽快在其他设备上撤销它。",
          "我们没有你的密钥和记忆正文。丢失全部设备和恢复用的那一份，记忆就无法找回。",
        ] },
        { title: "3. 许可与知识产权", text: [
          `GleanIt 免费，源码公开。自 3.0.0 起，项目自有内容以 [MIT + NO CLAUDE（MITNC-1.0）](${LICENSE}) 许可证发布。你可以使用、复制、修改、分发和销售它，分发时保留版权声明、许可声明和许可证第 2 条。许可证不授权给 Anthropic 及第 2 条列明的关联方，也不允许把软件及其衍生作品提供给它们。你可以为自己的目的使用 Claude Code 等工具。更早的版本适用随附的许可。本页与许可证不一致时，以许可证为准。`,
          "我们按各自的许可证使用第三方组件和字体。第三方商标和名称归各自的所有者所有。",
          "你的记忆和其他内容归你所有。我们如何处理你的数据，见[隐私政策](/privacy)。",
        ] },
        { title: "4. AI 的使用", text: ["记忆的整理由你接上的工具和模型完成，工具的回答也由它们生成，都可能有错。请在采用前自行检查，记错的内容可以随时改正或抹除。"] },
        { title: "5. 可接受的使用", text: ["你不得用 GleanIt 从事违法活动，不得存储或处理你无权使用的内容，不得绕过限制或干扰我们的服务。让它记住他人的信息前，请遵守当地法律并取得必要同意。"] },
        { title: "6. 第三方服务", text: [
          "GleanIt 依赖你选用的工具（例如 Claude Code、Codex、OpenCode、DeepSeek Harness）和它们使用的模型服务。设备之间连接时会用到公共地址发现服务，网站和安装包由 Cloudflare 提供。这些服务由各自的提供方运营，各有其条款与隐私政策，我们无法控制它们的可用性、内容和变更。",
          "用订阅账号登录工具时，请确认提供方的条款允许你这样使用。",
        ] },
        { title: "7. 费用与服务变更", text: [
          "GleanIt 免费，不靠广告，我们不出售你的数据。你所用的第三方工具和模型可能收费，由你承担，后台回想也计入其中。记忆随时可以导出。",
          "我们不承诺账号与设备目录服务的可用性，它们可能随时调整、中断或停止；停止后，本机上的记忆照常可用。",
        ] },
        { title: "8. 无担保与责任限制", text: [
          "我们按「现状」提供网站、软件和服务，不作任何明示或默示的担保，也不承诺提供技术支持。",
          "GleanIt 不是备份工具，重要内容请另行保存。",
          "在法律允许的最大范围内，我们及其他贡献者不对因使用或无法使用本网站、软件或服务而产生的任何直接、间接、附带、特殊或后果性损害承担责任，包括数据丢失、费用支出或业务中断。本条款不排除依法不得排除的责任，包括因过失造成的死亡或人身伤害，以及欺诈。",
        ] },
        { title: "9. 更新与终止", text: [
          "你可以随时停止使用，断开工具并卸载，做法见[安装说明](/docs/start/install)。如果你要删除数据，请按隐私政策第 6 节的说明操作。",
          "为防止滥用，我们可能限制或拒绝对账号与设备目录服务的请求。",
        ] },
        { title: "10. 适用法律与争议解决", text: ["本条款适用美国马萨诸塞州法律（不含其冲突法规则），因本条款或 GleanIt 引起的争议由马萨诸塞州的州法院或联邦法院管辖。你居住在英国的，本条款适用英格兰和威尔士法律，你也可以在你居住地（苏格兰或北爱尔兰）的法院提起诉讼。你居住在欧盟或欧洲经济区的，你可以在你居住国的法院提起诉讼。无论你居住在哪里，本条款都不影响你居住地法律强制给予消费者、不能以合同排除的权利。"] },
        { title: "11. 条款变更与联系", text: ["我们可能随产品更新修改本条款。修改后的版本在本页发布即生效，页首标注日期与版本。", `关于本条款的问题，请发邮件给我们：${MAIL}。`] },
      ],
    },
    en: {
      description: "Terms for using the GleanIt website, software and services. Who we are, license, acceptable use, third-party services, no warranty, limitation of liability and governing law.",
      intro: ["By using the GleanIt website (gleanit.causally.xyz), software or services, you agree to these terms.", "Last updated 2026-12-27 · Version 1.0"],
      sections: [
        { title: "1. The service and who we are", text: [
          `We are Causally Inc. We develop and operate GleanIt. You can reach us at ${MAIL}.`,
          "GleanIt is software that runs on your own devices and lets the AI tools you connect remember your preferences and project background. We also run the account and device directory services that let your devices find each other.",
        ] },
        { title: "2. Accounts and security", text: [
          "You need no account on a single device. Once you sign in, keep your Causally account, your recovery passphrase and your devices safe; you are responsible for the devices registered to your account. If you lose one, revoke it from another device as soon as you can.",
          "We hold neither your keys nor the content of your memories. If you lose every device and your restorable copy, your memories cannot be recovered.",
        ] },
        { title: "3. License and intellectual property", text: [
          `GleanIt is free and its source is public. From version 3.0.0 on, the project’s own material is released under the [MIT + NO CLAUDE license (MITNC-1.0)](${LICENSE}). You may use, copy, modify, distribute and sell it, as long as you keep the copyright notice, the permission notice and Section 2 of the license. The license grants nothing to Anthropic and the affiliates defined in Section 2, and does not allow you to provide the software or its derivatives to them. You may use tools such as Claude Code for your own purposes. Earlier versions keep the licenses they came with. If this page and the license differ, the license prevails.`,
          "Third-party components and fonts are used under their respective licenses. Third-party trademarks and names belong to their owners.",
          "Your memories and other content remain yours. The [Privacy Policy](/privacy) describes how we handle your data.",
        ] },
        { title: "4. Use of AI", text: ["The tools and models you connect organize your memories and generate the answers you read. Both may contain errors. Review results before you rely on them. You can correct or erase a mistaken memory at any time."] },
        { title: "5. Acceptable use", text: ["You must not use GleanIt for anything illegal, store or process content you have no right to use, bypass limits or disrupt our services. Before it remembers details about other people, follow local law and obtain any consent you need."] },
        { title: "6. Third-party services", text: [
          "GleanIt depends on the tools you use, such as Claude Code, Codex, OpenCode or DeepSeek Harness, and on their model services. Devices use public address discovery services to connect, and Cloudflare delivers the website and the installation packages. Their providers operate them under their own terms and privacy policies, and we have no control over their availability, content or changes.",
          "If you sign in to a tool with a subscription, make sure its terms allow this use.",
        ] },
        { title: "7. Fees and changes to the service", text: [
          "GleanIt is free. It is not funded by advertising, and we do not sell your data. Third-party tools and models may charge fees, which you pay, including for reflection in the background. You can export your memories at any time.",
          "We do not guarantee the availability of the account and device directory services. They may change, pause or stop at any time; the memories on your devices keep working without them.",
        ] },
        { title: "8. No warranty and limitation of liability", text: [
          "The website, software and services are provided “as is”, without warranty of any kind, express or implied, and we do not promise technical support.",
          "GleanIt is not a backup tool; keep your own copies of anything important.",
          "To the fullest extent permitted by law, we and other contributors are not liable for any direct, indirect, incidental, special or consequential damages arising from the use of, or inability to use, the website, software or services, including data loss, expenses or business interruption. Nothing in these terms excludes any liability that cannot be excluded under applicable law, including liability for death or personal injury caused by negligence, and for fraud.",
        ] },
        { title: "9. Updates and termination", text: [
          "You can stop at any time by disconnecting your tools and uninstalling, as described in the [installation guide](/docs/start/install). For instructions on deleting your data, see section 6 of the Privacy Policy.",
          "To prevent abuse, we may limit or refuse requests to the account and device directory services.",
        ] },
        { title: "10. Governing law and disputes", text: ["These terms are governed by the laws of the Commonwealth of Massachusetts, United States, without regard to its conflict-of-laws rules, and disputes arising from these terms or GleanIt are subject to the jurisdiction of the state and federal courts located in Massachusetts. If you live in the United Kingdom, these terms are governed by the laws of England and Wales, and you may also bring proceedings in the courts of Scotland or Northern Ireland if you live there. If you live in the European Union or the European Economic Area, you may bring proceedings in the courts of your country of residence. Wherever you live, nothing in these terms affects the rights that the law where you live gives you as a consumer and that cannot be excluded by contract."] },
        { title: "11. Changes to these terms and contact", text: ["We may change these terms as the product changes. A revised version takes effect when published here, with the date and version at the top.", `For questions about these terms, email us at ${MAIL}.`] },
      ],
    },
  },
};
