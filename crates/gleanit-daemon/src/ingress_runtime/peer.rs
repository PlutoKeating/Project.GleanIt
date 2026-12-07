use super::*;
use gleanit_crypto::{MemberOperation, roster::verify_prefix};
use gleanit_fabric::{
    EndpointAddr, FabricNode,
    ingress_peer::{self, *},
    registry_witness::RegistrySnapshot,
};
use std::collections::BTreeMap;

/// One router for all configured sources on the actor's existing node. Each entry
/// is the runtime's same private, single-open Inbox handle, not a replica writer.
pub struct IngressRouter {
    scope: IngressScope,
    sources: BTreeMap<String, Arc<IngressRuntime>>,
}
impl IngressRouter {
    pub fn new(scope: IngressScope) -> Self {
        Self {
            scope,
            sources: BTreeMap::new(),
        }
    }
    pub fn add(&mut self, runtime: Arc<IngressRuntime>) -> Result<()> {
        if runtime.scope != self.scope || self.sources.contains_key(&runtime.config.source_id) {
            return Err(Error::Binding);
        }
        self.sources
            .insert(runtime.config.source_id.clone(), runtime);
        Ok(())
    }
    /// Node must be the one built with this verified account's RegistryWitness.
    pub fn install(self: Arc<Self>, node: &FabricNode) -> Result<()> {
        node.install_ingress_handler(self.scope.clone(), self)
            .map_err(Error::Peer)
    }
    fn source(
        &self,
        context: &IngressContext,
        request: &IngressRequest,
    ) -> IngressResult<&IngressRuntime> {
        if context.scope() != &self.scope || request.scope != self.scope {
            return Err(IngressError::Unauthorized);
        }
        let source = self
            .sources
            .get(&request.source_id)
            .ok_or(IngressError::SnapshotUnavailable)?;
        if source.scope != self.scope
            || source.binding.authority != hex_encode(&self.scope.authority)
            || source.binding.owner != hex_encode(&self.scope.owner)
            || source.binding.agent_id != self.scope.agent_id.to_string()
            || source.binding.source_id != request.source_id
            || source.device != context.local_device()
        {
            return Err(IngressError::Unauthorized);
        }
        Ok(source)
    }
}
fn reference(r: &ingress_peer::CheckpointRef) -> super::CheckpointRef {
    super::CheckpointRef {
        run_id: r.run_id,
        seq: r.seq,
        commitment: r.commitment.clone(),
    }
}
impl IngressHandler for IngressRouter {
    fn read(
        &self,
        context: &IngressContext,
        request: &IngressRequest,
    ) -> IngressResult<IngressReply> {
        let source = self.source(context, request)?;
        let inbox = source
            .inbox()
            .map_err(|_| IngressError::SnapshotUnavailable)?;
        let r = reference(&request.checkpoint);
        match &request.part {
            IngressPart::Manifest => Ok(IngressReply {
                bytes: inbox
                    .export_checkpoint_manifest(&r)
                    .map_err(|_| IngressError::SnapshotUnavailable)?,
                last_key: None,
                done: true,
            }),
            IngressPart::Page { after, limit } => {
                let page = inbox
                    .export_checkpoint_page(&r, after.as_deref(), usize::from(*limit))
                    .map_err(|_| IngressError::SnapshotUnavailable)?;
                Ok(IngressReply {
                    bytes: page.bytes,
                    last_key: page.last_key,
                    done: page.done,
                })
            }
        }
    }
    fn revalidate(&self, context: &IngressContext, request: &IngressRequest) -> IngressResult<()> {
        self.source(context, request)?
            .inbox()
            .map_err(|_| IngressError::SnapshotUnavailable)?
            .export_checkpoint_manifest(&reference(&request.checkpoint))
            .map_err(|_| IngressError::SnapshotUnavailable)?;
        Ok(())
    }
}
impl IngressRuntime {
    /// Install the authenticated state's sealed floor, never a ref learned from
    /// the serving peer. The supplied history is the actor's root-pinned replay.
    /// Recovery alone does not start a Session or acquire a lease.
    pub async fn recover_floor(
        &self,
        access: &AccountAccess,
        client: &MetadataClient,
        snapshot: &RegistrySnapshot,
        node: &FabricNode,
        peer: EndpointAddr,
    ) -> Result<()> {
        let _active = self.enter()?;
        self.access(access)?;
        let state = client
            .ingress_state(&borrowed(access), &self.metadata_scope())
            .await?;
        let expected = state.floor.ok_or(Error::WaitingMaterial)?;
        // Authenticate historical signers from the caller's independently pinned
        // root and retained checkpoint, not from manifest author claims.
        let verified = verify_prefix(
            &self.scope.owner,
            self.scope.agent_id,
            &self.scope.root_verifying_key,
            &snapshot.verified.checkpoint,
            &snapshot.entries,
        )
        .map_err(|_| Error::Binding)?;
        if !verified
            .active
            .get(&self.device)
            .is_some_and(|k| k.ed25519_pubkey == self.key)
        {
            return Err(Error::Binding);
        }
        let signers: TrustedSigners = snapshot
            .entries
            .iter()
            .filter(|e| e.change.op == MemberOperation::AddDevice)
            .map(|e| (e.change.device_id.to_string(), e.change.ed25519_pubkey))
            .collect();
        let mut channel = node.open_ingress(peer).await?;
        let mut request = IngressRequest {
            scope: self.scope.clone(),
            source_id: self.config.source_id.clone(),
            checkpoint: expected.clone(),
            part: IngressPart::Manifest,
        };
        let manifest = channel.request(request.clone()).await?;
        self.inbox()?
            .begin_checkpoint_install(&manifest.bytes, &reference(&expected), &signers)?;
        let mut after = None;
        loop {
            request.part = IngressPart::Page {
                after,
                limit: MAX_PAGE_ITEMS,
            };
            let page = channel.request(request.clone()).await?;
            self.inbox()?.install_checkpoint_page(&page.bytes)?;
            if page.done {
                break;
            }
            after = page.last_key;
        }
        self.inbox()?.finish_checkpoint_install()?;
        Ok(())
    }
}
