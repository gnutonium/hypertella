//! Hash-only downloads reserve a normal download ID. Do not create a partial
//! file or invent a length until a peer actually offers the content.
use super::{Queue, Store};
use crate::wire::Hash;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Clone, Debug, Default)]
pub enum LookupState {
    #[default]
    Waiting,
    Searching,
    Retry {
        at: Instant,
        reason: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingDownload {
    pub id: String,
    #[serde(with = "crate::config::hash_hex")]
    pub sha256: Hash,
    pub paused: bool,
    #[serde(skip)]
    pub state: LookupState,
    #[serde(skip)]
    pub(crate) attempts: u32,
}

impl PendingDownload {
    pub fn status(&self) -> &'static str {
        if self.paused { "paused" } else { "queued" }
    }
}

const MAX_PENDING: usize = 256;

impl Store {
    pub(super) fn validate_pending(&self) -> Result<()> {
        ensure!(
            self.pending.len() <= MAX_PENDING,
            "Too many pending downloads"
        );
        for (i, item) in self.pending.iter().enumerate() {
            let number = item
                .id
                .strip_prefix('d')
                .context("invalid pending ID")?
                .parse::<u64>()?;
            ensure!(
                item.id == format!("d{number}")
                    && (1..self.next_id).contains(&number)
                    && !self.pending[..i]
                        .iter()
                        .any(|p| p.id == item.id || p.sha256 == item.sha256)
                    && !self.jobs.iter().any(|j| j.id == item.id),
                "invalid pending download"
            );
        }
        Ok(())
    }

    pub fn queue_hash(&mut self, hash: Hash) -> Result<String> {
        if let Some(p) = self.pending.iter().find(|p| p.sha256 == hash) {
            return Ok(p.id.clone());
        }
        if let Some(job) = self.jobs.iter().rev().find(|j| {
            j.sha256 == hash && !j.separate && (j.status != "complete" || j.dest_path.is_file())
        }) {
            return Ok(job.id.clone());
        }
        ensure!(
            self.pending.len() < MAX_PENDING,
            "Too many unresolved downloads"
        );
        let id = format!("d{}", self.next_id);
        self.next_id += 1;
        self.pending.push(PendingDownload {
            id: id.clone(),
            sha256: hash,
            paused: false,
            state: LookupState::Waiting,
            attempts: 0,
        });
        Ok(id)
    }

    pub fn control_pending(&mut self, id: &str, action: &str) -> Result<()> {
        let i = self
            .pending
            .iter()
            .position(|p| p.id == id)
            .context("Unknown file link")?;
        match action {
            "remove" => {
                self.pending.remove(i);
            }
            "pause" | "resume" => {
                let pending = &mut self.pending[i];
                pending.paused = action == "pause";
                pending.state = LookupState::Waiting;
                pending.attempts = 0;
            }
            _ => bail!("Unknown download action"),
        }
        Ok(())
    }
}

impl Queue {
    pub fn queue_hash(&mut self, hash: Hash) -> Result<String> {
        let before = self.store.next_id;
        let id = self.store.queue_hash(hash)?;
        if self.store.next_id != before
            && let Err(e) = self.checkpoint()
        {
            self.store.pending.pop();
            self.store.next_id = before;
            return Err(e);
        }
        Ok(id)
    }
}
