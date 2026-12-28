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
        assert_eq!(player.resolve(format!("p{}", peer.id)).await?, peer.key);
        assert_eq!(player.resolve(hex::encode(peer.key)).await?, peer.key);
        assert!(player.resolve("p0").await.is_err());
        let q = player.search("trumpet").await?;
        while !matches!(player.event().await?, Event::Results { search, .. } if search == q) {}
        let hits = player.results(q).await?;
        assert_eq!(hits.len(), 1);
        let listing = player.browse(source.public_key());
        assert_eq!(player.status().await?.ultrapeers, 1);
        let browse = listing.await?;
        assert_eq!(player.results(browse).await?[0].offer, hits[0].offer);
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
