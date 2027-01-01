//! The worker owns the node. Applications submit commands and poll replies independently.
use crate::{
    Event, Hit, Job, Key, Latest, Profile, catalog::Catalog, node::Node, routing::Stats,
    wire::MAX_HOPS,
};
use anyhow::{Context, Result, anyhow};
use std::{
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context as TaskContext, Poll},
    thread,
};
use tokio::sync::{broadcast, mpsc, oneshot};

#[derive(Clone, Debug)]
pub struct Status {
    pub public_key: Key,
    pub ultra: bool,
    pub ultrapeers: usize,
    pub leaves: usize,
    pub shares: usize,
    pub downloads: usize,
    pub active_uploads: usize,
    pub uploads_started: u64,
    pub scan_progress: Option<String>,
    pub route_occupancy: usize,
    pub stats: Stats,
}
#[derive(Clone, Debug)]
pub struct PeerInfo {
    pub id: u64,
    pub key: Key,
    pub ultra: bool,
    pub outbound: bool,
    pub software: crate::Software,
}
#[derive(Clone, Debug)]
pub struct SearchInfo {
    pub link_attempt: Option<u8>,
    pub number: u64,
    pub text: String,
    pub status: &'static str,
    pub queries_sent: Option<usize>,
    pub error: Option<String>,
    /// Number of distinct (SHA-256, size) pairs.
    pub results: usize,
    /// Individual offers, including alternate names and peers.
    pub offers: usize,
}

/// Download list row. Fetch the full source history with [Client::job].
#[derive(Clone, Debug)]
pub struct DownloadInfo {
    pub id: String,
    pub sha256: crate::wire::Hash,
    pub file_name: String,
    pub status: String,
    pub bytes_completed: u64,
    pub file_size: u64,
    pub sources: usize,
    /// Original peer and offered filename, independent of local renaming.
    pub origin: Option<(String, String)>,
    pub dest_path: PathBuf,
    pub error: Option<String>,
}

impl From<&Job> for DownloadInfo {
    fn from(j: &Job) -> Self {
        Self {
            id: j.id.clone(),
            sha256: j.sha256,
            file_name: j.file_name.clone(),
            status: j.status.clone(),
            bytes_completed: j.bytes_completed,
            file_size: j.file_size,
            sources: j.sources.len(),
            origin: j
                .sources
                .first()
                .map(|s| (s.hit.public_key.clone(), s.hit.offer.file_name.clone())),
            dest_path: j.dest_path.clone(),
            error: j.error.clone(),
        }
    }
}

/// A submitted operation. Poll once per frame with [Self::try_recv], use
/// `.await` in async code, or [Self::wait] on a blocking application thread.
/// Dropping a pending update check cancels it before dispatching a download.
/// Other submitted operations continue when the reply is dropped.
#[must_use = "observe the response to handle failures"]
pub struct Request<T>(oneshot::Receiver<Result<T>>);
impl<T> Request<T> {
    /// Returns None while pending. After receiving a result, discard this request.
    pub fn try_recv(&mut self) -> Option<Result<T>> {
        match self.0.try_recv() {
            Ok(value) => Some(value),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => Some(Err(anyhow!("client stopped"))),
        }
    }
    /// Blocks until completion.
    ///
    /// # Panics
    /// Panics inside a Tokio runtime. Use `.await` there instead.
    pub fn wait(self) -> Result<T> {
        self.0.blocking_recv().context("client stopped")?
    }
}
impl<T> Future for Request<T> {
    type Output = Result<T>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0)
            .poll(cx)
            .map(|value| value.context("client stopped")?)
    }
}

type Reply<T> = oneshot::Sender<Result<T>>;
enum BrowseMode {
    Listing,
    Link,
}
enum Command {
    Call(Box<dyn FnOnce(&mut Node) + Send>),
    Browse(Key, BrowseMode, Reply<u64>),
    Latest(Key, String, Reply<Latest>),
    Block(Key, bool, Reply<()>),
    Action(String, &'static str, Reply<()>),
}

/// A running node. No terminal, signal handlers or caller-provided runtime are required.
/// Call [Self::shutdown] before reusing the profile. Dropping the client requests
/// shutdown without waiting for the background thread.
pub struct Client {
    key: Key,
    commands: mpsc::Sender<Command>,
    events: broadcast::Receiver<Event>,
    worker: thread::JoinHandle<Result<()>>,
}

impl Client {
    /// Open or create a profile and start sharing its downloads directory.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::start(Profile::load(path.as_ref())?)
    }
    /// Start a previously configured profile. This waits for local setup, not discovery.
    pub fn start(profile: Profile) -> Result<Self> {
        let (commands, rx) = mpsc::channel(32);
        let (tx, events) = broadcast::channel(128);
        let (ready, started) = std::sync::mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("hypertella".into())
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(async move {
                        let mut node = Node::start(profile).await?;
                        let _ = ready.send(node.router.local);
                        let result = drive(&mut node, rx, tx).await;
                        let stopped = node.stop().await;
                        result.and(stopped)
                    })
            })?;
        let Ok(key) = started.recv() else {
            join(worker)?;
            anyhow::bail!("client stopped during startup")
        };
        Ok(Self {
            key,
            commands,
            events,
            worker,
        })
    }
    pub fn public_key(&self) -> Key {
        self.key
    }
    /// Drain queued commands, cancel pending browses, stop transfers, save state and join the worker.
    /// This may block, so call it outside the GUI's rendering path.
    pub fn shutdown(self) -> Result<()> {
        drop(self.commands);
        join(self.worker)
    }
    /// Poll without waiting. Lagged means the oldest events were overwritten.
    pub fn try_event(&mut self) -> Result<Option<Event>> {
        use broadcast::error::TryRecvError;
        match self.events.try_recv() {
            Ok(e) => Ok(Some(e)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Lagged(n)) => Ok(Some(Event::Lagged(n))),
            Err(TryRecvError::Closed) => Err(anyhow!("client stopped")),
        }
    }
    /// Wait for a notification without polling.
    pub async fn event(&mut self) -> Result<Event> {
        match self.events.recv().await {
            Ok(e) => Ok(e),
            Err(broadcast::error::RecvError::Lagged(n)) => Ok(Event::Lagged(n)),
            Err(broadcast::error::RecvError::Closed) => Err(anyhow!("client stopped")),
        }
    }
    fn submit<T>(&self, make: impl FnOnce(Reply<T>) -> Command) -> Request<T> {
        let (tx, rx) = oneshot::channel();
        if let Err(e) = self.commands.try_send(make(tx)) {
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(Err(anyhow!("client command queue: {e}")));
            return Request(rx);
        }
        Request(rx)
    }
    fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Node) -> Result<T> + Send + 'static,
    ) -> Request<T> {
        self.submit(|reply| {
            Command::Call(Box::new(move |node| {
                let _ = reply.send(f(node));
            }))
        })
    }
    pub fn status(&self) -> Request<Status> {
        self.call(|n| {
            let r = &n.router;
            let ultrapeers = r.peers.values().filter(|p| p.ultra).count();
            let (active_uploads, uploads_started) = n.uploads.counts();
            Ok(Status {
                public_key: r.local,
                ultra: r.ultra,
                ultrapeers,
                leaves: r.peers.len() - ultrapeers,
                shares: r.catalog.files.len(),
                downloads: n.queue.store.jobs.len() + n.queue.store.pending.len(),
                active_uploads,
                uploads_started,
                scan_progress: n.scan_progress(),
                route_occupancy: r.aggregate.occupancy(),
                stats: r.stats,
            })
        })
    }
    pub fn peers(&self) -> Request<Vec<PeerInfo>> {
        self.call(|n| {
            Ok(n.router
                .peers
                .values()
                .map(|p| PeerInfo {
                    id: p.id,
                    key: p.key,
                    ultra: p.ultra,
                    outbound: p.outbound,
                    software: p.software,
                })
                .collect())
        })
    }
    pub fn blocked(&self) -> Request<Vec<Key>> {
        self.call(|n| Ok(n.router.blocked.iter().copied().collect()))
    }
    /// Resolve a hexadecimal public key or a current session ID such as `p1`.
    pub fn resolve(&self, peer: impl Into<String>) -> Request<Key> {
        let peer = peer.into();
        self.call(move |n| n.resolve(&peer))
    }
    /// Attempt one search connection to the given public key.
    /// Use [Event::PeerConnected] or [Self::peers] to confirm a connection.
    pub fn connect(&self, key: Key) -> Request<()> {
        self.call(move |n| n.connect(key))
    }
    /// Listen for incoming DIRECT requests for this exact protocol and version.
    pub fn listen_direct(
        &self,
        protocol: impl Into<String>,
        version: u8,
    ) -> Request<crate::DirectListener> {
        let protocol = protocol.into();
        self.call(move |n| n.listen_direct(protocol, version))
    }
    /// Negotiate an application stream with a known public key.
    pub fn open_direct(
        &self,
        key: Key,
        request: crate::DirectRequest,
    ) -> Request<crate::transport::Connection> {
        self.submit(move |reply| {
            Command::Call(Box::new(move |n| n.start_direct(key, request, reply)))
        })
    }
    pub fn block(&self, key: Key) -> Request<()> {
        self.submit(|tx| Command::Block(key, true, tx))
    }
    pub fn unblock(&self, key: Key) -> Request<()> {
        self.submit(|tx| Command::Block(key, false, tx))
    }
    /// Share an immutable catalog snapshot without copying every file.
    pub fn shares(&self) -> Request<Arc<Catalog>> {
        self.call(|n| Ok(n.router.catalog.clone()))
    }
    /// Schedule a scan. Completion or failure is delivered via the event stream.
    pub fn rescan(&self) -> Request<()> {
        self.call(|n| {
            n.request_scan();
            Ok(())
        })
    }
    /// Save the profile and download queue. Each scan saves its own index.
    pub fn save(&self) -> Request<()> {
        self.call(|n| {
            n.profile.save()?;
            n.queue.checkpoint()
        })
    }
    /// Returns a search number immediately after dispatch. Results arrive later.
    pub fn search(&self, text: impl Into<String>) -> Request<u64> {
        let text = text.into();
        self.call(move |n| n.router.search(&text, MAX_HOPS - 1))
    }
    /// Resolves to a search number when the direct listing arrives.
    pub fn browse(&self, key: Key) -> Request<u64> {
        self.submit(|tx| Command::Browse(key, BrowseMode::Listing, tx))
    }
    /// Start a user-opened link. Retry only if no response or error arrives.
    pub fn search_link(&self, text: impl Into<String>) -> Request<u64> {
        let text = text.into();
        self.call(move |n| n.search_link(&text))
    }
    /// Return the link's search number while the browse is still pending.
    pub fn browse_link(&self, key: Key) -> Request<u64> {
        self.submit(|tx| Command::Browse(key, BrowseMode::Link, tx))
    }
    /// Check the publisher's current listing. An unchanged file uses the local copy.
    pub fn check_latest(&self, key: Key, name: impl Into<String>) -> Request<Latest> {
        self.submit(|tx| Command::Latest(key, name.into(), tx))
    }
    pub fn searches(&self) -> Request<Vec<SearchInfo>> {
        self.call(|n| {
            Ok(n.router
                .searches
                .iter()
                .filter(|s| !n.lookups.contains(s.number))
                .map(|s| SearchInfo {
                    link_attempt: n
                        .requests
                        .iter()
                        .find(|r| r.number == s.number)
                        .map(|r| r.attempt),
                    number: s.number,
                    text: s.text.clone(),
                    status: s.status,
                    queries_sent: s.queries_sent,
                    error: s.error.clone(),
                    results: s.file_count(),
                    offers: s.hits.len(),
                })
                .collect())
        })
    }
    /// One row per file with all of its names and source keys in arrival order.
    pub fn grouped_results(&self, search: u64) -> Request<Vec<crate::ResultGroup>> {
        self.call(move |n| {
            let s = n
                .router
                .searches
                .iter()
                .find(|s| s.number == search)
                .context("unknown search")?;
            Ok(crate::results::group(&s.hits))
        })
    }
    /// All individual offers. Result numbers remain stable when more sources arrive.
    pub fn results(&self, search: u64) -> Request<Vec<Hit>> {
        self.call(move |n| {
            Ok(n.router
                .searches
                .iter()
                .find(|s| s.number == search)
                .context("unknown search")?
                .hits
                .clone())
        })
    }
    pub fn clear_search(&self, search: u64) -> Request<()> {
        self.call(move |n| {
            n.clear_search(search);
            Ok(())
        })
    }
    pub fn result_numbers(&self) -> Request<Vec<u64>> {
        self.call(|n| {
            Ok(n.router
                .searches
                .iter()
                .filter(|s| !n.lookups.contains(s.number))
                .flat_map(|s| &s.hits)
                .map(|h| h.result_no)
                .collect())
        })
    }
    /// All known names and peers for the selected file across open searches.
    pub fn sources(&self, number: u64) -> Request<Vec<Hit>> {
        self.call(move |n| {
            let selected = hit(n, number)?;
            let mut seen = std::collections::HashSet::new();
            Ok(std::iter::once(&selected)
                .chain(n.router.searches.iter().flat_map(|s| &s.hits))
                .filter(|h| {
                    h.offer.sha256 == selected.offer.sha256
                        && h.offer.file_size == selected.offer.file_size
                })
                .filter(|h| seen.insert((&h.public_key, &h.offer.file_name)))
                .cloned()
                .collect())
        })
    }
    pub fn result(&self, number: u64) -> Request<Hit> {
        self.call(move |n| hit(n, number))
    }
    /// Enqueue by result number. None uses the shared downloads directory.
    pub fn download(&self, number: u64, destination: Option<PathBuf>) -> Request<String> {
        self.enqueue(number, destination, false)
    }
    /// Reserve a persistent download ID before a source or search connection is available.
    pub fn download_by_hash(&self, hash: crate::wire::Hash) -> Request<String> {
        self.call(move |node| {
            node.lookups.offers_changed();
            node.queue.queue_hash(hash)
        })
    }
    /// Hash-only requests that have not yet received an offer.
    pub fn pending_downloads(&self) -> Request<Vec<crate::downloads::PendingDownload>> {
        self.call(|node| Ok(node.queue.store.pending.clone()))
    }
    /// Always create a separate job, using the selected offer's filename.
    pub fn download_copy(&self, number: u64) -> Request<String> {
        self.enqueue(number, None, true)
    }
    fn enqueue(&self, number: u64, destination: Option<PathBuf>, copy: bool) -> Request<String> {
        self.call(move |n| {
            let result = hit(n, number)?;
            let known = n.router.searches.iter().flat_map(|s| &s.hits);
            n.queue
                .enqueue_with_sources(&n.profile, result, destination.as_deref(), copy, known)
        })
    }
    pub fn uploads(&self) -> Request<Vec<crate::Upload>> {
        self.call(|n| Ok(n.uploads.snapshot()))
    }
    pub fn downloads(&self) -> Request<Vec<Job>> {
        self.call(|n| Ok(n.queue.store.jobs.clone()))
    }
    /// Poll progress without copying every source and its attempt history.
    pub fn download_summaries(&self) -> Request<Vec<DownloadInfo>> {
        self.call(|n| Ok(n.queue.store.jobs.iter().map(DownloadInfo::from).collect()))
    }
    /// One snapshot across both phases, including requests still finding their first source.
    pub fn download_overview(
        &self,
    ) -> Request<(Vec<DownloadInfo>, Vec<crate::downloads::PendingDownload>)> {
        self.call(|n| {
            let store = &n.queue.store;
            Ok((
                store.jobs.iter().map(DownloadInfo::from).collect(),
                store.pending.clone(),
            ))
        })
    }
    pub fn job(&self, id: impl Into<String>) -> Request<Job> {
        let id = id.into();
        self.call(move |n| {
            n.queue
                .store
                .jobs
                .iter()
                .find(|j| j.id == id)
                .cloned()
                .context("unknown download")
        })
    }
    pub fn pause(&self, id: impl Into<String>) -> Request<()> {
        self.submit(|tx| Command::Action(id.into(), "pause", tx))
    }
    pub fn resume(&self, id: impl Into<String>) -> Request<()> {
        self.submit(|tx| Command::Action(id.into(), "resume", tx))
    }
    /// Removes the job and deletes any unfinished partial file.
    pub fn remove(&self, id: impl Into<String>) -> Request<()> {
        self.submit(|tx| Command::Action(id.into(), "remove", tx))
    }
}
fn hit(n: &Node, number: u64) -> Result<Hit> {
    n.router
        .searches
        .iter()
        .flat_map(|s| &s.hits)
        .find(|h| h.result_no == number)
        .cloned()
        .context("unknown result")
}
fn join(worker: thread::JoinHandle<Result<()>>) -> Result<()> {
    worker
        .join()
        .map_err(|_| anyhow!("client thread panicked"))?
}

enum Listing {
    Browse(Key, Reply<u64>, Result<Vec<crate::Offer>>),
    Latest(Key, Reply<Latest>, Result<crate::latest::Resolution>),
}

async fn dispatch(
    node: &mut Node,
    command: Command,
    events: &broadcast::Sender<Event>,
    listings: &mut tokio::task::JoinSet<Listing>,
) {
    match command {
        Command::Call(f) => f(node),
        Command::Block(key, block, tx) => {
            let _ = tx.send(node.block(key, block).await);
        }
        Command::Action(id, action, tx) => {
            let result = node.queue.action(&id, action).await;
            node.lookups.offers_changed();
            if result.is_ok()
                && let Some(job) = node.queue.store.jobs.iter().find(|job| job.id == id)
            {
                let _ = events.send(Event::download(job));
            }
            let _ = tx.send(result);
        }
        Command::Browse(key, mode, tx) => {
            if listings.len() + node.link_browses() >= 2 {
                let _ = tx.send(Err(anyhow!("too many pending browses")));
                return;
            }
            if matches!(mode, BrowseMode::Link) {
                let _ = tx.send(node.browse_link(key));
                return;
            }
            match node.browse_request(key) {
                Ok(fetch) => {
                    listings.spawn(async move { Listing::Browse(key, tx, fetch.await) });
                }
                Err(error) => {
                    let _ = tx.send(Err(error));
                }
            }
        }
        Command::Latest(key, name, mut tx) => {
            if listings.len() + node.link_browses() >= 2 {
                let _ = tx.send(Err(anyhow!("too many pending browses")));
                return;
            }
            match node.resolve_latest(key, &name) {
                Ok(fetch) => {
                    listings.spawn(async move {
                        let result = tokio::select! {
                            r = fetch => r,
                            _ = tx.closed() => Err(anyhow!("Check cancelled")),
                        };
                        Listing::Latest(key, tx, result)
                    });
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        }
    }
}

async fn drive(
    node: &mut Node,
    mut commands: mpsc::Receiver<Command>,
    events: broadcast::Sender<Event>,
) -> Result<()> {
    let mut timer = tokio::time::interval(std::time::Duration::from_millis(25));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut listings = tokio::task::JoinSet::<Listing>::new();
    let mut waiting = Vec::new();
    loop {
        tokio::select! {
            _ = timer.tick() => {
                for event in node.tick_events().await? {
                    let _ = events.send(event);
                }
                if !waiting.is_empty() && node.scan_progress().is_none() {
                    for command in waiting.drain(..) {
                        dispatch(node, command, &events, &mut listings).await;
                    }
                }
            }
            Some(listing) = listings.join_next(), if !listings.is_empty() => {
                match listing? {
                    Listing::Browse(key, reply, result) => {
                        let _ = reply.send(node.finish_browse(key, result));
                    }
                    Listing::Latest(key, reply, result) if !reply.is_closed() => {
                        let _ = reply.send(result.and_then(|r| node.finish_latest(key, r)));
                    }
                    _ => {}
                }
            }
            command = commands.recv() => {
                let Some(command) = command else { return Ok(()) };
                // A partial startup catalog cannot reliably rule out an existing copy.
                match command {
                    Command::Latest(key, name, tx) if node.scan_progress().is_some() => {
                        waiting.retain(|c| !matches!(c, Command::Latest(_, _, tx) if tx.is_closed()));
                        if waiting.len() < 2 {
                            waiting.push(Command::Latest(key, name, tx));
                        } else {
                            let _ = tx.send(Err(anyhow!("too many pending browses")));
                        }
                    }
                    other => dispatch(node, other, &events, &mut listings).await,
                }
            }
        }
    }
}
