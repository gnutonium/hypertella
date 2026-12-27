use crate::{downloads::Job, transport::Key};
use std::fmt;

/// Notifications are hints. Read current state from the client after a gap.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    PeerConnected {
        id: u64,
        key: Key,
    },
    PeerDropped {
        id: u64,
        reason: Option<String>,
    },
    ConnectFailed {
        key: Key,
        reason: String,
    },
    RoleChanged {
        ultra: bool,
    },
    DiscoveryError(String),
    ScanComplete {
        files: usize,
    },
    ScanError(String),
    QueryReceived {
        peer: u64,
        text: String,
    },
    Results {
        search: u64,
        source: Key,
        added: usize,
    },
    Download {
        id: String,
        status: String,
        error: Option<String>,
    },
    Lagged(u64),
}
impl Event {
    /// Event name used by the CLI monitor and the `monitorIgnoreEvents` setting.
    pub fn name(&self) -> &'static str {
        match self {
            Self::PeerConnected { .. } => "PEER_CONNECTED",
            Self::PeerDropped { .. } => "PEER_DROPPED",
            Self::ConnectFailed { .. } => "CONNECT_FAILED",
            Self::RoleChanged { .. } => "ROLE",
            Self::DiscoveryError(_) => "DISCOVERY_ERROR",
            Self::ScanComplete { .. } => "SCAN_COMPLETE",
            Self::ScanError(_) => "SCAN_ERROR",
            Self::QueryReceived { .. } => "QUERY_RECEIVED",
            Self::Results { .. } => "QUERY_RESULT",
            Self::Download { .. } => "DOWNLOAD",
            Self::Lagged(_) => "LAGGED",
        }
    }

    pub(crate) fn download(job: &Job) -> Self {
        Self::Download {
            id: job.id.clone(),
            status: job.status.clone(),
            error: job.error.clone(),
        }
    }
}
impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ", self.name())?;
        match self {
            Self::PeerConnected { id, key } => {
                write!(f, "p{id} {}", hex::encode(key))
            }
            Self::PeerDropped { id, reason } => {
                write!(f, "p{id}")?;
                if let Some(reason) = reason {
                    write!(f, " {reason}")?
                }
                Ok(())
            }
            Self::ConnectFailed { key, reason } => {
                write!(f, "{} {reason}", hex::encode(key))
            }
            Self::RoleChanged { ultra } => {
                write!(f, "{}", if *ultra { "ultrapeer" } else { "leaf" })
            }
            Self::DiscoveryError(e) => write!(f, "{e}"),
            Self::ScanComplete { files } => write!(f, "{files}"),
            Self::ScanError(e) => write!(f, "{e}"),
            Self::QueryReceived { peer, text } => write!(f, "p{peer} {text:?}"),
            Self::Results { source, added, .. } => {
                write!(f, "{added} from {}", hex::encode(source))
            }
            Self::Download { id, status, error } => {
                write!(f, "{id} {status}")?;
                if let Some(e) = error {
                    write!(f, " {e}")?
                }
                Ok(())
            }
            Self::Lagged(n) => write!(f, "{n}"),
        }
    }
}
