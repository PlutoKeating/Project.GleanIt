# 群联网与Webhook迁接：候选与待定边界

状态：用户已确认两项迁接后再发行；方案尚未批准，不开始实现新架构。

服务谁：使用GleanIt群协作及现有外部消息通道的用户。
解决什么：删除旧Hub账号/payload路径，同时保留群与入站能力，不增加运营方内容中转。
典型用例：跨Agent群邀请、设备离线后补消息；飞书/Telegram来信由在线授权peer接收并落本地，再调度宿主。

## 当前源码事实

- 群MLS identity按Agent，设备有独立leaf；同Agent多设备可入群，不能将同账号peer权限当成跨Agent群授权。
- Hub groupds存转ciphertext、分配server_seq并排斥并发epoch Commit；当前watermark并非原子head CAS。
- group.rs保留可复用的pending Commit、Welcome交付、控场/语义水位及授权回执；传输、排序确认和离线补拉必须替换。
- 通道已有Telegram、飞书、钉钉、企微、Webhook、邮件、system-intents；descriptor并不等于已接真实WS。
- 企微当前入站应用XML与新智能机器人WSS是不同身份；钉钉自定义机器人凭据也不等于企业应用Stream凭据，不能静默替换。
- webhook本地解封/normalize/落脊柱再ACK、channels租约管理、Outbox可复用；旧Hub Go验签代码在AGPL区域，不能复制进Apache工作区。
- 旧云端应急码恢复退出；保留现有本地ZIP，不扩全设备丢失恢复。

## 群候选

| 方向 | 实际代价 | 适配 | 限制 |
|---|---|---|---|
| 元数据协调＋逐对DirectIp | 元数据群授权/epoch/head/摘要回执；端侧持久交付与确认；复用OpenMLS | 接近当前单一seq及epoch语义，设备同构 | 云不可达时暂停确认；云CAS不证明Commit有效或payload可取得 |
| 全peer排序和交付 | 增加持久投票/轮次/成员变更/分区恢复协议 | 无运营云群协调 | 当前无可直接替换既有语义的成熟组件；必须规定分区停止条件 |
| 用户自托管DS | 部署/鉴权/许可适配，可能形成固定邮箱 | 若允许自有基础设施存转内容则支持异步交付 | 严格禁止第三设备转发时不成立；不能包装成LegacyHub兼容模式 |

当前OpenMLS固定0.10.0-rc.1，默认旧epoch保留MaxEpochs(0)；补拉必须验证按序解密/本地归档，不能只证明密文存在。
跨账号授权链和MLS staged Commit的应用层权限需在合并前核验；踢Agent应明确是否覆盖全部设备leaf。

## Webhook候选

| 方向 | 覆盖 | 代价与条件 |
|---|---|---|
| 来源平台原生pull/长连接 | Telegram getUpdates、符合应用类型的飞书/钉钉 | 出站连接、对应凭据、真实租约启停；保留窗口各不相同 |
| 用户设备直接HTTPS | 现有企微应用XML、通用Webhook及push-only来源 | 可达地址、TLS证书、平台验签/challenge；独立于本地治理面 |
| 有证据的来源API补拉 | 部分平台消息/事件及邮箱 | 读取授权、去重和持久水位；分页token不等于永久事件cursor |

这些可组合。Cloudflare Tunnel/运营relay即使转密文也不满足额外云零payload。
源平台本来持有的消息与GleanIt额外云中转需在设计中明确区分；不承诺任意纯push来源在无公网入口、无pull、无relay条件下可达。
本地Inbox先落盘再ACK；处理与ACK分离。若要求两peer持久后ACK，单peer或直连不可达时必须接受无法及时ACK。

## 外部证据（2026-12-07只读调研）

- [RFC9420 §14](https://www.rfc-editor.org/rfc/rfc9420.html#section-14)：冲突Commit、pending与Welcome。
- [RFC9750 §§5.2–5.3](https://www.rfc-editor.org/rfc/rfc9750.html#section-5.2)：客户端DS、排序与无效Commit。
- [OpenMLS固定源码配置](https://github.com/openmls/openmls/blob/b792393d8a710632c42cce2a6462d99cac48363c/book/src/user_manual/group_config.md)。
- [OpenMLS讨论1427](https://github.com/openmls/openmls/discussions/1427)：应用消息乱序与握手排序的区别。
- [P2P MLS原型](https://github.com/nomaxg/p2p-mls/tree/915180a4ccf026265db5408d5e8efd8082d2f461)：旧版本、Floodsub、leader，不能直接满足本项目约束。
- [Phoenix DMLS研究](https://blog.phnx.im/making-mls-more-decentralized/)：涉及密钥调度与状态，不是单纯传输替换。
- [Telegram getting updates](https://core.telegram.org/bots/api#getting-updates)：poll/webhook互斥，未领取更新最长24小时。
- [Telegram并发poll讨论](https://github.com/python-telegram-bot/python-telegram-bot/issues/4499)：同token并发消费者冲突。
- [飞书长连接](https://open.feishu.cn/document/uAjLw4CM/ukTMukTMukTM/event-subscription-guide/long-connection-mode)：企业自建应用及连接分流限制。
- [飞书事件语义](https://open.feishu.cn/document/server-docs/event-subscription-guide/overview?lang=zh-CN)：3秒响应与有限重试。
- [钉钉Stream SDK](https://github.com/open-dingtalk/dingtalk-stream-sdk-go)、[协议说明](https://open-dingtalk.github.io/developerpedia/docs/learn/stream/protocol)：EVENT与机器人CALLBACK不可混同，后者不承诺同等重试。
- [企微应用回调](https://developer.work.weixin.qq.com/document/path/90930)、[新智能机器人长连接](https://developer.work.weixin.qq.com/document/path/101833)：不同身份/协议，不能自动替代。
- [RFC9051](https://www.rfc-editor.org/rfc/rfc9051.html#section-2.3.1.1)：邮箱UIDVALIDITY/UID。
- [Cloudflare Tunnel路由](https://developers.cloudflare.com/tunnel/concepts/routing)：经过Cloudflare网络代理，不符合额外运营云零payload。

未做真实平台登录/消息/权限测试；钉钉机器人、企微智能机器人离线重投保证未取得充分证据，不能承诺无损。
原作者离线时授权副本是否可以代供、群元数据协调权限、群设备成员粒度、公网接入条件与ACK持久副本数交用户拍板。
