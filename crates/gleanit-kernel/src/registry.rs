#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo)]

//! 盲内核接口注册表、汇点分级与工作区内容寻址树摘要。

use std::collections::BTreeMap;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use gleanit_types::{ArtifactId, GleanItError, Result};
use serde::{Deserialize, Serialize};

const BLOB_HASH_DOMAIN: &str = "quetzalcoatl/v2/kernel-artifact-blob-v1";
const SYMLINK_HASH_DOMAIN: &str = "quetzalcoatl/v2/kernel-artifact-symlink-v1";
const WORKSPACE_TREE_DOMAIN: &str = "quetzalcoatl/v2/kernel-workspace-tree-v1";
/// 由内核能力注册表决定的确定性能力汇点（Sink）分类，绝不采信模型自述标签。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SinkClass {
    LocalRead,
    RoutineResponse,
    CodeRepositoryMutation,
}

impl SinkClass {
    /// 判断该汇点在 `Commit Run` 结项前是否必须通过断网只读洁净室校验器。
    #[must_use]
    pub const fn requires_clean_room_verifier(self) -> bool {
        matches!(self, Self::CodeRepositoryMutation)
    }
}

/// 能力执行表面分类（用于架构级剥夺 `Router` 的终端与改文件能力）。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionSurface {
    PureMetadata,
    ThreadVoice,
    SandboxShell,
    SandboxFileWrite,
}

/// 盲内核能力描述符（不含任何具体模型供应商或外部业务 SDK 语义）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityDescriptor {
    pub capability_id: String,
    pub interface_id: String,
    pub sink_class: SinkClass,
    pub surface: ExecutionSurface,
    pub idempotent: bool,
}

/// 跨任务/跨编队只读交接产物引用。
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ArtifactRef {
    WorkspaceTree(ArtifactId),
    GitTree(String),
    Blob(ArtifactId),
}

/// 工作区清单条目类型。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ArtifactEntryKind {
    Directory,
    RegularFile { executable: bool },
    Symlink,
}

/// 工作区内容寻址清单单条记录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactEntry {
    pub rel_path: String,
    pub kind: ArtifactEntryKind,
    pub size_bytes: u64,
    pub content_blake3: ArtifactId,
}

/// 规范化工作区树内容寻址清单。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactManifest {
    pub tree_blake3: ArtifactId,
    pub entries: Vec<ArtifactEntry>,
}

fn is_executable_metadata(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

fn walk_workspace_dir(
    current_dir: &Path,
    rel_prefix: &str,
    entries_out: &mut Vec<ArtifactEntry>,
) -> Result<()> {
    let read_dir = fs::read_dir(current_dir).map_err(|e| GleanItError::StorageError {
        detail: format!("遍历工作区目录失败 ({}): {e}", current_dir.display()),
    })?;

    let mut dir_children = Vec::<(String, PathBuf, fs::FileType)>::new();
    for item_res in read_dir {
        let item = item_res.map_err(|e| GleanItError::StorageError {
            detail: format!("读取目录项失败 ({}): {e}", current_dir.display()),
        })?;
        let name_os = item.file_name();
        let name = name_os
            .to_str()
            .ok_or_else(|| GleanItError::SerializationError {
                detail: format!("工作区包含非 UTF-8 文件名 ({})", item.path().display()),
            })?
            .to_owned();

        // 排除版本控制内部元数据目录/工作树指针文件 `.git`
        if name == ".git" {
            continue;
        }

        let ftype = item.file_type().map_err(|e| GleanItError::StorageError {
            detail: format!("读取目录项文件类型失败 ({}): {e}", item.path().display()),
        })?;
        dir_children.push((name, item.path(), ftype));
    }

    dir_children.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, full_path, ftype) in dir_children {
        let rel_path = if rel_prefix.is_empty() {
            name
        } else {
            format!("{rel_prefix}/{name}")
        };

        if ftype.is_symlink() {
            let link_target =
                fs::read_link(&full_path).map_err(|e| GleanItError::StorageError {
                    detail: format!("读取符号链接字面路径失败 ({}): {e}", full_path.display()),
                })?;
            let target_str =
                link_target
                    .to_str()
                    .ok_or_else(|| GleanItError::SerializationError {
                        detail: format!("符号链接目标包含非 UTF-8 字节 ({})", full_path.display()),
                    })?;
            let mut hasher = blake3::Hasher::new_derive_key(SYMLINK_HASH_DOMAIN);
            hasher.update(target_str.as_bytes());
            let digest = ArtifactId::from_bytes(*hasher.finalize().as_bytes());
            entries_out.push(ArtifactEntry {
                rel_path,
                kind: ArtifactEntryKind::Symlink,
                size_bytes: target_str.len() as u64,
                content_blake3: digest,
            });
        } else if ftype.is_dir() {
            entries_out.push(ArtifactEntry {
                rel_path: rel_path.clone(),
                kind: ArtifactEntryKind::Directory,
                size_bytes: 0,
                content_blake3: ArtifactId::ZERO,
            });
            walk_workspace_dir(&full_path, &rel_path, entries_out)?;
        } else if ftype.is_file() {
            let meta =
                fs::symlink_metadata(&full_path).map_err(|e| GleanItError::StorageError {
                    detail: format!("读取工作区文件元数据失败 ({}): {e}", full_path.display()),
                })?;
            let bytes = fs::read(&full_path).map_err(|e| GleanItError::StorageError {
                detail: format!("读取工作区文件内容失败 ({}): {e}", full_path.display()),
            })?;
            let mut hasher = blake3::Hasher::new_derive_key(BLOB_HASH_DOMAIN);
            hasher.update(&bytes);
            let digest = ArtifactId::from_bytes(*hasher.finalize().as_bytes());
            entries_out.push(ArtifactEntry {
                rel_path,
                kind: ArtifactEntryKind::RegularFile {
                    executable: is_executable_metadata(&meta),
                },
                size_bytes: bytes.len() as u64,
                content_blake3: digest,
            });
        }
    }

    Ok(())
}

/// 计算工作区规范化内容寻址清单（排除 `.git` 且绝不解引用跟随符号链接）。
pub fn compute_workspace_tree_manifest(workspace_dir: &Path) -> Result<ArtifactManifest> {
    let root_meta =
        fs::symlink_metadata(workspace_dir).map_err(|e| GleanItError::SandboxViolation {
            detail: format!(
                "工作区目录不存在或不可访问 ({}): {e}",
                workspace_dir.display()
            ),
        })?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(GleanItError::SandboxViolation {
            detail: format!(
                "工作区根路径必须为真实目录且严禁为符号链接: {}",
                workspace_dir.display()
            ),
        });
    }

    let mut entries = Vec::<ArtifactEntry>::new();
    walk_workspace_dir(workspace_dir, "", &mut entries)?;
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

    let mut tree_hasher = blake3::Hasher::new_derive_key(WORKSPACE_TREE_DOMAIN);
    tree_hasher.update(&(entries.len() as u64).to_be_bytes());
    for entry in &entries {
        let path_bytes = entry.rel_path.as_bytes();
        tree_hasher.update(&(path_bytes.len() as u64).to_be_bytes());
        tree_hasher.update(path_bytes);
        let kind_tag: u8 = match entry.kind {
            ArtifactEntryKind::Directory => 0,
            ArtifactEntryKind::RegularFile { executable: false } => 1,
            ArtifactEntryKind::RegularFile { executable: true } => 2,
            ArtifactEntryKind::Symlink => 3,
        };
        tree_hasher.update(&[kind_tag]);
        tree_hasher.update(&entry.size_bytes.to_be_bytes());
        tree_hasher.update(entry.content_blake3.as_bytes());
    }
    let tree_blake3 = ArtifactId::from_bytes(*tree_hasher.finalize().as_bytes());

    Ok(ArtifactManifest {
        tree_blake3,
        entries,
    })
}

/// 计算工作区规范化 `BLAKE3` 树摘要。
pub fn compute_workspace_tree_blake3(workspace_dir: &Path) -> Result<ArtifactId> {
    compute_workspace_tree_manifest(workspace_dir).map(|m| m.tree_blake3)
}

/// 盲内核接口与能力注册表。
#[derive(Clone, Debug, Default)]
pub struct InterfaceRegistry {
    capabilities: BTreeMap<String, CapabilityDescriptor>,
}

impl InterfaceRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_host_capability(&mut self, descriptor: CapabilityDescriptor) -> Result<()> {
        if descriptor.capability_id.trim().is_empty() {
            return Err(GleanItError::invalid_id(
                "capability_id",
                "能力标识符不能为空",
            ));
        }
        if descriptor.interface_id.trim().is_empty() {
            return Err(GleanItError::invalid_id(
                "interface_id",
                "接口组标识符不能为空",
            ));
        }
        self.capabilities
            .insert(descriptor.capability_id.clone(), descriptor);
        Ok(())
    }

    #[must_use]
    pub fn get_capability(&self, capability_id: &str) -> Option<&CapabilityDescriptor> {
        self.capabilities.get(capability_id)
    }

    #[must_use]
    pub fn list_capabilities(&self) -> Vec<&CapabilityDescriptor> {
        self.capabilities.values().collect()
    }
}
