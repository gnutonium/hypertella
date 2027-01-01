mod link_requests;
mod lookups;
use crate::{
    Event,
    catalog::{Catalog, Scan},
    config::{Mode, Profile, key},
    direct::{self, DirectListener, DirectRequest},
    downloads::Queue,
    overlay::{Election, capacity},
    routing::{Capacity, Peer, Router},
    session::{Event as SessionEvent, Session, Start},
    transfer,
    transport::{Candidates, Connection, Key, Relays, Transport},
    wire,
};
use anyhow::{Context, Result, ensure};
use rand::seq::SliceRandom;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::mpsc, task::JoinHandle};
#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkKind {
    Incoming,
    SearchDial,
    Callback,
    Direct,
    Closing,
}

struct Link {
    key: Key,
    kind: LinkKind,
    task: JoinHandle<()>,
    ultra: bool,
}
impl Drop for Link {
    fn drop(&mut self) {
        self.task.abort()
    }
}
pub struct Node {
    pub profile: Profile,
    pub router: Router,
    pub queue: Queue,
    pub(crate) lookups: lookups::Lookups,
    pub(crate) requests: Vec<link_requests::Request>,
    pub(crate) uploads: crate::uploads::Uploads,
    net: Transport,
    pushes: crate::transport::push::Pushes,
    links: HashMap<u64, Link>,
    listeners: direct::Listeners,
    next: u64,
    incoming: mpsc::Receiver<Connection>,
    tx: mpsc::Sender<(u64, SessionEvent)>,
    events: mpsc::Receiver<(u64, SessionEvent)>,
    discovery: Option<JoinHandle<Result<Option<Candidates>>>>,
    refresh: Instant,
    scan: Option<Scan>,
    rescan: Instant,
    dirty: bool,
    publish_at: Instant,
    advertised: Capacity,
    election: Election,
    discovered: bool,
    retire: bool,
    rotate_at: Instant,
}
impl Node {
    pub async fn start(profile: Profile) -> Result<Self> {
        let cfg = profile.cfg();
        let queue = Queue::open(profile.jobs())?;
        let scan = Scan::start(
            profile.shared.clone(),
            profile.data.join(crate::config::INDEX_FILE),
            true,
        );
        let (mut net, incoming) = Transport::start(
            key(&profile.doc.state.seed)?,
            cfg.bootstrap.clone(),
            cfg.max_connections + 32,
        )
        .await?;
        let blocked = cfg
            .blocked_keys
            .iter()
            .map(|s| key(s))
            .collect::<Result<_>>()?;
        let router = Router::new(
            net.key(),
            cfg.mode == Mode::Ultra,
            Arc::new(Catalog::default()),
            blocked,
        );
        let (tx, events) = mpsc::channel(256);
        let mut node = Self {
            profile,
            router,
            queue,
            lookups: Default::default(),
            requests: vec![],
            uploads: Default::default(),
            pushes: net.enable_push(),
            net,
            links: HashMap::new(),
            listeners: Default::default(),
            next: 1,
            incoming,
            tx,
            events,
            discovery: None,
            refresh: Instant::now(),
            scan: Some(scan),
            rescan: Instant::now(),
            dirty: false,
            publish_at: Instant::now(),
            advertised: Capacity::default(),
            election: Election::default(),
            discovered: false,
            retire: false,
            rotate_at: Instant::now(),
        };
        node.discover();
        Ok(node)
    }
    fn discover(&mut self) {
        let net = self.net.clone();
        let ultra = self.router.ultra;
        let lookup = capacity(&self.router, self.profile.cfg()).mesh > 0;
        let retire = std::mem::take(&mut self.retire);
        self.discovery = Some(tokio::spawn(async move {
            if retire {
                net.retire().await
            }
            net.discover_peers(ultra, lookup).await
        }));
    }
    fn change_role(&mut self, ultra: bool) {
        // Renegotiate search sessions. Leave direct uploads and downloads alive.
        for id in self.router.peers.keys() {
            self.links.remove(id);
        }
        self.router.peers.clear();
        self.router.ultra = ultra;
        self.dirty = true;
        self.retire = !ultra;
        self.election = Election::default();
        self.discovered = false;
        self.discover();
    }
    pub fn resolve(&self, s: &str) -> Result<Key> {
        if let Some(id) = s.strip_prefix('p') {
            return self
                .router
                .peers
                .get(&id.parse::<u64>()?)
                .map(|p| p.key)
                .context("unknown peer");
        }
        key(s)
    }
    pub(crate) fn allowed(&self, k: Key) -> bool {
        k != self.net.key() && !self.router.blocked.contains(&k)
    }
    fn dial(&mut self, k: Key, relays: Relays) -> Result<()> {
        ensure!(self.allowed(k), "self or blocked key");
        if self
            .links
            .values()
            .any(|l| l.key == k && l.kind == LinkKind::SearchDial)
            || self.router.peers.values().any(|p| p.key == k)
        {
            return Ok(());
        }
        let cfg = self.profile.cfg();
        let pending = self
            .links
            .iter()
            .filter(|(i, l)| l.kind == LinkKind::SearchDial && !self.router.peers.contains_key(i))
            .count();
        ensure!(
            pending < usize::from(capacity(&self.router, cfg).mesh)
                && self.links.len() < cfg.max_connections + 32,
            "no free search slots"
        );
        self.attach(k, Start::Dial(relays));
        Ok(())
    }
    fn direct_slot(&self, key: Key) -> bool {
        let mut total = 0;
        let mut peer = 0;
        for link in self
            .links
            .values()
            .filter(|l| l.kind == LinkKind::Direct && !l.task.is_finished())
        {
            total += 1;
            peer += usize::from(link.key == key);
        }
        total < 16 && peer < 4
    }
    pub fn listen_direct(
        &mut self,
        protocol: impl Into<String>,
        version: u8,
    ) -> Result<DirectListener> {
        self.listeners.register(protocol.into(), version)
    }
    pub(crate) fn start_direct(&mut self, key: Key, request: DirectRequest, reply: direct::Reply) {
        self.attach(key, Start::Direct(request, reply))
    }
    pub async fn open_direct(&mut self, key: Key, request: DirectRequest) -> Result<Connection> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.start_direct(key, request, tx);
        rx.await.context("DIRECT session closed")?
    }
    fn attach(&mut self, k: Key, start: Start) {
        let cfg = self.profile.cfg();
        let kind = match start {
            Start::Incoming(_) => LinkKind::Incoming,
            Start::Dial(_) => LinkKind::SearchDial,
            Start::Callback(_) => LinkKind::Callback,
            Start::Direct(..) => LinkKind::Direct,
        };
        let allowed = self.allowed(k);
        if !allowed
            || self.links.len() >= cfg.max_connections + 32
            || (kind == LinkKind::Direct && !self.direct_slot(k))
        {
            if let Start::Direct(_, reply) = start {
                let error = if allowed {
                    "no free DIRECT slots"
                } else {
                    "self or blocked key"
                };
                let _ = reply.send(Err(anyhow::anyhow!(error)));
            }
            return;
        }
        let id = self.next;
        self.next += 1;
        let session = Session {
            id,
            local: self.net.key(),
            ultra: self.router.ultra,
            capacity: capacity(&self.router, cfg),
            rotate: Instant::now() >= self.rotate_at
                && crate::overlay::replacement(&self.router, cfg).is_some(),
            connect_timeout: cfg.wait(),
            idle_timeout: cfg.idle(),
            tx: self.tx.clone(),
            uploads: self.uploads.clone(),
        };
        self.links.insert(
            id,
            Link {
                key: k,
                kind,
                ultra: self.router.ultra,
                task: tokio::spawn(session.run(
                    start,
                    self.net.clone(),
                    k,
                    self.router.catalog.clone(),
                    self.router.aggregate.clone(),
                )),
            },
        );
    }
    fn refresh_tables(&mut self) {
        if !self.dirty || Instant::now() < self.publish_at {
            return;
        }
        self.dirty = false;
        self.publish_at = Instant::now() + Duration::from_secs(1);
        for id in self.router.refresh() {
            self.drop_link(id);
        }
        let cap = capacity(&self.router, self.profile.cfg());
        if self.router.ultra && self.advertised != cap {
            self.advertised = cap;
            for p in self.router.peers.values() {
                p.send(crate::session::hello(true, cap));
            }
        }
    }
    fn drop_link(&mut self, id: u64) {
        self.links.remove(&id);
        self.remove_peer(id);
    }
    fn remove_peer(&mut self, id: u64) {
        if self.router.peers.remove(&id).is_some() {
            self.refresh = self
                .refresh
                .min(Instant::now() + Duration::from_secs(rand::random_range(2..=8)));
            self.dirty = true
        }
    }
    fn admit(&mut self, p: Peer) -> Result<()> {
        if let Some(old) = self.router.peers.values().find(|x| x.key == p.key) {
            ensure!(
                p.outbound == (self.net.key() < p.key) && old.outbound != p.outbound,
                "duplicate connection"
            );
            self.drop_link(old.id);
        }
        if p.ultra
            && !p.outbound
            && p.capacity.mesh > 0
            && Instant::now() >= self.rotate_at
            && let Some(id) = crate::overlay::replacement(&self.router, self.profile.cfg())
        {
            self.drop_link(id);
            self.rotate_at = Instant::now() + Duration::from_secs(rand::random_range(60..=180));
        }
        let cfg = self.profile.cfg();
        let limit = if p.ultra {
            cfg.ultra_limit(self.router.ultra)
        } else {
            cfg.max_leaf_connections
        };
        ensure!(
            self.router.peers.len() < cfg.max_connections
                && self
                    .router
                    .peers
                    .values()
                    .filter(|x| x.ultra == p.ultra)
                    .count()
                    < limit,
            "role full"
        );

        self.router.peers.insert(p.id, p);
        self.dirty = true;
        Ok(())
    }
    fn event(&mut self, id: u64, event: SessionEvent) -> Result<Option<Event>> {
        let Some(link) = self.links.get(&id) else {
            return Ok(None);
        };
        if link.kind == LinkKind::Closing && !matches!(event, SessionEvent::Closed(_)) {
            return Ok(None);
        }
        let k = link.key;
        match event {
            SessionEvent::Open {
                hello,
                out,
                table,
                published,
            } => {
                ensure!(link.ultra == self.router.ultra, "role changed");
                let ultra = hello.ultra;
                let mut p = Peer::new(
                    id,
                    k,
                    ultra,
                    link.kind == LinkKind::SearchDial,
                    hello.software,
                    table,
                    out,
                );
                p.capacity = hello.capacity;
                if ultra && published != self.router.aggregate {
                    p.update(&self.router.aggregate)?;
                }
                self.admit(p)?;
                Ok(Some(Event::PeerConnected { id, key: k }))
            }
            SessionEvent::Direct(request) => {
                if self.direct_slot(k) {
                    self.links.get_mut(&id).unwrap().kind = LinkKind::Direct;
                    self.listeners.dispatch(request);
                } else {
                    let _ = request.reject(wire::BUSY);
                }
                Ok(None)
            }
            SessionEvent::Callback(token, conn) => {
                self.pushes.deliver(k, token, *conn);
                Ok(None)
            }
            SessionEvent::Closed(error) => {
                let ready = self.router.peers.contains_key(&id);
                let outbound = link.kind == LinkKind::SearchDial;
                self.drop_link(id);
                Ok(if ready {
                    Some(Event::PeerDropped { id, reason: error })
                } else if outbound {
                    error.map(|reason| Event::ConnectFailed { key: k, reason })
                } else {
                    None
                })
            }
            SessionEvent::Table(table) => {
                if let Some(p) = self.router.peers.get_mut(&id) {
                    ensure!(p.allow_update(), "too many updates");
                    p.table = table;
                    self.dirty |= !p.ultra;
                }
                Ok(None)
            }
            SessionEvent::Capacity(hello) => {
                if let Some(p) = self.router.peers.get_mut(&id) {
                    ensure!(p.allow_update(), "too many updates");
                    p.capacity = hello.capacity;
                    p.software = hello.software;
                }
                Ok(None)
            }
            SessionEvent::Packet(bytes) if bytes.first() == Some(&wire::PUSH) => {
                if let Some((requester, token)) = self.router.receive_push(id, &bytes)?
                    && self
                        .links
                        .values()
                        .filter(|l| l.kind == LinkKind::Callback)
                        .count()
                        < 8
                {
                    self.attach(requester, Start::Callback(token));
                }
                Ok(None)
            }
            SessionEvent::Packet(bytes) => {
                let event = self.router.receive(id, &bytes)?;
                if let Some(Event::Results { search, added, .. }) = &event {
                    self.observe_hits(*search, *added);
                }
                Ok(event)
            }
        }
    }
    fn observe_hits(&mut self, search: u64, added: usize) {
        if let Some(s) = self.router.searches.iter_mut().find(|s| s.number == search) {
            if self.lookups.contains(search) {
                s.stop_expanding();
            }
            self.lookups.offers_changed();
            self.queue
                .observe(&self.profile, &s.hits[s.hits.len() - added..]);
        }
    }
    fn sessions(&mut self) -> Vec<Event> {
        let mut messages = vec![];
        self.pushes.dispatch(&self.net, &self.router);
        while let Ok(c) = self.incoming.try_recv() {
            self.attach(c.remote_public_key, Start::Incoming(Box::new(c)))
        }
        for _ in 0..256 {
            let Ok((id, event)) = self.events.try_recv() else {
                break;
            };
            let routed = matches!(event, SessionEvent::Packet(_));
            match self.event(id, event) {
                Ok(Some(s)) => messages.push(s),
                Err(e) => {
                    // Payload validation can fail in the router. Stop routing
                    // immediately and let the writer finish its final frame.
                    if routed
                        && let Some(peer) = self.router.peers.get(&id)
                        && let Some(link) = self.links.get_mut(&id)
                        && peer.send(wire::PeerError::from(wire::MALFORMED).encode())
                    {
                        link.kind = LinkKind::Closing;
                        self.remove_peer(id);
                    } else {
                        self.drop_link(id);
                    }
                    messages.push(Event::PeerDropped {
                        id,
                        reason: Some(e.to_string()),
                    })
                }
                _ => {}
            }
        }
        messages
    }
    pub async fn tick(&mut self) -> Result<Vec<String>> {
        Ok(self
            .tick_events()
            .await?
            .into_iter()
            .map(|event| event.to_string())
            .collect())
    }
    pub async fn tick_events(&mut self) -> Result<Vec<Event>> {
        let mut messages = self.sessions();
        let mut bootstrap = false;
        if self.discovery.as_ref().is_some_and(|h| h.is_finished()) {
            let result = self.discovery.take().unwrap().await?;
            let healthy = capacity(&self.router, self.profile.cfg()).mesh == 0;
            self.refresh = Instant::now()
                + Duration::from_secs(if healthy {
                    rand::random_range(180..=240)
                } else if self.router.peers.is_empty() {
                    rand::random_range(5..=10)
                } else {
                    rand::random_range(45..=75)
                });
            match result {
                Ok(Some(candidates)) => {
                    let empty = candidates.keys().all(|k| !self.allowed(*k));
                    self.discovered = true;
                    if !healthy {
                        let mut peers: Vec<_> = candidates.into_iter().collect();
                        peers.shuffle(&mut rand::rng());
                        for (k, relays) in peers {
                            let _ = self.dial(k, relays);
                        }
                    }
                    bootstrap = empty
                        && self.router.peers.is_empty()
                        && !self.links.values().any(|l| l.kind == LinkKind::SearchDial);
                }
                Ok(None) => {}
                Err(e) => {
                    self.discovered = false;
                    self.election = Election::default();
                    messages.push(Event::DiscoveryError(e.to_string()));
                }
            }
        }
        if self.profile.cfg().mode == Mode::Auto
            && self.discovered
            && self.discovery.is_none()
            && self.election.change_due(
                &self.router,
                Instant::now(),
                bootstrap,
                crate::memory::available,
            )
        {
            self.change_role(!self.router.ultra);
            messages.push(Event::RoleChanged {
                ultra: self.router.ultra,
            });
        }
        if self.discovery.is_none() && Instant::now() >= self.refresh {
            self.discover()
        }
        if let Some(preview) = self.scan.as_mut().and_then(Scan::preview) {
            self.router.catalog = preview;
            self.dirty = true;
        }
        if self.scan.as_ref().is_some_and(|s| s.task.is_finished()) {
            match self.finish_scan().await {
                Ok(()) => messages.push(Event::ScanComplete {
                    files: self.router.catalog.files.len(),
                }),
                Err(e) => messages.push(Event::ScanError(e.to_string())),
            }
        }
        if self.scan.is_none()
            && self.rescan.elapsed() >= Duration::from_secs(self.profile.cfg().rescan_shares_sec)
        {
            self.request_scan()
        }
        self.refresh_tables();
        self.router.prune();
        self.poll_requests(Instant::now()).await;
        self.lookups.poll(
            &mut self.router,
            &mut self.queue,
            &self.profile,
            Instant::now(),
        );
        messages.extend(self.queue.tick(&self.profile, &self.net).await?);
        Ok(messages)
    }
    pub fn scan_progress(&self) -> Option<String> {
        self.scan.as_ref().map(Scan::progress)
    }
    pub fn request_scan(&mut self) {
        if self.scan.is_none() {
            self.scan = Some(Scan::start(
                self.profile.shared.clone(),
                self.profile.data.join(crate::config::INDEX_FILE),
                false,
            ));
        }
    }
    async fn finish_scan(&mut self) -> Result<()> {
        self.rescan = Instant::now();
        let result = (&mut self.scan.as_mut().context("no scan")?.task).await;
        self.scan = None;
        let catalog = result??;
        self.router.catalog = Arc::new(catalog);
        self.dirty = true;
        Ok(())
    }
    pub async fn rescan(&mut self) -> Result<()> {
        if self.scan.is_some() {
            self.finish_scan().await?
        }
        self.request_scan();
        self.finish_scan().await
    }
    pub fn connect(&mut self, k: Key) -> Result<()> {
        self.dial(k, vec![])
    }
    pub async fn block(&mut self, k: Key, block: bool) -> Result<()> {
        ensure!(k != self.net.key(), "own key");
        if block {
            self.router.blocked.insert(k);
            self.pushes.cancel(k);
            self.links.retain(|_, l| l.key != k);
            self.router.peers.retain(|_, p| p.key != k);
            self.dirty = true;
            self.queue.stop(Some(&hex::encode(k))).await?;
        } else {
            self.router.blocked.remove(&k);
        }
        self.profile.doc.config.blocked_keys =
            self.router.blocked.iter().map(hex::encode).collect();
        self.profile.save()
    }
    pub(crate) fn browse_request(
        &self,
        k: Key,
    ) -> Result<impl Future<Output = Result<Vec<crate::Offer>>> + Send + use<>> {
        ensure!(self.allowed(k), "self or blocked key");
        let net = self.net.clone();
        let cfg = self.profile.cfg().clone();
        Ok(async move { transfer::browse(&net, &cfg, k).await })
    }

    pub(crate) fn latest_request(
        &self,
        key: Key,
    ) -> impl Future<Output = Result<Vec<crate::Offer>>> + Send + use<> {
        use crate::policy::{LINK_ATTEMPTS, LINK_WAIT};
        let net = self.net.clone();
        let cfg = self.profile.cfg().clone();
        async move {
            for _ in 0..LINK_ATTEMPTS {
                if let Ok(reply) =
                    tokio::time::timeout(LINK_WAIT, transfer::browse(&net, &cfg, key)).await
                {
                    return reply;
                }
            }
            anyhow::bail!("Publisher did not respond after three attempts")
        }
    }
    pub(crate) fn finish_browse(
        &mut self,
        k: Key,
        result: Result<Vec<crate::Offer>>,
    ) -> Result<u64> {
        ensure!(self.allowed(k), "blocked key");
        self.router.create(format!("browse {}", hex::encode(k)));
        self.finish_listing(self.router.searches.len() - 1, k, result)
    }
    fn finish_listing(
        &mut self,
        index: usize,
        k: Key,
        result: Result<Vec<crate::Offer>>,
    ) -> Result<u64> {
        let search = &self.router.searches[index];
        let (id, n) = (search.id, search.number);
        let s = hex::encode(k);
        let result = if self.allowed(k) {
            result
        } else {
            Err(anyhow::anyhow!("blocked key"))
        };
        match result {
            Ok(offers) => {
                if let Some(Event::Results { added, .. }) = self.router.ingest(id, k, s, 1, offers)
                {
                    self.observe_hits(n, added);
                }
                self.router.searches[index].status = "complete";
                Ok(n)
            }
            Err(error) => {
                let search = &mut self.router.searches[index];
                search.status = "failed";
                search.error = Some(format!("{error:#}"));
                Err(error)
            }
        }
    }
    pub async fn browse(&mut self, k: Key) -> Result<u64> {
        let fetch = self.browse_request(k)?;
        tokio::pin!(fetch);
        let mut timer = tokio::time::interval(Duration::from_millis(25));
        loop {
            tokio::select! {
                result = &mut fetch => return self.finish_browse(k, result),
                _ = timer.tick() => { self.sessions(); }
            }
        }
    }
    pub async fn stop(&mut self) -> Result<()> {
        if let Some(scan) = self.scan.take() {
            scan.cancel().await;
        }
        self.requests.clear();
        self.incoming.close();
        // Drop all search senders together so the writers can send FIN before
        // the transport stops. A slow peer must not hold up shutdown.
        let peers = std::mem::take(&mut self.router.peers);
        let ids: Vec<_> = peers.into_keys().collect();
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            for id in ids {
                if let Some(link) = self.links.get_mut(&id) {
                    let _ = (&mut link.task).await;
                }
            }
        })
        .await;
        self.links.clear();
        if let Some(t) = self.discovery.take() {
            t.abort()
        }
        let queue = self.queue.stop(None).await;
        let profile = self.profile.save();
        self.net.stop().await;
        queue.and(profile)
    }
}
