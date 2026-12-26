//! Shared Rust harness for the one existing HTTPS issuer / production Node adapter.
use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

#[path = "../common/scratch.rs"]
// 有两个测试同时用到两套公共代码，各有一个根目录也无妨。
#[allow(dead_code, clippy::duplicate_mod)]
pub mod scratch;

/// Fixed operation labels only; never include command arguments, identities or payloads.
pub fn io_context<T>(operation: &'static str, result: std::io::Result<T>) -> std::io::Result<T> {
    result.map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("harness operation={operation} kind={:?}", error.kind()),
        )
    })
}

pub struct Home(pub PathBuf);
impl Home {
    pub fn new() -> std::io::Result<Self> {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let path = io_context("scratch_root", scratch::root())?.join(&nonce[..12]);
        io_context("home_create_dir", fs::create_dir(&path))?;
        Ok(Self(path))
    }
    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(
            std::env::var_os("GLEANIT_ACCOUNT_TEST_GLIT")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_glit").into()),
        );
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .args(args)
            .arg("--home")
            .arg(&self.0)
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .env("XDG_DATA_HOME", self.0.join("data"))
            .env("GLEANIT_HOME", &self.0)
            .env(
                "GLEANIT_DAEMON_BIN",
                std::env::var_os("GLEANIT_ACCOUNT_TEST_DAEMON")
                    .unwrap_or_else(|| env!("CARGO_BIN_EXE_gleanitd").into()),
            )
            .env("GLEANIT_REFLECT", "0")
            .env("GLEANIT_TEST_DAYS_FILE", self.0.join("test-days"))
            .env("GLEANIT_TEST_STANDING_KEYS", standing_keys())
            .env("GLEANIT_NOTIFY", "0")
            .env_remove("GLEANIT_LEASE_WITNESS")
            .env_remove("GLEANIT_FABRIC_HUB_URL");
        command
    }
    pub fn cli(&self, args: &[&str]) -> std::io::Result<Output> {
        io_context("home_cli_output", self.command(args).output())
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = self.cli(&["down"]);
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 测试种子 `5a…` 算出的公钥，由 `services/gleanit-api/scripts/standing-keys.mjs` 生成。
fn standing_keys() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/account_controller/standing-keys.json")
}

pub struct Fixture {
    pub home: Home,
    process: Child,
    pub origin: String,
}
impl Fixture {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_server(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/account_controller/fixture.mjs"),
        )
    }
    pub fn with_server(server_script: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
        let home = Home::new()?;
        let mut params = CertificateParams::new(vec!["fixture.invalid".into()])?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "account fixture CA");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let key = KeyPair::generate()?;
        let ca = params.self_signed(&key)?;
        let issuer = rcgen::Issuer::from_params(&params, &key);
        let leaf_key = KeyPair::generate()?;
        let leaf =
            CertificateParams::new(vec!["127.0.0.1".into()])?.signed_by(&leaf_key, &issuer)?;
        io_context(
            "fixture_write_ca_der",
            fs::write(home.0.join("ca.der"), ca.der()),
        )?;
        io_context(
            "fixture_write_ca_pem",
            fs::write(home.0.join("ca.pem"), ca.pem()),
        )?;
        io_context(
            "fixture_write_cert",
            fs::write(home.0.join("cert.pem"), leaf.pem()),
        )?;
        io_context(
            "fixture_write_key",
            fs::write(home.0.join("key.pem"), leaf_key.serialize_pem()),
        )?;
        let service = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../services/gleanit-api");
        // Parallel tests share dist/node/main.mjs and esbuild truncates its outfile in
        // place, so a fixture starting meanwhile could load an empty adapter. Build
        // privately, then replace the shared file in one rename.
        let bundle = service.join("dist/node/main.mjs");
        let private = service.join(format!("dist/node/main.{}.mjs", uuid::Uuid::new_v4()));
        let build = io_context(
            "fixture_build_node_spawn",
            Command::new("npm")
                .args(["run", "build:node", "--"])
                .arg(format!("--outfile={}", private.display()))
                .current_dir(&service)
                .env("HOME", &home.0)
                .env("npm_config_cache", home.0.join("npm-cache"))
                .output(),
        )?;
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        // 服务也带上测试用的公钥：与它的测试种子是一对。
        let built = io_context("fixture_read_node_bundle", fs::read_to_string(&private))?;
        let start = built
            .find("format: \"gleanit.standing-keys.v1\"")
            .and_then(|at| built[..at].rfind('{'))
            .ok_or("服务里没有评分公钥表")?;
        let end = start + built[start..].find("\n};").ok_or("评分公钥表没有结尾")? + 2;
        let keys = io_context(
            "fixture_read_standing_keys",
            fs::read_to_string(standing_keys()),
        )?;
        io_context(
            "fixture_write_node_bundle",
            fs::write(
                &private,
                format!("{}{}{}", &built[..start], keys.trim_end(), &built[end..]),
            ),
        )?;
        io_context("fixture_publish_node_bundle", fs::rename(&private, &bundle))?;
        let scripts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/account_controller");
        io_context("fixture_create_bin", fs::create_dir(home.0.join("bin")))?;
        let opener = home.0.join("bin/xdg-open");
        io_context(
            "fixture_write_browser_wrapper",
            fs::write(
                &opener,
                format!(
                    "#!/bin/sh\nexec node '{}' \"$@\"\n",
                    scripts.join("browser.mjs").display()
                ),
            ),
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            io_context(
                "fixture_chmod_browser_wrapper",
                fs::set_permissions(&opener, fs::Permissions::from_mode(0o700)),
            )?;
        }
        let mut process = io_context(
            "fixture_node_spawn",
            Command::new("node")
                .arg(server_script)
                .arg(service)
                .arg(&home.0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn(),
        )?;
        let stdout = process.stdout.take().ok_or("fixture stdout")?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let result = BufReader::new(stdout).read_line(&mut line);
            let _ = tx.send((result, line));
        });
        let (result, line) = rx.recv_timeout(Duration::from_secs(15))?;
        io_context("fixture_read_origin", result)?;
        let origin = line.trim().to_string();
        assert!(
            origin.starts_with("https://127.0.0.1:"),
            "fixture failed: {origin}"
        );
        Ok(Self {
            home,
            process,
            origin,
        })
    }
    #[allow(dead_code)]
    pub fn login(&self, home: &Home) -> std::io::Result<Output> {
        let child = io_context(
            "fixture_login_spawn",
            self.login_command(home)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn(),
        )?;
        self.wait_login(child)
    }
    /// Same login, with the fixture's own STUN endpoint in the deployment.
    #[allow(dead_code)]
    pub fn login_with_stun(&self, home: &Home) -> std::io::Result<Output> {
        let stun = fs::read_to_string(self.home.0.join("stun-address"))?;
        let child = self
            .login_command(home)
            .args(["--stun", &stun])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        self.wait_login(child)
    }
    /// Test-only fixture variant for cross-account scenarios. Ordinary tests keep
    /// the single fixture subject so pairing/device behavior is unchanged.
    #[allow(dead_code)]
    pub fn login_as(&self, home: &Home, sub: &str) -> std::io::Result<Output> {
        let child = io_context(
            "fixture_login_as_spawn",
            self.login_command(home)
                .env("ACCOUNT_LOGIN_SUB", sub)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn(),
        )?;
        self.wait_login(child)
    }
    fn wait_login(&self, mut child: Child) -> std::io::Result<Output> {
        let deadline = Instant::now() + Duration::from_secs(20);
        while io_context("fixture_login_try_wait", child.try_wait())?.is_none() {
            if Instant::now() > deadline {
                io_context("fixture_login_kill", child.kill())?;
                for file in ["browser-error.txt", "browser-hop.json", "counts.json"] {
                    eprintln!(
                        "{file}: {}",
                        fs::read_to_string(self.home.0.join(file)).unwrap_or_default()
                    );
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        io_context("fixture_login_wait_output", child.wait_with_output())
    }
    pub fn login_command(&self, home: &Home) -> Command {
        let mut cmd = home.command(&[
            "login",
            "--json",
            "--origin",
            &self.origin,
            "--issuer",
            &self.origin,
            "--client-id",
            "gleanit-runtime",
        ]);
        cmd.arg("--ca-file")
            .arg(self.home.0.join("ca.der"))
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.home.0.join("bin").display(),
                    std::env::var("PATH").unwrap_or_default()
                ),
            )
            .env("ACCOUNT_FIXTURE", &self.home.0)
            .env("DISPLAY", ":fixture")
            .env_remove("GLIT_NO_BROWSER");
        cmd
    }
    #[allow(dead_code)]
    pub fn counts(&self) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&io_context(
            "fixture_read_counts",
            fs::read(self.home.0.join("counts.json")),
        )?)?)
    }
    #[allow(dead_code)]
    pub fn settings(&self, value: serde_json::Value) -> std::io::Result<()> {
        io_context(
            "fixture_write_settings",
            fs::write(self.home.0.join("settings.json"), value.to_string()),
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        let _ = self.process.wait();
    }
}
#[allow(dead_code)]
pub fn successful(output: Output) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("CANARY"));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}
