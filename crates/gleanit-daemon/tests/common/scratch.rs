//! 每个测试进程一个临时根目录，进程怎么结束都有人收。
//!
//! `glit up` 起的后台程序本来就要活过调用它的人，测试被强杀时 `Drop` 不会执行。所以由一个
//! 单独的小进程握着管道等：管道一断就删掉整个根目录，后台程序发现家目录没了会自己退出。
use std::{
    io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Mutex, OnceLock},
};

struct Scratch {
    root: PathBuf,
    _reaper: Child,
}

static SCRATCH: OnceLock<Mutex<Option<Scratch>>> = OnceLock::new();

/// 放在哪里：`GLEANIT_TEST_DIR`，没有就用系统的临时目录。
pub fn base() -> PathBuf {
    std::env::var_os("GLEANIT_TEST_DIR").map_or_else(std::env::temp_dir, PathBuf::from)
}

pub fn root() -> io::Result<PathBuf> {
    let mut slot = SCRATCH
        .get_or_init(Mutex::default)
        .lock()
        .map_err(|_| io::Error::other("scratch poisoned"))?;
    if let Some(scratch) = slot.as_ref() {
        return Ok(scratch.root.clone());
    }
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let root = base().join(format!("gt{}-{}", std::process::id(), &nonce[..4]));
    std::fs::create_dir_all(&root)?;
    let reaper = reaper(&root)?;
    *slot = Some(Scratch {
        root: root.clone(),
        _reaper: reaper,
    });
    Ok(root)
}

fn reaper(root: &Path) -> io::Result<Child> {
    let mut command = Command::new("sh");
    command
        .args([
            "-c",
            "cat >/dev/null; for _ in 1 2 3 4 5 6 7 8 9 10; do rm -rf \"$1\"; sleep 1; [ -e \"$1\" ] || exit 0; done",
            "gleanit-test-reaper",
        ])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // 自成一组：整组测试被一起杀掉时它还在。
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn()
}
