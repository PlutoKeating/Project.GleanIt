# Default Account Actor ingress wiring

## 当前执行裁定（覆盖下文旧的逐项验证节奏）

用户最新指令：一次性做完、一次性测，只做乐观成功流程；不新增假想故障、故障注入、崩溃竞争、异常网络或负例测试。不再为before红测/mutation工作，不逐小改运行cargo test/clippy/build或逐补丁review。已有测试/断言/证据全部保留。
本worker继续完成当前Owned ingress+kernel实现与已替代旧云入站入口删除，不碰group。可准备正常来源事件→记录→一次实际宿主执行、正常重开查询复用的公开命令/合成夹具；不另建测试框架。完成后交真实diff与精确未验证项，**先不构建新独立bin或运行整条业务验收**；由主会话完成其它已分配接线后统一构建、静态检查、成功流程验收和整体review。最终状态标为 **“已实现、待统一验证”**，不能把未执行的验证写成通过。

## Bound goal

Serve the existing registered/paired Agent's explicitly configured Telegram bot, Feishu enterprise application and DingTalk Stream text sources through the approved ingress runtime, and admit each stable business ID into the existing core/spine/managed-host path at most once. No new platform, mode, writer, runtime, harness or disaster-recovery scope.

Authority: `2026-12-07-ingress-runtime-report.md:33-73`, `2026-12-07-group-ingress-design.md:100-165`, and the main session's current Owned-file grant. The prior peer patch remains independently reviewable from its frozen artifact.

## Before and edit boundary

- Exact current pre-edit copy: `/tmp/opencode/ingress-controller-before.xWpUlN`; pointer `/tmp/opencode/ingress-controller-before.path`. Existing network-account files and account fixture were copied, along with daemon/IPC/CLI/channels/lib. Further existing Owned persistent-state files will be copied before their first edit.
- Owned: `src/network_account.rs`, `src/network_account/**`, `src/daemon.rs`, `src/local_ipc.rs`, `src/bin/{glit,gleanitd}.rs` as needed; `src/channels.rs` only source configuration/normalization/retired-cloud-ingress join points; minimal relevant core persistence. `src/lib.rs` only required admission-type exports, not ingress-runtime registration.
- New core module will be **`src/daemon/ingress_admission.rs`**, loaded from `daemon.rs`; no existing daemon subdirectory was present at inspection. Controller modules stay under existing `src/network_account/`.
- Tests: existing account fixture only minimal additions; new `tests/ingress_cli.rs` and its dedicated submodules. Consume the existing synthetic HTTPS/WSS fixture and managed worker fixture; do not copy a second metadata service or substitute a fake business receiver.
- Do not edit reviewed ingress runtime, channels crate, metadata/fabric/group/vendor/Cargo. No commits, subagents, production or real homes. Shared target with `CARGO_INCREMENTAL=0 TMPDIR=/tmp/opencode`, Cargo `--locked`.

## Concrete sequence

1. Public configuration under the existing `glit channel` management surface: durable source ID/explicit ingress identity; credentials from stdin/protected input into protected local storage, never inherited from outbound credentials. Only three approved network source kinds; push-only/other kinds explain refusal while outbound/local normalize remain available.
2. One Actor/AccountSession Arc/node/Registry: one runtime+Inbox per source and one installed IngressRouter. Verify actual grant/access/snapshot; renew the watch without treating transient view-clear as loss. None/expiry/revocation/account change signals cancellation and awaits source completion before node shutdown/adoption/rebind. Bounded Actor retry only after fresh eligibility; WaitingMaterial recovers from already verified DirectIp candidates and rechecks before serve.
3. Existing core writer admits stable business ID with original kind/envelope/spine reference and durable dispatch intent. Message can create one managed run; Edit updates the original message semantics without another action; Ignored never dispatches. Unknown uses lookup/reconciliation, never blind external replay.
4. Once the complete new path is verified, remove the actually replaced cloud WebHook pull/decrypt/delivery call entries. Preserve local restricted normalization, outbound and unrelated group/recovery behavior; inventory any remaining ownership-dependent tail.
5. Normal default build → private independent stripped binaries + hashes/provenance → focused public ingress composition scenarios. Report the exact delta, removed→replacement map, actual commands/exits and unverified items once; main session performs independent review.

## Existing persistence seam / precise dependency request

- `gleanit-spine::SpineEngine::append_event_atomic` and `PrivateBlobCas` already bind one signed event and an exact private-record CAS on the same writer/transaction. `LocalAppendError::RecoveryRequired` must remain unresolved until signed-history reconciliation; no second SQLite connection/writer is introduced.
- Kernel has durable `MaterializedRun`, signed `RunUpserted`, `rehydrate_from_spine`, and `runs().get_run()`. Its `spawn_commit_run` generates a fresh UUID internally and has no caller-supplied RunId creation API.
- Requested minimal kernel entry (not implemented outside Owned scope): `ensure_commit_run(run_id, title, workspace_dir, now_ms) -> Result<RunRecord>` or equivalent. Same ID/binding returns the durable original run/checkpoint after reopen, mismatched immutable binding fails, and interrupted checkpoint/run materialization is reconciled without spawning a second run. The daemon records dispatch intent before calling the existing managed-host driver and never retries a possibly executed run merely because Inbox says Unknown.

## Acceptance

- Public configure → synthetic account lease → actual HTTPS/WSS source message → original signed spine record → one real synthetic managed-host execution using a stable RunId. Duplicate/restart returns the same admission and no second execution; Edit does not retrigger, Ignored does not invoke host.
- Missing credentials/floor prevents source I/O. Authorized DirectIp replica recovery permits takeover only after fresh checks. Lease loss causes real source close/join, no private connector reconnect, and `down` releases resources.
- Credentials never in argv/log/checkpoint/cloud payload; source ID survives reconfigure/restart. No outbound-token inheritance. Existing local ZIP security and affected outbound/normalize checks stay intact.
- New composition tests only; source-build and independent-default evidence are separate. Run related check/clippy/fmt and affected local ZIP/outbound regressions, not component-wide repeats. Do not claim completion while kernel dependency, real core admission or any stated scenario is unverified.
