# 官方引导入口修复证据

状态：DNS、边缘 TLS/WS与专用bootstrap原件部署完成；QAD进程及公有证书就绪，公网UDP入站尚未验证通过。默认配对和持续同步未完成。

## 原因

- Google DoH 与 Cloudflare DoH 对客户端旧默认 `sync.gleanit.plutokeating.beer` 均返回 NXDOMAIN（Status=3）。
- 官方 Dashboard 中只存在旧命名的 sync Tunnel route，没有新命名的记录。
- 现有有效 Universal SSL 覆盖 `*.plutokeating.beer` 和根域，不覆盖两级子域。旧 sync 路由也缺少匹配证书。
- 本机透明网络会给不存在的域名返回合成地址，因此本机 TLS EOF 不能单独定位源站证书故障。

## 本次变更

在原官方 Tunnel 增加唯一目标入口 `gleanit-hub.plutokeating.beer`，只匹配
`^/(healthz|ping|generate_204|relay)$`，复用已运行的 HTTP 前置服务。
未修改共享 Tunnel 其它路由、未读取用户数据、未更改源站卷/账号或用户设备。

源码默认地址同步至该单级域名，不提供旧域 fallback。正式程序尚未重新发行；本地改动不改变已安装二进制。

初次修复暂时复用了此前Hub的引导能力；后续已替换为独立bootstrap原件，见下节。
旧sync记录和旧Hub运行时的清退仍待主链联合验收，不能将当前阶段记为旧服务清零。

## 专用原件部署与公网QAD边界

独立reviewer `ses_db3548ff1ffeyWrgnNkrhlWmRx` 分别批准实际容器与部署胶水文件。只对官方服务器部署已测原件，
没有安装到用户peer或读取其数据。SSH使用既有官方别名、BatchMode与StrictHostKeyChecking；未输出凭据或私钥。

- 源码集合 SHA256：`308aa76de2e2cc5600221c248ce175217c3b1d7f506c6175aa01d1ff8c9b9adc`。
- 镜像：`gleanit-bootstrap:src-308aa76de2e2`，amd64，digest `sha256:6f91b68d874fbb107ca26c66f9679449f9b0478b5129e1cfa0f874387d3def7c`。
- 传输归档 SHA256：`0accd7b734829d86bbd5d8cbafba1b9c505d3f7d74b6deaca60f1aa33fe9c532`；源站读取后校验通过。
- `compose.official.yaml`使用host网络，HTTP只绑定回环8811、QAD绑定UDP7842；UID/GID65532、只读rootfs、无业务数据卷。
- 源站`docker compose up --wait`返回healthy，容器inspect核对镜像/UID/只读根/健康；UDP7842实际监听。
- Tunnel中只把新官方host四条引导路径的上游改为回环8811。Dashboard刷新回读一致，公网health返回
  `{"service":"gleanit-bootstrap","status":"ok","qad":"listening"}`。
- `gleanit-qad.plutokeating.beer`创建DNS-only A；公有CA证书签发成功，2027-03-06到期，certbot已有自动续期任务。
  仅匹配该lineage的部署hook复制证书并重启明确bootstrap服务；hook已在网络隔离容器里用合成证书验证权限、错误key/无效文件/其它lineage负例。

**公网UDP尚未通过。** 域名探针超时；本地DNS属于透明网络合成地址，指定真实公共IP后也超时。
独立诊断在预编译和捕获就绪后确认：默认路径、仅本探针socket绑定物理网卡两种路径均未在源站看到入包。
SSH内存UDP转发至同一生产服务回环时，系统CA/SAN、4494字节Handshake分片和地址观察结果均成功；
该结果只证明服务/证书/QUIC实现，**不计作公网UDP通过，不作为产品fallback**。
捕获只统计该服务端口，不存内容，不输出client地址。仍须区分云侧规则与上游过滤，不能凭超时猜成QUIC错误。

源站临时传输目录与归档已删除。旧业务容器、数据与卷尚未删除，避免主链尚未接齐时进一步丢功能。

## 实跑验证

### 官方公共路径

`curl --noproxy '*' -sS --connect-timeout 10 --max-time 15`，全部证书校验结果为 0：

| 路径 | HTTP |
|---|---|
| `/healthz` | 200 |
| `/ping` | 200 |
| `/generate_204` | 204 |
| `/v1/meta` | 404 |
| `/v1/spine/synthetic/packs` | 404 |
| `/v1/keys/synthetic` | 404 |
| `/v1/recovery/synthetic` | 404 |
| `/v1/auth/devices` | 404 |
| `/healthz/not-allowed` | 404 |

Python 标准库 socket + 默认 SSL context（不跳过 CA/SAN）：协商 TLSv1.3，证书 SAN 为
`*.plutokeating.beer` / `plutokeating.beer`。`GET /relay` WebSocket Upgrade 使用合成随机 key
和 `Sec-WebSocket-Protocol: iroh-relay-v2`，返回 **101 Switching Protocols**，协议回显一致。
取得响应后立即断开；不发送身份认证、记忆、凭据或应用 RPC。

Code Mode fetch 也取得 health200、ping200、204 和两个旧业务路径404。
Python urllib 的普通 GET 曾返回403（显式禁用环境代理也相同），进一步取得 Cloudflare
`error code: 1010`，确认为浏览器完整性检查误拦机器客户端。已添加唯一配置规则
`GleanIt bootstrap machine clients`，只对以下表达式关闭 Browser Integrity Check，其它设置不变：

```text
(http.host eq "gleanit-hub.plutokeating.beer" and http.request.method in {"GET" "HEAD"} and http.request.uri.path in {"/healthz" "/ping" "/generate_204" "/relay"})
```

Dashboard回读规则为活动，表达式和值核对一致。相同Python urllib命令随后取得200/200/204并退出0。
没有关闭全域防护、JWT或设备鉴权。实际iroh客户端完整引导协议与QAD验收仍在后续，不能只凭101断言打洞完成。

### 默认地址回归

```sh
TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0 cargo test --locked \
  -p gleanit-daemon --test official_connectivity \
  -- --exact official_bootstrap_uses_the_deployed_single_level_hostname
```

先运行：退出101，断言旧多级域与已部署单级域不匹配，1例失败。
修改 `crates/gleanit-daemon/src/lib.rs` 后重跑：退出0，1/1通过。

### 实际 iroh 引导互操作

```sh
TMPDIR=/tmp/opencode CARGO_INCREMENTAL=0 cargo run --locked \
  -p gleanit-fabric --example check_bootstrap -- https://gleanit-hub.plutokeating.beer
```

退出0：两个匿名临时endpoint均完成官方relay认证，禁用其IP transport后完成candidate-only QUIC连接、
交换并核对一个有界空候选列表；请求数据ALPN失败。探针不使用GLEANIT_HOME、不持账户或真实设备身份、不发送用户payload。
该证据覆盖HTTPS代理后的真实iroh引导协议，仍不能替代公网UDP或设备数据同步验收。

## 后续门禁

- 核对官方源站云侧UDP7842有效入站规则；现有证据不能把QAD监听/SSH通道通过当作公网可达。
- 新默认配对/持续钥匙/全连接链路由2/3/4个隔离合成peer验收，不使用用户真实设备。
- 删除被替代的旧入口后再次读取 DNS/Tunnel，验证无兼容分支；本阶段未执行删除。
