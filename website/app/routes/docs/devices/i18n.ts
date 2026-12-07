import { officialHubNote } from "~/i18n/hub";
import type { Messages } from "~/lib/content";

const SELF_HOST_LOGIN = "glit login --origin https://hub.example.com --issuer https://id.example.com/ --client-id gleanit";

export const messages: Messages = {
  zh: {
    metaTitle: "多设备",
    doc: {
      title: "多设备",
      lead: "新设备上是同一个他。设备之间直连同步，云端只保存签名元数据，看不到正文。",
      blocks: [
        { kind: "figure", id: "topology" },
        { kind: "h2", id: "hub", text: "先有一个引导入口" },
        { kind: "p", text: `${officialHubNote.zh}自建的步骤见[自建 Hub](/docs/advanced/self-host-hub)。` },
        { kind: "h2", id: "login", step: 1, text: "两台设备登录同一个账号" },
        { kind: "cmd", label: "用官方账号登录：", head: "Terminal", text: "glit login" },
        { kind: "p", text: "自建时把 origin、issuer、client-id 与 bootstrap、QAD 一起给出：" },
        { kind: "cmd", head: "Terminal", text: SELF_HOST_LOGIN },
        { kind: "h2", id: "start", step: 2, text: "在已有的设备上生成邀请" },
        { kind: "cmd", head: "Terminal", text: "glit pair start" },
        { kind: "p", text: "它生成一份带签名的邀请文件，含发起设备的公钥、一次性秘密与过期时间。" },
        { kind: "h2", id: "join", step: 3, text: "在新设备上读入邀请" },
        { kind: "cmd", head: "Terminal", text: "glit pair join --invitation invitation.json" },
        { kind: "p", text: "新设备把自己的设备公钥写回邀请，并显示一个完整指纹。" },
        { kind: "h2", id: "approve", step: 4, text: "在两台设备上核对完整指纹" },
        { kind: "cmd", head: "Terminal", text: "glit pair approve --fingerprint <完整指纹>" },
        { kind: "p", text: "在已有设备上把你刚在新设备看到的完整指纹逐字核对，确认后才批准。再在新设备上接上宿主：" },
        { kind: "cmd", head: "Terminal", text: "glit connect" },
        { kind: "h2", id: "sees", text: "云端看得到什么" },
        { kind: "p", text: "云端只保存签名授权、候选顺序、head 与摘要、短期签名地址。记忆正文、群原件与密钥经设备间 DirectIp 直连；引导服务只做中继、地址发现与健康检查。更完整的说明在[安全与信任](/docs/guide/trust)。" },
      ],
    },
  },
  en: {
    metaTitle: "More devices",
    doc: {
      title: "More devices",
      lead: "The same agent on a new device. Devices sync directly, and the cloud keeps only signed metadata, never the content.",
      blocks: [
        { kind: "figure", id: "topology" },
        { kind: "h2", id: "hub", text: "First, a bootstrap entry" },
        { kind: "p", text: `${officialHubNote.en} The steps are in [Self-host a Hub](/docs/advanced/self-host-hub).` },
        { kind: "h2", id: "login", step: 1, text: "Log both devices in to the same account" },
        { kind: "cmd", label: "Sign in with your official account:", head: "Terminal", text: "glit login" },
        { kind: "p", text: "For a self-hosted setup, give the origin, issuer, client id, bootstrap and QAD together:" },
        { kind: "cmd", head: "Terminal", text: SELF_HOST_LOGIN },
        { kind: "h2", id: "start", step: 2, text: "Create an invitation on the device you already have" },
        { kind: "cmd", head: "Terminal", text: "glit pair start" },
        { kind: "p", text: "It writes a signed invitation file with the sender's public key, a one-time secret and an expiry." },
        { kind: "h2", id: "join", step: 3, text: "Read the invitation on the new device" },
        { kind: "cmd", head: "Terminal", text: "glit pair join --invitation invitation.json" },
        { kind: "p", text: "The new device writes its own device key back into the invitation and shows a full fingerprint." },
        { kind: "h2", id: "approve", step: 4, text: "Compare the full fingerprint on both devices" },
        { kind: "cmd", head: "Terminal", text: "glit pair approve --fingerprint <full fingerprint>" },
        { kind: "p", text: "On the device you already have, compare the full fingerprint character by character with the one shown on the new device, then approve. Then connect a host on the new device:" },
        { kind: "cmd", head: "Terminal", text: "glit connect" },
        { kind: "h2", id: "sees", text: "What the cloud can see" },
        { kind: "p", text: "The cloud keeps only signed authorizations, candidate order, head and digests, and short-lived signed addresses. Memory content, group originals and keys travel directly between devices over DirectIp; the bootstrap only relays, discovers addresses and answers health checks. The fuller account is in [Security and trust](/docs/guide/trust)." },
      ],
    },
  },
};
