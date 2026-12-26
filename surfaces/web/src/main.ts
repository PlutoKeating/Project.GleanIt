// 同源入口：页面由本机守护进程托管，握手与读写都只和它说话。
// 唯一的例外是匿名反馈，只在用户点「发送」时发一次。
import { SeaClient } from "./api/client.js";
import { GovernanceApp } from "./app.js";
import { platformOf } from "./ui/feedback.js";

const root = document.getElementById("app");
if (root) {
  const api = new SeaClient();
  const app = new GovernanceApp(root, {
    api,
    feedback: { platform: platformOf(navigator.userAgent), app: () => api.version },
  });
  void app.start();
}
