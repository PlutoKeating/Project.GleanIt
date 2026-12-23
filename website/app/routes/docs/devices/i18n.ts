import type { Messages } from "~/lib/content";

const SELF_HOST_LOGIN = "glit login --origin https://gleanit.example.com --issuer https://id.example.com/ --client-id gleanit --stun stun.example.com:3478";

export const messages: Messages = {
  zh: {
    metaTitle: "多设备",
    doc: {
      title: "多设备",
      lead: "新设备上是同一个他。设备之间直连同步，云端只保存签名元数据，看不到正文。",
      blocks: [
        { kind: "figure", id: "topology" },
        { kind: "h2", id: "direct", text: "设备之间直连" },
        { kind: "p", text: "记忆正文只走两台设备之间的直连。设备先向公共 STUN 服务器问到自己的公网出口地址，请求里没有账号、设备标识或你的数据；再经云端的元数据服务交换带签名的地址，然后互相打洞。同一个局域网里的设备会直接发现对方。" },
        { kind: "p", text: "没有中继，也没有需要你部署的服务器。连接建立后，双方先用各自的设备密钥确认对方的身份，再开始同步。两边的网络都不允许直连时，同步会暂停并说明原因。" },
        { kind: "h2", id: "login", step: 1, text: "两台设备登录同一个账号" },
        { kind: "cmd", label: "用官方账号登录：", head: "Terminal", text: "glit login" },
        { kind: "p", text: "用自建的元数据服务时，把 origin、issuer、client-id 一起给出；要换 STUN 服务器，可以重复加 --stun：" },
        { kind: "cmd", head: "Terminal", text: SELF_HOST_LOGIN },
        { kind: "h2", id: "start", step: 2, text: "在已有的设备上生成邀请" },
        { kind: "cmd", head: "Terminal", text: "glit pair start" },
        { kind: "p", text: "它生成一份带签名的邀请文件，含发起设备的公钥、一次性秘密与过期时间。" },
        { kind: "h2", id: "join", step: 3, text: "在新设备上读入邀请" },
        { kind: "cmd", head: "Terminal", text: "glit pair join --invitation invitation.json" },
        { kind: "p", text: "新设备把自己的设备公钥写回邀请，并显示一个完整指纹。" },
        { kind: "h2", id: "approve", step: 4, text: "在两台设备上核对完整指纹" },
        { kind: "cmd", head: "Terminal", text: "glit pair approve --fingerprint <完整指纹>" },
        { kind: "p", text: "在已有设备上把你刚在新设备看到的完整指纹逐字核对，确认后才批准。再在新设备上接上编程工具：" },
        { kind: "cmd", head: "Terminal", text: "glit connect" },
        { kind: "h2", id: "sees", text: "云端看得到什么" },
        { kind: "p", text: "云端只保存签名授权、候选顺序、head 与摘要、短期签名地址。记忆正文、群原件与密钥只走设备间直连，不经云端；公共 STUN 服务器只看到设备的出口地址。更完整的说明在[安全与信任](/docs/guide/trust)。" },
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
        { kind: "h2", id: "direct", text: "Devices connect directly" },
        { kind: "p", text: "Memory content travels only over a direct connection between two devices. A device first asks a public STUN server for its own public address; the request carries no account, device identifier or data of yours. It then exchanges signed addresses through the cloud metadata service, and the two devices punch through to each other. Devices on the same local network find each other directly." },
        { kind: "p", text: "There is no relay and no server for you to deploy. Once connected, each side confirms the other's identity with its device key before syncing starts. When neither network allows a direct connection, syncing pauses and says why." },
        { kind: "h2", id: "login", step: 1, text: "Log both devices in to the same account" },
        { kind: "cmd", label: "Sign in with your official account:", head: "Terminal", text: "glit login" },
        { kind: "p", text: "With a self-hosted metadata service, give the origin, issuer and client id together; to use other STUN servers, repeat --stun:" },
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
        { kind: "p", text: "The cloud keeps only signed authorizations, candidate order, head and digests, and short-lived signed addresses. Memory content, group originals and keys travel only over the direct connection between devices, never through the cloud; a public STUN server sees only a device's public address. The fuller account is in [Security and trust](/docs/guide/trust)." },
      ],
    },
  },
};
