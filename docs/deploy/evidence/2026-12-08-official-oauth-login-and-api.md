# 官方 OAuth 登录与元数据服务部署证据（2026-12-08）

状态：官方 OAuth 客户端回环回调已登记，`gleanit-api` 已部署到包含 onboarding 路由的当前版本，真实浏览器 `glit login` 成功（新 Agent 返回 `pairing_required`，属预期）。公网 UDP 7842 的 QUIC/TLS 握手已通；QAD 的 observed-address 结果仍需从外部网络复验。

## 1. 官方 OAuth 客户端回环回调

- 客户端：`gleanit-runtime`，issuer `https://id.causally.xyz/`，回调路径 `SHA256(issuer)` = `b01c97465d10ef5b66f527d46c7cc38c32b8431d1599f2ab293a4d890bd68478`。
- 变更：在 Project.Luwu 的 `deploy/gcp/clients.json` 增加 `http://127.0.0.1:53682/oauth/callback/b01c...`，保留 `xyz.causally.gleanit://auth`；提交 `2f3e8ae`。
- 回环端口语义：本地 Hydra v26.2.0 实测，字面 `127.0.0.1` 忽略端口（登记 12345、请求 54321 通过）；`localhost`、非回环主机、路径不一致均拒绝。
- 部署：Cloud Build `80b29844` 构建 `luwu:2f3e8aecaef2`，`SKIP_BUILD=1 deploy/gcp/deploy.sh`；修订 `luwu-id-00031-wms`（上一修订 `luwu-id-00030-2cb`）。
- 验证：
  - 启动日志 `[clients] gleanit-runtime：已更新`。
  - `causally-id doctor --client-id gleanit-runtime --redirect-uri <回环地址>` 返回“客户端与回调地址已登记”。
  - 浏览器授权后回环回调收到 `code`，token 交换与 userinfo 成功。

## 2. 官方 `gleanit-api` 部署

- 现象：真实 `glit login` 在 token/userinfo 成功后调用 `GET /api/agents/default`，返回 `404 {"detail":"not found"}`，daemon 报 `PERMISSION_DENIED ... account metadata NotFound`。
- 原因：生产 Worker 仍是旧版本，缺少 onboarding 路由；同域 `/api/me`、`/api/devices` 已存在并返回 401。
- 变更：`services/gleanit-api` 在当前源码上执行 `npm run deploy -- --keep-vars`（`wrangler.production.jsonc`，`DEVICE_METADATA_ENABLED=1`）。
- 结果：
  - 线上 `/api/agents/default` 从 404 变为 `401 {"detail":"unauthorized"}`；`/health` 200。
  - Worker 版本 `70aca049-0459-419c-ae25-c6205b7e4a91`；上一版本 `3b72a1d3-466f-485a-973b-5bc1dc3c69ae`。
  - 部署前 `npm test`：25 个测试文件、269 项通过；D1 迁移 `0000–0003` 均为已应用。
- 回滚：`npx wrangler rollback 3b72a1d3-466f-485a-973b-5bc1dc3c69ae -c wrangler.production.jsonc`。

## 3. 真实浏览器登录

- 桌面 CLI 使用 `glit login` 打开 `http://127.0.0.1:<port>/start`，Edge 中已有 `test@causally.xyz` 会话。
- 首次运行失败：Chromium 在跨站重定向前对回环地址发起预连接，单线程监听把空连接回成 `400 Invalid request` 并关闭；浏览器随后把该空响应当作导航结果。
- 修复：`crates/gleanit-daemon/src/network_account/login.rs` 在接受连接后先做 300 ms `peek`，无首字节的预连接不发响应直接丢弃；提交 `806b104f`。
- 复验：
  - 浏览器直达回环后显示 `You may close this window.`，无需 curl 代发。
  - 新 Agent `4fce82db…`（home1）登录后 `state=registry_active`、`roster_height=1`。
  - 同账号第二个 Agent `253f4e0b…`（home3）登录后 `state=pairing_required`，符合“首台已登记、后续设备需配对”的合同。

## 4. 公网 UDP 7842

- 源站：`i-wz94rxp5mvev8nptntje`（Alibaba Cloud，cn-shenzhen，公网 `47.115.33.61`），`gleanit-bootstrap` 容器 healthy，host 网络监听 `*:7842`。
- 安全组：`sg-wz9f0h7du7njemworeyx` 增加入方向 `自定义 UDP 7842/7842，0.0.0.0/0，优先级 1，描述 GleanIt QAD`（2026-12-08 05:49:22）。
- 放行前：本机 `openssl s_client -quic` 对 `47.115.33.61:7842` 无响应；对 `1.1.1.1:443` 正常。
- 放行后：同一命令完成 QUIC/TLS 握手，证书 `CN=gleanit-qad.plutokeating.beer`（Let's Encrypt，ISRG Root X1 链），ALPN `/iroh-qad/0` 通过。
- 未完成（且现有探针不足以下结论）：`cargo run -p gleanit-fabric --example check_qad -- https://gleanit-qad.plutokeating.beer` 在本机、Azure `20.200.216.6`、源站回环三条路径都报 `udp_v4=false/global_v4=None`。
  - 本机 `openssl s_client -quic` 对同一地址握手成功，证书链 `leaf ← Let's Encrypt YR1 ← ISRG Root YR ← ISRG Root X1`；UDP/TLS 公网可达已确认。
  - 该 `check_qad` 例子的裸 `Endpoint::insert_relay` 探针 **对本地完整 `gleanit-hub` 与自签证书同样超时**，而仓库的 `FabricNode` 数据面探针 `data_qad_discovers_its_own_socket_without_relay_transport` 1/1 通过。因此裸探针失败不能证明官方 QAD 服务故障，不能据此改服务器。
  - 有效验收应使用生产同路径：`FabricNode::bind` + `configure_data_qad` + `wait_for_data_qad_global_v4`，从外部网络取得 `global_v4`。该探针尚未执行，故 QAD observed-address 仍为未验证项。
  - 下一步：把 `data_qad_config` 的 FabricNode 探针参数化为官方 `https://gleanit-qad.plutokeating.beer:7842`，在 Azure 跑一次；拿到 `global_v4` 后再决定是否需要重建 bootstrap 镜像或修证书链。

## 复验命令

```sh
# OAuth 客户端登记
node skills/causally-id/sdk/bin/causally-id.mjs doctor \
  --client-id gleanit-runtime \
  --redirect-uri 'http://127.0.0.1:53682/oauth/callback/b01c97465d10ef5b66f527d46c7cc38c32b8431d1599f2ab293a4d890bd68478'

# 元数据路由
curl -sS -o /dev/null -w '%{http_code}\n' https://gleanit.plutokeating.beer/api/agents/default

# 公网 QAD（在真实公网 DNS 的外部主机执行）
cargo run -p gleanit-fabric --example check_qad -- https://gleanit-qad.plutokeating.beer
```
