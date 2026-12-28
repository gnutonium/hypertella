use anyhow::{Context, Result, bail, ensure};
use hypertella::{Client, Config, Event, Key, Mode, Profile, config::key};
use peeroxide_dht::{
    crypto::hash,
    hyperdht::{HyperDhtConfig, spawn},
    hyperdht_messages::decode_hyper_peer_from_bytes,
};
use std::time::{Duration, Instant};
use tokio::time::timeout;

async fn check_records(desktop: Key, remote: Key) -> Result<()> {
    let runtime = libudx::UdxRuntime::new()?;
    let (_, dht, _) = spawn(&runtime, HyperDhtConfig::with_public_bootstrap()).await?;
    let result = timeout(Duration::from_secs(30), async {
        dht.bootstrapped().await?;
        for (label, key) in [("Desktop", desktop), ("Remote", remote)] {
            let replies = dht.query_find_peer(hash(&key)).await?;
            let records = replies
                .iter()
                .filter_map(|r| decode_hyper_peer_from_bytes(r.value.as_deref()?).ok())
                .filter(|p| p.public_key == key)
                .count();
            println!(
                "{label} lookup found {records} matching records in {} DHT replies",
                replies.len()
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await;
    dht.destroy().await?;
    result.context("lookup deadline elapsed")?
}

async fn connect(client: &mut Client, desktop: Key) -> Result<()> {
    loop {
        match client.event().await? {
            Event::PeerConnected { key, .. } if key == desktop => return Ok(()),
            Event::ConnectFailed { key, reason } if key == desktop => bail!("{reason}"),
            Event::DiscoveryError(reason) => eprintln!("Discovery failed — {reason}"),
            Event::ScanError(reason) => bail!("{reason}"),
            _ => {}
        }
    }
}

async fn browse(client: &Client, label: &str, peer: Key) -> Result<()> {
    let start = Instant::now();
    let result = timeout(Duration::from_secs(75), client.browse(peer)).await;
    let elapsed = start.elapsed().as_secs_f32();
    let id = result
        .context("listing deadline elapsed")
        .and_then(|reply| reply)
        .with_context(|| format!("{label} browse failed after {elapsed:.1}s"))?;
    let hits = client.results(id).await?;
    let mp3s = hits
        .iter()
        .filter(|h| h.offer.file_name.to_ascii_lowercase().ends_with(".mp3"))
        .count();
    println!(
        "{label} browse returned {} offers ({mp3s} MP3) in {elapsed:.1}s",
        hits.len()
    );
    client.clear_search(id).await
}

async fn search(client: &Client, desktop: Key, remote: Key) -> Result<()> {
    ensure!(
        client.peers().await?.iter().any(|p| p.key == desktop),
        "desktop disconnected"
    );
    let id = client.search("mp3").await?;
    tokio::time::sleep(Duration::from_secs(6)).await;
    let sent = client
        .searches()
        .await?
        .iter()
        .find(|s| s.number == id)
        .and_then(|s| s.queries_sent)
        .context("missing search")?;
    let hits = client.results(id).await?;
    let remote_key = hex::encode(remote);
    let from_peer = hits.iter().filter(|h| h.public_key == remote_key).count();
    println!(
        "MP3 search sent {sent} frames and received {} offers in 6s ({from_peer} from remote)",
        hits.len()
    );
    client.clear_search(id).await
}

async fn probe(client: &mut Client, desktop: Key, remote: Key) -> Result<()> {
    let started = Instant::now();
    let link = timeout(Duration::from_secs(65), connect(client, desktop))
        .await
        .context("desktop connection deadline elapsed")
        .and_then(|reply| reply)
        .context("desktop connection failed");
    if link.is_ok() {
        println!(
            "Connected to desktop in {:.1}s",
            started.elapsed().as_secs_f32()
        );
    }
    let (query, local, other) = tokio::join!(
        async {
            link?;
            search(client, desktop, remote).await
        },
        browse(client, "Desktop", desktop),
        browse(client, "Remote", remote)
    );
    let mut failures = 0;
    for result in [query, local, other] {
        if let Err(e) = result {
            eprintln!("{e:#}");
            failures += 1;
        }
    }
    ensure!(failures == 0, "{failures} diagnostic checks failed");
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [desktop, remote] = args.as_slice() else {
        bail!("Usage: browse_peer <desktop-public-key> <remote-public-key>")
    };
    let (desktop, remote) = (key(desktop)?, key(remote)?);
    ensure!(desktop != remote, "expected two different public keys");
    let dir = tempfile::tempdir()?;
    let mut profile = Profile::configure(
        &dir.path().join("probe.json"),
        Config {
            mode: Mode::Leaf,
            connect_timeout_ms: 60_000,
            max_connections: 1,
            max_ultrapeer_connections: Some(1),
            ..Config::default()
        },
    )?;
    ensure!(
        profile.shared.read_dir()?.next().is_none(),
        "expected an empty shared folder"
    );
    profile.doc.state.peers.push(hex::encode(desktop));
    let mut client = Client::start(profile)?;
    let (result, records) = tokio::join!(
        probe(&mut client, desktop, remote),
        check_records(desktop, remote)
    );
    if let Err(e) = records {
        eprintln!("DHT check failed — {e:#}");
    }
    client.shutdown()?;
    result
}
