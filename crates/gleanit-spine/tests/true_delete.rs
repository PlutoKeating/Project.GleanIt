#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 「抹除是真删」在存储层的含义：条目正文只以密文存在，钥匙删掉之后，
//! 本机库的任何一个文件里都找不到那把钥匙。主库的页要清零，预写日志要截断。

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use gleanit_spine::{MaterializedStore, RusqliteWalStore};

type TestResult = Result<(), Box<dyn Error>>;

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn any_file_contains(dir: &Path, needle: &[u8]) -> Result<bool, Box<dyn Error>> {
    for entry in fs::read_dir(dir)? {
        let bytes = fs::read(entry?.path())?;
        if bytes.windows(needle.len()).any(|window| window == needle) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[test]
fn a_deleted_entry_key_leaves_no_bytes_in_any_database_file() -> TestResult {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("glit_true_delete_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    let _guard = TempDirGuard(dir.clone());

    let doomed = "sea.entry-key/memory/mem-secret";
    let key_material = "5ec2e7f00dfeedfacecafebabe0123456789abcdef0123456789abcdef012345";
    let mut store = RusqliteWalStore::open(&dir.join("spine.sqlite"))?;
    for idx in 0..40 {
        store.put_private_blob(
            &format!("sea.entry-key/memory/filler-{idx}"),
            &format!("{idx:064x}"),
        )?;
    }
    store.put_private_blob(doomed, key_material)?;
    assert!(
        any_file_contains(&dir, key_material.as_bytes())?,
        "写入之后应当找得到（否则这个用例什么都没验）"
    );

    store.delete_private_blob(doomed)?;

    assert_eq!(store.get_private_blob(doomed)?, None);
    assert!(
        !any_file_contains(&dir, key_material.as_bytes())?,
        "钥匙不得留在任何一个库文件里"
    );
    assert_eq!(
        store.get_private_blob("sea.entry-key/memory/filler-7")?,
        Some(format!("{:064x}", 7)),
        "别的钥匙不受影响"
    );
    Ok(())
}
