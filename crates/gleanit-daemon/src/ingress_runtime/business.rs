use super::*;

impl IngressRuntime {
    pub fn jobs(&self, after: Option<&str>, limit: usize) -> Result<Vec<BusinessItem>> {
        Ok(self.inbox()?.jobs_after(after, limit)?)
    }
    /// Durable dispatch boundary. The actor must use this stable ID at an
    /// idempotent receiver; Unknown is for lookup/reconciliation, never blind replay.
    /// No host is scheduled by this method or by the source ACK loop.
    pub fn begin_business(&self, id: &str) -> Result<()> {
        Ok(self
            .inbox()?
            .set_business_state(id, BusinessState::Pending, BusinessState::Unknown)?)
    }
    pub fn reconcile_business(&self, id: &str, terminal: BusinessState) -> Result<()> {
        if !matches!(
            terminal,
            BusinessState::Complete | BusinessState::DeadLetter
        ) {
            return Err(Error::Binding);
        }
        Ok(self
            .inbox()?
            .set_business_state(id, BusinessState::Unknown, terminal)?)
    }
    /// Existing normalization path, called under the actor's own core access.
    /// Edits keep their EventKind; the caller must not schedule them as new messages.
    pub fn normalize_business(
        &self,
        runtime: &crate::channels::ChannelRuntime,
        item: &BusinessItem,
        received_at_ms: u64,
    ) -> Result<gleanit_channels::ChannelEnvelope> {
        let event = self.inbox()?.event(&item.event_id)?;
        let channel = match self.config.identity {
            SourceIdentity::Telegram { .. } => "telegram",
            SourceIdentity::Feishu { .. } => "feishu",
            SourceIdentity::DingTalk { .. } => "dingtalk",
        };
        runtime
            .normalize(channel, &event.body, received_at_ms)
            .map_err(|_| Error::Binding)
    }
}
