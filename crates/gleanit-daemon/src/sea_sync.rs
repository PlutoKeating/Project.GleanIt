//! 在本机记录钥匙撤销，并在重放脊柱时销毁已抹除条目的钥匙与正文。

use std::collections::BTreeSet;
use std::fs;

use gleanit_ewave::journal::{self, entry_key_blob_name};
use gleanit_spine::MaterializedStore;
use gleanit_types::{GleanItError, Result};

use crate::daemon::{SharedDaemonCore, now_unix_ms};

impl SharedDaemonCore {
    /// 别的设备的变更合进来之后：由事件重放出良知；对方抹除过的，本机也销毁钥匙与正文。
    pub(crate) fn resync_sea_from_spine(&self) -> Result<bool> {
        let home = self.config.gleanit_home.clone();
        let mut guard = self.state.lock().map_err(|_| GleanItError::StorageError {
            detail: String::from("守护进程状态锁中毒"),
        })?;
        // 先销毁被抹除条目的钥匙，重放时它们就读不出来。
        for (layer, id) in journal::erased_entries(guard.kernel.spine())? {
            let name = entry_key_blob_name(layer, &id);
            let store = guard.kernel.spine_mut().store_mut();
            if store.get_private_blob(&name)?.is_some() {
                store.delete_private_blob(&name)?;
            }
            // A previous attempt may have committed key deletion before the
            // memory/FTS transaction failed. Retry plaintext cleanup independently.
            store.delete_memory(&id)?;
        }
        let Some(replayed) = journal::replay(guard.kernel.spine_mut())? else {
            return Ok(false);
        };
        if replayed == guard.conscience {
            return Ok(false);
        }
        replayed.verify_signature_and_hashes()?;
        let now_ms = now_unix_ms();
        // 检索索引补上新来的往事，抹掉已经不在的。
        let present: BTreeSet<String> = replayed.memories.iter().map(|m| m.id.clone()).collect();
        let gone: Vec<String> = guard
            .conscience
            .memories
            .iter()
            .filter(|m| !present.contains(&m.id))
            .map(|m| m.id.clone())
            .collect();
        for id in gone {
            let _ = guard.graph.redact_entry(&id, now_ms);
        }
        for memory in replayed
            .memories
            .iter()
            .filter(|m| m.invalid_at_ms.is_none())
        {
            if !guard.graph.has(&memory.id) {
                let _ = guard.graph.observe(
                    serde_json::json!({"memory_id": memory.id}),
                    gleanit_ewave::ObserveOptions {
                        id: Some(memory.id.clone()),
                        text: Some(memory.content.clone()),
                        at: Some(memory.valid_from_ms),
                        ..Default::default()
                    },
                );
            }
        }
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
