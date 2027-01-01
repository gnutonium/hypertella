use super::{JobOp, Link, Result, Row, Update, Worker, size};
use anyhow::Context;
use hypertella::{
    DownloadInfo,
    config::save_json,
    downloads::{LookupState, PendingDownload, Store},
};

fn download_row(j: hypertella::DownloadInfo) -> Row {
    let (peer, name) = j.origin.unwrap_or_default();
    let pct = if j.file_size > 0 {
        100. * j.bytes_completed as f64 / j.file_size as f64
    } else if j.status == "complete" {
        100.
    } else {
        0.
    };
    vec![
        j.id,
        j.file_name,
        j.status,
        format!("{pct:.1}%"),
        size(j.bytes_completed),
        size(j.file_size),
        j.sources.to_string(),
        j.dest_path.display().to_string(),
        j.error.unwrap_or_default(),
        Link::File(j.sha256).to_string(),
        peer,
        name,
    ]
}

impl Worker {
    pub(super) fn open(&mut self, link: Link) {
        if let Link::File(hash) = link {
            if let Err(e) = self.queue_link(hash) {
                self.error(e);
            }
        } else if self.links.len() >= 32 {
            self.send(Update::Error("Too many pending links".into()));
        } else if !self.links.contains(&link) && !self.checking.iter().any(|(l, _)| l == &link) {
            self.links.push(link);
            self.waiting();
        }
    }

    fn waiting(&self) {
        self.send(Update::Waiting(
            self.checking
                .iter()
                .map(|(link, _)| link)
                .chain(self.links.iter())
                .map(|link| match link {
                    Link::Peer(key) => format!("Browse {}", hex::encode(key)),
                    Link::Latest(_, name) => format!("Checking {name}"),
                    Link::Search(q) => format!("Search for {q}"),
                    Link::File(_) => unreachable!(),
                })
                .collect(),
            !self.checking.is_empty(),
        ));
    }

    pub(super) fn start_links(&mut self, connected: bool) {
        if self.links.is_empty() {
            return;
        }
        let before = self.links.len();
        let mut browses = self.browsing.len() + self.checking.len();
        if self
            .links
            .iter()
            .any(|l| matches!(l, Link::Peer(_) | Link::Latest(..)))
        {
            match self.client.as_ref().unwrap().searches().wait() {
                Ok(qs) => {
                    browses += qs
                        .iter()
                        .filter(|q| q.queries_sent.is_none() && q.status == "active")
                        .count()
                }
                Err(e) => return self.error(e),
            }
        }
        for link in std::mem::take(&mut self.links) {
            let client = self.client.as_ref().unwrap();
            let request = match link {
                Link::Search(q) if connected => client.search_link(q),
                Link::Peer(key) if browses < 2 => {
                    browses += 1;
                    client.browse_link(key)
                }
                Link::Latest(key, ref name) if browses < 2 => {
                    browses += 1;
                    let request = client.check_latest(key, name.clone());
                    self.checking.push((link, request));
                    continue;
                }
                other => {
                    self.links.push(other);
                    continue;
                }
            };
            match request.wait() {
                Ok(id) => self.selected(Some(id)),
                Err(e) => self.error(e),
            }
        }
        if self.links.len() != before {
            self.waiting();
        }
    }

    pub(super) fn poll_checks(&mut self) {
        use hypertella::Latest;
        for i in (0..self.checking.len()).rev() {
            let Some(result) = self.checking[i].1.try_recv() else {
                continue;
            };
            drop(self.checking.swap_remove(i));
            self.waiting();
            match result {
                Ok(Latest::Queued(id)) => self.send(Update::Queued(id)),
                Ok(local @ Latest::Current(_)) => self.send(Update::Notice(local.to_string())),
                Ok(cached @ Latest::Cached { .. }) => self.send(Update::Details(
                    "Publisher unavailable".into(),
                    cached.to_string(),
                )),
                Err(e) => self.error(e),
            }
        }
    }

    fn queue_link(&self, hash: [u8; 32]) -> Result<()> {
        let id = if let Some(c) = &self.client {
            c.download_by_hash(hash).wait()?
        } else {
            let path = self.store_path.as_ref().context("Open a profile first")?;
            let mut store = Store::load(path)?;
            let id = store.queue_hash(hash)?;
            save_json(path, &store)?;
            self.show_offline(&store);
            id
        };
        self.send(Update::Queued(id));
        Ok(())
    }

    pub(super) fn show_link(&self, p: &PendingDownload) {
        let link = Link::File(p.sha256);
        let details = format!(
            "{link}\n\nThe filename and size will appear when a peer offers this file. Completed downloads go into your shared folder."
        );
        self.send(Update::Details(format!("Download {}", p.id), details));
    }

    pub(super) fn offline_job(&self, op: JobOp, id: &str) -> Result<()> {
        let path = self.store_path.as_ref().context("Open a profile first")?;
        let mut store = Store::load(path)?;
        let p = store
            .pending
            .iter()
            .find(|p| p.id == id)
            .context("Start the client to manage this transfer")?;
        let action = match op {
            JobOp::Pause => "pause",
            JobOp::Resume => "resume",
            JobOp::Remove => "remove",
            JobOp::Details => {
                self.show_link(p);
                return Ok(());
            }
        };
        store.control_pending(id, action)?;
        save_json(path, &store)?;
        self.show_offline(&store);
        Ok(())
    }

    pub(super) fn load_offline_jobs(&self) -> Result<()> {
        let path = self.store_path.as_ref().context("Open a profile first")?;
        if path.try_exists()? {
            self.show_offline(&Store::load(path)?);
        }
        Ok(())
    }

    fn show_offline(&self, store: &Store) {
        self.show_jobs(
            store.jobs.iter().map(DownloadInfo::from).collect(),
            store.pending.clone(),
            false,
        );
    }

    pub(super) fn show_jobs(
        &self,
        jobs: Vec<DownloadInfo>,
        pending: Vec<PendingDownload>,
        connected: bool,
    ) {
        let mut rows: Vec<Row> = jobs.into_iter().map(download_row).collect();
        for p in &pending {
            let (state, note) = match &p.state {
                _ if p.paused => ("Paused".into(), "Resume to look for a source."),
                _ if self.client.is_none() => (
                    "Waiting for Start".into(),
                    "The filename and size will appear when a peer offers this file.",
                ),
                _ if !connected => (
                    "Waiting for peers".into(),
                    "The search will start when a peer connects.",
                ),
                LookupState::Waiting => ("Queued".into(), "Waiting for a search slot."),
                LookupState::Searching => (
                    "Finding sources".into(),
                    "Looking for this file by its SHA-256.",
                ),
                LookupState::Retry { at, reason } => (
                    format!(
                        "Retry in {}s",
                        at.saturating_duration_since(std::time::Instant::now())
                            .as_secs()
                            + 1
                    ),
                    reason.as_str(),
                ),
            };
            let hash = hex::encode(p.sha256);
            rows.push(vec![
                p.id.clone(),
                format!("SHA-256  {}…{}", &hash[..12], &hash[56..]),
                state,
                "—".into(),
                "—".into(),
                "—".into(),
                "0".into(),
                String::new(),
                note.into(),
                Link::File(p.sha256).to_string(),
            ]);
        }
        rows.sort_by_key(|r| r[0].strip_prefix('d').and_then(|s| s.parse::<u64>().ok()));
        self.send(Update::Jobs(rows, pending));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::worker::{Action, run};
    use hypertella::{Config, Profile};
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn offline_links_show_a_queue_before_start() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("offline.json");
        let p = Profile::configure(
            &path,
            Config {
                bootstrap: Some(vec![]),
                ..Default::default()
            },
        )?;
        let (tx, commands) = mpsc::sync_channel(16);
        let (updates, rx) = mpsc::sync_channel(32);
        let thread = std::thread::spawn(move || run(path, commands, updates, None));
        let next = || rx.recv_timeout(Duration::from_secs(5));
        assert!(matches!(next()?, Update::Profile(_)));
        for _ in 0..2 {
            tx.send(Action::Open(Link::File([42; 32]))).unwrap();
            assert!(matches!(next()?, Update::Activate));
            let Update::Jobs(rows, pending) = next()? else {
                panic!("Missing offline queue");
            };
            assert_eq!(pending.len(), 1);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0][2], "Waiting for Start");
            assert_eq!(rows[0][9], Link::File([42; 32]).to_string());
            assert!(matches!(next()?, Update::Queued(id) if id=="d1"));
        }
        tx.send(Action::Job(JobOp::Pause, "d1".into())).unwrap();
        assert!(matches!(next()?, Update::Jobs(_, pending) if pending[0].paused));
        tx.send(Action::Open(Link::Search("jazz".into()))).unwrap();
        tx.send(Action::Open(Link::Peer([5; 32]))).unwrap();
        for count in 1..=2 {
            assert!(matches!(next()?, Update::Activate));
            assert!(matches!(next()?, Update::Waiting(items, _) if items.len()==count));
        }
        tx.send(Action::CancelLinks).unwrap();
        assert!(matches!(next()?, Update::Waiting(items, _) if items.is_empty()));
        drop(tx);
        drop(rx);
        thread.join().unwrap()?;
        assert!(Store::load(&p.jobs())?.pending[0].paused);
        assert!(std::fs::read_dir(p.partial)?.next().is_none());
        Ok(())
    }
}
