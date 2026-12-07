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
### 真实故障与修复

- 表面现象：真实 Rust 客户端（`FabricNode` 数据面）在本机、Azure、源站回环都报 `udp_v4=false/global_v4=None`，而同一地址的 `openssl s_client -quic` 能完成 QUIC/TLS 握手。
- 根因（`hub/internal/relay/qad_udp.go`）：服务端在 3× 反放大预算下直接在 `sendLongPacketLocked` 丢弃超预算的 Handshake 包，但调用方已推进 CRYPTO `writeOffset`，且全文件没有 CRYPTO 重传。rustls/noq 的 ClientHello 只发一个 1200 字节 Initial（预算 3600），官方证书链约 4.0KB、TLS 飞行区约 4.4KB，只发出 3005 字节 CRYPTO 后静默停住。
- Go 的 `verify-qad.py` 发两个 1200 字节 Initial（预算 7200），仓库单测用 718 字节自签链，所以此前一直通过；本地用大链复刻后失败签名与官方逐包一致。
- 修复（提交 `da3499ec`）：TLS 输出先进入 `pendingCrypto`，只有包真正写出才推进 `writeOffset`；已发区间进入 `unackedCrypto`，按 ACK 退休、250ms PTO 重传（每空间最多 6 次）；3× 反放大限制保留，地址验证后按实际接收字节放宽预算并顺序补发。新增 `qad_amplification_test.go` 两条回归（大链 + 小 ClientHello、丢首个 Handshake 包）。
- 修复前/后（同一大链环回脚本）：`global_v4=None` → `global_v4=Some(127.0.0.1:…)`；新增回归修复前均超时、修复后通过；`go test ./internal/relay ./internal/bootstrap ./cmd/gleanit-bootstrap` 通过。

### 官方部署与验收

- 镜像 `gleanit-bootstrap:src-da3499ec`（ID `sha256:d2ff829d30585b6b28e051c57f9ffa218998fd8129bf045b882c1181803e5c00`），由修复二进制 + 旧镜像 CA bundle 的 scratch 镜像构建。
- 部署：备份 `/opt/gleanit-bootstrap/image.env` 为 `image.env.bak-20261208`，把 `GLEANIT_BOOTSTRAP_IMAGE` 改为新 tag，`docker compose --env-file image.env up -d`；容器 `gleanit-bootstrap-bootstrap-1` 重启，`QAD listening on [::]:7842/udp`。
- 官方健康：`https://gleanit-hub.plutokeating.beer/healthz` → `{"service":"gleanit-bootstrap","status":"ok","qad":"listening"}`。
- 生产同路径探针（`FabricNode::bind` + `configure_data_qad` + `wait_for_data_qad_global_v4`）：
  - Azure `20.200.216.6`：`global_v4=Some(20.200.216.6:59696)`。
  - 本机：`global_v4=Some(120.230.113.20:11366)`。
  - 两处均返回 `preferred_relay=Some("https://gleanit-qad.plutokeating.beer/")`。
- 回滚：把 `image.env` 恢复为 `GLEANIT_BOOTSTRAP_IMAGE=gleanit-bootstrap:src-308aa76de2e2`，`cd /opt/gleanit-bootstrap && docker compose --env-file image.env up -d`；旧镜像仍在。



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
