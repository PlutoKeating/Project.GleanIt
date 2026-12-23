use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use gleanit_crypto::{
    AccountRootKey, EpochKey, MemberOperation, PackCompartment, SealedManifestEnvelope,
    SealedPackfile, SignedMembershipChange, open_manifest_envelope, seal_manifest_envelope,
};
use gleanit_types::{AgentId, DeviceId, Epoch, GleanItError, Result};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::SpineEngine;
use crate::ledger::SpineEvent;
use crate::store::MaterializedStore;

/// 加密清单的格式版本。
const MANIFEST_VERSION: u32 = 3;

/// ZIP 导出选项：是否带上 `.gleanit-spine/` 里加密的签名历史。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZipExportOptions {
    pub include_spine_packs: bool,
}

impl Default for ZipExportOptions {
    fn default() -> Self {
        Self {
            include_spine_packs: true,
        }
    }
}

/// 密封在 `SealedManifestEnvelope` 密文内部的敏感脊柱清单负载（绝不以明文写入 `.gleanit-spine/manifest.json`）。
#[derive(Serialize, Deserialize)]
struct SpineArchiveManifestPayload {
    version: u32,
    agent_id: AgentId,
    membership_changes: Vec<SignedMembershipChange>,
    pack_files: Vec<String>,
    tail_events: Vec<(SpineEvent, PackCompartment)>,
}

fn validate_safe_rel_path(rel_path: &str) -> Result<()> {
    if rel_path.is_empty()
        || rel_path.starts_with('/')
        || rel_path.contains('\\')
        || rel_path.contains('\0')
        || rel_path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(GleanItError::IntegrityViolation {
            detail: format!("拒绝不安全的归档相对路径: {rel_path}"),
        });
    }
    Ok(())
}

fn write_zip_entry<W: Write + std::io::Seek>(
    writer: &mut ZipWriter<W>,
    rel_path: &str,
    bytes: &[u8],
) -> Result<()> {
    validate_safe_rel_path(rel_path)?;
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    writer
        .start_file(rel_path, opts)
        .map_err(|e| GleanItError::StorageError {
            detail: format!("创建 ZIP 条目 {rel_path} 失败: {e}"),
        })?;
    writer
        .write_all(bytes)
        .map_err(|e| GleanItError::StorageError {
            detail: format!("写入 ZIP 条目 {rel_path} 失败: {e}"),
        })?;
    Ok(())
}

pub fn export_zip_archive<S: MaterializedStore>(
    engine: &SpineEngine<S>,
    zip_path: &Path,
    options: ZipExportOptions,
) -> Result<()> {
    export_zip_archive_with(engine, zip_path, options, &[])
}

/// 导出时另外放进几份文件（由良知整理出的可读文档、口令封存的恢复包）。
pub fn export_zip_archive_with<S: MaterializedStore>(
    engine: &SpineEngine<S>,
    zip_path: &Path,
    options: ZipExportOptions,
    extra_files: &[(String, Vec<u8>)],
) -> Result<()> {
    for (rel_path, _) in extra_files {
        validate_safe_rel_path(rel_path)?;
    }
    if let Some(parent) = zip_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| GleanItError::StorageError {
            detail: format!("创建 ZIP 导出父目录失败: {e}"),
        })?;
    }

    // 写完整了才换上去：中途失败时，原来那份备份还在。
    let mut partial = zip_path.as_os_str().to_owned();
    partial.push(".partial");
    let partial = PathBuf::from(partial);
    let written = write_zip_archive(engine, &partial, options, extra_files).and_then(|()| {
        std::fs::rename(&partial, zip_path).map_err(|e| GleanItError::StorageError {
            detail: format!("导出写好了，但放不到 {}: {e}", zip_path.display()),
        })
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written
}

fn write_zip_archive<S: MaterializedStore>(
    engine: &SpineEngine<S>,
    zip_path: &Path,
    options: ZipExportOptions,
    extra_files: &[(String, Vec<u8>)],
) -> Result<()> {
    let file = File::create(zip_path).map_err(|e| GleanItError::StorageError {
        detail: format!("创建 ZIP 归档文件失败: {e}"),
    })?;
    let mut writer = ZipWriter::new(file);

    for (rel_path, bytes) in extra_files {
        write_zip_entry(&mut writer, rel_path, bytes)?;
    }

    if options.include_spine_packs {
        let current_epoch = engine.epoch_ring().current_epoch();
        let current_epoch_key = engine.epoch_ring().current_epoch_key().ok_or_else(|| {
            GleanItError::PermissionDenied {
                detail: String::from("导出加密归档需要当前活跃纪元密钥 EpochKey"),
            }
        })?;

        let packs = engine.store().list_packfiles()?;
        let mut pack_entry_names = Vec::with_capacity(packs.len());

        for pack in &packs {
            let entry_name = format!(".gleanit-spine/packs/{}.qzp", pack.pack_id.to_hex());
            let pack_bytes =
                serde_json::to_vec_pretty(pack).map_err(|e| GleanItError::SerializationError {
                    detail: format!("序列化 Packfile 归档条目失败: {e}"),
                })?;
            write_zip_entry(&mut writer, &entry_name, &pack_bytes)?;
            pack_entry_names.push(entry_name);
        }

        let tail_events = engine.store().list_all_unpacked_events()?;
        let payload = SpineArchiveManifestPayload {
            version: MANIFEST_VERSION,
            agent_id: engine.agent_id(),
            membership_changes: engine.epoch_ring().membership_log().to_vec(),
            pack_files: pack_entry_names,
            tail_events,
        };
        let payload_json =
            serde_json::to_vec(&payload).map_err(|e| GleanItError::SerializationError {
                detail: format!("序列化归档清单明文失败: {e}"),
            })?;
        let sealed_envelope = seal_manifest_envelope(
            engine.agent_id(),
            current_epoch,
            current_epoch_key,
            &payload_json,
        )?;
        let envelope_bytes = serde_json::to_vec_pretty(&sealed_envelope).map_err(|e| {
            GleanItError::SerializationError {
                detail: format!("序列化归档加密信封 manifest.json 失败: {e}"),
            }
        })?;
        write_zip_entry(&mut writer, ".gleanit-spine/manifest.json", &envelope_bytes)?;
    }

    writer
        .finish()
        .map_err(std::io::Error::other)
        .and_then(|file| file.sync_all())
        .map_err(|e| GleanItError::StorageError {
            detail: format!("收尾写入 ZIP 归档失败: {e}"),
        })
}

/// 读出归档里的一个文件；没有这个文件时返回 `None`。
pub fn read_archive_entry(zip_path: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let file = File::open(zip_path).map_err(|e| GleanItError::StorageError {
        detail: format!("打开 ZIP 归档失败: {e}"),
    })?;
    let mut archive = ZipArchive::new(file).map_err(|e| GleanItError::StorageError {
        detail: format!("解析 ZIP 归档结构失败: {e}"),
    })?;
    let Ok(mut entry) = archive.by_name(name) else {
        return Ok(None);
    };
    let mut buf = Vec::new();
    entry
        .read_to_end(&mut buf)
        .map_err(|e| GleanItError::StorageError {
            detail: format!("读取 ZIP 条目 {name} 失败: {e}"),
        })?;
    Ok(Some(buf))
}

pub fn import_zip_archive<S: MaterializedStore>(
    engine: &mut SpineEngine<S>,
    zip_path: &Path,
    local_trusted_wall_ms: u64,
) -> Result<usize> {
    let file = File::open(zip_path).map_err(|e| GleanItError::StorageError {
        detail: format!("打开待导入 ZIP 归档失败: {e}"),
    })?;
    let mut archive = ZipArchive::new(file).map_err(|e| GleanItError::StorageError {
        detail: format!("解析 ZIP 归档结构失败: {e}"),
    })?;

    let mut entries = BTreeMap::<String, Vec<u8>>::new();
    for idx in 0..archive.len() {
        let mut zf = archive
            .by_index(idx)
            .map_err(|e| GleanItError::StorageError {
                detail: format!("读取 ZIP 第 {idx} 项失败: {e}"),
            })?;
        if zf.is_dir() {
            continue;
        }
        let name = zf
            .name()
            .map_err(|e| GleanItError::StorageError {
                detail: format!("解码 ZIP 文件名 UTF-8 失败: {e}"),
            })?
            .into_owned();
        validate_safe_rel_path(&name)?;
        let mut buf = Vec::new();
        zf.read_to_end(&mut buf)
            .map_err(|e| GleanItError::StorageError {
                detail: format!("读取 ZIP 条目 {name} 内容失败: {e}"),
            })?;
        entries.insert(name, buf);
    }

    let manifest_raw = entries.get(".gleanit-spine/manifest.json").ok_or_else(|| {
        GleanItError::IntegrityViolation {
            detail: String::from("这份导出里没有签名历史，只能阅读，不能恢复。"),
        }
    })?;

    let envelope: SealedManifestEnvelope =
        serde_json::from_slice(manifest_raw).map_err(|e| GleanItError::IntegrityViolation {
            detail: format!("归档 .gleanit-spine/manifest.json 不是合法的加密信封: {e}"),
        })?;
    let manifest_epoch = Epoch::new(envelope.epoch);
    let manifest_key = engine
        .epoch_ring()
        .epoch_key(manifest_epoch)
        .ok_or_else(|| GleanItError::PermissionDenied {
            detail: format!("缺少解密归档 manifest 所需的 EpochKey[{manifest_epoch}]"),
        })?
        .clone();

    let plain_manifest = open_manifest_envelope(engine.agent_id(), &envelope, &manifest_key)?;
    let manifest: SpineArchiveManifestPayload =
        serde_json::from_slice(&plain_manifest).map_err(|e| GleanItError::IntegrityViolation {
            detail: format!("解密后的归档清单 JSON 结构损坏: {e}"),
        })?;

    if manifest.version != MANIFEST_VERSION || manifest.agent_id != engine.agent_id() {
        return Err(GleanItError::IntegrityViolation {
            detail: String::from("解密后的归档清单 AgentId 或版本不匹配"),
        });
    }

    // 严格凭 AccountRootKey 根签名校验所有成员设备公钥（严禁采信未签名设备公钥表！）
    let root_vk = *engine.epoch_ring().root_verifying_key();
    let mut verified_pubkeys = BTreeMap::<DeviceId, [u8; 32]>::new();
    for (&dev_id, dev_rec) in engine.epoch_ring().active_devices() {
        verified_pubkeys.insert(dev_id, dev_rec.ed25519_pubkey);
    }
    for change in &manifest.membership_changes {
        if change.agent_id != engine.agent_id() {
            return Err(GleanItError::IntegrityViolation {
                detail: String::from("归档成员变更记录的 AgentId 与当前脊柱不一致"),
            });
        }
        AccountRootKey::verify_membership_change(&root_vk, change)?;
        if change.op == MemberOperation::AddDevice {
            verified_pubkeys.insert(change.device_id, change.ed25519_pubkey);
        }
    }

    let mut decoded_packs =
        Vec::<(SealedPackfile, EpochKey, [u8; 32])>::with_capacity(manifest.pack_files.len());
    for pack_entry in &manifest.pack_files {
        validate_safe_rel_path(pack_entry)?;
        let pack_raw = entries
            .get(pack_entry)
            .ok_or_else(|| GleanItError::IntegrityViolation {
                detail: format!("归档清单引用的 Packfile 缺失: {pack_entry}"),
            })?;
        let pack: SealedPackfile =
            serde_json::from_slice(pack_raw).map_err(|e| GleanItError::IntegrityViolation {
                detail: format!("反序列化归档 Packfile {pack_entry} 失败: {e}"),
            })?;
        let ep = Epoch::new(pack.aad.epoch);
        let ep_key = engine
            .epoch_ring()
            .epoch_key(ep)
            .ok_or_else(|| GleanItError::PermissionDenied {
                detail: format!("缺少解封归档 Packfile 所需的 EpochKey[{ep}]"),
            })?
            .clone();
        let sender_pk = *verified_pubkeys.get(&pack.aad.device_id).ok_or_else(|| {
            GleanItError::IntegrityViolation {
                detail: format!(
                    "归档 Packfile 设备 {} 未通过 AccountRootKey 根签名授权核验",
                    pack.aad.device_id
                ),
            }
        })?;
        decoded_packs.push((pack, ep_key, sender_pk));
    }

    let mut tail_with_keys =
        Vec::<(SpineEvent, PackCompartment, [u8; 32])>::with_capacity(manifest.tail_events.len());
    for (ev, comp) in manifest.tail_events {
        let sender_pk = *verified_pubkeys.get(&ev.header.device_id).ok_or_else(|| {
            GleanItError::IntegrityViolation {
                detail: format!(
                    "归档尾部事件设备 {} 未通过 AccountRootKey 根签名授权核验",
                    ev.header.device_id
                ),
            }
        })?;
        tail_with_keys.push((ev, comp, sender_pk));
    }

    let pack_refs: Vec<(&SealedPackfile, &EpochKey, &[u8; 32])> =
        decoded_packs.iter().map(|(p, k, pk)| (p, k, pk)).collect();
    let imported_events =
        engine.ingest_verified_batch(&pack_refs, &tail_with_keys, local_trusted_wall_ms)?;

    Ok(imported_events.len())
}
