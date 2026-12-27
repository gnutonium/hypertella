use crate::{
    catalog::Catalog,
    downloads::Hit,
    qrp::Table,
    session::publish,
    transport::Key,
    wire::{self, HIT, Id, MAX_HITS, MAX_HOPS, Offer, QUERY, Query},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
pub struct Peer {
    pub id: u64,
    pub key: Key,
    pub ultra: bool,
    pub outbound: bool,
    pub table: Table,
    out: mpsc::Sender<Vec<u8>>,
    last: Instant,
    credits: f64,
}
impl Peer {
    pub fn new(
        id: u64,
        key: Key,
        ultra: bool,
        outbound: bool,
        table: Table,
        out: mpsc::Sender<Vec<u8>>,
    ) -> Self {
        Self {
            id,
            key,
            ultra,
            outbound,
            table,
            out,
            last: Instant::now(),
            credits: 40.0,
        }
    }
    fn allow(&mut self) -> bool {
        self.credits = (self.credits + self.last.elapsed().as_secs_f64() * 10.).min(40.);
        self.last = Instant::now();
        if self.credits < 1. {
            return false;
        }
        self.credits -= 1.;
        true
    }
    fn send(&self, data: Vec<u8>) {
        let _ = self.out.try_send(data);
    }
    pub fn update(&self, t: &Table) -> Result<()> {
        ensure!(self.out.capacity() >= 2, "slow peer");
        for frame in publish(t) {
            self.out
                .try_send(frame)
                .map_err(|_| anyhow::anyhow!("peer closed"))?
        }
        Ok(())
    }
}
struct Route {
    from: Option<u64>,
    created: Instant,
    remaining: usize,
}
pub struct Search {
    pub id: Id,
    pub number: u64,
    pub text: String,
    pub status: &'static str,
    pub hits: Vec<Hit>,
}
pub struct Router {
    pub local: Key,
    pub ultra: bool,
    pub peers: BTreeMap<u64, Peer>,
    pub blocked: HashSet<Key>,
    pub catalog: Arc<Catalog>,
    pub searches: Vec<Search>,
    pub aggregate: Table,
    routes: HashMap<Id, Route>,
    next_result: u64,
    next_search: u64,
}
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
            next_result: 1,
            next_search: 1,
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
    fn remember(&mut self, id: Id, from: Option<u64>) {
        if self.routes.len() >= 8192
            && let Some(old) = self
                .routes
                .iter()
                .min_by_key(|(_, r)| r.created)
                .map(|(id, _)| *id)
        {
            self.routes.remove(&old);
        }
        self.routes.insert(
            id,
            Route {
                from,
                created: Instant::now(),
                remaining: 1000,
            },
        );
    }
    pub fn prune(&mut self) {
        self.routes
            .retain(|_, r| r.created.elapsed() < Duration::from_secs(120));
        for s in &mut self.searches {
            if s.status == "active" && !self.routes.contains_key(&s.id) {
                s.status = "complete"
            }
        }
    }
    pub fn clear(&mut self, n: u64) {
        self.searches.retain(|s| {
            if s.number == n {
                self.routes.remove(&s.id);
                false
            } else {
                true
            }
        });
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
            hits: vec![],
        });
        (id, number)
    }
    pub fn search(&mut self, text: &str, ttl: u8) -> Result<u64> {
        ensure!(!self.peers.is_empty(), "no peers connected");
        ensure!(
            (1..=MAX_HOPS).contains(&ttl) && !text.trim().is_empty(),
            "invalid query"
        );
        let q = Query::new(text)?;
        let payload = q.encode()?;
        let (id, n) = self.create(text.into());
        self.remember(id, None);
        self.broadcast(
            None,
            &q,
            &wire::Packet {
                id,
                kind: QUERY,
                ttl,
                hops: 0,
                data: &payload,
            },
        );
        Ok(n)
    }
    fn broadcast(&self, from: Option<u64>, q: &Query, p: &wire::Packet<'_>) {
        if from.is_some() && !self.ultra {
            return;
        }
        let delta = u8::from(from.is_some());
        let hops = p.hops + delta;
        if hops >= MAX_HOPS {
            return;
        }
        for peer in self.peers.values() {
            if Some(peer.id) == from {
                continue;
            }
            // Leaves are terminal. Mesh QRP can prune only the final mesh
            // hop, since it covers one ultrapeer and its attached leaves.
            let ttl = if peer.ultra { p.ttl - delta } else { 1 };
            if ttl == 0 {
                continue;
            }
            if self.ultra && (!peer.ultra || ttl == 1) && !peer.table.matches(&q.terms) {
                continue;
            }
            peer.send(wire::encode(p.id, QUERY, ttl, hops, p.data))
        }
    }
    pub fn receive(&mut self, from: u64, bytes: &[u8]) -> Result<Option<String>> {
        let p = wire::packet(bytes)?;
        let sender = self.peers.get_mut(&from).context("unknown peer")?;
        match p.kind {
            QUERY => {
                if self.routes.contains_key(&p.id) || !sender.allow() {
                    return Ok(None);
                }
                let q = Query::parse(p.data)?;
                let hits: Vec<_> = self
                    .catalog
                    .files
                    .iter()
                    .filter(|s| s.matches(&q))
                    .take(MAX_HITS)
                    .map(|s| &s.offer)
                    .collect();
                if !hits.is_empty() {
                    sender.send(wire::encode(
                        p.id,
                        HIT,
                        p.hops + 1,
                        0,
                        &wire::hits(self.local, &hits),
                    ))
                }
                self.remember(p.id, Some(from));
                self.broadcast(Some(from), &q, &p);
                Ok(Some(format!("QUERY_RECEIVED p{from} {:?}", q.text)))
            }
            HIT => {
                let Some(route) = self.routes.get_mut(&p.id) else {
                    return Ok(None);
                };
                if route.from == Some(from) || route.created.elapsed() >= Duration::from_secs(120) {
                    return Ok(None);
                }
                let (key, hits) = wire::parse_hits(p.data)?;
                ensure!(p.hops != 0 || key == sender.key, "invalid source key");
                ensure!(sender.ultra || p.hops == 0, "leaf forwarded hit");
                if key == self.local
                    || self.blocked.contains(&key)
                    || hits.is_empty()
                    || hits.len() > route.remaining
                {
                    return Ok(None);
                }
                route.remaining -= hits.len();
                if let Some(back) = route.from {
                    if self.ultra
                        && p.ttl > 1
                        && let Some(peer) = self.peers.get(&back)
                    {
                        peer.send(wire::encode(p.id, HIT, p.ttl - 1, p.hops + 1, p.data))
                    }
                    return Ok(None);
                }
                let n = hits.len();
                self.ingest(p.id, key, format!("p{from}"), p.hops + 1, hits);
                Ok(Some(format!("QUERY_RESULT {n} from {}", hex::encode(key))))
            }
            _ => bail!("unknown descriptor"),
        }
    }
    pub fn ingest(&mut self, id: Id, key: Key, via: String, hops: u8, offers: Vec<Offer>) {
        if let Some(s) = self
            .searches
            .iter_mut()
            .find(|s| s.id == id && s.status == "active")
        {
            for offer in offers.into_iter().take(1000 - s.hits.len()) {
                let urns = offer.sha1_urn.clone().into_iter().collect();
                s.hits.push(Hit {
                    offer,
                    public_key: hex::encode(key),
                    via_peer_key: via.clone(),
                    query_hops: hops,
                    query_id_hex: hex::encode(id),
                    result_no: self.next_result,
                    urns,
                });
                self.next_result += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn add(r: &mut Router, id: u64, ultra: bool, word: &str) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel(32);
        let mut table = Table::default();
        table.add(word);
        r.peers
            .insert(id, Peer::new(id, [id as u8; 32], ultra, true, table, tx));
        rx
    }
    #[test]
    fn last_mesh_hop_uses_aggregate_only() {
        let mut r = Router::new([0; 32], true, Arc::default(), HashSet::new());
        let mut left = add(&mut r, 1, true, "cats");
        let mut right = add(&mut r, 2, true, "dogs");
        let mut leaf = add(&mut r, 3, false, "dogs");
        r.search("cats", 1).unwrap();
        assert!(left.try_recv().is_ok());
        assert!(right.try_recv().is_err());
        assert!(leaf.try_recv().is_err());
        r.search("cats", 2).unwrap();
        assert!(left.try_recv().is_ok());
        assert!(right.try_recv().is_ok());
        assert!(leaf.try_recv().is_err());
        let frame = wire::encode([4; 16], QUERY, 2, 0, b"\0\0cats\0");
        r.receive(1, &frame).unwrap();
        assert!(right.try_recv().is_err());
        let frame = wire::encode([5; 16], QUERY, 2, 0, b"\0\0dogs\0");
        r.receive(1, &frame).unwrap();
        let data = right.try_recv().unwrap();
        assert_eq!(wire::packet(&data).unwrap().ttl, 1);
        assert!(leaf.try_recv().is_ok());
        r.receive(1, &frame).unwrap();
        assert!(right.try_recv().is_err());
        r.refresh();
        assert!(r.aggregate.matches(&crate::qrp::words("dogs")));
        assert!(!r.aggregate.matches(&crate::qrp::words("cats")));
        r.peers.remove(&3);
        r.refresh();
        assert!(!r.aggregate.matches(&crate::qrp::words("dogs")));
    }
    #[test]
    fn leaf_never_forwards() {
        let mut r = Router::new([0; 32], false, Arc::default(), HashSet::new());
        let _left = add(&mut r, 1, true, "cats");
        let mut right = add(&mut r, 2, true, "cats");
        r.receive(1, &wire::encode([5; 16], QUERY, 3, 0, b"\0\0cats\0"))
            .unwrap();
        assert!(right.try_recv().is_err());
        r.search("unrelated", 4).unwrap();
        assert!(right.try_recv().is_ok());
    }
}
