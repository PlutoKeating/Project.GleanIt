//! 在本机记录钥匙撤销，并在重放脊柱时销毁已抹除条目的钥匙与正文。

use std::fs;

use gleanit_ewave::journal::{self, Replayed, entry_key_blob_name};
use gleanit_spine::{MaterializedStore, RusqliteWalStore, SpineEngine};
use gleanit_types::{GleanItError, Result};

use crate::daemon::{SharedDaemonCore, now_unix_ms};

/// 重放出良知，并销毁已抹除条目还留在本机的钥匙。
pub(crate) fn replay_and_forget(spine: &mut SpineEngine<RusqliteWalStore>) -> Result<Replayed> {
    let replayed = journal::replay_all(spine)?;
    for (layer, id) in &replayed.erased {
        let name = entry_key_blob_name(*layer, id);
        if spine.store().get_private_blob(&name)?.is_some() {
            spine.store_mut().delete_private_blob(&name)?;
        }
    }
    Ok(replayed)
}

impl SharedDaemonCore {
    /// 别的设备的变更合进来之后：由事件重放出良知；对方抹除过的，本机也销毁钥匙与正文。
    pub(crate) fn resync_sea_from_spine(&self) -> Result<bool> {
        let home = self.config.gleanit_home.clone();
        let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
            detail: String::from("后台程序状态锁中毒"),
        })?;
        let state = &mut *guard;
        // 上次对齐之后库里什么都没变，就没有什么要重放的。
        if state.aligned_at == Some(state.kernel.spine().store().change_count()) {
            return Ok(false);
        }
        let replayed = replay_and_forget(state.kernel.spine_mut())?;
        state.elsewhere = replayed.elsewhere;
        let Some(replayed) = replayed.conscience else {
            return Ok(false);
        };
        state.aligned_at = Some(state.kernel.spine().store().change_count());
        if replayed == state.conscience {
            return Ok(false);
        }
        replayed.verify_signature_and_hashes()?;
        state
            .graph
            .align_with_conscience(&replayed, now_unix_ms())?;
        guard.conscience = replayed;
        let _ = fs::remove_file(home.join(crate::pair_adopt::ADOPTING_MARKER));
        let crate::daemon::DaemonMutableState {
            ref mut persisted,
            ref graph,
            ..
        } = *guard;
        let _ = crate::daemon::save_graph_snapshot(&home, persisted, graph);
        Ok(true)
    }
}
