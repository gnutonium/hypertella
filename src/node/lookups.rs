//! Find sources for hash-only downloads without occupying transfer slots.
//! Retry after discovery and routing tables have had a chance to converge.
use crate::{
    Profile,
    downloads::{LookupState, PendingDownload, Queue},
    policy::{LINK_ATTEMPTS, LINK_WAIT},
    routing::Router,
    wire::{Hash, MAX_HOPS, urn},
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const MAX_ACTIVE: usize = 3;

#[derive(Default)]
pub(crate) struct Lookups {
    next: Option<Instant>,
    scanned: bool,
    active: HashMap<Hash, (u64, Instant)>,
}

fn retry(p: &mut PendingDownload, now: Instant, reason: String) {
    p.attempts += 1;
    let seconds = (30 << p.attempts.saturating_sub(u32::from(LINK_ATTEMPTS)).min(4)).min(300);
    p.state = LookupState::Retry {
        at: now + Duration::from_secs(seconds),
        reason,
    };
}

impl Lookups {
    pub fn offers_changed(&mut self) {
        self.scanned = false;
    }

    pub fn contains(&self, number: u64) -> bool {
        self.active.values().any(|(n, _)| *n == number)
    }

    pub fn poll(
        &mut self,
        router: &mut Router,
        queue: &mut Queue,
        profile: &Profile,
        now: Instant,
    ) {
        if (self.active.is_empty() && queue.store.pending.is_empty())
            || self.next.is_some_and(|t| now < t)
        {
            return;
        }
        self.next = Some(now + Duration::from_millis(500));
        for p in &mut queue.store.pending {
            if let LookupState::Retry { at, .. } = p.state
                && at <= now
            {
                p.state = LookupState::Waiting;
                self.scanned = false;
            }
        }
        if !self.scanned {
            Self::resolve_offers(router, queue, profile, now);
            self.scanned = true;
        }
        self.retire(router, queue, now);
        if router.peers.is_empty() {
            return;
        }
        let mut waiting: Vec<_> = queue
            .store
            .pending
            .iter_mut()
            .filter(|p| !p.paused && matches!(p.state, LookupState::Waiting))
            .collect();
        waiting.sort_by_key(|p| p.attempts);
        for p in waiting.into_iter().take(MAX_ACTIVE - self.active.len()) {
            match router.search(&urn(p.sha256), MAX_HOPS - 1) {
                Ok(number) => {
                    self.active.insert(p.sha256, (number, now + LINK_WAIT));
                    p.state = LookupState::Searching;
                }
                Err(e) => retry(p, now, e.to_string()),
            }
        }
    }

    fn retire(&mut self, router: &mut Router, queue: &mut Queue, now: Instant) {
        let connected = !router.peers.is_empty();
        self.active.retain(|hash, &mut (number, until)| {
            let item = queue.store.pending.iter_mut().find(|p| p.sha256 == *hash);
            if let Some(p) = item {
                if !p.paused && matches!(p.state, LookupState::Searching) {
                    if connected && now < until {
                        return true;
                    }
                    p.state = LookupState::Waiting;
                    if connected {
                        if p.attempts + 1 < u32::from(LINK_ATTEMPTS) {
                            p.attempts += 1;
                        } else {
                            retry(p, now, "No matching source yet".into());
                        }
                    }
                }
            } else if now < until
                && queue
                    .store
                    .jobs
                    .iter()
                    .any(|j| j.sha256 == *hash && matches!(j.status.as_str(), "queued" | "active"))
            {
                // Leave the routes alive for additional sources.
                return true;
            }
            router.clear(number);
            false
        });
    }

    fn resolve_offers(router: &Router, queue: &mut Queue, profile: &Profile, now: Instant) {
        // A browse or an unrelated search can also supply the missing offer.
        let mut needed = HashMap::new();
        for p in &mut queue.store.pending {
            if p.paused {
                continue;
            }
            needed.insert(p.sha256, None);
        }
        if needed.is_empty() {
            return;
        }
        let hits = || router.searches.iter().flat_map(|s| &s.hits);
        for hit in hits() {
            if let Some(slot) = needed.get_mut(&hit.offer.sha256)
                && slot.is_none()
                && !profile.cfg().blocked_keys.contains(&hit.public_key)
            {
                *slot = Some(hit);
            }
        }
        for hit in needed.into_values().flatten() {
            let hash = hit.offer.sha256;
            if let Err(error) =
                queue.enqueue_with_sources(profile, hit.clone(), None, false, hits())
                && let Some(p) = queue.store.pending.iter_mut().find(|p| p.sha256 == hash)
            {
                retry(p, now, error.to_string());
            }
        }
    }
}
