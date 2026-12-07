# 部署 gleanit-bootstrap

当前受支持的 Hub 入口是无状态引导服务 `gleanit-bootstrap`：它复用 `hub/internal/relay`
的 iroh WebSocket 中继与 QAD，只提供 `GET /healthz`、`/ping`、`/generate_204`、`/relay`
与可选 UDP `7842` QAD。它不初始化账户、数据库、密文包、租约、群或 Webhook 队列，也不读
`GLEANIT_HOME` 或旧的 `GLEANIT_HUB_*` 配置。

> **旧业务已不可达。** 旧 `gleanit-hub` 的 `/v1/*`（账号、密文 Packfile、租约、群提交、
> Webhook 队列、恢复、`/metrics`、`/v1/meta`）在当前引导服务上一律返回 `404`。账号、名册、
> 群与入站元数据改由 `services/gleanit-api` 承担，记忆正文与群原件由设备间 DirectIp 交付。

完整部署细节以 [`bootstrap/README.md`](bootstrap/README.md) 为准；本文件只做入门的文件说明与端口概览。

## 这个目录里的文件

| 文件 | 用途 |
| --- | --- |
| `bootstrap/` | 当前受支持的部署：Dockerfile、compose、TLS 与 QAD 说明、环境变量模板、验证脚本 |
| `Dockerfile` / `compose.yaml` / `gleanit-hub.service` | 旧 `gleanit-hub` 完整服务端的构建与编排，保留源码，不在用户路径上 |
| `hub.env.example` | 引导服务与元数据边的环境变量说明模板 |

部署请进入 `bootstrap/`，按那里的 README 操作：

```sh
cd bootstrap
cp bootstrap.env.example bootstrap.env
docker compose up -d --build
docker compose ps
curl --fail http://127.0.0.1:8443/healthz
```

## 它监听什么

| 端口 | 协议 | 承载 | 谁要够得着 |
| --- | --- | --- | --- |
| 8443（可改） | TCP，HTTP 或 HTTPS | 中继（WebSocket，路径 `/relay`）、`/healthz`、`/ping`、`/generate_204` | 所有设备，可以经隧道或反向代理 |
| 7842（可改） | UDP，QUIC | 地址发现：设备问「我的公网地址是什么」 | 所有设备，**必须直连** |

引导成功不代表登录、配对或同步完成。设备数据仍须经 DirectIp 直连；不能把 relay 可用当成
数据可走中继的许可，也不回退为运营方云端存储。

## 地址发现端口必须直连公网

1. **它是 UDP。** Cloudflare Tunnel、nginx、Caddy 的 HTTP 反向代理都只转发 HTTP，带不动它。
   必须在主机防火墙和云厂商安全组里放行入站 UDP 7842，直接到 bootstrap。
2. **设备按「中继地址的域名 + 7842」去找它。** 中继地址默认就是 bootstrap 地址。这个域名必须
   解析到服务器自己的公网 IP；走 Cloudflare 代理的域名解析到的是 Cloudflare，UDP 包到不了源站。
3. **它用 bootstrap 的证书，设备会校验。** 证书要由公开 CA 签给上面那个域名，并通过
   `GLEANIT_BOOTSTRAP_TLS_CERT_FILE` / `GLEANIT_BOOTSTRAP_TLS_KEY_FILE` 交给服务；同时设置
   `GLEANIT_BOOTSTRAP_TLS_SERVER_NAME` 校验 SAN。没有可信证书时启动失败，不生成自签名证书。

不打算提供地址发现时，在 `bootstrap.env` 里写 `GLEANIT_BOOTSTRAP_QAD_ADDR=off`，并删掉 compose
里的 UDP 端口映射，免得留一个没人答得上话的端口。地址发现不可用时一切照常连接，只是不在同一
网络的设备之间全走 relay：更慢，也更占你的带宽。同一局域网内的设备不受影响。

## 客户端的默认入口

客户端默认元数据 origin 为 `https://gleanit.plutokeating.beer`，issuer 为
`https://id.causally.xyz/`，bootstrap 为 `https://gleanit-hub.plutokeating.beer`，QAD 为
`https://gleanit-qad.plutokeating.beer`（端口 7842）。自建时在登录时一并指定：

```sh
glit login \
  --origin https://hub.example.com \
  --issuer https://id.example.com/ \
  --client-id gleanit \
  --bootstrap https://hub.example.com \
  --qad https://hub-qad.example.com
```

## 配置与健康检查

配置全部以 `GLEANIT_BOOTSTRAP_` 开头，没有数据库、用户身份或设备拓扑参数。常用项：

| 变量 | 默认值 | 作用 |
| --- | --- | --- |
| `GLEANIT_BOOTSTRAP_ADDR` | `127.0.0.1:8443` | HTTP(S) 监听；compose 内为 `0.0.0.0:8443` |
| `GLEANIT_BOOTSTRAP_TLS` | 配置证书时 true | HTTPS 开关 |
| `GLEANIT_BOOTSTRAP_TLS_CERT_FILE` / `_KEY_FILE` | 空 | 必须成对输入，不生成证书 |
| `GLEANIT_BOOTSTRAP_TLS_SERVER_NAME` | 空 | 配证书必填，校验 SAN |
| `GLEANIT_BOOTSTRAP_TLS_CA_FILE` | 空（系统 CA） | 可选私有 CA 信任文件；不关闭校验 |
| `GLEANIT_BOOTSTRAP_QAD_ADDR` | `off` | 关闭或 UDP 地址；启用必须有可信证书对 |
| `GLEANIT_BOOTSTRAP_MAX_CONNECTIONS` | `1024` | TCP 连接上限 |
| `GLEANIT_BOOTSTRAP_QUEUE_DEPTH` | `64` | 每连接 relay 队列深度 |
| `GLEANIT_BOOTSTRAP_ESTABLISH_TIMEOUT` | `10s` | relay 认证超时 |

`gleanit-bootstrap healthcheck` 校验本机 `/healthz` 的 HTTP 200、服务名和状态，失败退出 1，
参数错误退出 2。HTTPS 检查校验信任链与 SAN，不使用 insecure。响应里的 QAD 状态只表示配置与本地
监听，不声称公网可达，也不验证完整设备同步。

服务没有数据卷，根文件系统只读；SIGINT / SIGTERM 停止 HTTP、关闭所有 WebSocket 与 QAD，没有
需要保存的业务状态，因此不需要备份。

## 不用容器

```sh
# 二进制：发布页的 gleanit-<版本>-bootstrap-linux-x64（或 arm64），也可以自己编译：
#   cd hub && CGO_ENABLED=0 go build ./cmd/gleanit-bootstrap
install -m 0755 gleanit-bootstrap /usr/local/bin/gleanit-bootstrap
```

按 `bootstrap/` 里的说明准备证书与端口，再用你习惯的服务管理器常驻它。

## 排错

| 现象 | 多半是 |
| --- | --- |
| 启动失败，日志点名某项配置 | `bootstrap.env` 里某项格式不对，或占位符没换掉 |
| `/v1/*` 返回 404 | 预期行为：旧业务已下线，引导服务只有 health、ping、204 与 relay |
| 中继连上几十秒就断 | 代理没有放行 WebSocket 升级，或空闲超时太短 |
| 设备之间总是走中继、从不直连 | 地址发现没通，逐条对照[地址发现端口必须直连公网](#地址发现端口必须直连公网) |
| 启动时报证书错误 | 证书链不完整、SAN 与 `TLS_SERVER_NAME` 不符，或没有可信 CA |
