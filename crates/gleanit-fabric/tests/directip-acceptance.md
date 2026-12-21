# 设备间直连验收（eWave ADR-029）

设备间连接是 WebRTC 数据通道，UDP 套接字由 GleanIt 持有。数据端口在本机每个非回环 IPv4 地址上各绑一个同端口的套接字；公网出口地址由数据端口向公共 STUN 服务器探测；会合经 `gleanit-api`。没有中继、TURN 或引导节点：直连建立不了时同步停在 `waiting_direct` 并保留上一次成功时间。

每对设备一条对等连接，键是对端的设备公钥。握手后双方在 `/gleanit/transport/auth/1` 流上用设备密钥对“双方公钥 + 握手两端的证书指纹”签名互验，通过前不交付其他流。其上的每个协议会话由授权判定逐次认可：名册吊销、处理器更换或许可撤回后，现有会话被关闭，对端收到关闭码与原因。

**按引用交付的本地开关**：涉及密封包按引用交付的 Cargo 命令加 `--features gleanit-fabric/direct-objects`，运行进程前 `export GLEANIT_DIRECT_OBJECTS=local-acceptance`。两者缺一，数据端点不注册 `scoped-pack/3`，包操作被拒绝且不回退到内联。启用时 RPC 列出分块引用，一个密封包从独立的元数据块开始，随后每块最多 1 MiB 密文；接收端在同一条直连上按 BLAKE3 哈希逐块取回并校验长度与哈希，末块到齐再核对包标识，随后由脊柱验 AEAD、链和事件签名。没有断点续传：一块取到一半断开时整块重取。

## 本机可执行的检查

1. `cargo test -p gleanit-fabric --lib`：STUN 编解码与 NAT 判定、打洞计划、对等连接与流、连接内身份确认、会话的开启关闭与授权、局域网发现、生日打洞在回环上的执行。
2. `cargo test -p gleanit-fabric --test peer_keys --test ingress_peer --test group_peer`：三条受限协议的授权、吊销、重试一致性与失败清理。
3. `cargo test -p gleanit-fabric --test peer_only_sync`（带与不带 `--features direct-objects` 各一遍）：两份隔离的本地脊柱经显式地址同步，接收端能解密合成标记；节点关闭后对端收到关闭码 0。
4. `xvfb-run -a cargo test -p gleanit-daemon`：登录、配对、群组加入与离线作者补拉、关闭时限与 UDP 端口释放。测试夹具用一个不应答的本机 UDP 端口充当 STUN 清单，不探测公网。

## 需要专门环境的检查

- **软件双 NAT**：仓库根执行 `bash crates/gleanit-fabric/tests/direct_only_netns.sh`。需要 Linux 非特权 user/net/mount/PID namespace、iproute2、nftables、conntrack。脚本在新 namespace 里建两条独立的 SNAT 路径，每轮清空连接表、换临时身份，两边同时发起真实的包交换，输出 20 轮成功数；另有全阻断轮确认被拒。它不修改宿主路由，不访问生产接口。固定端口的 SNAT 不代表各类真实 NAT。
- **两台不同网络的物理机**：分别在独立 NAT 后运行，记录各自的 NAT 判定（`glit status --json`）、探测到的出口地址、建连用时与选中的路径；阻断设备间 UDP 后确认状态停在 `waiting_direct` 且旧成功时间保留，恢复后确认两端数据一致。对称型 NAT 的端口预测与生日打洞只能在这里验证。不得以同机测试代替此项。

## 尚无证据的部分

国内家庭宽带、移动网络与校园网下各打洞策略的成功率没有实测数据。内置 STUN 清单里 Cloudflare 之外的两项是公开服务，没有可用性承诺；从境内云主机实测时其中一项出现过一次超时。
