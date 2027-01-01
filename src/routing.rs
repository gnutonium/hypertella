mod push;

use crate::{
    catalog::Catalog,
    downloads::Hit,
    policy::{self, ROUNDS, TARGET},
    qrp::Table,
    session::publish,
    transport::Key,
    wire::{self, HIT, Id, MAX_HITS, MAX_HOPS, Offer, Packet, QUERY, Query},
};
use anyhow::{Context, Result, ensure};
use rand::seq::SliceRandom;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Capacity {
    pub leaves: u8,
    pub mesh: u8,
}

struct Bucket {
    last: Instant,
    credits: f64,
    rate: f64,
}
impl Bucket {
    fn new(rate: f64) -> Self {
        Self {
            last: Instant::now(),
            credits: rate * 4.,
            rate,
        }
    }
    fn allow(&mut self) -> bool {
        self.credits =
            (self.credits + self.last.elapsed().as_secs_f64() * self.rate).min(self.rate * 4.);
        self.last = Instant::now();
        if self.credits < 1. {
            return false;
        }
        self.credits -= 1.;
        true
    }
}
pub struct Peer {
    pub id: u64,
    pub key: Key,
    pub ultra: bool,
    pub outbound: bool,
    pub table: Table,
    pub capacity: Capacity,
    pub software: wire::Software,
    out: mpsc::Sender<Vec<u8>>,
    queries: Bucket,
    updates: Bucket,
}
impl Peer {
    pub fn new(
        id: u64,
        key: Key,
        ultra: bool,
        outbound: bool,
        software: wire::Software,
        table: Table,
        out: mpsc::Sender<Vec<u8>>,
    ) -> Self {
        Self {
            id,
            key,
            ultra,
            outbound,
            software,
            table,
            out,
            capacity: Capacity::default(),
            queries: Bucket::new(10.),
            updates: Bucket::new(2.),
        }
    }
    pub(crate) fn allow_update(&mut self) -> bool {
        self.updates.allow()
    }
    pub(crate) fn send(&self, data: Vec<u8>) -> bool {
        self.out.try_send(data).is_ok()
    }
    pub fn update(&self, t: &Table) -> Result<()> {
        ensure!(self.send(publish(t)), "slow peer");
        Ok(())
    }
}
struct Route {
    from: Option<u64>,
    created: Instant,
    remaining: usize,
}
struct Next {
    round: usize,
    at: Instant,
    max_ttl: u8,
}
pub struct Search {
    pub id: Id,
    pub number: u64,
    pub text: String,
    pub status: &'static str,
    pub error: Option<String>,
    pub queries_sent: Option<usize>,
    pub hits: Vec<Hit>,
    files: HashSet<(wire::Hash, u64)>,
    exact: Option<wire::Hash>,
    ids: Vec<Id>,
    next: Option<Next>,
}
impl Search {
    /// Accept replies already in flight without expanding a resolved lookup.
    pub(crate) fn stop_expanding(&mut self) {
        self.next = None;
    }
    fn reached_target(&self) -> bool {
        if self.exact.is_none() {
            return self.file_count() >= TARGET;
        }
        // An exact search can return only one file, possibly under many names.
        let mut peers = HashSet::new();
        self.hits.iter().any(|h| {
            peers.insert(&h.public_key);
            peers.len() >= TARGET
        })
    }
    pub fn file_count(&self) -> usize {
        self.files.len()
    }
}
#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub sent: u64,
    pub filtered: u64,
    pub dropped: u64,
    pub duplicates: u64,
}
pub struct Router {
    pub local: Key,
    pub ultra: bool,
    pub peers: BTreeMap<u64, Peer>,
    pub blocked: HashSet<Key>,
    pub catalog: Arc<Catalog>,
    pub searches: Vec<Search>,
    pub aggregate: Table,
    pub stats: Stats,
    routes: HashMap<Id, Route>,
    order: VecDeque<(Instant, Id)>,
    next_result: u64,
    next_search: u64,
    forward: Bucket,
    pushes: push::Routes,
}
const LIFETIME: Duration = Duration::from_secs(120);
impl Router {
    pub fn new(local: Key, ultra: bool, catalog: Arc<Catalog>, blocked: HashSet<Key>) -> Self {
        Self {
            local,
            ultra,
            peers: BTreeMap::new(),
            blocked,
            aggregate: catalog.table.clone(),
            catalog,
            searches: vec![],
            routes: HashMap::new(),
            order: VecDeque::new(),
            next_result: 1,
            next_search: 1,
            forward: Bucket::new(200.),
            pushes: push::Routes::default(),
            stats: Stats::default(),
        }
    }
    pub fn refresh(&mut self) -> Vec<u64> {
        let mut aggregate = self.catalog.table.clone();
        for p in self.peers.values().filter(|p| !p.ultra) {
            aggregate.union(&p.table)
        }
        if aggregate == self.aggregate {
            return vec![];
        }
        self.aggregate = aggregate;
        self.peers
            .values()
            .filter(|p| p.ultra && p.update(&self.aggregate).is_err())
            .map(|p| p.id)
            .collect()
    }
    fn evict(&mut self) {
        if let Some((created, id)) = self.order.pop_front()
            && self.routes.get(&id).is_some_and(|r| r.created == created)
        {
            self.routes.remove(&id);
        }
    }
    fn remember(&mut self, id: Id, from: Option<u64>) {
        if self.order.len() >= 8192 {
            self.evict()
        }
        let created = Instant::now();
        self.order.push_back((created, id));
        self.routes.insert(
            id,
            Route {
                from,
                created,
                remaining: 1000,
            },
        );
    }
    pub fn prune(&mut self) {
        self.pushes.prune();
        while self
            .order
            .front()
            .is_some_and(|(t, _)| t.elapsed() >= LIFETIME)
        {
            self.evict()
        }
        let now = Instant::now();
        for i in 0..self.searches.len() {
            let s = &mut self.searches[i];
            // Direct browses have no query routes. Their request owns completion.
            if s.status != "active" || s.queries_sent.is_none() {
                continue;
            }

            if s.next.as_ref().is_some_and(|n| n.at <= now) {
                let n = s.next.take().unwrap();
                if s.reached_target() {
                    continue;
                }
                match Query::new(&s.text) {
                    Ok(q) => self.launch(i, &q, n.round, n.max_ttl),
                    Err(_) => s.status = "failed",
                }
            } else if s.next.is_none() && !s.ids.iter().any(|id| self.routes.contains_key(id)) {
                s.status = "complete"
            }
        }
    }
    pub fn clear(&mut self, n: u64) {
        self.searches.retain(|s| {
            if s.number == n {
                for id in &s.ids {
                    self.routes.remove(id);
                }
                return false;
            }
            true
        })
    }
    pub fn create(&mut self, text: String) -> (Id, u64) {
        let id = rand::random();
        let number = self.next_search;
        self.next_search += 1;
        self.searches.push(Search {
            id,
            number,
            text,
            status: "active",
            error: None,
            queries_sent: None,
            hits: vec![],
            files: HashSet::new(),
            exact: None,
            ids: vec![id],
            next: None,
        });
        (id, number)
    }
    pub fn search(&mut self, text: &str, ttl: u8) -> Result<u64> {
        ensure!(!self.peers.is_empty(), "no peers connected");
        ensure!((1..=MAX_HOPS).contains(&ttl), "invalid TTL");
        let q = Query::new(text)?;
        let (_, n) = self.create(text.into());
        self.launch(self.searches.len() - 1, &q, 0, ttl);
        Ok(n)
    }
    pub(crate) fn retry_search(&mut self, index: usize) -> Result<()> {
        let s = &mut self.searches[index];
        let query = Query::new(&s.text)?;
        // Start fresh rounds with a new packet ID. Late replies still reach the same row.
        s.id = rand::random();
        s.ids.push(s.id);
        self.launch(index, &query, 0, MAX_HOPS - 1);
        Ok(())
    }
    fn launch(&mut self, index: usize, q: &Query, round: usize, max_ttl: u8) {
        let s = &mut self.searches[index];
        s.exact = q.hash;
        let (ttl, budget) = ROUNDS[round];
        let id = if round == 0 {
            s.id
        } else {
            let id = rand::random();
            s.ids.push(id);
            id
        };
        if round + 1 < ROUNDS.len() && ttl < max_ttl {
            s.next = Some(Next {
                round: round + 1,
                at: Instant::now() + Duration::from_secs(1 << round),
                max_ttl,
            });
        }
        self.remember(id, None);
        let sent = self.broadcast(
            None,
            q,
            Packet {
                id,
                kind: QUERY,
                ttl,
                hops: 0,
                budget,
                data: &q.encode(),
                extensions: Default::default(),
            },
        );
        let s = &mut self.searches[index];
        *s.queries_sent.get_or_insert(0) += sent;
    }
    fn broadcast(&mut self, from: Option<u64>, q: &Query, p: Packet<'_>) -> usize {
        if from.is_some() && !self.ultra {
            return 0;
        }
        let delta = u8::from(from.is_some());
        let hops = p.hops + delta;
        if hops >= MAX_HOPS {
            return 0;
        }
        let ttl = p.ttl - delta;
        let mut mesh = vec![];
        let mut leaves = vec![];
        for peer in self.peers.values() {
            if Some(peer.id) == from || (peer.ultra && ttl == 0) {
                continue;
            }
            if self.ultra && (!peer.ultra || ttl == 1) && !peer.table.matches(&q.bits) {
                self.stats.filtered += 1;
                continue;
            }
            if peer.ultra {
                mesh.push(peer)
            } else {
                leaves.push(peer)
            }
        }
        let plan = policy::split(p.budget - u16::from(delta), leaves.len(), mesh.len());
        let mut rng = rand::rng();
        mesh.shuffle(&mut rng);
        leaves.shuffle(&mut rng);
        let recipients = mesh
            .into_iter()
            .zip(plan.mesh)
            .chain(leaves.into_iter().take(plan.leaves).map(|peer| (peer, 1)));
        let mut sent = 0;
        for (peer, budget) in recipients {
            let packet = Packet {
                ttl: if peer.ultra { ttl } else { 1 },
                hops,
                budget,
                extensions: p.extensions.clone(),
                ..p
            };
            if (from.is_none() || self.forward.allow()) && peer.send(packet.encode()) {
                self.stats.sent += 1;
                sent += 1;
            } else {
                self.stats.dropped += 1
            }
        }
        sent
    }
    pub fn receive(&mut self, from: u64, bytes: &[u8]) -> Result<Option<crate::Event>> {
        let p = wire::packet(bytes)?;
        let sender = self.peers.get_mut(&from).context("unknown peer")?;
        if p.kind == QUERY {
            ensure!(sender.ultra || p.hops == 0, "leaf forwarded query");
            if self.routes.contains_key(&p.id) {
                self.stats.duplicates += 1;
                return Ok(None);
            }
            if !sender.queries.allow() {
                self.stats.dropped += 1;
                return Ok(None);
            }
            let q = Query::parse(p.data)?;
            let hits: Vec<_> = if let Some(hash) = q.hash {
                let mut names = HashSet::new();
                self.catalog
                    .copies(&hash)
                    .filter(|s| names.insert(&s.offer.file_name))
                    .take(MAX_HITS)
                    .map(|s| &s.offer)
                    .collect()
            } else if self.catalog.table.matches(&q.bits) {
                self.catalog
                    .files
                    .iter()
                    .filter(|s| s.matches(&q))
                    .take(MAX_HITS)
                    .map(|s| &s.offer)
                    .collect()
            } else {
                vec![]
            };
            if !hits.is_empty()
                && sender.send(
                    Packet {
                        id: p.id,
                        kind: HIT,
                        ttl: p.hops + 1,
                        hops: 0,
                        budget: 0,
                        data: &wire::hits(self.local, &hits),
                        extensions: Default::default(),
                    }
                    .encode(),
                )
            {
                self.pushes.record(Some(from), self.local, None);
            }
            self.remember(p.id, Some(from));
            self.broadcast(Some(from), &q, p);
            return Ok(Some(crate::Event::QueryReceived {
                peer: from,
                text: q.text,
            }));
        }
        ensure!(p.kind == HIT, "expected query or hit");
        let Some(route) = self.routes.get_mut(&p.id) else {
            return Ok(None);
        };
        if route.from == Some(from) || route.created.elapsed() >= LIFETIME || route.remaining == 0 {
            return Ok(None);
        }
        let (key, hits) = wire::parse_hits(p.data)?;
        ensure!(p.hops != 0 || key == sender.key, "invalid source key");
        ensure!(sender.ultra || p.hops == 0, "leaf forwarded hit");
        if key == self.local || self.blocked.contains(&key) || hits.len() > route.remaining {
            return Ok(None);
        }
        route.remaining -= hits.len();
        if let Some(back) = route.from {
            if self.ultra
                && p.ttl > 1
                && let Some(peer) = self.peers.get(&back)
                && peer.send(
                    Packet {
                        ttl: p.ttl - 1,
                        hops: p.hops + 1,
                        ..p
                    }
                    .encode(),
                )
            {
                self.pushes.record(Some(back), key, Some(from));
            }
            return Ok(None);
        }
        self.pushes.record(None, key, Some(from));
        Ok(self.ingest(p.id, key, format!("p{from}"), p.hops + 1, hits))
    }
    pub fn ingest(
        &mut self,
        id: Id,
        key: Key,
        via: String,
        hops: u8,
        offers: Vec<Offer>,
    ) -> Option<crate::Event> {
        let s = self
            .searches
            .iter_mut()
            .find(|s| s.ids.contains(&id) && s.status == "active")?;
        let before = s.hits.len();
        let public_key = hex::encode(key);
        for offer in offers {
            if s.hits.len() >= 1000 {
                break;
            }
            if s.exact.is_some_and(|hash| hash != offer.sha256) {
                continue;
            }
            if s.hits
                .iter()
                .any(|h| h.public_key == public_key && h.offer == offer)
            {
                continue;
            }
            s.files.insert((offer.sha256, offer.file_size));
            s.hits.push(Hit {
                offer,
                public_key: public_key.clone(),
                via_peer_key: via.clone(),
                query_hops: hops,
                query_id_hex: hex::encode(id),
                result_no: self.next_result,
            });
            self.next_result += 1;
        }
        let added = s.hits.len() - before;
        (added > 0).then_some(crate::Event::Results {
            search: s.number,
            source: key,
            added,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn router(ultra: bool) -> Router {
        Router::new([0; 32], ultra, Arc::default(), HashSet::new())
    }
    pub(super) fn add(r: &mut Router, id: u64, ultra: bool, word: &str) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel(32);
        let mut table = Table::default();
        table.add(word);
        r.peers.insert(
            id,
            Peer::new(
                id,
                [id as u8; 32],
                ultra,
                true,
                wire::LOCAL_SOFTWARE,
                table,
                tx,
            ),
        );
        rx
    }
    fn query(id: u8, ttl: u8, budget: u16) -> Vec<u8> {
        Packet {
            kind: QUERY,
            id: [id; 16],
            hops: 0,
            ttl,
            budget,
            data: &Query::new("kittens").unwrap().encode(),
            extensions: Default::default(),
        }
        .encode()
    }
    #[test]
    fn forwards_unknown_entries_verbatim_in_both_directions() -> Result<()> {
        let mut hub = router(true);
        let mut origin = add(&mut hub, 1, false, "");
        let mut source = add(&mut hub, 2, false, "kittens");
        let original = query(7, 2, 15);
        let mut p = wire::packet(&original)?;
        p.extensions.insert("z", &[0, 255])?;
        p.extensions.insert("A", &[])?;
        hub.receive(1, &p.encode())?;
        let forwarded = source.try_recv()?;
        let q = wire::packet(&forwarded)?;
        assert_eq!((q.ttl, q.hops, q.budget), (1, 1, 1));
        assert_eq!(q.extensions, p.extensions);
        let file = Offer {
            file_size: 1,
            file_name: "kittens".into(),
            sha256: [0; 32],
        };
        let reply = Packet {
            kind: HIT,
            id: p.id,
            hops: 0,
            ttl: 2,
            budget: 0,
            data: &wire::hits([2; 32], &[&file]),
            extensions: wire::Extensions::parse(b"\x01\0X\x11\0x\x00")?,
        };
        hub.receive(2, &reply.encode())?;
        let returned = origin.try_recv()?;
        let hit = wire::packet(&returned)?;
        assert_eq!((hit.ttl, hit.hops), (1, 1));
        assert_eq!(hit.extensions, reply.extensions);
        assert_eq!(hit.data, reply.data);
        Ok(())
    }
    #[test]
    fn short_terms_do_not_filter_five_byte_routes() {
        let mut r = router(true);
        let mut leaf = add(&mut r, 1, false, "birds");
        r.search("mp3", 1).unwrap();
        assert!(leaf.try_recv().is_ok());
        r.search("mp3 music", 1).unwrap();
        assert!(leaf.try_recv().is_err());
    }

    #[test]
    fn query_count_excludes_filtered_rounds() {
        let mut r = router(true);
        let mut leaf = add(&mut r, 1, false, "birds");
        r.search("audio", 3).unwrap();
        for _ in 0..2 {
            assert_eq!(r.searches[0].status, "active");
            r.searches[0].next.as_mut().unwrap().at = Instant::now();
            r.prune();
        }
        assert!(leaf.try_recv().is_err());
        assert_eq!(r.searches[0].queries_sent, Some(0));

        r.search("audio", 2).unwrap();
        r.peers.get_mut(&1).unwrap().table.add("audio");
        r.searches[1].next.as_mut().unwrap().at = Instant::now();
        r.prune();
        assert!(leaf.try_recv().is_ok());
        assert_eq!(r.searches[1].queries_sent, Some(1));
        assert_eq!(r.searches[1].status, "active");
    }
    #[test]
    fn terminal_filter_and_duplicate_suppression() {
        let mut r = router(true);
        let _sender = add(&mut r, 1, false, "birds");
        let mut match_mesh = add(&mut r, 2, true, "kittens");
        let mut miss_mesh = add(&mut r, 3, true, "puppies");
        let mut leaf = add(&mut r, 4, false, "kittens");
        r.receive(1, &query(1, 2, 12)).unwrap();
        assert!(match_mesh.try_recv().is_ok());
        assert!(miss_mesh.try_recv().is_err());
        assert!(leaf.try_recv().is_ok());
        r.receive(1, &query(1, 2, 12)).unwrap();
        assert!(leaf.try_recv().is_err());
        r.receive(1, &query(2, 3, 12)).unwrap();
        assert!(miss_mesh.try_recv().is_ok());
        r.refresh();
        assert!(r.aggregate.matches(&Query::new("kittens").unwrap().bits));
        assert!(!r.aggregate.matches(&Query::new("puppies").unwrap().bits));
        r.peers.remove(&4);
        r.refresh();
        assert!(!r.aggregate.matches(&Query::new("kittens").unwrap().bits));
    }
    #[test]
    fn terminal_leaves_and_exhausted_budgets() {
        let mut r = router(false);
        let _sender = add(&mut r, 1, true, "kittens");
        let mut rx = add(&mut r, 2, true, "kittens");
        r.receive(1, &query(1, 3, 16)).unwrap();
        assert!(rx.try_recv().is_err());
        r.ultra = true;
        r.receive(1, &query(2, 3, 1)).unwrap();
        assert!(rx.try_recv().is_err());
        let mut peers: Vec<_> = (3..143)
            .map(|id| add(&mut r, id, id < 43, "kittens"))
            .collect();
        peers.push(rx);
        r.receive(1, &query(3, 3, 64)).unwrap();
        let mut used = 1;
        let mut mesh = 0;
        for rx in &mut peers {
            if let Ok(data) = rx.try_recv() {
                let p = wire::packet(&data).unwrap();
                used += p.budget;
                mesh += usize::from(p.ttl == 2);
                assert_eq!(p.hops, 1)
            }
        }
        assert_eq!(used, 64);
        assert_eq!(mesh, policy::MESH_FANOUT);
    }
    #[test]
    fn exact_search_counts_peers_and_keeps_distinct_names_and_sizes() {
        let mut r = router(false);
        let mut rx = add(&mut r, 1, true, "song");
        r.search(&wire::urn([7; 32]), 3).unwrap();
        let id = wire::packet(&rx.try_recv().unwrap()).unwrap().id;
        let offer = |name: &str, size, hash| Offer {
            file_name: name.to_owned(),
            file_size: size,
            sha256: [hash; 32],
        };
        r.ingest(
            id,
            [1; 32],
            String::new(),
            1,
            vec![
                offer("song", 9, 7),
                offer("alias", 9, 7),
                offer("wrong", 9, 8),
                offer("other size", 10, 7),
            ],
        );
        for peer in 2..TARGET {
            r.ingest(
                id,
                [peer as u8; 32],
                String::new(),
                1,
                vec![offer("song", 9, 7)],
            );
        }
        assert!(!r.searches[0].reached_target());
        r.ingest(
            id,
            [TARGET as u8; 32],
            String::new(),
            1,
            vec![offer("song", 9, 7)],
        );
        let search = &r.searches[0];
        assert!(search.reached_target());
        let groups = crate::results::group(&search.hits);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].sources, TARGET);
        assert_eq!(groups[0].offers.len(), TARGET + 1);
        assert_eq!(groups[0].offers[0].offer.file_name, "song");
        assert_eq!(groups[1].offers[0].offer.file_size, 10);
    }

    #[test]
    fn expansion_stops_on_enough_unique_results_or_clear() {
        let mut r = router(false);
        let mut rx = add(&mut r, 1, true, "cats");
        let n = r.search("cats", 3).unwrap();
        let first = rx.try_recv().unwrap();
        let p = wire::packet(&first).unwrap();
        assert_eq!((p.ttl, p.budget), (1, 16));
        r.searches[0].next.as_mut().unwrap().at = Instant::now();
        r.prune();
        let second = rx.try_recv().unwrap();
        let q = wire::packet(&second).unwrap();
        assert_ne!(q.id, p.id);
        assert_eq!((q.ttl, q.budget), (2, 64));
        let offers: Vec<_> = (0..TARGET)
            .map(|i| Offer {
                file_name: format!("cats-{i}"),
                file_size: 99,
                sha256: [i as u8; 32],
            })
            .collect();
        for id in [p.id, q.id] {
            r.ingest(id, [1; 32], String::new(), 1, offers.clone());
        }
        assert_eq!(r.searches[0].hits.len(), TARGET);
        r.searches[0].next.as_mut().unwrap().at = Instant::now();
        r.prune();
        assert!(rx.try_recv().is_err());
        r.clear(n);
        assert!(r.routes.is_empty());
        let n = r.search("cats", 3).unwrap();
        r.clear(n);
        r.prune();
        assert_eq!(rx.len(), 1)
    }

    #[test]
    fn real_router_tree_respects_the_combined_limit() {
        // A fully saturated tree has no filtering or overlapping paths to
        // hide budget multiplication. Each delivery gets a fresh router.
        let mut origin = router(false);
        let mut parents: Vec<_> = (1..=3)
            .map(|id| add(&mut origin, id, true, "cats"))
            .collect();
        origin.search("cats", 3).unwrap();
        let mut sent = 0;
        for (round, (_, limit)) in ROUNDS.iter().enumerate() {
            if round > 0 {
                origin.searches[0].next.as_mut().unwrap().at = Instant::now();
                origin.prune();
            }
            let mut pending = VecDeque::new();
            for parent in &mut parents {
                pending.push_back(parent.try_recv().unwrap())
            }
            let mut used = pending.len();
            while let Some(frame) = pending.pop_front() {
                let mut hub = router(true);
                let _sender = add(&mut hub, 1, true, "cats");
                let children: Vec<_> = (2..=141)
                    .map(|id| add(&mut hub, id, id < 42, "cats"))
                    .collect();
                hub.receive(1, &frame).unwrap();
                for (i, mut child) in children.into_iter().enumerate() {
                    if let Ok(frame) = child.try_recv() {
                        used += 1;
                        if i < 40 {
                            pending.push_back(frame)
                        } else {
                            assert_eq!(wire::packet(&frame).unwrap().budget, 1)
                        }
                    }
                }
                assert!(used <= usize::from(*limit));
            }
            sent += used;
        }
        assert_eq!(sent, 336);
    }
}
