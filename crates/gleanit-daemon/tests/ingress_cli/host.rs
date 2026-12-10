//! Same ACP script + real worktree/sandbox/verifier pattern as e2e_single_node.
use super::*;
use std::{path::PathBuf, process::Command};

pub(super) struct Host {
    pub resources: Home,
    pub repo: PathBuf,
    pub worker: PathBuf,
    pub verifier: gleanit_kernel::CleanRoomVerifierDag,
}
fn executable(path: &std::path::Path, contents: &str) -> TestResult {
    fs::write(path, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
impl Host {
    pub fn new() -> TestResult<Self> {
        let resources = Home::new()?;
        let repo = resources.0.join("repo");
        fs::create_dir(&repo)?;
        fs::write(
            repo.join("README.md"),
            "synthetic managed ingress workspace\n",
        )?;
        for args in [
            vec!["init", "-q"],
            vec!["add", "."],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@invalid",
                "commit",
                "-qm",
                "synthetic workspace baseline",
            ],
        ] {
            let output = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                .env("HOME", &resources.0)
                .output()?;
            assert!(output.status.success(), "synthetic git fixture failed");
        }
        let worker = resources.0.join("managed-worker.sh");
        executable(
            &worker,
            r#"#!/bin/sh
set -eu
test -f .git
test -f "$GLEANIT_SANDBOX_SPEC"
n=0
if test -f ingress-executions; then n=$(cat ingress-executions); fi
echo $((n + 1)) > ingress-executions
echo '{"jsonrpc":"2.0","method":"session/update","params":{"type":"turn_started","turn_id":"ingress-turn"}}'
echo '{"jsonrpc":"2.0","method":"session/update","params":{"type":"turn_completed","turn_id":"ingress-turn","final_text":"synthetic managed ingress complete"}}'
"#,
        )?;
        let suite = resources.0.join("verifier");
        fs::create_dir(&suite)?;
        let verify_script = suite.join("verify.sh");
        executable(
            &verify_script,
            r#"#!/bin/sh
set -eu
test -s "$GLEANIT_CANDIDATE_WORKSPACE/ingress-executions"
echo 'GLIT_VERIFIER_REPORT: {"executed_tests":1,"passed_tests":1,"failed_tests":0}'
"#,
        )?;
        let verifier =
            gleanit_kernel::CleanRoomVerifierDag::new(vec![gleanit_kernel::VerifierNode {
                node_id: "actual-execution".into(),
                depends_on: vec![],
                verifier_suite_dir: suite,
                command: gleanit_sandbox::SandboxCommand::new(
                    "/bin/sh",
                    vec![verify_script.to_string_lossy().into_owned()],
                ),
                expected_suite_blake3: None,
            }])?;
        Ok(Self {
            resources,
            repo,
            worker,
            verifier,
        })
    }
    pub fn up(&self, home: &Home, origin: &str) -> TestResult {
        let daemon = PathBuf::from(
            std::env::var_os("GLEANIT_ACCOUNT_TEST_DAEMON")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_gleanitd").into()),
        );
        let sandbox = daemon
            .parent()
            .ok_or("daemon directory")?
            .join("gleanit-sandbox-exec");
        assert!(
            sandbox.is_file(),
            "build and freeze the existing real sandbox executable"
        );
        let up = home
            .command(&["up"])
            .env("GLEANIT_WORKER_BINARY", &self.worker)
            .env("GLEANIT_SANDBOX_EXEC_BIN", sandbox)
            .env("GLEANIT_UPSTREAM_BASE_URL", origin)
            .env("GLEANIT_UPSTREAM_BEARER_TOKEN", "synthetic-host-token")
            .output()?;
        // A failed start must say why: stdout, stderr and the daemon log tail.
        assert!(
            up.status.success(),
            "glit up failed ({}):\nstdout: {}\nstderr: {}\ndaemon log: {}",
            up.status,
            String::from_utf8_lossy(&up.stdout),
            String::from_utf8_lossy(&up.stderr),
            std::fs::read_to_string(home.0.join("run/daemon.log")).unwrap_or_default()
        );
        Ok(())
    }
}
