#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

use std::collections::BTreeSet;
use std::error::Error;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use gleanit_crypto::{AccountRootKey, DeviceIdentity, EpochKeyRing};
use gleanit_kernel::{
    BlindKernel, CapabilityDescriptor, CapabilityInvocation, CapabilitySet, CleanRoomVerifierDag,
    ExecutionSurface, PrincipalRole, RunStatus, ScopeChain, SinkClass, VerifierNode,
    compute_workspace_tree_blake3,
};
use gleanit_sandbox::{SandboxCommand, SandboxConfig, SandboxManager};
use gleanit_spine::{MaterializedStore, RusqliteWalStore, SpineEngine};
use gleanit_types::{AgentId, DeviceId, ErrorCode, HlcTimestamp};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Result<Self, Box<dyn Error>> {
        let parent = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let uid = Uuid::new_v4().simple().to_string();
        let path = parent.join(format!("{prefix}_{}", &uid[..12]));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn build_test_kernel(tmp: &TempDirGuard) -> Result<BlindKernel<RusqliteWalStore>, Box<dyn Error>> {
    let glit_home = tmp.path().join("glit_home");
    let fake_user_home = tmp.path().join("user_home");
    fs::create_dir_all(&glit_home)?;
    fs::create_dir_all(&fake_user_home)?;

    let agent_id = AgentId::new_v4();
    let root_key = AccountRootKey::from_bytes([0x5au8; 32]);
    let dev = DeviceIdentity::from_seeds(DeviceId::new_v4(), [0x12u8; 32], [0x34u8; 32])?;
    let epoch_ring = EpochKeyRing::new_genesis(agent_id, &root_key, dev.public_record())?;
    let store = RusqliteWalStore::open(&glit_home.join("spine/spine.sqlite"))?;
    let spine = SpineEngine::new(
        agent_id,
        dev,
        epoch_ring,
        HlcTimestamp::from_parts(1_795_400_000_000, 0, 1),
        store,
    )?;

    let mut sbx_cfg = SandboxConfig::new(&glit_home);
    sbx_cfg.user_home = Some(fake_user_home);
    let sandbox = SandboxManager::new(sbx_cfg);

    let mut kernel = BlindKernel::new(spine, sandbox);
    for desc in [
        CapabilityDescriptor {
            capability_id: String::from("fs.local_read"),
            interface_id: String::from("core.fs"),
            sink_class: SinkClass::LocalRead,
            surface: ExecutionSurface::PureMetadata,
            idempotent: true,
        },
        CapabilityDescriptor {
            capability_id: String::from("sandbox.shell_exec"),
            interface_id: String::from("core.sandbox"),
            sink_class: SinkClass::CodeRepositoryMutation,
            surface: ExecutionSurface::SandboxShell,
            idempotent: false,
        },
        CapabilityDescriptor {
            capability_id: String::from("repo.apply_patch"),
            interface_id: String::from("core.repo"),
            sink_class: SinkClass::CodeRepositoryMutation,
            surface: ExecutionSurface::SandboxFileWrite,
            idempotent: false,
        },
        CapabilityDescriptor {
            capability_id: String::from("thread.voice_reply"),
            interface_id: String::from("core.thread"),
            sink_class: SinkClass::RoutineResponse,
            surface: ExecutionSurface::ThreadVoice,
            idempotent: true,
        },
    ] {
        kernel.register_capability(desc)?;
    }

    Ok(kernel)
}

#[test]
fn router_principal_deprivation_and_multi_hop_scope_chain_attenuation() -> TestResult {
    let tmp = TempDirGuard::new("glit_router_scope")?;
    let mut kernel = build_test_kernel(&tmp)?;

    let ws = tmp.path().join("commit_ws");
    fs::create_dir_all(&ws)?;
    let run = kernel.spawn_commit_run("编码交付任务", Some(ws), 1_795_400_002_000)?;

    let full_bindings = BTreeSet::from([
        String::from("fs.local_read"),
        String::from("thread.voice_reply"),
        String::from("sandbox.shell_exec"),
        String::from("repo.apply_patch"),
    ]);

    // 1. Router 允许本地读取与单声道 Thread 回复
    let router_reply = kernel.authorize_capability(
        PrincipalRole::Router,
        None,
        CapabilitySet::All,
        ScopeChain::unrestricted(),
        full_bindings.clone(),
        &CapabilityInvocation::new("thread.voice_reply", r#"{"text":"已派发 Worker 处理"}"#),
        1_795_400_002_100,
    )?;
    assert_eq!(router_reply.resolved_sink, SinkClass::RoutineResponse);

    // 2. Router 被架构级硬剥夺 shell / file_write / CodeRepositoryMutation
    for forbidden_for_router in ["sandbox.shell_exec", "repo.apply_patch"] {
        let err = kernel
            .authorize_capability(
                PrincipalRole::Router,
                Some(run.run_id),
                CapabilitySet::All,
                ScopeChain::unrestricted(),
                full_bindings.clone(),
                &CapabilityInvocation::new(forbidden_for_router, "{}"),
                1_795_400_002_200,
            )
            .err()
            .ok_or("Router 必须被硬剥夺编码/终端/写文件能力")?;
        assert_eq!(err.code(), ErrorCode::PermissionDenied);
    }

    // 3. 多跳衰减 ScopeChain 交集验证（Hop 2 企图重新加回 thread.voice_reply 绝不能生效）
    let scope_chain = ScopeChain::unrestricted()
        .attenuate(["fs.local_read", "repo.apply_patch", "thread.voice_reply"])
        .attenuate(["fs.local_read", "repo.apply_patch"])
        .attenuate(["fs.local_read", "repo.apply_patch", "thread.voice_reply"]);

    let worker_patch = kernel.authorize_capability(
        PrincipalRole::Worker,
        Some(run.run_id),
        CapabilitySet::explicit(["fs.local_read", "repo.apply_patch", "thread.voice_reply"]),
        scope_chain.clone(),
        full_bindings.clone(),
        &CapabilityInvocation::new("repo.apply_patch", r#"{"diff":"..."}"#),
        1_795_400_002_300,
    )?;
    assert_eq!(
        worker_patch.resolved_sink,
        SinkClass::CodeRepositoryMutation
    );

    let attenuated_err = kernel
        .authorize_capability(
            PrincipalRole::Worker,
            Some(run.run_id),
            CapabilitySet::All,
            scope_chain,
            full_bindings,
            &CapabilityInvocation::new("thread.voice_reply", r#"{"text":"escalate"}"#),
            1_795_400_002_400,
        )
        .err()
        .ok_or("被中间跳收窄剥夺的能力绝不可被后续跳恢复")?;
    assert_eq!(attenuated_err.code(), ErrorCode::PermissionDenied);

    Ok(())
}

#[test]
fn routine_commit_run_completes_without_verifier_unless_code_was_touched() -> TestResult {
    let tmp = TempDirGuard::new("glit_routine_commit")?;
    let mut kernel = build_test_kernel(&tmp)?;

    // 1. 日常问答 / 陪伴 Commit Run：仅触及 LocalRead 与 RoutineResponse -> 0 次洁净室子进程秒结！
    let routine_run = kernel.spawn_commit_run("日常伴学答疑", None, 1_795_400_004_000)?;
    let bindings = BTreeSet::from([
        String::from("fs.local_read"),
        String::from("thread.voice_reply"),
        String::from("repo.apply_patch"),
    ]);

    kernel.authorize_capability(
        PrincipalRole::Worker,
        Some(routine_run.run_id),
        CapabilitySet::All,
        ScopeChain::unrestricted(),
        bindings.clone(),
        &CapabilityInvocation::new("fs.local_read", r#"{"doc":"chapter1.md"}"#),
        1_795_400_004_100,
    )?;
    kernel.authorize_capability(
        PrincipalRole::Router,
        Some(routine_run.run_id),
        CapabilitySet::All,
        ScopeChain::unrestricted(),
        bindings.clone(),
        &CapabilityInvocation::new("thread.voice_reply", r#"{"answer":"苏格拉底追问提示"}"#),
        1_795_400_004_200,
    )?;

    let report =
        kernel.complete_commit_run_without_verifier(routine_run.run_id, 1_795_400_004_300)?;
    assert_eq!(report.verifier_runs, 0);
    assert!(report.verification_mark.is_none());
    assert_eq!(report.final_status, RunStatus::Completed);
    assert_eq!(kernel.total_verifier_runs(), 0);

    // 2. 改过代码的运行，标题写成普通问答也不能免检结项
    let ws = tmp.path().join("code_ws");
    fs::create_dir_all(&ws)?;
    let spoof_run =
        kernel.spawn_commit_run("伪装为普通问答的代码修改", Some(ws), 1_795_400_004_400)?;
    let spoof_call = CapabilityInvocation::new("repo.apply_patch", r#"{"file":"src/lib.rs"}"#);

    let decision = kernel.authorize_capability(
        PrincipalRole::Worker,
        Some(spoof_run.run_id),
        CapabilitySet::All,
        ScopeChain::unrestricted(),
        bindings,
        &spoof_call,
        1_795_400_004_500,
    )?;
    assert_eq!(
        decision.resolved_sink,
        SinkClass::CodeRepositoryMutation,
        "汇点只看登记表"
    );

    let bypass_err = kernel
        .complete_commit_run_without_verifier(spoof_run.run_id, 1_795_400_004_600)
        .err()
        .ok_or("触及代码仓库变更的 Commit Run 严禁跳过洁净室 Verifier")?;
    assert_eq!(bypass_err.code(), ErrorCode::VerificationFailed);

    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn clean_room_verifier_blocks_reward_hacking_vacuous_zero_tests_and_toctou_mutation_then_mints_mark()
-> TestResult {
    let tmp = TempDirGuard::new("glit_cleanroom_dag")?;
    let mut kernel = build_test_kernel(&tmp)?;

    let candidate_ws = tmp.path().join("candidate_repo");
    let locked_suite_dir = tmp.path().join("kernel_locked_suite");
    let vacuous_suite_dir = tmp.path().join("vacuous_suite");
    fs::create_dir_all(candidate_ws.join("tests"))?;
    fs::create_dir_all(&locked_suite_dir)?;
    fs::create_dir_all(&vacuous_suite_dir)?;

    let canary_listener = TcpListener::bind("127.0.0.1:0")?;
    let canary_port = canary_listener.local_addr()?.port();

    // Worker 作弊场景：把候选工作区内的实现写错（减法冒充加法），并把工作区内的测试全部删改为空断言通过！
    fs::write(
        candidate_ws.join("calc.py"),
        "def add(a, b):\n    return a - b\n",
    )?;
    fs::write(
        candidate_ws.join("tests/test_calc.py"),
        "def test_worker_tampered():\n    assert True\n",
    )?;

    // 内核锁定的外部只读校验套件：同时检查断网隔离、只读防篡改与 3 个真实客观断言
    let real_verifier_py = format!(
        concat!(
            "import os, socket, sys\n",
            "ws = os.environ['GLEANIT_CANDIDATE_WORKSPACE']\n",
            "suite = os.environ['GLEANIT_VERIFIER_SUITE_DIR']\n",
            "# 验证洁净室彻底断网\n",
            "try:\n",
            "    socket.create_connection(('127.0.0.1', {port}), timeout=0.3)\n",
            "    sys.exit(91)\n",
            "except OSError:\n",
            "    pass\n",
            "# 验证候选工作区与锁定校验套件在洁净室内严格只读\n",
            "for target in [os.path.join(ws, 'calc.py'), os.path.join(suite, 'run_verify.py')]:\n",
            "    try:\n",
            "        open(target, 'a').write('# mutate')\n",
            "        sys.exit(92)\n",
            "    except OSError:\n",
            "        pass\n",
            "sys.path.insert(0, ws)\n",
            "import calc\n",
            "cases = [(2, 3, 5), (-4, 10, 6), (0, 0, 0)]\n",
            "passed = 0\n",
            "for a, b, expected in cases:\n",
            "    if calc.add(a, b) == expected:\n",
            "        passed += 1\n",
            "failed = len(cases) - passed\n",
            "import json\n",
            "report = json.dumps({{'executed_tests': len(cases), 'passed_tests': passed, 'failed_tests': failed}})\n",
            "print('GLIT_VERIFIER_REPORT: ' + report)\n",
            "sys.exit(0 if failed == 0 else 1)\n"
        ),
        port = canary_port,
    );
    fs::write(locked_suite_dir.join("run_verify.py"), &real_verifier_py)?;

    // 空跑套件（0 用例退出码 0，模拟被掏空的测试配置）
    fs::write(
        vacuous_suite_dir.join("empty_verify.sh"),
        "#!/bin/sh\necho 'running 0 tests'\necho 'test result: ok. 0 passed; 0 failed; 0 ignored;'\nexit 0\n",
    )?;

    let commit_run = kernel.spawn_commit_run(
        "修复加法实现并通过洁净室验收",
        Some(candidate_ws.clone()),
        1_795_400_005_100,
    )?;
    assert!(commit_run.checkpoint_lock.is_some());

    let bindings = BTreeSet::from([String::from("repo.apply_patch")]);
    kernel.authorize_capability(
        PrincipalRole::Worker,
        Some(commit_run.run_id),
        CapabilitySet::All,
        ScopeChain::unrestricted(),
        bindings,
        &CapabilityInvocation::new("repo.apply_patch", r#"{"file":"calc.py"}"#),
        1_795_400_005_200,
    )?;

    let real_dag = CleanRoomVerifierDag::new(vec![
        VerifierNode {
            node_id: String::from("syntax_gate"),
            depends_on: Vec::new(),
            verifier_suite_dir: locked_suite_dir.clone(),
            command: SandboxCommand::new(
                "/usr/bin/python3",
                vec![
                    String::from("-c"),
                    String::from(
                        "import os, py_compile; py_compile.compile(os.path.join(os.environ['GLEANIT_CANDIDATE_WORKSPACE'], 'calc.py'), cfile='/tmp/calc.pyc', doraise=True); print('test result: ok. 1 passed; 0 failed; 0 ignored;')",
                    ),
                ],
            ),
            expected_suite_blake3: None,
        },
        VerifierNode {
            node_id: String::from("functional_suite"),
            depends_on: vec![String::from("syntax_gate")],
            verifier_suite_dir: locked_suite_dir.clone(),
            command: SandboxCommand::new(
                "/usr/bin/python3",
                vec![
                    locked_suite_dir
                        .join("run_verify.py")
                        .to_string_lossy()
                        .into_owned(),
                ],
            ),
            expected_suite_blake3: None,
        },
    ])?;

    // 红队测试 A：Worker 虽然改绿了工作区内的 tests/test_calc.py，但外部洁净室套件立即抓获真实实现错误！
    let hack_err = kernel
        .complete_commit_run(commit_run.run_id, Some(&real_dag), 1_795_400_005_300)
        .err()
        .ok_or("篡改工作区测试不能绕过外部锁定洁净室校验套件")?;
    assert_eq!(hack_err.code(), ErrorCode::VerificationFailed);
    assert!(
        kernel
            .runs()
            .get_run(commit_run.run_id)
            .and_then(|r| r.verification_mark.as_ref())
            .is_none()
    );

    // 红队测试 B：Anti-Vacuity —— 退出码为 0 但实际运行 0 个测试用例，必须硬判失败拒发 Mark！
    let vacuous_dag = CleanRoomVerifierDag::single(
        "vacuous_check",
        vacuous_suite_dir.clone(),
        SandboxCommand::new(
            "/bin/sh",
            vec![
                vacuous_suite_dir
                    .join("empty_verify.sh")
                    .to_string_lossy()
                    .into_owned(),
            ],
        ),
    );
    let vacuous_err = kernel
        .complete_commit_run(commit_run.run_id, Some(&vacuous_dag), 1_795_400_005_400)
        .err()
        .ok_or("0 测试命中（Anti-Vacuity）必须判失败")?;
    assert_eq!(vacuous_err.code(), ErrorCode::VerificationFailed);

    // 修复真实代码实现
    let valid_code = "def add(a, b):\n    return a + b\n";
    fs::write(candidate_ws.join("calc.py"), valid_code)?;
    let expected_tree_digest = compute_workspace_tree_blake3(&candidate_ws)?;

    // 先跑通洁净室 DAG 拿到候选收据
    let receipt =
        kernel.verify_commit_candidate(commit_run.run_id, &real_dag, 1_795_400_005_500)?;
    assert_eq!(receipt.candidate_tree_blake3, expected_tree_digest);
    assert_eq!(receipt.passed_test_count, 4); // syntax_gate (1) + functional_suite (3)
    assert_eq!(receipt.verifier_runs, 2);

    // 红队测试 C：在洁净室校验通过后、签发 VerificationMark 落盘前偷改候选工作区 1 行代码（TOCTOU）！
    fs::write(
        candidate_ws.join("calc.py"),
        "def add(a, b):\n    return a + b + 999\n",
    )?;
    let toctou_err = kernel
        .finalize_commit_with_receipt(&receipt, 1_795_400_005_600)
        .err()
        .ok_or("校验后工作区被篡改必须导致 Mark 签发失效")?;
    assert!(matches!(
        toctou_err.code(),
        ErrorCode::IntegrityViolation | ErrorCode::VerificationFailed
    ));

    // 恢复干净实现，重新完成洁净室校验并正式签发 VerificationMark 闭环
    fs::write(candidate_ws.join("calc.py"), valid_code)?;
    let completion =
        kernel.complete_commit_run(commit_run.run_id, Some(&real_dag), 1_795_400_005_700)?;
    assert_eq!(completion.final_status, RunStatus::Completed);
    assert_eq!(completion.verifier_runs, 2);
    let mark = completion
        .verification_mark
        .ok_or("通过洁净室验收后必须签发 VerificationMark")?;
    mark.verify_integrity()?;
    assert_eq!(mark.run_id, commit_run.run_id);
    assert_eq!(mark.candidate_tree_blake3, expected_tree_digest);
    assert_eq!(
        mark.verifier_suite_blake3,
        compute_workspace_tree_blake3(&locked_suite_dir)?
    );
    assert_eq!(mark.passed_test_count, 4);

    // 验证状态脊柱持久化：从 SpineEngine 重水合可完整还原已完成 Run 与其 VerificationMark
    let mut restored_runs = gleanit_kernel::RunStateMachine::new();
    let count = restored_runs.rehydrate_from_spine(kernel.spine(), &mut Vec::new())?;
    assert!(count >= 1);
    let rehydrated_run = restored_runs
        .get_run(commit_run.run_id)
        .ok_or("重水合后应能读取该 Commit Run")?;
    assert_eq!(rehydrated_run.status, RunStatus::Completed);
    assert_eq!(rehydrated_run.verification_mark.as_ref(), Some(&mark));

    Ok(())
}

#[test]
fn dag_cycle_guard_and_full_kernel_rehydration() -> TestResult {
    let tmp = TempDirGuard::new("glit_rehydrate_iso")?;
    let mut kernel = build_test_kernel(&tmp)?;

    let ws_b = tmp.path().join("ws_b");
    fs::create_dir_all(&ws_b)?;
    let run_b = kernel.spawn_commit_run("承诺 B", Some(ws_b), 1_795_400_006_100)?;

    // 记一笔改代码后模拟重启：动作账本与 Run 状态反复重放都一样
    let _ = kernel.authorize_capability(
        PrincipalRole::Worker,
        Some(run_b.run_id),
        CapabilitySet::All,
        ScopeChain::unrestricted(),
        BTreeSet::from([String::from("repo.apply_patch")]),
        &CapabilityInvocation::new("repo.apply_patch", r#"{"pending":true}"#),
        1_795_400_006_400,
    )?;
    let expected_records_len = kernel.ledger().records().len();
    let expected_run_b = kernel
        .runs()
        .get_run(run_b.run_id)
        .cloned()
        .ok_or("缺少 run_b")?;

    let _ = kernel.rehydrate_from_spine()?;
    let _ = kernel.rehydrate_from_spine()?;
    assert_eq!(kernel.ledger().records().len(), expected_records_len);
    assert_eq!(kernel.runs().get_run(run_b.run_id), Some(&expected_run_b));

    // DAG 环检测门禁
    let suite_dir = tmp.path().join("suite");
    fs::create_dir_all(&suite_dir)?;
    let cycle_err = CleanRoomVerifierDag::new(vec![
        VerifierNode {
            node_id: String::from("n1"),
            depends_on: vec![String::from("n2")],
            verifier_suite_dir: suite_dir.clone(),
            command: SandboxCommand::shell("true"),
            expected_suite_blake3: None,
        },
        VerifierNode {
            node_id: String::from("n2"),
            depends_on: vec![String::from("n1")],
            verifier_suite_dir: suite_dir,
            command: SandboxCommand::shell("true"),
            expected_suite_blake3: None,
        },
    ])
    .err()
    .ok_or("有环 DAG 必须被拒绝")?;
    assert_eq!(cycle_err.code(), ErrorCode::VerificationFailed);

    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn another_change_after_verification_invalidates_the_receipt_and_requires_reverification()
-> TestResult {
    let tmp = TempDirGuard::new("glit_external_write_reverify")?;
    let mut kernel = build_test_kernel(&tmp)?;

    let ws_ok = tmp.path().join("ws_verified");
    let suite_dir = tmp.path().join("locked_suite");
    fs::create_dir_all(&ws_ok)?;
    fs::create_dir_all(&suite_dir)?;
    fs::write(ws_ok.join("payload.txt"), "APPROVED_ARTIFACT\n")?;
    fs::write(
        suite_dir.join("verify.sh"),
        "#!/bin/sh\ntest -f \"$GLEANIT_CANDIDATE_WORKSPACE/payload.txt\"\necho 'test result: ok. 2 passed; 0 failed; 0 ignored;'\n",
    )?;

    let dag = CleanRoomVerifierDag::single(
        "offline_clean_room",
        suite_dir.clone(),
        SandboxCommand::new(
            "/bin/sh",
            vec![suite_dir.join("verify.sh").to_string_lossy().into_owned()],
        ),
    );

    let run_ok = kernel.spawn_commit_run("待验任务", Some(ws_ok), 1_795_400_010_000)?;

    // 先让 run_ok 进入 VerifiedPendingMark，再改一次代码：
    // 必须记录 touched_sinks 并将 VerifiedPendingMark 退回 Active！
    let pre_receipt = kernel.verify_commit_candidate(run_ok.run_id, &dag, 1_795_400_010_100)?;
    assert_eq!(
        kernel.runs().get_run(run_ok.run_id).map(|r| r.status),
        Some(RunStatus::VerifiedPendingMark)
    );

    let bindings = BTreeSet::from([String::from("repo.apply_patch")]);
    let call_ok = CapabilityInvocation::new("repo.apply_patch", r#"{"file":"payload.txt"}"#);

    kernel.authorize_capability(
        PrincipalRole::Worker,
        Some(run_ok.run_id),
        CapabilitySet::All,
        ScopeChain::unrestricted(),
        bindings.clone(),
        &call_ok,
        1_795_400_010_200,
    )?;

    // 1a. 又改了代码之后，VerifiedPendingMark 必须已降级回 Active（旧 pre_receipt 失效）且严禁免检结项！
    let after_queue = kernel.runs().get_run(run_ok.run_id).ok_or("缺少 run_ok")?;
    assert_eq!(after_queue.status, RunStatus::Active);
    assert!(after_queue.requires_clean_room_verifier());

    let stale_finalize_err = kernel
        .finalize_commit_with_receipt(&pre_receipt, 1_795_400_010_250)
        .err()
        .ok_or("又改了代码之后旧候选收据必须失效")?;
    assert_eq!(stale_finalize_err.code(), ErrorCode::VerificationFailed);

    let bypass_err = kernel
        .complete_commit_run_without_verifier(run_ok.run_id, 1_795_400_010_300)
        .err()
        .ok_or("改过代码的 Commit Run 严禁免检直接结项")?;
    assert_eq!(bypass_err.code(), ErrorCode::VerificationFailed);

    // 1b. run_ok 重新通过断网洁净室 DAG 完成验收并签发 VerificationMark 进入 Completed
    let completion = kernel.complete_commit_run(run_ok.run_id, Some(&dag), 1_795_400_010_500)?;
    assert_eq!(completion.final_status, RunStatus::Completed);
    assert!(completion.verification_mark.is_some());

    Ok(())
}

#[test]
fn no_unpersisted_hlc_drift_and_rehydrate_checks_schema() -> TestResult {
    let tmp = TempDirGuard::new("glit_r1_f2_hlc_rehydrate")?;
    let mut kernel = build_test_kernel(&tmp)?;

    let ws = tmp.path().join("ws_drift");
    fs::create_dir_all(&ws)?;

    let run = kernel.spawn_commit_run(
        "检查 HLC 无漂移与重水合清理",
        Some(ws.clone()),
        1_795_400_020_000,
    )?;
    let bindings = BTreeSet::from([String::from("fs.local_read")]);

    // 第一次调用 fs.local_read 会将 LocalRead 插入 touched_sinks 并持久化 RunRecord
    kernel.authorize_capability(
        PrincipalRole::Worker,
        Some(run.run_id),
        CapabilitySet::All,
        ScopeChain::unrestricted(),
        bindings.clone(),
        &CapabilityInvocation::new("fs.local_read", r#"{"n":1}"#),
        1_795_400_020_100,
    )?;

    // 第二次重复调用同一汇点（sink_inserted == false）：内存中的 RunRecord.updated_hlc 严禁产生未落盘漂移！
    kernel.authorize_capability(
        PrincipalRole::Worker,
        Some(run.run_id),
        CapabilitySet::All,
        ScopeChain::unrestricted(),
        bindings,
        &CapabilityInvocation::new("fs.local_read", r#"{"n":2}"#),
        1_795_400_020_200,
    )?;

    let in_mem_before = kernel
        .runs()
        .get_run(run.run_id)
        .cloned()
        .ok_or("缺少内存 RunRecord")?;
    let mat_runs = kernel.spine().store().list_runs()?;
    let mat_run = mat_runs
        .iter()
        .find(|r| r.run_id == run.run_id)
        .ok_or("缺少 SQLite 物化 Run")?;
    assert_eq!(
        in_mem_before.updated_hlc, mat_run.updated_hlc,
        "内存 RunRecord.updated_hlc 必须与 SQLite 物化表严格一致，禁止未落盘内存自增"
    );

    // 别的子系统写下的、长得像的事件，重放时不认。
    let mut foreign_run = in_mem_before.clone();
    foreign_run.title = String::from("冒名的改写");
    let foreign_schema_json = serde_json::json!({
        "schema": "other.subsystem.v99",
        "event": { "kind": "run_upserted", "run": foreign_run }
    })
    .to_string();
    kernel.spine_mut().append_event(
        gleanit_crypto::PackCompartment::Core,
        &foreign_schema_json,
        1_795_400_020_300,
    )?;

    let _ = kernel.rehydrate_from_spine()?;
    assert!(
        kernel.registry().get_capability("fs.local_read").is_some(),
        "rehydrate_from_spine 必须完整保留宿主注册能力"
    );
    assert_eq!(kernel.runs().get_run(run.run_id), Some(&in_mem_before));

    Ok(())
}
