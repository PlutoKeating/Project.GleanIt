//! Inspect authenticated staged changes on an isolated provider, then merge only on approval.

use super::*;
use openmls::prelude::{
    LeafNode, LeafNodeIndex, ProcessMessageError, Proposal, ProtocolVersion, Sender, StagedCommit,
};
use openmls_memory_storage::MemoryStorageError;

/// Preserve OpenMLS's typed errors: MissingProposal is missing material, not proof of invalidity.
/// Local/Unsupported failures must halt processing, not advance a candidate cursor as REJECTED.
#[derive(Debug)]
pub enum CheckedCommitError {
    Local(GleanItError),
    InvalidMessage(GleanItError),
    Unsupported(&'static str),
    Authorization(GleanItError),
    Mls(ProcessMessageError<MemoryStorageError>),
}

impl From<GleanItError> for CheckedCommitError {
    fn from(error: GleanItError) -> Self {
        Self::Local(error)
    }
}

impl std::fmt::Display for CheckedCommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local(error) => write!(f, "checked MLS local state: {error}"),
            Self::InvalidMessage(error) => write!(f, "checked MLS message: {error}"),
            Self::Unsupported(reason) => write!(f, "checked MLS unsupported: {reason}"),
            Self::Authorization(error) => write!(f, "checked MLS authorization: {error}"),
            Self::Mls(error) => write!(f, "checked MLS validation: {error}"),
        }
    }
}

impl std::error::Error for CheckedCommitError {}

/// A concrete device leaf in the current tree. Identity alone is not an authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberLeaf {
    pub index: u32,
    pub identity: Vec<u8>,
    pub signature_key: Vec<u8>,
    /// Complete public LeafNode TLS encoding (including credential and encryption key).
    pub leaf_node: Vec<u8>,
}

/// An actual Add, with the exact validated KeyPackage for upstream signed binding checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedMember {
    pub identity: Vec<u8>,
    pub signature_key: Vec<u8>,
    pub key_package: Vec<u8>,
    pub key_package_ref: Vec<u8>,
}

/// A proposal update or the commit sender's implicit UpdatePath leaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatedMember {
    pub before: MemberLeaf,
    pub after: MemberLeaf,
    pub is_commit_path: bool,
}

/// Complete supported membership effects, inspected BEFORE merge. No owner policy lives here.
/// Unsupported proposal kinds/external commits fail closed rather than disappearing from this view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitChanges {
    pub room_id: String,
    pub base_epoch: u64,
    pub next_epoch: u64,
    pub commit_digest: [u8; 32],
    pub sender: MemberLeaf,
    pub adds: Vec<AddedMember>,
    pub removes: Vec<MemberLeaf>,
    pub updates: Vec<UpdatedMember>,
    pub self_removed: bool,
}

fn leaf(index: LeafNodeIndex, node: &LeafNode) -> Result<MemberLeaf> {
    Ok(MemberLeaf {
        index: index.u32(),
        identity: BasicCredential::try_from(node.credential().clone())
            .map_err(|err| mls_error("MLS leaf credential", err))?
            .identity()
            .to_vec(),
        signature_key: node.signature_key().as_slice().to_vec(),
        leaf_node: node
            .tls_serialize_detached()
            .map_err(|err| mls_error("MLS leaf encoding", err))?,
    })
}

fn member_sender(sender: &Sender) -> std::result::Result<LeafNodeIndex, CheckedCommitError> {
    match sender {
        Sender::Member(index) => Ok(*index),
        _ => Err(CheckedCommitError::Unsupported("external sender")),
    }
}

impl GroupRoomEngine {
    /// Fork through the existing provider snapshot/load contract. Never share its mutable storage.
    fn isolated_copy(&self) -> Result<Self> {
        let provider = RoomProvider::restore_from(&self.provider.snapshot_entries()?)?;
        let group = MlsGroup::load(provider.storage(), &Self::group_id(&self.room_id))
            .map_err(|err| mls_error("加载隔离 MLS 状态失败", err))?
            .ok_or_else(|| mls_error("加载隔离 MLS 状态失败", "missing group"))?;
        Ok(Self {
            room_id: self.room_id.clone(),
            identity: self.identity.clone(),
            provider,
            group,
            signer: RoomSigner {
                key: self.identity.signing_key().clone(),
            },
            publication: self.publication.clone(),
            invitations: self.invitations.clone(),
        })
    }

    fn member_leaf(&self, index: LeafNodeIndex) -> Result<MemberLeaf> {
        let node = self
            .group
            .public_group()
            .leaf(index)
            .ok_or_else(|| mls_error("MLS leaf", "unknown leaf index"))?;
        leaf(index, node)
    }

    /// Concrete leaves; callers map identity AND signature key to signed Agent/device authority.
    pub fn member_leaves(&self) -> Result<Vec<MemberLeaf>> {
        self.group
            .members()
            .map(|member| self.member_leaf(member.index))
            .collect()
    }

    fn changes(
        &self,
        staged: &StagedCommit,
        sender: LeafNodeIndex,
        bytes: &[u8],
    ) -> std::result::Result<CommitChanges, CheckedCommitError> {
        let mut changes = CommitChanges {
            room_id: self.room_id.clone(),
            base_epoch: self.mls_epoch(),
            next_epoch: staged.epoch().as_u64(),
            commit_digest: *blake3::hash(bytes).as_bytes(),
            sender: self.member_leaf(sender)?,
            adds: Vec::new(),
            removes: Vec::new(),
            updates: Vec::new(),
            self_removed: staged.self_removed(),
        };
        for queued in staged.queued_proposals() {
            match queued.proposal() {
                Proposal::Add(add) => {
                    let kp = add.key_package();
                    let node = kp.leaf_node();
                    changes.adds.push(AddedMember {
                        identity: BasicCredential::try_from(node.credential().clone())
                            .map_err(|err| mls_error("MLS Add credential", err))?
                            .identity()
                            .to_vec(),
                        signature_key: node.signature_key().as_slice().to_vec(),
                        key_package: kp
                            .tls_serialize_detached()
                            .map_err(|err| mls_error("MLS Add encoding", err))?,
                        key_package_ref: kp
                            .hash_ref(self.provider.crypto())
                            .map_err(|err| mls_error("MLS KeyPackage ref", err))?
                            .as_slice()
                            .to_vec(),
                    });
                }
                Proposal::Remove(remove) => {
                    changes.removes.push(self.member_leaf(remove.removed())?)
                }
                Proposal::SelfRemove => changes
                    .removes
                    .push(self.member_leaf(member_sender(queued.sender())?)?),
                Proposal::Update(update) => {
                    let index = member_sender(queued.sender())?;
                    changes.updates.push(UpdatedMember {
                        before: self.member_leaf(index)?,
                        after: leaf(index, update.leaf_node())?,
                        is_commit_path: false,
                    });
                }
                _ => return Err(CheckedCommitError::Unsupported("proposal kind")),
            }
        }
        if let Some(node) = staged.update_path_leaf_node() {
            changes.updates.push(UpdatedMember {
                before: self.member_leaf(sender)?,
                after: leaf(sender, node)?,
                is_commit_path: true,
            });
        }
        Ok(changes)
    }

    /// Authenticates and stages a remote Commit on an isolated provider. The callback must verify
    /// every actual effect against upstream signed authorization and the ordered candidate.
    /// Any parse/MLS/check/merge failure leaves this engine, ratchets and own pending untouched.
    /// On success an own competing pending is discarded; persist before acknowledging/delivering.
    pub fn process_commit_checked<F>(
        &mut self,
        bytes: &[u8],
        approve: F,
    ) -> std::result::Result<CommitChanges, CheckedCommitError>
    where
        F: FnOnce(&CommitChanges) -> Result<()>,
    {
        // MlsMessageIn collapses unknown versions into a generic TLS decoding error.
        // Decode only the envelope version first; never interpret an unsupported body.
        let (version, _) = ProtocolVersion::tls_deserialize_bytes(bytes)
            .map_err(|err| CheckedCommitError::InvalidMessage(mls_error("解析 MLS 版本", err)))?;
        if version != ProtocolVersion::Mls10 {
            return Err(CheckedCommitError::Unsupported("protocol version"));
        }
        let mut working = self.isolated_copy()?;
        if working.has_pending_commit() {
            working.discard_pending_commit()?;
        }
        let message = MlsMessageIn::tls_deserialize_exact_bytes(bytes)
            .map_err(|err| CheckedCommitError::InvalidMessage(mls_error("解析受检 Commit", err)))?
            .try_into_protocol_message()
            .map_err(|err| CheckedCommitError::InvalidMessage(mls_error("受检协议消息", err)))?;
        let processed = working
            .group
            .process_message(&working.provider, message)
            .map_err(CheckedCommitError::Mls)?;
        let sender = member_sender(processed.sender())?;
        let ProcessedMessageContent::StagedCommitMessage(staged) = processed.into_content() else {
            return Err(CheckedCommitError::InvalidMessage(mls_error(
                "受检 Commit",
                "not a Commit",
            )));
        };
        let changes = working.changes(&staged, sender, bytes)?;
        approve(&changes).map_err(CheckedCommitError::Authorization)?;
        working
            .group
            .merge_staged_commit(&working.provider, *staged)
            .map_err(|err| mls_error("合并受检 Commit", err))?;
        // The previous publication is not a receipt for this remote winner.
        working.publication = None;
        working.cancel_departed_invitations();
        *self = working;
        Ok(changes)
    }

    /// Checks the exact locally prepared staged Commit before merging it. The original publication
    /// digest is included; caller must check it against the winning candidate, not just its epoch.
    /// No pending Commit is an error (candidate replay belongs to the upper durable receipt layer).
    pub fn commit_pending_checked<F>(
        &mut self,
        approve: F,
    ) -> std::result::Result<CommitChanges, CheckedCommitError>
    where
        F: FnOnce(&CommitChanges) -> Result<()>,
    {
        let mut working = self.isolated_copy()?;
        let staged = working
            .group
            .pending_commit()
            .ok_or_else(|| mls_error("受检本地 Commit", "no pending commit"))?;
        let publication = working
            .publication
            .as_ref()
            .ok_or_else(|| mls_error("受检本地 Commit", "missing original publication"))?;
        let changes =
            working.changes(staged, working.group.own_leaf_index(), publication.bytes())?;
        approve(&changes).map_err(CheckedCommitError::Authorization)?;
        working.commit_pending()?;
        *self = working;
        Ok(changes)
    }

    pub(super) fn validate_removal_indices(&self, indices: &[LeafNodeIndex]) -> Result<()> {
        if indices.is_empty() || indices.contains(&self.group.own_leaf_index()) {
            return Err(GleanItError::PermissionDenied {
                detail: "移除需其他 leaf 提交；最后 leaf 由上层关闭房间，不生成虚假 Commit".into(),
            });
        }
        for index in indices {
            self.member_leaf(*index)?;
        }
        Ok(())
    }

    /// Prepare removal of exactly these device leaves. Use remove_member for all leaves sharing
    /// an Agent identity. Self-removal/last-leaf closure cannot be committed by that same leaf.
    pub fn remove_leaves(&mut self, indices: &[u32]) -> Result<RemovalHandoff> {
        let mut indices = indices.to_vec();
        indices.sort_unstable();
        indices.dedup();
        if let Some(CommitPublication {
            action:
                CommitAction::RemoveLeaves {
                    indices: saved,
                    handoff,
                },
            ..
        }) = &self.publication
            && saved == &indices
            && self.publication_is_current()
        {
            return Ok(handoff.clone());
        }
        let leaves: Vec<_> = indices.iter().copied().map(LeafNodeIndex::new).collect();
        self.validate_removal_indices(&leaves)?;
        let mut working = self.isolated_copy()?;
        let (commit, _, _) = working
            .group
            .remove_members(&working.provider, &working.signer, &leaves)
            .map_err(|err| mls_error("移除设备 leaf", err))?;
        let handoff = RemovalHandoff {
            commit: serialize_message(&commit)?,
            epoch: working.mls_epoch().saturating_add(1),
        };
        working.publication = Some(CommitPublication {
            base_epoch: working.mls_epoch(),
            parent_seq: None,
            hub_required: false,
            action: CommitAction::RemoveLeaves {
                indices,
                handoff: handoff.clone(),
            },
        });
        *self = working;
        Ok(handoff)
    }
}
