import type { Lang } from "./core";

// 全站唯一一处提到官方 bootstrap 的句子。
// 多设备页与自建 Bootstrap 页都渲染这一句，别处不再重复。
export const officialHubNote: Record<Lang, string> = {
  zh: "默认用官方 bootstrap：它只做 iroh 中继、UDP 7842 地址发现与健康检查，不存账号、记忆正文或群材料。也可以自建，部署包就在仓库里。",
  en: "The official bootstrap is used by default: it only relays iroh traffic, serves UDP 7842 address discovery and health checks. It stores no accounts, memory bodies or group material. You can also run your own; the deployment bundle is in the repository.",
};
