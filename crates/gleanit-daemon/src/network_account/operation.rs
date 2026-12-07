//! Durable cancellation fence and POST outcome, never OAuth attempt material.
//! Only a new explicit Begin/Register may clear a cancelled fence.
use super::{Result, error};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    #[default]
    Idle,
    PostInFlight,
    PostAcknowledged,
    Cancelled,
    CancelledOutcomeUnknown,
    CancelledPostAcknowledged,
}
impl Phase {
    fn cancelled(self) -> Self {
        match self {
            Self::Idle | Self::Cancelled => Self::Cancelled,
            Self::PostInFlight | Self::CancelledOutcomeUnknown => Self::CancelledOutcomeUnknown,
            Self::PostAcknowledged | Self::CancelledPostAcknowledged => {
                Self::CancelledPostAcknowledged
            }
        }
    }
    fn status(self) -> Option<&'static str> {
        match self {
            Self::Cancelled => Some("cancelled"),
            Self::CancelledOutcomeUnknown => Some("cancelled_outcome_unknown"),
            Self::CancelledPostAcknowledged => Some("cancelled_post_acknowledged"),
            _ => None,
        }
    }
}
pub(super) struct Operation {
    path: PathBuf,
    phase: Cell<Phase>,
}
impl Operation {
    pub(super) fn load(home: &Path) -> Result<Self> {
        let path = home.join("fabric/account-operation.json");
        let phase = match fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|_| error("invalid operation state"))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Phase::Idle,
            Err(_) => return Err(error("operation state unavailable")),
        };
        Ok(Self {
            path,
            phase: Cell::new(phase),
        })
    }
    pub(super) fn status(&self) -> Option<&'static str> {
        self.phase.get().status()
    }
    pub(super) fn resume(&self) -> Result<()> {
        // A new explicit intent releases the fence, not the prior POST outcome.
        // Keep that uncertainty until a verified reconciliation resolves it.
        self.set(match self.phase.get() {
            Phase::Cancelled => Phase::Idle,
            Phase::CancelledOutcomeUnknown => Phase::PostInFlight,
            Phase::CancelledPostAcknowledged => Phase::PostAcknowledged,
            phase => phase,
        })
    }
    pub(super) fn set(&self, phase: Phase) -> Result<()> {
        let bytes = serde_json::to_vec(&phase).map_err(|_| error("operation state unavailable"))?;
        crate::daemon::write_private_file_atomic(&self.path, &bytes)?;
        self.phase.set(phase);
        Ok(())
    }
    pub(super) fn cancel(&self) -> Result<()> {
        // Fail closed in memory even if the durable write fails. Such a failure
        // is returned to the caller; it is never acknowledged as durable cancel.
        let phase = self.phase.get().cancelled();
        self.phase.set(phase);
        self.set(phase)
    }
}
