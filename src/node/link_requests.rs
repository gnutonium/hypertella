//! One visible row per opened search or browse. Retry silence only.
use super::Node;
use crate::{
    Key, Offer,
    policy::{LINK_ATTEMPTS, LINK_WAIT},
    wire::MAX_HOPS,
};
use anyhow::{Result, ensure};
use std::time::Instant;
use tokio::task::JoinHandle;

pub(crate) struct Request {
    pub number: u64,
    pub attempt: u8,
    deadline: Instant,
    browse: Option<Browse>,
}

struct Browse {
    key: Key,
    task: JoinHandle<Result<Vec<Offer>>>,
}

impl Drop for Browse {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Request {
    fn new(number: u64, browse: Option<Browse>) -> Self {
        Self {
            number,
            attempt: 1,
            deadline: Instant::now() + LINK_WAIT,
            browse,
        }
    }
}

impl Node {
    pub(crate) fn search_link(&mut self, text: &str) -> Result<u64> {
        let number = self.router.search(text, MAX_HOPS - 1)?;
        self.requests.push(Request::new(number, None));
        Ok(number)
    }

    pub(crate) fn link_browses(&self) -> usize {
        self.requests.iter().filter(|r| r.browse.is_some()).count()
    }

    pub(crate) fn browse_link(&mut self, key: Key) -> Result<u64> {
        let task = tokio::spawn(self.browse_request(key)?);
        let (_, number) = self.router.create(format!("browse {}", hex::encode(key)));
        self.requests
            .push(Request::new(number, Some(Browse { key, task })));
        Ok(number)
    }

    pub(crate) fn clear_search(&mut self, number: u64) {
        self.requests.retain(|r| r.number != number);
        self.router.clear(number);
    }

    pub(super) async fn poll_requests(&mut self, now: Instant) {
        for mut request in std::mem::take(&mut self.requests) {
            let Some(index) = self
                .router
                .searches
                .iter()
                .position(|s| s.number == request.number)
            else {
                continue;
            };
            let search = &self.router.searches[index];
            if !search.hits.is_empty() || search.status != "active" || search.error.is_some() {
                continue;
            }
            if let Some(browse) = &mut request.browse
                && browse.task.is_finished()
            {
                let result = (&mut browse.task)
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|r| r);
                // The row itself reports the error, including a blocked peer.
                let _ = self.finish_listing(index, browse.key, result);
                continue;
            }
            if now >= request.deadline {
                if request.attempt == LINK_ATTEMPTS {
                    if request.browse.is_some() {
                        self.fail_link(index, "Peer did not respond after three attempts.".into());
                    } else {
                        self.router.searches[index].status = "complete";
                    }
                    continue;
                }
                if let Err(error) = self.retry_link(index, &mut request) {
                    self.fail_link(index, error.to_string());
                    continue;
                }
                request.attempt += 1;
                request.deadline = now + LINK_WAIT;
            }
            self.requests.push(request);
        }
    }

    fn retry_link(&mut self, index: usize, r: &mut Request) -> Result<()> {
        if let Some(browse) = &mut r.browse {
            browse.task.abort();
            browse.task = tokio::spawn(self.browse_request(browse.key)?);
        } else {
            ensure!(!self.router.peers.is_empty(), "No peers connected");
            self.router.retry_search(index)?;
        }
        Ok(())
    }

    fn fail_link(&mut self, index: usize, error: String) {
        let s = &mut self.router.searches[index];
        s.status = "failed";
        s.error = Some(error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Profile, downloads::LookupState, routing::Peer, wire::LOCAL_SOFTWARE};
    use std::time::Duration;

    async fn node(dir: &tempfile::TempDir) -> Result<Node> {
        let profile = Profile::configure(
            &dir.path().join("settings.json"),
            Config {
                bootstrap: Some(vec![]),
                ..Default::default()
            },
        )?;
        Node::start(profile).await
    }

    fn connect(n: &mut Node) -> tokio::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        n.router.peers.insert(
            1,
            Peer::new(
                1,
                [7; 32],
                true,
                true,
                LOCAL_SOFTWARE,
                Default::default(),
                tx,
            ),
        );
        rx
    }

    #[tokio::test]
    async fn silence_retries_in_one_row_and_results_stop_retries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut n = node(&dir).await?;
        let packets = connect(&mut n);
        let number = n.search_link("quiet")?;
        let first = n.requests[0].deadline;
        n.poll_requests(first - Duration::from_millis(1)).await;
        assert_eq!(packets.len(), 1);
        for i in 0..3 {
            n.poll_requests(first + LINK_WAIT * i).await;
        }
        assert_eq!(packets.len(), 3);
        assert!(n.requests.is_empty());
        assert_eq!(n.router.searches.len(), 1);
        assert_eq!(n.router.searches[0].number, number);
        assert_eq!(n.router.searches[0].status, "complete");
        n.clear_search(number);
        n.search_link("music")?;
        let id = n.router.searches[0].id;
        n.router.ingest(
            id,
            [7; 32],
            "p1".into(),
            1,
            vec![Offer {
                sha256: [1; 32],
                file_size: 1,
                file_name: "music".into(),
            }],
        );
        n.poll_requests(n.requests[0].deadline).await;
        assert!(n.requests.is_empty());
        assert_eq!(packets.len(), 4);
        n.stop().await
    }

    #[tokio::test]
    async fn browse_timeout_error_empty_and_close() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut n = node(&dir).await?;
        let key = [5; 32];
        for result in [Ok(vec![]), Err(anyhow::anyhow!("test failure"))] {
            let status = if result.is_ok() { "complete" } else { "failed" };
            let (_, number) = n.router.create("browse".into());
            let task = tokio::spawn(async move { result });
            n.requests
                .push(Request::new(number, Some(Browse { key, task })));
            tokio::task::yield_now().await;
            n.poll_requests(n.requests[0].deadline).await;
            assert!(n.requests.is_empty());
            assert_eq!(n.router.searches[0].status, status);
            n.clear_search(number);
        }
        let number = n.browse_link(key)?;
        n.router.prune();
        assert_eq!(n.router.searches[0].status, "active");
        for _ in 0..3 {
            n.poll_requests(n.requests[0].deadline).await;
        }
        assert!(n.requests.is_empty());
        assert_eq!(n.router.searches.len(), 1);
        assert_eq!(n.router.searches[0].status, "failed");
        n.clear_search(number);
        let number = n.browse_link(key)?;
        n.clear_search(number);
        assert!(n.requests.is_empty());
        assert!(n.router.searches.is_empty());
        n.stop().await
    }

    #[tokio::test]
    async fn hash_download_waits_without_spending_attempts_and_backs_off() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut n = node(&dir).await?;
        let job = n.queue.queue_hash([9; 32])?;
        let poll = |n: &mut Node, t| n.lookups.poll(&mut n.router, &mut n.queue, &n.profile, t);
        let now = Instant::now();
        poll(&mut n, now);
        assert!(n.router.searches.is_empty());
        let packets = connect(&mut n);
        for i in 1..=4 {
            poll(&mut n, now + LINK_WAIT * i);
        }
        assert_eq!(packets.len(), 3);
        assert!(matches!(
            n.queue.store.pending[0].state,
            LookupState::Retry { .. }
        ));
        let later = now + LINK_WAIT * 4;
        poll(&mut n, later + Duration::from_secs(1));
        assert_eq!(packets.len(), 3);
        n.queue.action(&job, "resume").await?;
        poll(&mut n, later + Duration::from_secs(2));
        assert_eq!(packets.len(), 4);
        n.queue.action(&job, "remove").await?;
        poll(&mut n, later + Duration::from_secs(3));
        assert!(n.router.searches.is_empty());
        n.stop().await
    }
}
