//! 接上 DeepSeek Harness（dsh）：把随 `glit` 一起发的适配包写进指定 profile。
//!
//! dsh 从 profile 自己的 `node_modules` 找适配包，按 `package.json` 里的 `dsh.profile.bundles` 加载。
//! 这里直接写好这两处，不需要 pnpm，也不联网；适配包和 `glit` 永远是同一个版本。
//! 原件留在 `GLEANIT_HOME/hosts/dsh/`，以 `file:` 依赖登记，用户以后自己装别的插件时 pnpm 也认得它。
//! 用户自己的补丁文件一个字都不动。

use std::fs;
use std::path::{Path, PathBuf};

use gleanit_types::Result;
use serde_json::Value;

use crate::host_connect::{
    DoctorLine, TPL_COMMANDS, doctor_line, run_host_cli, storage_error, write_private,
};
use crate::local_ipc::IpcClient;

/// 宿主标识。
pub const HOST_DSH: &str = "dsh";
/// dsh 的默认 profile；桌面版用 `desktop`，可通过 `--profile` 或 `GLEANIT_DSH_PROFILE` 覆盖。
pub const DEFAULT_PROFILE: &str = "web";
/// 适配包在 profile 里的名字。
pub const BUNDLE_NAME: &str = "gleanit-dsh-bundle";

macro_rules! bundle_file {
    ($path:literal) => {
        (
            $path,
            include_str!(concat!(
                "../../../packages/harness-enhancers/dsh-bundle/",
                $path
            )),
        )
    };
}

/// 适配包的全部文件（命令文案与 Claude Code 插件共用一份，另外写出）。
const BUNDLE_FILES: &[(&str, &str)] = &[
    bundle_file!("package.json"),
    bundle_file!("cordis.patch.yml"),
    bundle_file!("lib/index.js"),
    bundle_file!("lib/commands.js"),
    bundle_file!("lib/guard.js"),
    bundle_file!("lib/hook.js"),
    bundle_file!("lib/managed.js"),
];

/// 接上 dsh 所需的全部位置。
#[derive(Clone, Debug)]
pub struct DshTarget {
    pub glit_home: PathBuf,
    pub glit_bin: PathBuf,
    /// dsh 的家目录（`DSH_HOME` 或 `~/.dsh`）。
    pub dsh_home: PathBuf,
    /// dsh 可执行文件（Windows 上是 `dsh.cmd`）。
    pub dsh_bin: PathBuf,
    /// 要装入的 profile。
    pub profile: String,
}

impl DshTarget {
    fn host_dir(&self) -> PathBuf {
        self.glit_home.join("hosts").join(HOST_DSH)
    }

    fn record_path(&self) -> PathBuf {
        self.host_dir().join("connect.json")
    }

    /// 适配包的原件。
    fn source_dir(&self) -> PathBuf {
        self.host_dir().join(BUNDLE_NAME)
    }

    fn profile_dir(&self) -> PathBuf {
        self.dsh_home.join("profiles").join(&self.profile)
    }

    fn profile_manifest(&self) -> PathBuf {
        self.profile_dir().join("package.json")
    }

    /// dsh 加载的那一份。
    fn installed_dir(&self) -> PathBuf {
        self.profile_dir().join("node_modules").join(BUNDLE_NAME)
    }

    /// 该 profile 是否已经初始化（`glit doctor` 只对存在的 profile 报诊断）。
    #[must_use]
    pub fn profile_manifest_exists(&self) -> bool {
        self.profile_manifest().is_file()
    }
}

/// 找 dsh 的家目录。Windows 与 POSIX 都优先 `DSH_HOME`，其次各自的家目录变量。
#[must_use]
pub fn dsh_home_dir() -> Option<PathBuf> {
    std::env::var_os("DSH_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|home| PathBuf::from(home).join(".dsh"))
        })
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn manifest_lists_bundle(target: &DshTarget) -> bool {
    read_json(&target.profile_manifest())
        .and_then(|manifest| {
            manifest
                .pointer("/dsh/profile/bundles")
                .and_then(Value::as_array)
                .map(|bundles| bundles.iter().any(|b| b.as_str() == Some(BUNDLE_NAME)))
        })
        .unwrap_or(false)
}

/// 在 profile 清单里登记或去掉适配包，其余内容原样保留。
fn list_bundle(target: &DshTarget, listed: bool) -> Result<()> {
    let path = target.profile_manifest();
    let unreadable = || storage_error(format!("读不懂 dsh 的 profile 清单 {}", path.display()));
    let mut manifest = read_json(&path).ok_or_else(unreadable)?;
    let bundles = manifest
        .pointer_mut("/dsh/profile/bundles")
        .and_then(Value::as_array_mut)
        .ok_or_else(unreadable)?;
    bundles.retain(|b| b.as_str() != Some(BUNDLE_NAME));
    if listed {
        bundles.push(Value::from(BUNDLE_NAME));
    }
    let dependencies = manifest
        .as_object_mut()
        .ok_or_else(unreadable)?
        .entry("dependencies")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(unreadable)?;
    dependencies.remove(BUNDLE_NAME);
    if listed {
        dependencies.insert(
            String::from(BUNDLE_NAME),
            Value::from(format!("file:{}", target.source_dir().display())),
        );
    }
    let mut text = serde_json::to_string_pretty(&manifest)
        .map_err(|e| storage_error(format!("写不出 dsh 的 profile 清单: {e}")))?;
    text.push('\n');
    crate::daemon::write_private_file_atomic(&path, text.as_bytes())
}

/// 删掉一个目录；如果是链接，只删链接本身。
fn remove_dir(path: &Path) -> Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => fs::remove_file(path),
        Ok(_) => fs::remove_dir_all(path),
        Err(_) => return Ok(()),
    };
    removed.map_err(|e| storage_error(format!("删除 {} 失败: {e}", path.display())))
}

/// 写出一份完整的适配包。先删后写：pnpm 装的旧文件是硬链接，直接覆盖会改到它的公共缓存。
fn write_bundle(dir: &Path, glit_bin: &Path) -> Result<()> {
    remove_dir(dir)?;
    for (name, content) in BUNDLE_FILES {
        write_private(&dir.join(name), content)?;
    }
    for (name, content) in TPL_COMMANDS {
        write_private(&dir.join("commands").join(name), content)?;
    }
    write_private(
        &dir.join("glit.json"),
        &serde_json::json!({ "glit_bin": glit_bin.to_string_lossy() }).to_string(),
    )
}

/// 让 dsh 自己把这个 profile 的配置拼出来（第一次用时它会顺带初始化 profile）。
fn composed_profile(target: &DshTarget) -> Result<String> {
    run_host_cli(
        &target.dsh_bin,
        &["--profile", &target.profile, "--dump-config"],
    )
}

fn loads_bundle(composed: &str) -> bool {
    composed
        .lines()
        .any(|line| line.trim_start_matches([' ', '-']).trim() == "id: gleanit")
}

/// 已经接了他的全部 profile。
fn attached(target: &DshTarget) -> Vec<DshTarget> {
    fs::read_dir(target.dsh_home.join("profiles"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .map(|profile| DshTarget {
            profile,
            ..target.clone()
        })
        .filter(manifest_lists_bundle)
        .collect()
}

fn attach(target: &DshTarget) -> Result<()> {
    write_bundle(&target.installed_dir(), &target.glit_bin)?;
    list_bundle(target, true)
}

fn detach(target: &DshTarget) -> Result<()> {
    list_bundle(target, false)?;
    remove_dir(&target.installed_dir())
}

/// 接上 dsh。重复执行会按新版本刷新，以前接过的其他 profile 一起刷新。
///
/// # Errors
/// profile 写不进去，或 dsh 不肯加载适配包时返回错误。
pub fn connect_dsh(target: &DshTarget) -> Result<()> {
    if !target.profile_manifest_exists() {
        composed_profile(target)?;
    }
    write_bundle(&target.source_dir(), &target.glit_bin)?;
    attach(target)?;
    if !loads_bundle(&composed_profile(target)?) {
        detach(target)?;
        return Err(storage_error(String::from(
            "这个版本的 dsh 不肯加载适配包，需要 dsh 0.3",
        )));
    }
    for other in attached(target) {
        attach(&other)?;
    }
    write_private(
        &target.record_path(),
        &serde_json::json!({
            "glit_bin": target.glit_bin.to_string_lossy(),
            "dsh_bin": target.dsh_bin.to_string_lossy(),
            "profile": target.profile,
        })
        .to_string(),
    )
}

/// 接上时记下的一项。
fn recorded(glit_home: &Path, key: &str) -> Option<String> {
    read_json(&glit_home.join("hosts").join(HOST_DSH).join("connect.json"))?
        .get(key)?
        .as_str()
        .map(String::from)
}

/// 接在哪个 profile 上；还没接过时是默认的那个。
#[must_use]
pub fn connected_profile(glit_home: &Path) -> String {
    recorded(glit_home, "profile").unwrap_or_else(|| String::from(DEFAULT_PROFILE))
}

/// 撤下：从接过的每个 profile 里移除适配包，删掉原件与接入记录。
///
/// # Errors
/// profile 清单写不进去，或目录删不掉时返回错误。
pub fn disconnect_dsh(target: &DshTarget) -> Result<()> {
    for profile in attached(target) {
        detach(&profile)?;
    }
    remove_dir(&target.host_dir())
}

/// 借 dsh 回想时要用的程序与附加配置。
#[derive(Clone, Debug)]
pub(crate) struct DshRunner {
    pub dsh_bin: PathBuf,
    pub overlay: PathBuf,
}

/// 接上过 dsh 时，准备好一份只用于回想的附加配置：用上用户在 dsh 里的登录，并管住工具。
pub(crate) fn dsh_runner(glit_home: &Path) -> Option<DshRunner> {
    let dsh_bin = PathBuf::from(recorded(glit_home, "dsh_bin")?);
    let host_dir = glit_home.join("hosts").join(HOST_DSH);
    let plugin = host_dir.join(BUNDLE_NAME).join("lib/managed.js");
    if !dsh_bin.is_file() || !plugin.is_file() {
        return None;
    }
    let overlay = host_dir.join("reflection.yml");
    let quoted = serde_json::to_string(&plugin.to_string_lossy()).ok()?;
    write_private(
        &overlay,
        &format!(
            "- id: credentials\n  disabled: false\n\
             - id: authorization\n  disabled: false\n\
             - id: deepseek-account\n  disabled: false\n\
             - insert:\n    - id: gleanit-managed\n      name: {quoted}\n      inject: [tools]\n"
        ),
    )
    .ok()?;
    Some(DshRunner { dsh_bin, overlay })
}

/// 管理页「宿主」页用的本机状态。
pub(crate) fn dsh_local_state(glit_home: &Path) -> crate::host_connect::ClaudeCodeLocalState {
    let connected = dsh_home_dir().is_some_and(|dsh_home| {
        manifest_lists_bundle(&DshTarget {
            glit_home: glit_home.to_path_buf(),
            glit_bin: PathBuf::new(),
            dsh_home,
            dsh_bin: PathBuf::new(),
            profile: connected_profile(glit_home),
        })
    });
    let on_path = std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            dir.join("dsh").is_file()
                || dir.join("dsh.cmd").is_file()
                || dir.join("dsh.exe").is_file()
        })
    });
    crate::host_connect::ClaudeCodeLocalState {
        installed: on_path || connected,
        connected,
        session_start: connected,
        prompt_submit: connected,
        stop: connected,
    }
}

/// 诊断：后台程序在不在，dsh 肯不肯加载适配包，适配包是不是这一版。
#[must_use]
pub fn doctor_dsh(glit_home: &Path, target: &DshTarget) -> Vec<DoctorLine> {
    let daemon_ok = IpcClient::connect_from_home(glit_home)
        .ok()
        .flatten()
        .is_some();
    let current = BUNDLE_FILES.iter().all(|(name, content)| {
        fs::read_to_string(target.installed_dir().join(name))
            .is_ok_and(|on_disk| on_disk == *content)
    });
    let bundle = if !manifest_lists_bundle(target) {
        (false, "还没接上：执行 glit connect")
    } else if !current {
        (false, "不是这一版：执行 glit connect")
    } else if composed_profile(target).is_ok_and(|composed| loads_bundle(&composed)) {
        (true, "已接上；开着的 dsh 重启后生效")
    } else {
        (false, "dsh 不肯加载：需要 dsh 0.3")
    };
    vec![
        doctor_line(
            daemon_ok,
            "后台程序",
            if daemon_ok {
                "在运行"
            } else {
                "没有运行：在终端执行 glit up"
            },
        ),
        doctor_line(bundle.0, "适配包", bundle.1),
    ]
}

#[cfg(all(test, unix))]
mod tests {
    use super::{BUNDLE_FILES, DshTarget, connect_dsh, disconnect_dsh, dsh_runner, read_json};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// 假 dsh：第一次用时初始化 profile，拼配置时看清单里有没有适配包。
    fn fake_dsh(name: &str, accepts: bool) -> Result<DshTarget, Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("glit-dsh-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let profile = root.join(".dsh/profiles/web");
        std::fs::create_dir_all(&root)?;
        let bin = root.join("dsh");
        let shown = if accepts {
            "- id: gleanit"
        } else {
            "- id: other"
        };
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\nmkdir -p '{dir}'\ncd '{dir}'\n\
                 [ -f package.json ] || printf '%s' '{{\"name\":\"dsh-profile-web\",\"dsh\":{{\"profile\":{{\"bundles\":[\"@deepseek-ai/dsh-base\"]}}}}}}' > package.json\n\
                 if grep -q gleanit-dsh-bundle package.json; then echo '{shown}'; fi\n",
                dir = profile.display()
            ),
        )?;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))?;
        Ok(DshTarget {
            glit_home: root.join("home"),
            glit_bin: root.join("bin/glit"),
            dsh_home: root.join(".dsh"),
            dsh_bin: bin,
            profile: String::from("web"),
        })
    }

    #[test]
    fn the_bundle_goes_in_and_comes_out_without_a_package_manager() -> TestResult {
        let target = fake_dsh("round", true)?;
        // 以前由 pnpm 装的那一份是指向别处的链接：只换掉链接，别处的文件不能动。
        let elsewhere = target.dsh_home.join("elsewhere");
        std::fs::create_dir_all(&elsewhere)?;
        std::fs::write(elsewhere.join("package.json"), "别处的")?;
        std::fs::create_dir_all(target.profile_dir().join("node_modules"))?;
        std::os::unix::fs::symlink(&elsewhere, target.installed_dir())?;

        connect_dsh(&target)?;
        assert_eq!(
            std::fs::read_to_string(elsewhere.join("package.json"))?,
            "别处的"
        );
        let manifest = read_json(&target.profile_manifest()).ok_or("清单")?;
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            serde_json::json!(["@deepseek-ai/dsh-base", "gleanit-dsh-bundle"])
        );
        assert!(
            target
                .installed_dir()
                .join("commands/remember.md")
                .is_file()
        );
        assert!(dsh_runner(&target.glit_home).is_some());

        // 再接一个 profile：两个都在，撤下时一起撤。
        let desktop = DshTarget {
            profile: String::from("desktop"),
            ..target.clone()
        };
        std::fs::create_dir_all(desktop.profile_dir())?;
        std::fs::copy(target.profile_manifest(), desktop.profile_manifest())?;
        connect_dsh(&target)?;
        assert!(desktop.installed_dir().join("lib/index.js").is_file());
        disconnect_dsh(&target)?;
        assert!(!super::manifest_lists_bundle(&desktop) && !desktop.installed_dir().exists());
        let manifest = read_json(&target.profile_manifest()).ok_or("清单")?;
        assert_eq!(
            manifest["dsh"]["profile"]["bundles"],
            serde_json::json!(["@deepseek-ai/dsh-base"])
        );
        assert!(!target.installed_dir().exists() && !target.host_dir().exists());
        std::fs::remove_dir_all(target.dsh_home.parent().ok_or("目录")?)?;
        Ok(())
    }

    #[test]
    fn a_dsh_that_refuses_the_bundle_is_left_as_it_was() -> TestResult {
        let target = fake_dsh("refuse", false)?;
        assert!(connect_dsh(&target).is_err());
        assert!(!super::manifest_lists_bundle(&target) && !target.installed_dir().exists());
        std::fs::remove_dir_all(target.dsh_home.parent().ok_or("目录")?)?;
        Ok(())
    }

    #[test]
    fn the_bundle_carries_the_same_version_as_glit() -> TestResult {
        let manifest: serde_json::Value = serde_json::from_str(BUNDLE_FILES[0].1)?;
        assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
        Ok(())
    }
}
