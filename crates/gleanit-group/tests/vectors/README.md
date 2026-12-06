# 官方 MLS 已知答案门禁

执行入口是仓库根的 `scripts/tests/openmls_kat.sh`，CI 在普通 workspace 测试之后串行调用。
发布包的 KDF/HPKE/Welcome runner 包含私有入口，应用集成测试无法直接调用；这里不放占位测试，
也不另写一套密码学算法替代被测实现。

```sh
export CARGO_TARGET_DIR="$PWD/target" # 与本次其它 Cargo 门禁使用相同目录
bash scripts/tests/openmls_kat.sh prepare /path/outside/repository/kat-evidence
bash scripts/tests/openmls_kat.sh test /path/outside/repository/kat-evidence
```

依赖 bash、Python 3.12+、curl、Linux unshare/ip 和仓库 Rust 工具链。`prepare` 只访问公开 registry
和固定上游向量，提取到全新仓库外目录；`test` 使用离线 Cargo、独立 HOME/XDG/运行态目录、
无默认路由的 network namespace。Cargo 串行 `-j1`，复用原 target/profile；目标盘和证据盘的
可用空间低于 2GiB 时终止当前子进程组，不清理共享缓存。不要从 Rust 测试内嵌套调用这个脚本。
脚本从仓库 `rust-toolchain.toml` 读取channel，显式设置外部Cargo进程的 `RUSTUP_TOOLCHAIN`，
覆盖继承值但不改用户默认工具链。不安装缺失工具链：离线检查后在仓库外目录记录实际rustc/cargo版本与
active toolchain，分别写入prepare/test的toolchain JSON与日志。

## 来源与选择

- **实现**：crates.io 的 `openmls 0.10.0-rc.1` 发布包；SHA256 必须等于当前 Cargo.lock。
  包内 `.cargo_vcs_info.json` 指向 `b792393d8a710632c42cce2a6462d99cac48363c`。
- **向量**：固定 [OpenMLS d8f4c85](https://github.com/openmls/openmls/tree/d8f4c85cd43e8ee62723e4ba1d28ec618dd90562/openmls/test_vectors)。
  实现 commit 与向量 commit 分开核对；不拿向量仓库的另一个实现替代发布包。
- 只选择 `cipher_suite == 1`，即 `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`。
  选择前校验以下原始文件摘要，再核对原数组下标与 epochs；不生成预期密文/签名。

| 原始文件 | SHA256 | 原数组下标 | 实跑 case / epochs |
|---|---|---|---|
| crypto-basics.json | `e42d1ad35b6b863ae5f23093515e34abc24d8008c55336fd978c35fbcf7f9572` | 0 | 1 / 0 |
| welcome.json | `06be9d5c99817ef2545e4b15b8e73fd9b604685a8e55b59ca168eda98e236502` | 0 | 1 / 0 |
| passive-client-welcome.json | `92ebb04b67b1aca4290965ae363650921842ceebe275bd79a2733414078d849c` | 0–7 | 8 / 0 |
| passive-client-handling-commit.json | `b24949fdf857bf79d511f57504a8bdc7ce3247eb199684745e439c11b1a1da21` | 0–12 | 13 / 26 |
| passive-client-random.json | `0095d863e9d316872e237fc708debcd20ba2687ee905a3e831f97dd3e578d3c1` | 0 | 1 / 200 |

真实 runner 保留全部被选案例断言，核对签名、解密、Welcome 确认标签、初始和逐 epoch authenticator。
额外篡改官方签名、HPKE 密文、Welcome 密文，验证三个负例被原 runner 拒绝。成功输出必须包含
每组非零 case 数与精确 epoch 数，5 个测试函数通过；普通 Rust `filtered out` 不计作通过。
历史 passive welcome 的 lifetime 处理沿用上游测试自身的局部测试开关，不修改生产验证逻辑。

## 可审查输出

证据目录保留发布包、原始向量、选中向量、`provenance.json`、`test-wiring.patch`、工具 lock、
实际 feature 图、`provider-closure.json`、完整 KAT 日志和 `counts.json`。
临时源码改动仅测试 runner 接线/计数/负例、`cfg(test)` 自引用别名和隔离 workspace；
dev-only Dalek 精确版本/feature pin 重现应用其它使用者带来的 feature 合并。
发布算法、生产依赖与 registry 缓存不改。
provider/HPKE/曲线闭包须对应应用锁定版本；测试 helper feature 差异逐包记录，禁用 crypto-debug、PQ/draft。
上游其它模块编译时嵌入的向量也从固定来源下载并记摘要，但未执行的测试不计数。
这一门禁与本仓群恢复/撤销/离线追赶回归分别计数，不能代替后者或独立安全审查。

## 上游向量许可（MIT）

Copyright (c) 2020 OpenMLS Authors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
