use crate::{
    catalog::{Catalog, Scan},
    config::{Mode, Profile, key},
    downloads::Queue,
    http,
    routing::{Peer, Router},
    session::{Event, Session},
    transport::{Connection, Key, Transport},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{sync::mpsc, task::JoinHandle};
struct Link {
    key: Key,
    outbound: bool,
    task: JoinHandle<()>,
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
    net: Transport,
    links: HashMap<u64, Link>,
    next: u64,
    incoming: mpsc::Receiver<Connection>,
    tx: mpsc::Sender<(u64, Event)>,
    events: mpsc::Receiver<(u64, Event)>,
    discovery: Option<JoinHandle<Result<Vec<Key>>>>,
    refresh: Instant,
    scan: Option<Scan>,
    rescan: Instant,
}
impl Node {
    pub async fn start(profile: Profile) -> Result<Self> {
        let cfg = profile.cfg();
        let queue = Queue::open(profile.jobs())?;
        let scan = Scan::start(
            profile.shared.clone(),
            profile.data.join("share-index.json"),
            true,
        );
        let (net, incoming) = Transport::start(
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
            net,
            links: HashMap::new(),
            next: 1,
            incoming,
            tx,
            events,
            discovery: None,
            refresh: Instant::now(),
            scan: Some(scan),
            rescan: Instant::now(),
        };
        node.discover();
        Ok(node)
    }
    fn discover(&mut self) {
        let net = self.net.clone();
        let ultra = self.router.ultra;
        self.discovery = Some(tokio::spawn(async move { net.discover(ultra).await }));
        let peers = self.profile.doc.state.peers.clone();
        for s in peers {
            if let Ok(k) = key(&s) {
                self.dial(k)
            }
        }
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
    fn allowed(&self, k: Key) -> bool {
        k != self.net.key() && !self.router.blocked.contains(&k)
    }
    fn dial(&mut self, k: Key) {
        if self.links.values().any(|l| l.key == k && l.outbound)
            || self.router.peers.values().any(|p| p.key == k)
        {
            return;
        }
        let cfg = self.profile.cfg();
        let pending = self
            .links
            .iter()
            .filter(|(i, l)| l.outbound && !self.router.peers.contains_key(i))
            .count();
        if pending + self.router.peers.values().filter(|p| p.ultra).count()
            >= cfg.ultra_limit(self.router.ultra)
        {
            return;
        }
        self.attach(k, None)
    }
    fn attach(&mut self, k: Key, incoming: Option<Connection>) {
        let cfg = self.profile.cfg();
        if !self.allowed(k) || self.links.len() >= cfg.max_connections + 32 {
            return;
        }
        let id = self.next;
        self.next += 1;
        let session = Session {
            id,
            local: self.net.key(),
            ultra: self.router.ultra,
            advertised: self.router.aggregate.clone(),
            cfg: cfg.clone(),
            tx: self.tx.clone(),
        };
        self.links.insert(
            id,
            Link {
                key: k,
                outbound: incoming.is_none(),
                task: tokio::spawn(session.run(
                    incoming,
                    self.net.clone(),
                    k,
                    self.router.catalog.clone(),
                )),
            },
        );
    }
    fn refresh_tables(&mut self) {
        for id in self.router.refresh() {
            self.links.remove(&id);
            self.router.peers.remove(&id);
        }
    }
    fn drop_link(&mut self, id: u64) {
        self.links.remove(&id);
        if self.router.peers.remove(&id).is_some_and(|p| !p.ultra) {
            self.refresh_tables()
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
        self.refresh_tables();
        Ok(())
    }
    fn event(&mut self, id: u64, event: Event) -> Result<Option<String>> {
        let Some(link) = self.links.get(&id) else {
            return Ok(None);
        };
        let k = link.key;
        match event {
            Event::Open {
                ultra,
                out,
                table,
                published,
            } => {
                let p = Peer::new(id, k, ultra, link.outbound, table, out);
                if ultra && published != self.router.aggregate {
                    p.update(&self.router.aggregate)?;
                }
                self.admit(p)?;
                Ok(Some(format!("PEER_CONNECTED p{id} {}", hex::encode(k))))
            }
            Event::Closed(error) => {
                let ready = self.router.peers.contains_key(&id);
                let outbound = link.outbound;
                self.drop_link(id);
                Ok(if ready {
                    Some(format!("PEER_DROPPED p{id}"))
                } else if outbound {
                    error.map(|e| format!("CONNECT_FAILED {} {e}", hex::encode(k)))
                } else {
                    None
                })
            }
            Event::Table(table) => {
                if let Some(p) = self.router.peers.get_mut(&id) {
                    p.table = table;
                    self.refresh_tables()
                }
                Ok(None)
            }
            Event::Packet(bytes) => self.router.receive(id, &bytes),
        }
    }
    fn sessions(&mut self) -> Vec<String> {
        let mut messages = vec![];
        while let Ok(c) = self.incoming.try_recv() {
            self.attach(c.remote_public_key, Some(c))
        }
        for _ in 0..256 {
            let Ok((id, event)) = self.events.try_recv() else {
                break;
            };
            match self.event(id, event) {
                Ok(Some(s)) => messages.push(s),
                Err(e) => {
                    self.drop_link(id);
                    messages.push(format!("PEER_DROPPED p{id} {e}"))
                }
                _ => {}
            }
        }
        messages
    }
    pub async fn tick(&mut self) -> Result<Vec<String>> {
        let mut messages = self.sessions();
        if self.discovery.as_ref().is_some_and(|h| h.is_finished()) {
            let result = self.discovery.take().unwrap().await?;
            self.refresh = Instant::now() + Duration::from_secs(60);
            match result {
                Ok(keys) => {
                    if !self.router.ultra
                        && self.profile.cfg().mode == Mode::Auto
                        && keys.iter().all(|k| !self.allowed(*k))
                        && self.router.peers.is_empty()
                        && !self.links.values().any(|l| l.outbound)
                    {
                        self.router.ultra = true;
                        self.discover();
                        messages.push("ROLE ultrapeer".into());
                    }
                    for k in keys {
                        self.dial(k)
                    }
                }
                Err(e) => messages.push(format!("DISCOVERY_ERROR {e}")),
            }
        }
        if self.discovery.is_none() && Instant::now() >= self.refresh {
            self.discover()
        }
        if let Some(preview) = self.scan.as_mut().and_then(Scan::preview) {
            self.router.catalog = preview;
            self.refresh_tables();
        }
        if self.scan.as_ref().is_some_and(|s| s.task.is_finished()) {
            match self.finish_scan().await {
                Ok(()) => {}
                Err(e) => messages.push(format!("SCAN_ERROR {e}")),
            }
        }
        if self.scan.is_none()
            && self.rescan.elapsed() >= Duration::from_secs(self.profile.cfg().rescan_shares_sec)
        {
            self.request_scan()
        }
        self.router.prune();
        for change in self.queue.tick(&self.profile, &self.net).await? {
            messages.push(format!("DOWNLOAD {change}"))
        }
        Ok(messages)
    }
    pub fn scan_progress(&self) -> Option<String> {
        self.scan.as_ref().map(Scan::progress)
    }
    pub fn request_scan(&mut self) {
        if self.scan.is_none() {
            self.scan = Some(Scan::start(
                self.profile.shared.clone(),
                self.profile.data.join("share-index.json"),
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
        self.refresh_tables();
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
        ensure!(self.allowed(k), "self or blocked key");
        let s = hex::encode(k);
        if !self.profile.doc.state.peers.contains(&s) {
            self.profile.doc.state.peers.push(s);
            self.profile.save()?
        }
        self.dial(k);
        Ok(())
    }
    pub async fn block(&mut self, k: Key, block: bool) -> Result<()> {
        ensure!(k != self.net.key(), "own key");
        if block {
            self.router.blocked.insert(k);
            self.profile
                .doc
                .state
                .peers
                .retain(|s| s != &hex::encode(k));
            self.links.retain(|_, l| l.key != k);
            self.router.peers.retain(|_, p| p.key != k);
            self.refresh_tables();
            self.queue.stop(Some(&hex::encode(k))).await?;
        } else {
            self.router.blocked.remove(&k);
        }
        self.profile.doc.config.blocked_keys =
            self.router.blocked.iter().map(hex::encode).collect();
        self.profile.save()
    }
    pub async fn browse(&mut self, k: Key) -> Result<u64> {
        ensure!(self.allowed(k), "self or blocked key");
        let s = hex::encode(k);
        let (id, n) = self.router.create(format!("browse {s}"));
        // Continue accepting incoming requests if two peers browse each other.
        let net = self.net.clone();
        let cfg = self.profile.cfg().clone();
        let fetch = http::browse(&net, &cfg, k);
        tokio::pin!(fetch);
        let mut timer = tokio::time::interval(Duration::from_millis(25));
        let result = loop {
            tokio::select! {
                result=&mut fetch=>break result,
                _=timer.tick()=>{self.sessions();}
            }
        };
        if let Ok(offers) = result {
            self.router.ingest(id, k, s, 1, offers);
            self.router.searches.last_mut().unwrap().status = "complete";
            Ok(n)
        } else {
            self.router.searches.last_mut().unwrap().status = "failed";
            Err(result.unwrap_err())
        }
    }
    pub async fn stop(&mut self) -> Result<()> {
        if let Some(scan) = self.scan.take() {
            scan.cancel().await;
        }
        self.incoming.close();
        self.links.clear();
        if let Some(t) = self.discovery.take() {
            t.abort()
        }
        self.queue.stop(None).await?;
        self.profile.save()?;
        self.net.stop().await;
        Ok(())
    }
}
