//! A publisher's authenticated listing supplies the current hash on every check.
//! A cached hash can identify a local copy but never authorizes another download.
use crate::{
    Hit, Key, Offer,
    catalog::{Catalog, checked_file, digest},
    config::hash_hex,
    node::Node,
    transfer,
    wire::Hash,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf, sync::Arc};

#[derive(Debug)]
pub enum Latest {
    Queued(String),
    Current(PathBuf),
    Cached { path: PathBuf, reason: String },
}

impl fmt::Display for Latest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Queued(id) => write!(f, "Download {id}"),
            Self::Current(path) => write!(f, "Up to date · {}", path.display()),
            Self::Cached { path, reason } => write!(
                f,
                "Could not check for updates ({reason}). Last local copy · {}",
                path.display()
            ),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Edition {
    #[serde(with = "hash_hex")]
    pub peer: Key,
    pub name: String,
    #[serde(with = "hash_hex")]
    pub hash: Hash,
}

pub(crate) enum Resolution {
    Live {
        offer: Offer,
        local: Option<PathBuf>,
    },
    Offline {
        path: PathBuf,
        reason: String,
    },
}

// The index can lag a newly completed transfer. Verify that file off the network thread
// before relying on its download record, including after a user edits it in place.
struct Local {
    catalog: Arc<Catalog>,
    completed: Vec<(Hash, PathBuf)>,
}

impl Local {
    fn find(&self, hash: &Hash) -> Option<PathBuf> {
        self.catalog.local_path(hash).or_else(|| {
            self.completed.iter().find_map(|(h, path)| {
                if h != hash || digest(checked_file(path, false).ok()?).ok()? != *hash {
                    return None;
                }
                Some(path.clone())
            })
        })
    }
}

impl Node {
    pub(crate) fn resolve_latest(
        &self,
        peer: Key,
        name: &str,
    ) -> Result<impl Future<Output = Result<Resolution>> + Send + use<>> {
        transfer::validate_name(name)?;
        ensure!(!self.router.blocked.contains(&peer), "blocked key");
        let local = Local {
            catalog: self.router.catalog.clone(),
            completed: self
                .queue
                .store
                .jobs
                .iter()
                .rev()
                .filter(|j| j.status == "complete" && j.dest_path.starts_with(&self.profile.shared))
                .map(|j| (j.sha256, j.dest_path.clone()))
                .collect(),
        };
        let previous: Vec<_> = self
            .queue
            .store
            .checked
            .iter()
            .rev()
            .filter(|e| e.peer == peer && e.name == name)
            .map(|e| e.hash)
            .collect();
        let own = peer == self.router.local;
        let fetch = self.latest_request(peer);
        let name = name.to_owned();
        Ok(async move {
            let listing = if own {
                Ok(vec![local.catalog.published(&name)?.clone()])
            } else {
                fetch.await
            };
            tokio::task::spawn_blocking(move || match listing {
                Ok(offers) => {
                    let offer = transfer::named_offer(&offers, &name)?.clone();
                    let path = local.find(&offer.sha256);
                    ensure!(
                        !own || path.is_some(),
                        "Shared file changed. Rescan and try again."
                    );
                    Ok(Resolution::Live { offer, local: path })
                }
                Err(e) => {
                    let Some(path) = previous.iter().find_map(|hash| local.find(hash)) else {
                        return Err(e.context(format!("Could not check {name}")));
                    };
                    Ok(Resolution::Offline {
                        path,
                        reason: format!("{e:#}"),
                    })
                }
            })
            .await?
        })
    }

    pub(crate) fn finish_latest(&mut self, peer: Key, result: Resolution) -> Result<Latest> {
        ensure!(!self.router.blocked.contains(&peer), "blocked key");
        let (offer, local) = match result {
            Resolution::Live { offer, local } => (offer, local),
            Resolution::Offline { path, reason } => return Ok(Latest::Cached { path, reason }),
        };
        let edition = Edition {
            peer,
            name: offer.file_name.clone(),
            hash: offer.sha256,
        };
        let outcome =
            if let Some(path) = local.or_else(|| self.router.catalog.local_path(&offer.sha256)) {
                Latest::Current(path)
            } else {
                let key = hex::encode(peer);
                let hit = Hit {
                    offer,
                    public_key: key.clone(),
                    via_peer_key: key,
                    query_hops: 1,
                    query_id_hex: String::new(),
                    result_no: 0,
                };
                Latest::Queued(self.queue.enqueue(&self.profile, hit, None)?)
            };
        let checked = &mut self.queue.store.checked;
        if checked.last() != Some(&edition) {
            checked.retain(|old| old != &edition);
            checked.push(edition);
            if checked.len() > 128 {
                checked.remove(0);
            }
            self.queue.checkpoint()?;
        }
        Ok(outcome)
    }
}
