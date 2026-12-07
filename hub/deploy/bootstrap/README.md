# 部署 gleanit-bootstrap

独立的无状态连接引导服务，复用 `hub/internal/relay` 的 iroh WebSocket 与 QAD（QUIC 地址发现）协议。所有设备使用相同协议；没有设备角色配置。

仅提供 `GET /healthz`、`/ping`、`/generate_204`、`/relay` 与可选 UDP QAD。Go 的 GET 路由也支持 HEAD。所有 `/v1/*`、`/metrics`、blob 路由均为 404，不初始化账户、数据库、pack、封存钥匙、群、恢复或 webhook 服务；不读取 `GLEANIT_HOME` 或旧 `GLEANIT_HUB_*` 配置，不生成用户文件。镜像无数据卷，根文件系统只读。

引导成功不代表登录、配对或同步完成。设备数据仍须经 DirectIp 直连；不能把 relay 可用当成数据可走中继的许可。本入口的新增也不表示旧 Hub 已清退，旧调用者与业务留待联合清理。

## HTTP Tunnel / 本机反向代理

在本目录执行：

```sh
cp bootstrap.env.example bootstrap.env
docker compose up -d --build
docker compose ps
curl --fail http://127.0.0.1:8443/healthz
```

默认只向宿主机回环发布 HTTP，QAD 关闭。代理必须提供可信 HTTPS，并允许 `/relay` 的 WebSocket 升级与长连接。反代造成的 TLS Exporter 不匹配由现有协议回退到签名挑战认证。

**HTTP Tunnel 不传 UDP。** Tunnel 的健康状态与 HTTPS 证书无法证明 UDP QAD 可用；没有独立的 UDP 网络入口与可信证书时，不提供公网地址发现。Cloudflare 代理域名通常解析到代理节点，不能据此把 UDP 发给源站。UDP 被阻断时直连同步可能等待，不回退为运营方云端数据同步。

## HTTPS 与 QAD 直出

准备签给 `bootstrap.example.com` 的公开 CA 完整证书链与私钥；文件应由运行 UID 65532 可读，私钥限制为该 UID 可读，不提交进 Git。然后：

```sh
BOOTSTRAP_SERVER_NAME=bootstrap.example.com \
BOOTSTRAP_CERT_FILE=/etc/gleanit-bootstrap/fullchain.pem \
BOOTSTRAP_KEY_FILE=/etc/gleanit-bootstrap/privkey.pem \
BOOTSTRAP_TCP_PUBLISH=443 \
docker compose -f compose.yaml -f compose.tls.yaml up -d --build
```

证书通过只读 secrets 输入，仍没有数据卷。域名须仅 DNS 解析至源站公网 IP；放行 TCP 443 与 UDP 7842。QAD 主机由客户端单独配置（`--qad`/`qad_url`），relay 与 QAD 可以是不同域名；不要假设 relay 域名指向 QAD 源站，也不要把 UDP 换到客户端没有配置的端口。证书 SAN、信任链、有效期在启动时验证，证书对不完整或无可信证书时启动失败；不会生成自签名证书或降级为不校验 TLS。

证书只在启动时加载，续期后重启服务。`TLS_CA_FILE` 可用于私有 PKI，且每个客户端必须信任同一 CA；这不表示默认公网客户端会信任它。不得用跳过验证的方式使检查变绿。

默认 compose 发布 IPv4 UDP。需要 IPv6 或使用会改写 UDP 源地址的 rootless Docker / Docker Desktop 时，须选择保留真实来源的网络部署（例如 Linux host 网络，并删除 ports 映射）；再实测地址发现回报的 IP 和端口。仅宿主机 UDP bind 成功不足以宣称公网可用。

## 配置与健康检查

配置全部以 `GLEANIT_BOOTSTRAP_` 开头，无数据库、用户身份或设备拓扑参数。

| 后缀 | 默认值 | 作用 |
| --- | --- | --- |
| `ADDR` | `127.0.0.1:8443` | HTTP(S) 监听；compose 内为 `0.0.0.0:8443` |
| `TLS` | 配置证书时 true，否则 false | HTTPS 开关；false 可配合本机反代与独立 QAD |
| `TLS_CERT_FILE` / `TLS_KEY_FILE` | 空 | 必须成对输入，不生成证书 |
| `TLS_SERVER_NAME` | 空 | 配证书必填；校验 SAN，健康检查拨回环时仍验证此名称 |
| `TLS_CA_FILE` | 空（系统 CA） | 可选私有 CA 信任文件；不关闭校验 |
| `QAD_ADDR` | `off` | 关闭或 UDP 地址；启用必须有可信证书对 |
| `MAX_CONNECTIONS` | `1024` | TCP 连接上限，包括未认证与已升级 WebSocket |
| `QUEUE_DEPTH` | `64` | 每连接 relay 队列深度 |
| `ESTABLISH_TIMEOUT` | `10s` | relay 认证超时 |

QAD 沿用现有协议实现的最多 4096 会话与 15 秒空闲清理。连接数、队列与超时配置必须为正值，格式错误直接失败。QAD 保留 RFC 9000 的 3× 反放大限制：客户端地址验证前不超发；预算不足时保留未发送的握手 CRYPTO，验证后按实际接收字节继续发送，并按 ACK/PTO 重传（每空间最多 6 次）。这保证大证书链或小 ClientHello 不会被静默截断。回归用例在 `hub/internal/relay/qad_amplification_test.go`，覆盖大链 + 单 Initial 与首个 Handshake 包丢失。

`gleanit-bootstrap healthcheck` 校验本机 `/healthz` 的 HTTP 200、服务名和状态，失败退出 1，参数错误退出 2。HTTPS 检查校验信任链与 SAN，不使用 insecure。响应中的 `qad=disabled/listening` 仅表示配置与本地监听，不声称公网可达，也不验证完整设备同步。容器健康检查用同一命令。

SIGINT / SIGTERM 会停止 HTTP、关闭所有 WebSocket（包括未完成认证的连接）和 QAD，释放端口；没有需要保存的业务状态。

## 本地验证（合成身份）

从 `hub/` 执行，所有临时 HOME/XDG/TMPDIR 都应位于外部合成目录，依赖缓存复用原位置：

```sh
CGO_ENABLED=0 go build -o /tmp/opencode/gleanit-bootstrap ./cmd/gleanit-bootstrap
go vet ./...
CGO_ENABLED=1 go test -race ./...
python3 deploy/bootstrap/verify-qad.py
python3 deploy/bootstrap/verify-container.py
rm /tmp/opencode/gleanit-bootstrap
```

Go 测试覆盖 HTTPS/WSS 真连接、签名拒绝、转发、连接限制、旧业务 404、静态二进制健康退出码与 SIGTERM、无用户文件写入及无旧业务依赖。`verify-qad.py` 通过 Go overlay 复用现有 relay 测试客户端，对新 bootstrap 实跑 IPv4/IPv6 QAD；只把原客户端的 insecure 改为显式合成根信任，并将服务构造改为 bootstrap。它不改 relay 源文件、不另存一套 QUIC 协议实现，临时文件自动清理。受信证书必须成功，未知 CA 与错误 SAN 的子测试必须因证书验证失败；脚本总退出 0 才通过。

`verify-container.py` 需要本机 Linux Docker daemon、Go、OpenSSL 与 Python 3。它真实构建本目录 Dockerfile，用同一个临时命名容器依次验 HTTP 和 HTTPS/QAD。服务只绑定随机分配的回环端口；host 网络用于验证停止后 TCP/UDP 端口释放，不创建、修改或删除任何 Docker 网络。

容器验收检查实际 UID/GID 65532、根文件系统写入返回 EROFS、无数据卷、Docker HEALTHCHECK、二进制健康检查正反退出码、旧业务 404、真实 QAD 地址回报及 CA/SAN 拒绝、SIGTERM 退出 0。合成证书与只读探针放在 `/tmp/opencode`，以只读 bind 输入；Docker 创建的 `/test-fixtures` 挂载点单独核对，运行期间不得新增文件系统变化。结束只删除本次命名容器、镜像和临时目录，保留共享基础镜像与构建缓存，不执行全局 prune。镜像构建只尝试一次，仓库连接失败即报阻塞。

已由调用者构建的本任务专用镜像可用 `--image gleanit-bootstrap-acceptance:<唯一标签>` 验收；脚本结束会删除这个显式传入的镜像，不应传入需要保留的产物。容器 QAD 使用 `verify-qad.py --address <合成回环地址> --ca-file <合成CA路径>` 探测实际镜像中的进程，不另起替代服务。

公网发布前仍须从外部网络分别验证 DNS、HTTPS SAN、WSS 认证、UDP QAD 地址回报，再验配对与设备间直连同步。这里的本地检查不替代这些门禁。
