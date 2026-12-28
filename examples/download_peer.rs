//! Direct-dial control for a PUSH test. No search session or shared files.
use anyhow::{Context, Result, bail, ensure};
use hypertella::{
    Config, Key, Offer, catalog::digest, config::key, transfer, transport::Transport,
};
use std::time::{Duration, Instant};
use tokio::time::timeout;

async fn find(net: &Transport, peer: Key, cfg: &Config, name: &str) -> Result<Offer> {
    let start = Instant::now();
    let offers = transfer::browse(net, cfg, peer)
        .await
        .with_context(|| format!("Browse failed after {:.1}s", start.elapsed().as_secs_f32()))?;
    println!(
        "Browse returned {} offers in {:.1}s",
        offers.len(),
        start.elapsed().as_secs_f32()
    );
    let mut matches = offers.into_iter().filter(|o| o.file_name == name);
    let offer = matches
        .next()
        .context("name absent from the returned listing")?;
    ensure!(matches.all(|o| o == offer), "ambiguous filename");
    Ok(offer)
}

async fn probe(net: &Transport, peer: Key, args: &[String]) -> Result<()> {
    let cfg = Config::default();
    let offer = match args {
        [name] => find(net, peer, &cfg, name).await?,
        [name, size, sha256] => Offer {
            file_name: name.clone(),
            file_size: size.parse()?,
            sha256: key(sha256)?,
        },
        _ => bail!("expected a filename, optionally followed by byte length and SHA-256"),
    };
    ensure!(
        (1..=64 << 20).contains(&offer.file_size),
        "test requires a nonempty file up to 64 MiB"
    );
    let file = tempfile::tempfile()?;
    let start = Instant::now();
    transfer::download(net, &cfg, peer, &offer, file.try_clone()?)
        .await
        .with_context(|| {
            format!(
                "Download failed after {:.1}s",
                start.elapsed().as_secs_f32()
            )
        })?;
    ensure!(
        file.metadata()?.len() == offer.file_size && digest(file)? == offer.sha256,
        "verification failed"
    );
    println!(
        "Verified {} bytes in {:.1}s",
        offer.file_size,
        start.elapsed().as_secs_f32()
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [peer, rest @ ..] = args.as_slice() else {
        bail!("Usage: download_peer <public-key> <exact-filename> [<bytes> <sha256-hex>]")
    };
    let peer = key(peer)?;
    let (net, _incoming) = Transport::start(rand::random(), None, 0).await?;
    let result = timeout(Duration::from_secs(180), probe(&net, peer, rest)).await;
    net.stop().await;
    result.context("test deadline elapsed")?
}
