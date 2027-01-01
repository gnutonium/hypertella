//! Exercise the public API as an application, without a terminal or manual ticks.
use hypertella::{Client, Config, Event, Mode, Profile, Result};
use std::{
    fs,
    time::{Duration, Instant},
};

#[test]
fn ordinary_thread_can_poll_and_reopen() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("player.json");
    let config = Config {
        mode: Mode::Leaf,
        bootstrap: Some(vec![]),
        ..Config::default()
    };
    let profile = Profile::configure(&path, config)?;
    let shared = profile.shared.clone();
    let mut client = Client::start(profile)?;
    let key = client.public_key();
    assert!(client.search("jazz").wait().is_err());
    let mut request = client.status();
    let start = Instant::now();
    loop {
        if let Some(status) = request.try_recv() {
            let status = status?;
            assert_eq!(status.public_key, key);
            assert!(!status.ultra);
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    while client.status().wait()?.scan_progress.is_some() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    let before = client.shares().wait()?;
    fs::write(shared.join("recording.mp3"), b"test")?;
    client.rescan().wait()?;
    loop {
        if let Some(Event::ScanComplete { files: 1 }) = client.try_event()? {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(before.files.is_empty());
    assert_eq!(
        client.shares().wait()?.files[0].offer.file_name,
        "recording.mp3"
    );
    client.block([3; 32]).wait()?;
    client.shutdown()?;
    let client = Client::open(&path)?;
    assert_eq!(client.public_key(), key);
    assert_eq!(client.blocked().wait()?, [[3; 32]]);
    client.unblock([3; 32]).wait()?;
    client.shutdown()
}

#[tokio::test]
async fn failed_browse_keeps_the_error_with_the_search() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let profile = Profile::configure(
        &tmp.path().join("settings.json"),
        Config {
            bootstrap: Some(vec![]),
            connect_timeout_ms: 100,
            ..Config::default()
        },
    )?;
    let client = Client::start(profile)?;
    let error = client.browse([7; 32]).await.unwrap_err();
    let searches = client.searches().await?;
    assert_eq!(searches[0].status, "failed");
    assert_eq!(searches[0].error, Some(format!("{error:#}")));
    assert_eq!(searches[0].queries_sent, None);
    client.shutdown()
}

#[tokio::test]
async fn two_clients_search_browse_and_download() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        use peeroxide_dht::hyperdht::{HyperDhtConfig, spawn};
        let runtime = libudx::UdxRuntime::new()?;
        let mut cfg = HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, _) = spawn(&runtime, cfg).await?;
        let local = format!("127.0.0.1:{}", root.local_port().await?);
        let tmp = tempfile::tempdir()?;
        let profile = |name: &str, mode| {
            Profile::configure(
                &tmp.path().join(name).join("settings.json"),
                Config {
                    mode,
                    bootstrap: Some(vec![local.clone()]),
                    ..Config::default()
                },
            )
        };
        let source = profile("source", Mode::Ultra)?;
        let bytes = vec![42; 200_000];
        fs::write(source.shared.join("trumpet.mp3"), &bytes)?;
        let mut source = Client::start(source)?;
        while !matches!(source.event().await?, Event::ScanComplete { files: 1 }) {}
        let mut player = Client::start(profile("player", Mode::Leaf)?)?;
        player.connect(source.public_key()).await?;
        while !matches!(player.event().await?, Event::PeerConnected { .. }) {}
        let peer = &player.peers().await?[0];
        assert_eq!(peer.key, source.public_key());
        assert_eq!(peer.software.vendor, *b"HYPR");
        let [major, minor, patch] = peer.software.version;
        assert_eq!(
            format!("{major}.{minor}.{patch}"),
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(player.resolve(format!("p{}", peer.id)).await?, peer.key);
        assert_eq!(player.resolve(hex::encode(peer.key)).await?, peer.key);
        assert!(player.resolve("p0").await.is_err());
        let q = player.search("trumpet").await?;
        while !matches!(player.event().await?, Event::Results { search, .. } if search == q) {}
        assert!(
            player.searches().await?[0]
                .queries_sent
                .is_some_and(|n| n > 0)
        );
        let hits = player.results(q).await?;
        assert_eq!(hits.len(), 1);
        let listing = player.browse(source.public_key());
        assert_eq!(player.status().await?.ultrapeers, 1);
        let browse = listing.await?;
        let searches = player.searches().await?;
        let listing = searches.iter().find(|s| s.number == browse).unwrap();
        assert_eq!(listing.queries_sent, None);
        assert!(listing.error.is_none());
        assert_eq!(player.results(browse).await?[0].offer, hits[0].offer);
        assert!(source.uploads().await?.is_empty(), "browse isn't an upload");
        let job = player.download(hits[0].result_no, None).await?;
        player.clear_search(q).await?;
        assert!(player.results(q).await.is_err());
        loop {
            if let Event::Download { id, status, .. } = player.event().await?
                && id == job
                && status == "complete"
            {
                break;
            }
        }
        let done = player.job(&job).await?;
        assert_eq!(fs::read(&done.dest_path)?, bytes);
        let uploads = source.uploads().await?;
        assert_eq!(uploads.len(), 1);
        let sent = &uploads[0];
        assert_eq!(sent.peer, player.public_key());
        assert_eq!(sent.file_name, "trumpet.mp3");
        assert!(matches!(
            sent.state,
            hypertella::UploadState::Sent | hypertella::UploadState::Acknowledged
        ));
        assert_eq!(
            (sent.offset, sent.sent, sent.requested),
            (0, 200_000, 200_000)
        );
        assert!(sent.finished.is_some());
        assert_eq!(source.status().await?.uploads_started, 1);
        assert!(player.uploads().await?.is_empty());
        player.remove(job).await?;
        assert!(done.dest_path.exists());
        assert!(player.downloads().await?.is_empty());
        let identity = player.public_key();
        player.shutdown()?;
        while !matches!(source.event().await?, Event::PeerDropped { .. }) {}
        let mut player = Client::open(tmp.path().join("player/settings.json"))?;
        assert_eq!(player.public_key(), identity);
        while !matches!(player.event().await?, Event::PeerConnected { .. }) {}
        let query = player.search("trumpet").await?;
        while !matches!(player.event().await?, Event::Results { search, .. } if search == query) {}
        player.shutdown()?;
        source.shutdown()?;
        root.destroy().await?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn later_source_resumes_a_partial_and_aliases_allow_independent_copies() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(25), async {
        use peeroxide_dht::hyperdht::{HyperDhtConfig, spawn};
        let runtime = libudx::UdxRuntime::new()?;
        let mut cfg = HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, _) = spawn(&runtime, cfg).await?;
        let local = format!("127.0.0.1:{}", root.local_port().await?);
        let tmp = tempfile::tempdir()?;
        let profile = |name: &str, mode| {
            Profile::configure(
                &tmp.path().join(name).join("settings.json"),
                Config {
                    mode,
                    bootstrap: Some(vec![local.clone()]),
                    download_retry_limit: 1,
                    ..Config::default()
                },
            )
        };
        let original = profile("original", Mode::Ultra)?;
        let other = profile("other", Mode::Ultra)?;
        let bytes = vec![42; 200_000];
        let stale = original.shared.join("field notes.mp3");
        fs::write(&stale, &bytes)?;
        for i in 1..=5 {
            fs::write(other.shared.join(format!("track-{i}.mp3")), &bytes)?;
        }
        let mut first = Client::start(original)?;
        let mut second = Client::start(other)?;
        while !matches!(first.event().await?, Event::ScanComplete { files: 1 }) {}
        while !matches!(second.event().await?, Event::ScanComplete { files: 5 }) {}
        let mut player = Client::start(profile("player", Mode::Leaf)?)?;
        for key in [first.public_key(), second.public_key()] {
            player.connect(key).await?;
        }
        while player.peers().await?.len() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let listing = player.browse(first.public_key()).await?;
        let hit = player.results(listing).await?.remove(0);
        fs::remove_file(stale)?;
        let dest = tmp.path().join("partial.mp3");
        fs::write(&dest, &bytes[..12_000])?;
        let id = player.download(hit.result_no, Some(dest.clone())).await?;
        player.clear_search(listing).await?;
        while !matches!(player.event().await?, Event::Download { status, .. } if status == "failed") {}
        let failed = player.job(&id).await?;
        assert_eq!(failed.bytes_completed, 12_000);
        assert!(failed.sources[0].last_error.is_some());
        let q = player.browse(second.public_key()).await?;
        let groups = player.grouped_results(q).await?;
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!((g.sources, g.offers.len()), (1, 5));
        assert_eq!(player.sources(g.offers[0].result_no).await?.len(), 5);
        while !matches!(player.event().await?, Event::Download { status, .. } if status == "complete") {}
        let complete = player.job(&id).await?;
        assert_eq!(complete.sources.len(), 2);
        assert_eq!(complete.sources[1].attempts, 1);
        let rows = player.download_summaries().await?;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.id, id);
        assert_eq!(row.sha256, complete.sha256);
        assert_eq!(row.file_name, complete.file_name);
        assert_eq!(row.status, "complete");
        assert_eq!(row.sources, complete.sources.len());
        assert_eq!(row.bytes_completed, complete.file_size);
        assert_eq!(row.file_size, complete.file_size);
        assert_eq!(row.dest_path, complete.dest_path);
        assert_eq!(row.error, complete.error);
        assert_eq!(fs::read(&dest)?, bytes);
        assert!(first.uploads().await?.is_empty(), "missing share wasn't sent");
        let ranges = second.uploads().await?;
        assert_eq!(ranges.len(), 1);
        let range = &ranges[0];
        assert_eq!((range.offset, range.sent, range.requested), (12_000, 188_000, 188_000));
        let mut copies = vec![];
        for h in &g.offers {
            let copy = player.download_copy(h.result_no).await?;
            copies.push((copy, &h.offer.file_name));
        }
        for (id, name) in copies {
            loop {
                let j = player.job(&id).await?;
                if j.status == "complete" {
                    assert!(j.dest_path.ends_with(name));
                    assert_eq!(fs::read(j.dest_path)?, bytes);
                    break;
                }
                assert_ne!(j.status, "failed");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        player.shutdown()?;
        first.shutdown()?;
        second.shutdown()?;
        root.destroy().await?;
        Ok(())
    }).await?
}

#[tokio::test]
async fn grouped_download_can_still_use_the_unblocked_source() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(25), async {
        let runtime = libudx::UdxRuntime::new()?;
        let mut cfg = peeroxide_dht::hyperdht::HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, _) = peeroxide_dht::hyperdht::spawn(&runtime, cfg).await?;
        let local = format!("127.0.0.1:{}", root.local_port().await?);
        let tmp = tempfile::tempdir()?;
        let node = |name: &str, mode: Mode| -> Result<Client> {
            let p = Profile::configure(
                &tmp.path().join(name).join("profile.json"),
                Config {
                    mode,
                    bootstrap: Some(vec![local.clone()]),
                    ..Default::default()
                },
            )?;
            if mode == Mode::Ultra {
                fs::write(p.shared.join("same.txt"), b"same")?;
            }
            Client::start(p)
        };
        let mut a = node("a", Mode::Ultra)?;
        let mut b = node("b", Mode::Ultra)?;
        for server in [&mut a, &mut b] {
            while !matches!(server.event().await?, Event::ScanComplete { files: 1 }) {}
        }
        let c = node("c", Mode::Leaf)?;
        c.connect(a.public_key()).await?;
        c.connect(b.public_key()).await?;
        while c.peers().await?.len() < 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let q = c.search("same").await?;
        while c.results(q).await?.len() < 2 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let group = c.grouped_results(q).await?.remove(0);
        assert_eq!(group.sources, 2);
        let blocked = c.resolve(&group.offers[0].public_key).await?;
        c.block(blocked).await?;
        let current = c.grouped_results(q).await?.remove(0);
        let id = c.download(current.offers[0].result_no, None).await?;
        let job = wait_for_completion(&c, &id).await?;
        assert_eq!(job.sources.len(), 1);
        assert_ne!(job.sources[0].hit.public_key, group.offers[0].public_key);
        assert_eq!(fs::read(job.dest_path)?, b"same");
        c.shutdown()?;
        a.shutdown()?;
        b.shutdown()?;
        root.destroy().await?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn one_removed_alias_does_not_break_remaining_copy() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(25), async {
        let runtime = libudx::UdxRuntime::new()?;
        let mut cfg = peeroxide_dht::hyperdht::HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, _) = peeroxide_dht::hyperdht::spawn(&runtime, cfg).await?;
        let local = format!("127.0.0.1:{}", root.local_port().await?);
        let tmp = tempfile::tempdir()?;
        let profile = |name: &str, mode| {
            Profile::configure(
                &tmp.path().join(name).join("profile.json"),
                Config {
                    bootstrap: Some(vec![local.clone()]),
                    mode,
                    download_retry_limit: 1,
                    rescan_shares_sec: 3600,
                    ..Default::default()
                },
            )
        };
        let p = profile("source", Mode::Ultra)?;
        let folder = p.shared.clone();
        for file in ["a.txt", "b.txt"] {
            fs::write(folder.join(file), b"same")?;
        }
        let mut source = Client::start(p)?;
        while !matches!(source.event().await?, Event::ScanComplete { files: 2 }) {}
        let c = Client::start(profile("leaf", Mode::Leaf)?)?;
        c.connect(source.public_key()).await?;
        while c.peers().await?.is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let q = c.browse(source.public_key()).await?;
        let offers = c.results(q).await?;
        let a = offers
            .iter()
            .find(|h| h.offer.file_name == "a.txt")
            .unwrap();
        let exact = c.search(hypertella::wire::urn(a.offer.sha256)).await?;
        while c.results(exact).await?.is_empty() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let group = c.grouped_results(exact).await?.remove(0);
        assert_eq!((group.sources, group.offers.len()), (1, 2));
        let catalog = source.shares().await?;
        let representative = &catalog.lookup(&a.offer.sha256).unwrap().offer.file_name;
        fs::remove_file(folder.join(representative))?;
        let remaining = offers
            .iter()
            .find(|h| &h.offer.file_name != representative)
            .unwrap();
        assert_eq!(fs::read(folder.join(&remaining.offer.file_name))?, b"same");
        let id = c.download(remaining.result_no, None).await?;
        let job = wait_for_completion(&c, &id).await?;
        assert_eq!(fs::read(job.dest_path)?, b"same");
        c.shutdown()?;
        source.shutdown()?;
        root.destroy().await?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn inbound_leaf_transfers_when_only_the_leaf_can_dial() -> Result<()> {
    use peeroxide_dht::hyperdht::{HyperDhtConfig, spawn};
    tokio::time::timeout(Duration::from_secs(20), async {
        let runtime = libudx::UdxRuntime::new()?;
        let mut cfg = HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, stalled) = spawn(&runtime, cfg).await?;
        let local = format!("127.0.0.1:{}", root.local_port().await?);
        let tmp = tempfile::tempdir()?;
        let profile = |name: &str, mode| {
            Profile::configure(
                &tmp.path().join(name).join("profile.json"),
                Config {
                    bootstrap: Some(vec![local.clone()]),
                    mode,
                    connect_timeout_ms: 3_000,
                    download_retry_limit: 1,
                    ..Default::default()
                },
            )
        };
        let mut ultra = Client::start(profile("ultra", Mode::Ultra)?)?;
        let source = profile("leaf", Mode::Leaf)?;
        let folder = source.shared.clone();
        let mut leaf = Client::start(source)?;
        leaf.connect(ultra.public_key()).await?;
        while !matches!(ultra.event().await?, Event::PeerConnected { .. }) {}
        while !matches!(leaf.event().await?, Event::PeerConnected { .. }) {}
        let peer = ultra.peers().await?.remove(0);
        assert_eq!(peer.key, leaf.public_key());
        assert!(!peer.outbound && !peer.ultra);

        // Hold new handshakes to the leaf unanswered at the only DHT
        // forwarder. The search session and leaf-to-ultra dials still work.
        let target = peeroxide_dht::crypto::hash(&peer.key);
        root.register_server(&target);
        let bytes: Vec<_> = (0..307_371).map(|n| (n % 251) as u8).collect();
        fs::write(folder.join("image.png"), &bytes)?;
        leaf.rescan().await?;
        while !matches!(leaf.event().await?, Event::ScanComplete { files: 1 }) {}

        let (inbound, outbound) =
            tokio::join!(ultra.browse(peer.key), leaf.browse(ultra.public_key()));
        assert!(leaf.results(outbound?).await?.is_empty());
        let hit = ultra.results(inbound?).await?.remove(0);
        assert_eq!(hit.offer.file_name, "image.png");
        let partial = tmp.path().join("partial.png");
        fs::write(&partial, &bytes[..1234])?;
        let first = ultra.download(hit.result_no, Some(partial)).await?;
        let second = ultra.download_copy(hit.result_no).await?;
        for id in [first, second] {
            let job = wait_for_completion(&ultra, &id).await?;
            assert_eq!(job.sources[0].attempts, 1);
            assert_eq!(fs::read(job.dest_path)?, bytes);
        }
        let mut offsets: Vec<_> = leaf.uploads().await?.iter().map(|u| u.offset).collect();
        offsets.sort();
        assert_eq!(offsets, [0, 1234]);
        assert!(
            stalled.len() >= 3,
            "expected stalled browse and both GET dials"
        );
        assert_eq!(ultra.peers().await?[0].id, peer.id);
        ultra.block(peer.key).await?;
        assert!(ultra.browse(peer.key).await.is_err());
        ultra.shutdown()?;
        leaf.shutdown()?;
        root.destroy().await?;
        Ok(())
    })
    .await?
}

async fn wait_for_completion(client: &Client, id: &str) -> Result<hypertella::Job> {
    loop {
        let job = client.job(id).await?;
        match job.status.as_str() {
            "complete" => return Ok(job),
            "failed" | "verification_failed" => anyhow::bail!("download failed: {:?}", job.error),
            _ => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
}

#[tokio::test]
async fn direct_between_leaves_without_search_links() -> Result<()> {
    use hypertella::{DirectRequest, PeerError, wire};
    use peeroxide_dht::hyperdht::{HyperDhtConfig, spawn};
    tokio::time::timeout(Duration::from_secs(25), async {
        let runtime = libudx::UdxRuntime::new()?;
        let mut cfg = HyperDhtConfig::default();
        cfg.dht.host = "127.0.0.1".into();
        cfg.dht.firewalled = false;
        let (_, root, _) = spawn(&runtime, cfg).await?;
        let local = format!("127.0.0.1:{}", root.local_port().await?);
        let tmp = tempfile::tempdir()?;
        let start = |name: &str| {
            Client::start(Profile::configure(
                &tmp.path().join(name).join("settings.json"),
                Config {
                    mode: Mode::Leaf,
                    bootstrap: Some(vec![local.clone()]),
                    connect_timeout_ms: 4000,
                    ..Config::default()
                },
            )?)
        };
        let mut receiver = start("receiver")?;
        let key = receiver.public_key();
        let mut listener = receiver.listen_direct("echo", 1).await?;
        assert!(receiver.listen_direct("echo", 1).await.is_err());
        while !matches!(receiver.event().await?, Event::ScanComplete { .. }) {}
        let sender = start("sender")?;
        for (name, version, code) in [
            ("Echo", 1, wire::UNSUPPORTED),
            ("echo", 2, wire::UNSUPPORTED_VERSION),
        ] {
            let error = sender
                .open_direct(key, DirectRequest::new(name, version)?)
                .await
                .unwrap_err();
            assert_eq!(error.downcast::<PeerError>()?.code, code);
        }

        let mut request = DirectRequest::new("echo", 1)?;
        request.insert("test", &[0, 255])?;
        let opening = sender.open_direct(key, request.clone());
        let incoming = listener.recv().await.unwrap();
        assert_eq!(incoming.peer, sender.public_key());
        assert_eq!(incoming.request, request);
        let refusal = PeerError::new(wire::DENIED, "Declined ✓")?;
        incoming.reject(refusal.clone())?;
        assert_eq!(opening.await.unwrap_err().downcast::<PeerError>()?, refusal);

        let mut opening = sender.open_direct(key, request.clone());
        let incoming = listener.recv().await.unwrap();
        assert!(opening.try_recv().is_none());
        let mut server = incoming.accept().await?;
        let mut client = opening.await?;
        assert_eq!(client.remote_public_key, key);
        assert_eq!(server.remote_public_key, sender.public_key());
        // Both directions now carry application messages, including bytes
        // that would have been interpreted as ERROR during negotiation.
        client.stream.write(&[8, 0, 0, 4]).await?;
        server.stream.write(b"x").await?;
        assert_eq!(server.stream.read().await?.unwrap(), [8, 0, 0, 4]);
        assert_eq!(client.stream.read().await?.unwrap(), b"x");
        assert!(sender.peers().await?.is_empty());
        assert!(receiver.peers().await?.is_empty());

        drop(listener);
        let error = sender.open_direct(key, request.clone()).await.unwrap_err();
        assert_eq!(error.downcast::<PeerError>()?.code, wire::UNSUPPORTED);
        let handle = client.stream.get_ref().handle();
        sender.block(key).await?;
        handle.closed().await;
        assert!(sender.open_direct(key, request).await.is_err());
        sender.shutdown()?;
        receiver.shutdown()?;
        root.destroy().await?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn file_links_survive_restart_and_resolve_from_search_and_browse() -> Result<()> {
    use peeroxide_dht::hyperdht::{HyperDhtConfig, spawn};
    use sha2::{Digest, Sha256};
    tokio::time::timeout(Duration::from_secs(25), async {
        let runtime = libudx::UdxRuntime::new()?;
        let mut config = HyperDhtConfig::default();
        config.dht.host = "127.0.0.1".into();
        config.dht.firewalled = false;
        let (_, root, _) = spawn(&runtime, config).await?;
        let local = format!("127.0.0.1:{}", root.local_port().await?);
        let tmp = tempfile::tempdir()?;
        let profile = |name: &str, mode| {
            Profile::configure(
                &tmp.path().join(name).join("profile.json"),
                Config {
                    mode,
                    bootstrap: Some(vec![local.clone()]),
                    ..Config::default()
                },
            )
        };
        let player = profile("player", Mode::Leaf)?;
        let path = player.file.clone();
        let partial = player.partial.clone();
        let client = Client::start(player)?;
        let hash = Sha256::digest(b"cold start").into();
        let id = client.download_by_hash(hash).await?;
        assert_eq!(client.download_by_hash(hash).await?, id);
        let other = client.download_by_hash([55; 32]).await?;
        client.remove(&other).await?;
        client.pause(&id).await?;
        assert_eq!(client.status().await?.downloads, 1);
        assert!(client.downloads().await?.is_empty());
        assert!(fs::read_dir(&partial)?.next().is_none());
        client.shutdown()?;

        let mut client = Client::open(&path)?;
        let waiting = client.pending_downloads().await?;
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].id, id);
        assert!(waiting[0].paused);
        client.resume(&id).await?;
        let source = profile("source", Mode::Ultra)?;
        fs::write(source.shared.join("first.txt"), b"cold start")?;
        fs::write(source.shared.join("second.txt"), b"already connected")?;
        let mut source = Client::start(source)?;
        while !matches!(source.event().await?, Event::ScanComplete { files: 2 }) {}
        client.connect(source.public_key()).await?;
        while !matches!(client.event().await?, Event::PeerConnected { .. }) {}
        while !client.pending_downloads().await?.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let done = wait_for_completion(&client, &id).await?;
        assert_eq!(fs::read(done.dest_path)?, b"cold start");
        assert_eq!(client.download_by_hash(hash).await?, id);
        assert!(client.searches().await?.is_empty());
        let browse = client.browse_link(source.public_key()).await?;
        while client.searches().await?[0].status == "active" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(client.searches().await?[0].status, "complete");
        assert_eq!(client.results(browse).await?.len(), 2);
        let sent = client.status().await?.stats.sent;
        let hash = Sha256::digest(b"already connected").into();
        let id = client.download_by_hash(hash).await?;
        while !client.pending_downloads().await?.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let done = wait_for_completion(&client, &id).await?;
        assert_eq!(fs::read(done.dest_path)?, b"already connected");
        assert_eq!(
            client.status().await?.stats.sent,
            sent,
            "reuse a cached browse offer"
        );
        assert_eq!(client.searches().await?[0].number, browse);
        assert_eq!(client.downloads().await?.len(), 2);
        client.shutdown()?;
        source.shutdown()?;
        root.destroy().await?;
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn latest_rechecks_publisher_reuses_local_audio_and_keeps_old_episodes() -> Result<()> {
    use hypertella::Latest;
    use peeroxide_dht::hyperdht::{HyperDhtConfig, spawn};
    tokio::time::timeout(Duration::from_secs(35), async {
        let runtime = libudx::UdxRuntime::new()?;
        let mut config = HyperDhtConfig::default();
        config.dht.host = "127.0.0.1".into();
        config.dht.firewalled = false;
        let (_, root, _) = spawn(&runtime, config).await?;
        let local = format!("127.0.0.1:{}", root.local_port().await?);
        let tmp = tempfile::tempdir()?;
        let profile = |name: &str, mode| {
            Profile::configure(&tmp.path().join(name).join("profile.json"), Config {
                bootstrap: Some(vec![local.clone()]), mode, ..Config::default()
            })
        };
        let name = "latest_podcast.mp3";
        let publisher = profile("publisher", Mode::Ultra)?;
        let published = publisher.shared.join(name);
        fs::write(&published, b"episode one")?;
        let mut publisher = Client::start(publisher)?;
        let key = publisher.public_key();
        while !matches!(publisher.event().await?, Event::ScanComplete { files: 1 }) {}
        let listener = profile("listener", Mode::Leaf)?;
        let path = listener.file.clone();
        let original = listener.shared.join(name);
        let alias = listener.shared.join("saved.mp3");
        fs::write(&original, b"episode one")?;
        fs::write(&alias, b"episode two")?;
        let mut player = Client::start(listener)?;
        player.connect(key).await?;
        while !matches!(player.event().await?, Event::PeerConnected { .. }) {}
        assert!(matches!(player.check_latest(key, name).await?, Latest::Current(p) if p == original));
        fs::write(&published, b"episode two")?;
        publisher.rescan().await?;
        while !matches!(publisher.event().await?, Event::ScanComplete { files: 1 }) {}
        assert!(matches!(player.check_latest(key, name).await?, Latest::Current(p) if p == alias));
        assert!(player.downloads().await?.is_empty());
        fs::write(&published, b"episode three")?;
        publisher.rescan().await?;
        while !matches!(publisher.event().await?, Event::ScanComplete { files: 1 }) {}
        let Latest::Queued(id) = player.check_latest(key, name).await? else {
            anyhow::bail!("expected a new episode")
        };
        let episode = wait_for_completion(&player, &id).await?.dest_path;
        assert_eq!(fs::read(&episode)?, b"episode three");
        assert_eq!(fs::read(&original)?, b"episode one");
        assert!(matches!(player.check_latest(key, name).await?, Latest::Current(p) if p == episode));
        assert_eq!(player.downloads().await?.len(), 1);
        assert!(player.check_latest(key, "missing.mp3").await.is_err());
        let folder = published.parent().unwrap().join("other");
        fs::create_dir(&folder)?;
        fs::write(folder.join(name), b"conflicting show")?;
        publisher.rescan().await?;
        while !matches!(publisher.event().await?, Event::ScanComplete { files: 2 }) {}
        assert!(publisher.shares().await?.published(name).is_err());
        assert!(player.check_latest(key, name).await.unwrap_err().to_string().contains("Ambiguous"));
        assert_eq!(player.downloads().await?.len(), 1);
        player.shutdown()?;
        publisher.shutdown()?;
        root.destroy().await?;
        let player = Client::start(Profile::configure(&path,Config {
            bootstrap:Some(vec![]), connect_timeout_ms:100, ..Config::default()
        })?)?;
        assert!(matches!(player.check_latest(key, name).await?, Latest::Cached {path,..} if path == episode));
        player.block(key).await?;
        assert!(player.check_latest(key, name).await.is_err());
        player.shutdown()
    }).await?
}
