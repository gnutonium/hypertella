//! A PUSH follows a recent HIT in the opposite direction. Forwarders
//! never dial anyone and never carry file data.
use super::{Bucket, Id, Key, LIFETIME, Packet, Router, wire};
use anyhow::{Context, Result, ensure};
use peeroxide_dht::hyperdht::KeyPair;
use std::{
    collections::VecDeque,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const MAX_ROUTES: usize = 8192;

struct Route {
    created: Instant,
    // None denotes this node. Link IDs are never reassigned.
    toward_requester: Option<u64>,
    source: Key,
    toward_source: Option<u64>,
}

pub(super) struct Routes {
    recent: VecDeque<Route>,
    seen: VecDeque<(Instant, Id)>,
    callbacks: Bucket,
}

impl Default for Routes {
    fn default() -> Self {
        Self {
            recent: VecDeque::new(),
            seen: VecDeque::new(),
            callbacks: Bucket::new(2.),
        }
    }
}

impl Routes {
    pub fn record(
        &mut self,
        toward_requester: Option<u64>,
        source: Key,
        toward_source: Option<u64>,
    ) {
        if self.recent.len() == MAX_ROUTES {
            self.recent.pop_front();
        }
        self.recent.push_back(Route {
            created: Instant::now(),
            toward_requester,
            source,
            toward_source,
        });
    }

    fn find(&self, from: Option<u64>, source: Key) -> Option<&Route> {
        self.recent
            .iter()
            .rev()
            .take_while(|r| r.created.elapsed() < LIFETIME)
            .find(|r| r.toward_requester == from && r.source == source)
    }

    pub fn prune(&mut self) {
        while self
            .recent
            .front()
            .is_some_and(|r| r.created.elapsed() >= LIFETIME)
        {
            self.recent.pop_front();
        }
        while self
            .seen
            .front()
            .is_some_and(|(t, _)| t.elapsed() > 2 * LIFETIME)
        {
            self.seen.pop_front();
        }
    }

    fn fresh(&mut self, id: Id) -> bool {
        if self.seen.iter().any(|(_, prior)| *prior == id) {
            return false;
        }
        self.seen.push_back((Instant::now(), id));
        true
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Router {
    pub(crate) fn send_push(&self, source: Key, identity: &KeyPair) -> Option<Id> {
        if self.blocked.contains(&source) || self.local == source {
            return None;
        }
        let next = self
            .peers
            .values()
            .find(|peer| peer.key == source)
            .or_else(|| {
                self.peers
                    .get(&self.pushes.find(None, source)?.toward_source?)
            })?;
        let mut id: Id = rand::random();
        id[..8].copy_from_slice(&now().to_le_bytes());
        let data = wire::Push::encode(id, source, identity);
        let packet = Packet {
            kind: wire::PUSH,
            id,
            hops: 0,
            ttl: wire::MAX_HOPS,
            budget: 0,
            data: &data,
            extensions: Default::default(),
        };
        next.send(packet.encode()).then_some(id)
    }

    pub(crate) fn receive_push(&mut self, from: u64, bytes: &[u8]) -> Result<Option<(Key, Id)>> {
        let packet = wire::packet(bytes)?;
        ensure!(packet.kind == wire::PUSH, "expected push");
        let push = wire::Push::parse(packet.data)?;
        let (source, requester) = (push.source, push.requester);
        let sender = self.peers.get_mut(&from).context("unknown peer")?;
        ensure!(
            if packet.hops == 0 {
                requester == sender.key
            } else {
                sender.ultra
            },
            "invalid push origin"
        );
        let time = u64::from_le_bytes(packet.id[..8].try_into().unwrap());
        if !sender.queries.allow()
            || now().abs_diff(time) > LIFETIME.as_secs()
            || requester == self.local
            || source == requester
            || self.blocked.contains(&requester)
            || self.blocked.contains(&source)
        {
            return Ok(None);
        }
        let route = self.pushes.find(Some(from), source);
        if source != self.local {
            if self.ultra
                && packet.ttl > 1
                && let Some(next) = route.and_then(|r| r.toward_source)
                && next != from
                && let Some(peer) = self.peers.get(&next)
                && self.forward.allow()
            {
                peer.send(
                    Packet {
                        ttl: packet.ttl - 1,
                        hops: packet.hops + 1,
                        ..packet
                    }
                    .encode(),
                );
            }
            return Ok(None);
        }
        // Only the named source can dial, and only the signer. No peer
        // supplies an IP address or selects a third party for the dial.
        if (packet.hops == 0 || route.is_some())
            && self.pushes.callbacks.allow()
            && push.verify(packet.id)
            && self.pushes.fresh(packet.id)
        {
            return Ok(Some((requester, packet.id)));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::tests::{add, router};

    #[test]
    fn callback_requires_a_fresh_signature_and_expected_origin() {
        let requester = KeyPair::generate();
        let mut origin = router(false);
        origin.local = requester.public_key;
        let mut frames = add(&mut origin, 1, true, "");
        let mut source = router(true);
        source.local = [1; 32];
        let _link = add(&mut source, 2, false, "");
        let id = origin.send_push(source.local, &requester).unwrap();
        let mut frame = frames.try_recv().unwrap();
        assert!(source.receive_push(2, &frame).is_err(), "wrong first hop");
        source.peers.get_mut(&2).unwrap().key = requester.public_key;
        *frame.last_mut().unwrap() ^= 1;
        assert!(source.receive_push(2, &frame).unwrap().is_none());
        *frame.last_mut().unwrap() ^= 1;
        source.blocked.insert(requester.public_key);
        assert!(source.receive_push(2, &frame).unwrap().is_none());
        source.blocked.clear();
        assert_eq!(
            source.receive_push(2, &frame).unwrap(),
            Some((requester.public_key, id))
        );
        assert!(source.receive_push(2, &frame).unwrap().is_none(), "replay");

        let expired = [0; 16];
        let stale = Packet {
            id: expired,
            data: &wire::Push::encode(expired, source.local, &requester),
            ..wire::packet(&frame).unwrap()
        }
        .encode();
        assert!(source.receive_push(2, &stale).unwrap().is_none());
    }

    #[test]
    fn only_the_hit_path_can_forward_and_only_until_expiry() {
        let requester = KeyPair::generate();
        let mut hub = router(true);
        let _upstream = add(&mut hub, 1, true, "");
        let _unrelated = add(&mut hub, 2, true, "");
        let mut downstream = add(&mut hub, 3, false, "");
        let mut id = [1; 16];
        id[..8].copy_from_slice(&now().to_le_bytes());
        let mut frame = Packet {
            id,
            ttl: 3,
            hops: 1,
            kind: wire::PUSH,
            budget: 0,
            data: &wire::Push::encode(id, [3; 32], &requester),
            extensions: wire::Extensions::parse(b"\x11\0x\xff").unwrap(),
        }
        .encode();
        hub.pushes.record(Some(1), [3; 32], Some(3));
        hub.receive_push(2, &frame).unwrap();
        frame[3] = 1;
        hub.receive_push(1, &frame).unwrap();
        assert!(downstream.is_empty());
        frame[3] = 3;
        hub.receive_push(1, &frame).unwrap();
        let forwarded = downstream.try_recv().unwrap();
        assert_eq!(&forwarded[..5], &[wire::PUSH, 4, 0, 2, 2]);
        assert_eq!(&forwarded[5..], &frame[5..]);
        hub.pushes.recent[0].created -= LIFETIME;
        hub.receive_push(1, &frame).unwrap();
        assert!(downstream.is_empty());
        hub.prune();
        assert!(hub.pushes.recent.is_empty());
    }
}
