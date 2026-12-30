//! Local capacity and hysteresis for automatic roles. No central elections.
use crate::{
    config::Config,
    routing::{Capacity, Router},
};
use std::time::{Duration, Instant};

const LEAF_RESERVE: u64 = 2 << 30;

pub fn capacity(router: &Router, cfg: &Config) -> Capacity {
    let mesh = router.peers.values().filter(|p| p.ultra).count();
    let leaves = router.peers.len() - mesh;
    let free = cfg
        .max_connections
        .saturating_sub(router.peers.len())
        .min(255);
    Capacity {
        mesh: cfg.ultra_limit(router.ultra).saturating_sub(mesh).min(free) as u8,
        leaves: if router.ultra {
            cfg.max_leaf_connections.saturating_sub(leaves).min(free) as u8
        } else {
            0
        },
    }
}
// Periodically admit a new ultrapeer into a full mesh. Otherwise a
// completely connected early cohort could stay isolated indefinitely.
pub fn replacement(router: &Router, cfg: &Config) -> Option<u64> {
    if !router.ultra || capacity(router, cfg).mesh > 0 {
        return None;
    }
    let mesh = router.peers.values().filter(|p| p.ultra);
    if mesh.clone().count() < 4 {
        return None;
    }
    mesh.min_by_key(|p| p.capacity.mesh).map(|p| p.id)
}
pub struct Election {
    since: Option<Instant>,
    delay: Duration,
}
impl Default for Election {
    fn default() -> Self {
        Self {
            since: None,
            delay: Duration::from_secs(rand::random_range(20..=90)),
        }
    }
}
impl Election {
    pub fn change_due(
        &mut self,
        router: &Router,
        now: Instant,
        bootstrap: bool,
        available: impl FnOnce() -> Option<u64>,
    ) -> bool {
        // Promote after sustained shortage, including a nonempty discovery
        // result whose peers all refuse connections. Keep serving attached leaves.
        let pressure = if router.ultra {
            router.peers.len() >= 3
                && router
                    .peers
                    .values()
                    .all(|p| p.ultra && p.capacity.leaves >= 8)
                && router.peers.values().any(|p| p.key < router.local)
        } else {
            router.peers.values().all(|p| p.capacity.leaves == 0)
        };
        if !pressure {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now);
        let elapsed = now.duration_since(since);
        if router.ultra {
            return elapsed >= Duration::from_secs(600) + self.delay;
        }
        if !bootstrap && elapsed < self.delay {
            return false;
        }
        // Restart the timer on a veto so a busy leaf won't probe on every tick.
        self.since = None;
        available().is_some_and(|bytes| bytes > LEAF_RESERVE)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::Peer;
    #[test]
    fn memory_gates_bootstrap_and_delayed_promotion() {
        let r = Router::new([9; 32], false, Default::default(), Default::default());
        let start = Instant::now();
        for available in [None, Some(0), Some(LEAF_RESERVE - 1), Some(LEAF_RESERVE)] {
            let mut e = Election::default();
            assert!(!e.change_due(&r, start, true, || available));
            assert!(!e.change_due(&r, start, false, || panic!("early probe")));
            let later = start + Duration::from_secs(100);
            assert!(!e.change_due(&r, later, false, || available));
            assert!(!e.change_due(&r, later, false, || panic!("immediate retry")));
            assert!(e.change_due(&r, later, true, || Some(LEAF_RESERVE + 1)));
        }
    }
    #[test]
    fn capacity_shortage_and_recovery() {
        let mut r = Router::new([9; 32], false, Default::default(), Default::default());
        let mut e = Election::default();
        let start = Instant::now();
        let later = start + Duration::from_secs(100);
        let plenty = || Some(2 * LEAF_RESERVE);
        assert!(!e.change_due(&r, start, false, plenty));
        assert!(e.change_due(&r, later, false, plenty));
        for id in 1..=3 {
            let (out, _) = tokio::sync::mpsc::channel(1);
            let mut p = Peer::new(
                id,
                [id as u8; 32],
                true,
                true,
                crate::wire::LOCAL_SOFTWARE,
                Default::default(),
                out,
            );
            p.capacity.leaves = 10;
            r.peers.insert(id, p);
        }
        assert!(!e.change_due(&r, later, false, plenty));
        for p in r.peers.values_mut() {
            p.capacity.leaves = 0
        }
        assert!(!e.change_due(&r, later, false, plenty));
        assert!(!e.change_due(&r, later + Duration::from_secs(100), false, || Some(0)));
        assert!(!e.change_due(&r, later + Duration::from_secs(101), false, plenty));
        assert!(e.change_due(&r, later + Duration::from_secs(201), false, plenty));
        r.ultra = true;
        let mut e = Election::default();
        for p in r.peers.values_mut() {
            p.capacity.leaves = 10
        }
        let no_probe = || panic!("demotion should ignore memory");
        assert!(!e.change_due(&r, start, false, no_probe));
        assert!(e.change_due(&r, start + Duration::from_secs(700), false, no_probe));
        let cfg = Config {
            max_ultrapeer_connections: Some(4),
            ..Config::default()
        };
        assert_eq!(replacement(&r, &cfg), None);
        let (out, _) = tokio::sync::mpsc::channel(1);
        r.peers.insert(
            4,
            Peer::new(
                4,
                [4; 32],
                true,
                true,
                crate::wire::LOCAL_SOFTWARE,
                Default::default(),
                out,
            ),
        );
        assert!(replacement(&r, &cfg).is_some());
        r.peers.get_mut(&1).unwrap().ultra = false;
        assert!(!e.change_due(&r, start + Duration::from_secs(701), false, no_probe));
    }
}
