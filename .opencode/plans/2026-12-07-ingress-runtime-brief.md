# Task3 入站运行协调层

任务：在唯一 Account Actor 的 runtime 内组合已审连接器、Inbox、认证元数据与 DirectIp 安装，不新建账号会话或 writer。

边界：仅新增 daemon `ingress_runtime.rs`/子模块、同名集成测试、本文与 report；lib 只注册模块。不改 controller、Cargo、既有组件，不提交、不派代理。

执行：先用合成 Node issuer/生产元数据适配与来源 HTTPS/WSS 写最小组合红测，再实现获租/floor 门、持久接收与精确回执 ACK、失租 join/退休、同句柄 DirectIp 导出和分页安装。来源配置保存独立 opaque ID，凭据从本地调用方传入。

验收：共享 target，`CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`；只跑新组合测试与 daemon check/clippy/限定 fmt。保存 before/after 窄补丁与 sha。controller 及 CLI 尚未接线须明确列出。

已发现接口限制：现有 webhook 追加 API 没有稳定 business_id 幂等接收或宿主结果查询。不得靠本地 Complete 推断任意外部副作用；先交可运行接收/恢复链，业务 outbox 暴露 Pending→Unknown 和显式结果对账，报告精确接收端接口请求。
