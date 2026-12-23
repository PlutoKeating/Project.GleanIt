#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 把别的设备的密文历史合入本机脊柱。

use std::collections::BTreeMap;

use gleanit_crypto::SealedPackfile;
use gleanit_kernel::BlindKernel;
use gleanit_spine::MaterializedStore;
use gleanit_types::{DeviceId, Epoch, GleanItError, Result};

/// 校验、解密并按单写者链序批量合入远端 `SealedPackfile`，随后触发 `BlindKernel::rehydrate_from_spine()`。
pub fn ingest_packfiles_and_rehydrate<S: MaterializedStore>(
    kernel: &mut BlindKernel<S>,
    packs: &[SealedPackfile],
    local_trusted_wall_ms: u64,
) -> Result<(usize, usize)> {
    if packs.is_empty() {
        return Ok((0, 0));
    }

    let mut grouped = BTreeMap::<(DeviceId, Epoch), Vec<SealedPackfile>>::new();
    for p in packs {
        grouped
            .entry((p.aad.device_id, Epoch::new(p.aad.epoch)))
            .or_default()
            .push(p.clone());
    }

    let mut total_events = 0usize;
    for ((sender_dev, epoch), mut group_packs) in grouped {
        group_packs.sort_by_key(|p| (p.aad.first_seq, p.aad.last_seq));

        let epoch_key = kernel
            .spine()
            .epoch_ring()
            .epoch_key(epoch)
            .cloned()
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("缺少解密远端 Packfile 所需的 EpochKey[{}]", epoch.get()),
            })?;

        let sender_pk =
            if let Some(pk) = kernel.spine().epoch_ring().active_device_pubkey(sender_dev) {
                *pk
            } else if let Some(stored_pk) = kernel.spine().store().get_device_pubkey(sender_dev)? {
                stored_pk
            } else {
                return Err(GleanItError::PermissionDenied {
                    detail: format!("拒绝合入未知或未授权设备 {sender_dev} 的 Packfile"),
                });
            };

        let events = kernel.spine_mut().ingest_remote_packfiles(
            &group_packs,
            &epoch_key,
            &sender_pk,
            local_trusted_wall_ms,
        )?;
        total_events = total_events.saturating_add(events.len());
    }

    let rehydrated_runs = kernel.rehydrate_from_spine()?;
    Ok((total_events, rehydrated_runs))
}
