use hypertella::transport::Transport;
use peeroxide_dht::hyperdht::{HyperDhtConfig, spawn};
use std::time::Duration;

#[tokio::test]
async fn simultaneous_connections() {
    tokio::time::timeout(Duration::from_secs(20), async {
        let rt = libudx::UdxRuntime::new().unwrap();
        let mut cfg = HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, _) = spawn(&rt, cfg).await.unwrap();
        let nodes = Some(vec![format!(
            "127.0.0.1:{}",
            root.local_port().await.unwrap()
        )]);
        let (a, mut rx) = Transport::start(rand::random(), nodes.clone(), 32)
            .await
            .unwrap();
        a.discover(true).await.unwrap();
        let (b, _rx) = Transport::start(rand::random(), nodes, 32).await.unwrap();
        assert!(b.discover(true).await.unwrap().contains(&a.key()));
        let mut streams = vec![];
        for n in 1..=3 {
            let mut c = b.connect(a.key(), Duration::from_secs(5)).await.unwrap();
            let mut s = rx.recv().await.unwrap();
            assert_eq!(s.remote_public_key, b.key());
            for (conn, limit) in [(&c, 1024 * 1024), (&s, 256 * 1024)] {
                assert_eq!(conn.stream.get_ref().read_buffer_limit(), Some(limit));
                assert_eq!(conn.stream.get_ref().write_buffer_limit(), Some(limit));
            }
            c.stream.write(&[n; 10000]).await.unwrap();
            assert_eq!(s.stream.read().await.unwrap().unwrap(), vec![n; 10000]);
            streams.push((c, s));
        }
        a.stop().await;
        b.stop().await;
        root.destroy().await.unwrap();
    })
    .await
    .unwrap()
}

use hypertella::{
    config::{Mode, Profile},
    node::Node,
};
use std::{fs, path::Path};
fn profile(root: &Path, name: &str, mode: Mode, bootstrap: String) -> Profile {
    let mut p = Profile::load(&root.join(name).join("hypertella.json")).unwrap();
    let cfg = &mut p.doc.config;
    cfg.bootstrap = Some(vec![bootstrap]);
    cfg.mode = mode;
    cfg.max_ultrapeer_connections = Some(1);
    p.save().unwrap();
    p
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn routed_search_and_native_transfer() {
    routed_transfer(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn three_hop_push_when_source_cannot_accept_connections() {
    routed_transfer(true).await;
}

async fn routed_transfer(require_push: bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        let rt = libudx::UdxRuntime::new().unwrap();
        let mut cfg = HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, stalled) = spawn(&rt, cfg).await.unwrap();
        let bs = format!("127.0.0.1:{}", root.local_port().await.unwrap());
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut nodes: Vec<Node> = vec![];
        let bytes: Vec<u8> = (0..1500000).map(|i| (i % 251) as u8).collect();
        for (name, mode, parent) in [
            ("left", Mode::Ultra, None),
            ("right", Mode::Ultra, Some(0)),
            ("seeker", Mode::Leaf, Some(0)),
            ("source", Mode::Leaf, Some(1)),
            ("unrelated", Mode::Leaf, Some(1)),
        ] {
            let p = profile(dir, name, mode, bs.clone());
            if name == "source" {
                fs::write(p.shared.join("needle.bin"), &bytes).unwrap()
            }
            if name == "unrelated" {
                fs::write(p.shared.join("nee eed edl dle.txt"), b"haystack").unwrap()
            }
            let mut node = Node::start(p).await.unwrap();
            if let Some(i) = parent {
                node.connect(nodes[i].router.local).unwrap();
            }
            nodes.push(node);
            for _ in 0..12 {
                pump(&mut nodes).await;
            }
        }
        for _ in 0..100 {
            pump(&mut nodes).await;
            if nodes[0].router.peers.len() == 2 && nodes[1].router.peers.len() == 3 {
                break;
            }
        }
        assert_eq!(
            nodes
                .iter()
                .map(|n| n.router.peers.len())
                .collect::<Vec<_>>(),
            [2, 3, 1, 1, 1]
        );
        let source = nodes[3].router.local;
        // The outgoing TTL at the first ultrapeer will be one. It must
        // already have the remote aggregate, including the source leaf.
        for _ in 0..300 {
            if nodes[0].router.peers.values().any(|p| {
                p.ultra
                    && p.table
                        .matches(&hypertella::wire::Query::new("needle").unwrap().bits)
            }) {
                break;
            }
            pump(&mut nodes).await;
        }
        let bits = hypertella::wire::Query::new("needle").unwrap().bits;
        assert!(
            nodes[0]
                .router
                .peers
                .values()
                .any(|p| p.ultra && p.table.matches(&bits))
        );
        let search = nodes[2].router.search("needle", 2).unwrap();
        for _ in 0..300 {
            let logs = pump(&mut nodes).await;
            assert!(
                !logs[4].contains("QUERY_RECEIVED"),
                "unrelated leaf saw query"
            );
            if !nodes[2].router.searches[0].hits.is_empty() {
                break;
            }
        }
        let seeker = &mut nodes[2];
        let s = &seeker.router.searches[0];
        assert_eq!(s.number, search);
        assert_eq!(s.hits.len(), 1);
        let hit = s.hits[0].clone();
        assert_eq!(hit.public_key, hex::encode(source));
        assert_eq!(hit.query_hops, 3);
        assert_eq!(
            hit.offer.sha256,
            hypertella::catalog::digest(
                fs::File::open(dir.join("source/downloads/needle.bin")).unwrap()
            )
            .unwrap()
        );
        assert_eq!(seeker.router.stats.sent, 2);
        let target = peeroxide_dht::crypto::hash(&source);
        if require_push {
            // Hold source handshakes at the only DHT forwarder. A source
            // announcement cannot overwrite a registered local listener.
            root.register_server(&target);
        }
        let hash = hit.offer.sha256;
        let partial = dir.join("partial.bin");
        fs::write(&partial, &bytes[..12345]).unwrap();
        let id = seeker
            .queue
            .enqueue(&seeker.profile, hit, Some(&partial))
            .unwrap();
        seeker.queue.action(&id, "pause").await.unwrap();
        seeker.queue.action(&id, "resume").await.unwrap();
        let (hubs, leaves) = nodes.split_at_mut(2);
        let (seeker, others) = leaves.split_first_mut().unwrap();
        tokio::select! {
            result = seeker.browse(source) => result.unwrap(),
            _ = async { loop { pump(hubs).await; pump(others).await; } } => unreachable!(),
        };
        assert_eq!(nodes[2].router.searches[1].hits.len(), 1);
        for _ in 0..300 {
            pump(&mut nodes).await;
            if nodes[2].queue.store.jobs[0].status == "complete" {
                break;
            }
        }
        let j = &nodes[2].queue.store.jobs[0];
        assert_eq!(j.status, "complete", "{:?}", j.error);
        assert!(fs::read(&partial).unwrap() == bytes);
        assert_eq!(nodes[2].router.peers.len(), 1);
        let urn = hypertella::wire::urn(hash);
        nodes[2].router.search(&urn, 2).unwrap();
        for _ in 0..300 {
            pump(&mut nodes).await;
            if !nodes[2].router.searches[2].hits.is_empty() {
                break;
            }
        }
        let seeker = &mut nodes[2];
        let h = seeker.router.searches[2].hits[0].clone();
        assert_eq!(h.offer.sha256, hash);
        // A corrupt prefix must fail verification even if the resumed tail is valid.
        let bad = dir.join("wrong-prefix.bin");
        fs::write(&bad, b"bad prefix").unwrap();
        seeker
            .queue
            .enqueue(&seeker.profile, h, Some(&bad))
            .unwrap();
        for _ in 0..300 {
            pump(&mut nodes).await;
            if nodes[2].queue.store.jobs[1].status == "verification_failed" {
                break;
            }
        }
        assert_eq!(nodes[2].queue.store.jobs[1].status, "verification_failed");
        if require_push {
            assert!(stalled.len() >= 3, "expected browse and both GET dials");
        }
        for n in &mut nodes {
            n.stop().await.unwrap()
        }
        root.destroy().await.unwrap();
    })
    .await
    .unwrap()
}
async fn pump(nodes: &mut [Node]) -> Vec<String> {
    let mut logs = vec![];
    for (i, n) in nodes.iter_mut().enumerate() {
        let log = n.tick().await.unwrap().join(" ");
        if !log.is_empty() {
            eprintln!("{i} {log}")
        }
        logs.push(log)
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    logs
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn auto_discovery_qrp_updates_and_restart() {
    tokio::time::timeout(Duration::from_secs(25), async {
        let rt = libudx::UdxRuntime::new().unwrap();
        let mut cfg = HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, _) = spawn(&rt, cfg).await.unwrap();
        let bs = format!("127.0.0.1:{}", root.local_port().await.unwrap());
        let tmp = tempfile::tempdir().unwrap();
        // Keep the fixture usable on low-memory hosts. Election tests inject
        // available RAM to cover both automatic bootstrap and delayed promotion.
        let mut a = profile(tmp.path(), "alice", Mode::Ultra, bs.clone());
        a.doc.config.max_leaf_connections = 1;
        a.save().unwrap();
        let b = profile(tmp.path(), "bob", Mode::Auto, bs);
        let mut nodes = vec![Node::start(a).await.unwrap()];
        for _ in 0..40 {
            pump(&mut nodes).await;
        }
        assert!(nodes[0].router.ultra);
        nodes.push(Node::start(b).await.unwrap());
        for _ in 0..300 {
            pump(&mut nodes).await;
            if nodes.iter().all(|n| n.router.peers.len() == 1) {
                break;
            }
        }
        assert!(!nodes[1].router.ultra);
        assert_eq!(nodes[0].router.peers.len(), 1);
        fs::write(nodes[1].profile.shared.join("spaces here.txt"), b"abcd").unwrap();
        nodes[1].rescan().await.unwrap();
        let terms = hypertella::wire::Query::new("spaces").unwrap().bits;
        // Leaf publication and aggregate publication can each wait one interval.
        for _ in 0..300 {
            pump(&mut nodes).await;
            if nodes[0].router.aggregate.matches(&terms) {
                break;
            }
        }
        assert!(nodes[0].router.aggregate.matches(&terms));
        assert_eq!(
            nodes[1]
                .router
                .peers
                .values()
                .next()
                .unwrap()
                .capacity
                .leaves,
            0
        );
        nodes[1].profile.save().unwrap();
        let saved = fs::read_to_string(&nodes[1].profile.file).unwrap();
        assert!(!saved.contains(&hex::encode(nodes[0].router.local)));
        nodes[0].router.search("spaces", 3).unwrap();
        for _ in 0..100 {
            pump(&mut nodes).await;
            if !nodes[0].router.searches[0].hits.is_empty() {
                break;
            }
        }
        let alice = &mut nodes[0];
        let h = alice.router.searches[0].hits[0].clone();
        let key = alice.router.local;
        let config = alice.profile.file.clone();
        let id = alice.queue.enqueue(&alice.profile, h, None).unwrap();
        alice.queue.action(&id, "pause").await.unwrap();
        alice.stop().await.unwrap();
        nodes[0] = Node::start(Profile::load(&config).unwrap()).await.unwrap();
        assert_eq!(nodes[0].router.local, key);
        assert_eq!(nodes[0].queue.store.jobs[0].status, "paused");
        nodes[0].queue.action(&id, "resume").await.unwrap();
        for _ in 0..200 {
            pump(&mut nodes).await;
            if nodes[0].queue.store.jobs[0].status == "complete" {
                break;
            }
        }
        let job = &nodes[0].queue.store.jobs[0];
        assert_eq!(job.status, "complete", "{:?}", job.error);
        assert_eq!(fs::read(&job.dest_path).unwrap(), b"abcd");
        assert!(!job.incomplete_path.exists());
        let bob = nodes[1].router.local;
        nodes[0].block(bob, true).await.unwrap();
        assert!(nodes[0].connect(bob).is_err());
        assert!(nodes[0].browse(bob).await.is_err());
        assert!(nodes[0].router.peers.is_empty());
        for n in &mut nodes {
            n.stop().await.unwrap()
        }
        root.destroy().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_unanswered_lookup_is_not_an_empty_network() {
    let (net, _rx) = Transport::start(rand::random(), Some(vec![]), 4)
        .await
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), net.discover(false))
        .await
        .unwrap();
    net.stop().await;
    assert!(result.is_err());
}
