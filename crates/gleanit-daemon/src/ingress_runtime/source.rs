use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceConfig {
    /// Created once with inbox::new_source_id and saved by the actor configuration.
    pub source_id: String,
    pub identity: SourceIdentity,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceIdentity {
    Telegram { bot_id: u64 },
    Feishu { app_id: String },
    DingTalk { client_id: String },
}
/// Protected local input only. Never serialized, logged, derived from outbound
/// credentials, read from environment, or transported in an Inbox checkpoint.
pub struct Credentials(pub zeroize::Zeroizing<String>);
impl Credentials {
    pub fn new(secret: String) -> Self {
        Self(zeroize::Zeroizing::new(secret))
    }
}
impl SourceConfig {
    pub(super) fn local_identity(&self) -> Result<String> {
        let valid = match &self.identity {
            SourceIdentity::Telegram { bot_id } => *bot_id > 0,
            SourceIdentity::Feishu { app_id } => !app_id.is_empty() && app_id.len() <= 512,
            SourceIdentity::DingTalk { client_id } => {
                !client_id.is_empty() && client_id.len() <= 512
            }
        };
        if !valid {
            return Err(Error::Binding);
        }
        serde_json::to_string(&self.identity).map_err(|_| Error::Binding)
    }
    pub(super) fn source(&self, credential: Credentials) -> Result<connectors::Source> {
        self.local_identity()?;
        if credential.0.is_empty() {
            return Err(Error::WaitingCredentials);
        }
        Ok(match &self.identity {
            SourceIdentity::Telegram { bot_id } => {
                connectors::Source::telegram(credential.0.to_string(), *bot_id)
            }
            SourceIdentity::Feishu { app_id } => {
                connectors::Source::feishu(app_id, credential.0.to_string())
            }
            SourceIdentity::DingTalk { client_id } => {
                connectors::Source::dingtalk(client_id, credential.0.to_string())
            }
        })
    }
}
