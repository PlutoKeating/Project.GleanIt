import { GITHUB_URL } from "~/i18n/core";
import { officialHubNote } from "~/i18n/hub";
import type { Messages } from "~/lib/content";

const BUNDLE = `${GITHUB_URL}/tree/main/hub/deploy/bootstrap`;

export const messages: Messages = {
  zh: {
    metaTitle: "自建 Hub",
    doc: {
      title: "自建 Hub",
      lead: "当前 Hub 是无状态引导服务：只在设备之间中继密文，并帮设备发现彼此的公网地址。它不存数据，所以放在哪台机器上都不改变谁能读你的内容。",
      blocks: [
        { kind: "p", text: officialHubNote.zh },
        { kind: "h2", id: "bundle", step: 1, text: "取得部署包" },
        { kind: "p", text: `部署包在仓库的 [hub/deploy/bootstrap](${BUNDLE}) 目录里：容器编排、不用容器时的说明，以及每一项设置的注释。账号与名册的元数据面是另一件服务，默认用官方 origin。` },
        { kind: "h2", id: "machine", step: 2, text: "准备一台有公网地址的机器" },
        { kind: "p", text: "给它一个域名，证书签给这个域名。设备要够得着它的两个入口：" },
        {
          kind: "table",
          head: ["入口", "用途", "要求"],
          rows: [
            ["443 / TCP", "中继密文转发与健康检查", "可以放在隧道或反向代理后面"],
            ["7842 / UDP", "帮设备发现彼此之间直连的公网地址", "必须直连公网，可以是独立域名；不可达时设备等待 DirectIp，中继不承载正文"],
          ],
        },
        { kind: "h2", id: "check", step: 3, text: "启动并自检" },
        { kind: "p", text: "按部署包里的注释填好地址与证书，然后启动。HTTP 隧道转发不了 UDP，所以地址发现要另外直出。启动后确认它在线：" },
        { kind: "cmd", label: "把地址换成你的 bootstrap：", head: "Terminal", text: "curl -fsS https://hub.example.com/healthz" },
        { kind: "h2", id: "use", step: 4, text: "让设备用它" },
        { kind: "cmd", head: "Terminal", text: "glit login --origin https://hub.example.com --issuer https://id.example.com/ --client-id gleanit --bootstrap https://hub.example.com --qad https://hub-qad.example.com" },
        { kind: "p", text: "每台设备都登录到同一个 origin 与 issuer，再用你的 bootstrap 与 QAD，然后按[多设备](/docs/guide/devices)生成邀请、核对指纹。" },
        { kind: "h2", id: "license", text: "许可证" },
        { kind: "p", text: "bootstrap 的许可证是 AGPL-3.0-only。其余部分是 Apache-2.0。" },
      ],
    },
  },
  en: {
    metaTitle: "Self-host a Hub",
    doc: {
      title: "Self-host a Hub",
      lead: "The Hub today is a stateless bootstrap: it relays ciphertext between devices and helps them discover each other's public addresses. It stores no data, so where it runs does not change who can read your content.",
      blocks: [
        { kind: "p", text: officialHubNote.en },
        { kind: "h2", id: "bundle", step: 1, text: "Get the deployment bundle" },
        { kind: "p", text: `The bundle is in the repository under [hub/deploy/bootstrap](${BUNDLE}): container orchestration, a guide for running without containers, and a comment for every setting. The metadata side for accounts and rosters is a separate service and defaults to the official origin.` },
        { kind: "h2", id: "machine", step: 2, text: "Prepare a machine with a public address" },
        { kind: "p", text: "Give it a domain name and a certificate issued for that name. Devices need to reach it through two entrances:" },
        {
          kind: "table",
          head: ["Entrance", "Purpose", "Requirement"],
          rows: [
            ["443 / TCP", "relaying ciphertext and health checks", "may sit behind a tunnel or a reverse proxy"],
            ["7842 / UDP", "helps devices discover each other's public addresses", "must be reachable directly and may use its own host; without it devices wait for DirectIp, and the relay does not carry payload"],
          ],
        },
        { kind: "h2", id: "check", step: 3, text: "Start it and check" },
        { kind: "p", text: "Fill in the address and certificate as the bundle's comments describe, then start it. An HTTP tunnel cannot carry UDP, so address discovery must be exposed directly. Once it is running, confirm it is online:" },
        { kind: "cmd", label: "Replace the address with your bootstrap:", head: "Terminal", text: "curl -fsS https://hub.example.com/healthz" },
        { kind: "h2", id: "use", step: 4, text: "Point your devices at it" },
        { kind: "cmd", head: "Terminal", text: "glit login --origin https://hub.example.com --issuer https://id.example.com/ --client-id gleanit --bootstrap https://hub.example.com --qad https://hub-qad.example.com" },
        { kind: "p", text: "Log every device in to the same origin and issuer, then point them at your bootstrap and QAD, and pair them as described in [More devices](/docs/guide/devices): create an invitation on one device and compare the full fingerprint on both." },
        { kind: "h2", id: "license", text: "License" },
        { kind: "p", text: "The bootstrap is licensed AGPL-3.0-only. Everything else is Apache-2.0." },
      ],
    },
  },
};
