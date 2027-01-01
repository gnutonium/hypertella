//! Offline, seeded search model. No profiles, files, network, or wall clock.
use hypertella::policy::{ROUNDS, TARGET, split};
use rand::{Rng, SeedableRng, rngs::StdRng, seq::SliceRandom};
use std::collections::{HashSet, VecDeque};

struct Overlay {
    mesh: Vec<Vec<usize>>,
    leaves: Vec<Vec<usize>>,
    parents: Vec<Vec<usize>>,
}
impl Overlay {
    fn new(n: usize, rng: &mut StdRng) -> Self {
        // Three independent balanced assignments, at most 99 leaves per hub.
        let hubs = n.div_ceil(33);
        let mut leaves = vec![vec![]; hubs];
        let mut parents = vec![vec![]; n];
        let mut ids: Vec<_> = (0..n).collect();
        for _ in 0..3 {
            ids.shuffle(rng);
            for (i, &id) in ids.iter().enumerate() {
                let hub = i % hubs;
                if !parents[id].contains(&hub) {
                    parents[id].push(hub);
                    leaves[hub].push(id)
                }
            }
        }
        let mut mesh = vec![vec![]; hubs];
        ids.truncate(hubs);
        for (i, id) in ids.iter_mut().enumerate() {
            *id = i
        }
        // Union of shuffled rings gives a connected mesh of degree <= 40.
        for _ in 0..20 {
            ids.shuffle(rng);
            for i in 0..hubs {
                let (a, b) = (ids[i], ids[(i + 1) % hubs]);
                if !mesh[a].contains(&b) {
                    mesh[a].push(b);
                    mesh[b].push(a)
                }
            }
        }
        Self {
            mesh,
            leaves,
            parents,
        }
    }
}
struct Scenario {
    copies: HashSet<usize>,
    potential: Vec<bool>,
    false_positive: f64,
    offline: f64,
}
#[derive(Default)]
struct Stats {
    messages: usize,
    duplicates: usize,
    hits: usize,
    success: usize,
    peak: usize,
}
fn search(
    net: &Overlay,
    scenario: &Scenario,
    rng: &mut StdRng,
    stats: &mut Stats,
    load: &mut [usize],
) {
    let seeker = rng.random_range(0..net.parents.len());
    let mut found = HashSet::new();
    let mut sent = 0;
    for (ttl, budget) in ROUNDS {
        let mut queue = VecDeque::new();
        let mut seen = HashSet::new();
        let mut delivered = HashSet::new();
        let mut used = 0;
        let parents = &net.parents[seeker];
        for (&hub, credit) in parents.iter().zip(split(budget, 0, parents.len()).mesh) {
            queue.push_back((hub, None, ttl, credit))
        }
        while let Some((hub, from, ttl, credit)) = queue.pop_front() {
            used += 1;
            if rng.random_bool(scenario.offline) {
                continue;
            }
            if !seen.insert(hub) {
                stats.duplicates += 1;
                continue;
            }
            load[hub] += 1;
            let mut mesh: Vec<_> = net.mesh[hub]
                .iter()
                .copied()
                .filter(|&id| {
                    ttl > 1
                        && Some(id) != from
                        && (ttl > 2
                            || scenario.potential[id]
                            || rng.random_bool(scenario.false_positive))
                })
                .collect();
            let mut leaves: Vec<_> = net.leaves[hub]
                .iter()
                .copied()
                .filter(|&id| {
                    id != seeker
                        && (scenario.copies.contains(&id)
                            || rng.random_bool(scenario.false_positive))
                })
                .collect();
            mesh.shuffle(rng);
            leaves.shuffle(rng);
            let plan = split(credit - 1, leaves.len(), mesh.len());
            for (id, b) in mesh.into_iter().zip(plan.mesh) {
                queue.push_back((id, Some(hub), ttl - 1, b))
            }
            for id in leaves.into_iter().take(plan.leaves) {
                used += 1;
                if !delivered.insert(id) {
                    stats.duplicates += 1
                }
                if scenario.copies.contains(&id) && !rng.random_bool(scenario.offline) {
                    found.insert(id);
                }
            }
        }
        assert!(used <= usize::from(budget));
        sent += used;
        if found.len() >= TARGET {
            break;
        }
    }
    stats.peak = stats.peak.max(sent);
    stats.messages += sent;
    stats.hits += found.len();
    stats.success += usize::from(!found.is_empty());
}
fn main() {
    let mut rng = StdRng::seed_from_u64(42);
    let mut args = std::env::args().skip(1);
    let n: usize = args.next().map(|s| s.parse().unwrap()).unwrap_or(100_000);
    let runs: usize = args.next().map(|s| s.parse().unwrap()).unwrap_or(1000);
    assert!(n >= 1000 && runs > 0);
    let net = Overlay::new(n, &mut rng);
    println!(
        "{n} leaves, {} ultrapeers, {runs} searches per scenario",
        net.mesh.len()
    );
    for (copies, false_positive, offline) in [
        (n / 10, 0.01, 0.),
        (n / 1000, 0.01, 0.),
        (1, 0.01, 0.),
        (n / 1000, 1., 0.1),
        (0, 1., 0.),
    ] {
        let copies: HashSet<_> = (0..copies).collect();
        let potential = net
            .leaves
            .iter()
            .map(|group| group.iter().any(|id| copies.contains(id)))
            .collect();
        let scenario = Scenario {
            copies,
            potential,
            false_positive,
            offline,
        };
        let mut stats = Stats::default();
        let mut load = vec![0; net.mesh.len()];
        for _ in 0..runs {
            search(&net, &scenario, &mut rng, &mut stats, &mut load)
        }
        println!(
            "copies={} false_positive={false_positive} loss={offline} success={:.1}% avg_hits={:.2} avg_queries={:.1} peak={} duplicates={:.1}% max_hub_visits={}",
            scenario.copies.len(),
            100. * stats.success as f64 / runs as f64,
            stats.hits as f64 / runs as f64,
            stats.messages as f64 / runs as f64,
            stats.peak,
            100. * stats.duplicates as f64 / stats.messages as f64,
            load.iter().max().unwrap()
        );
    }
}
