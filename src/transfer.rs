//! One direct request per encrypted stream. Browse reuses the hit codec.
pub use crate::transport::framing::{read, send};
use crate::{
    catalog::Catalog,
    config::Config,
    transport::{
        Connection, Key, Transport,
        framing::{checked, receive, reject},
    },
    wire::{
        self, BROWSE, DATA, Frame, GET, HEADER_LEN, HIT, Hash, MAX_HITS, Offer, PeerError, VERSION,
        frame,
    },
};
use anyhow::{Context, Result, bail, ensure};
use std::{io::SeekFrom, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

const CHUNK: usize = 65536;
pub(crate) const LIST_LIMIT: usize = 1000;

/// A publication uses exactly one literal filename from a peer's browse listing.
pub fn validate_name(name: &str) -> Result<()> {
    ensure!(
        (1..=1024).contains(&name.len())
            && !matches!(name, "." | "..")
            && !name.contains(['/', '\\'])
            && !name.chars().any(char::is_control),
        "Expected one filename without directories"
    );
    Ok(())
}

/// Different paths can have the same basename. Only identical offers are interchangeable.
pub fn named_offer<'a>(
    offers: impl IntoIterator<Item = &'a Offer>,
    name: &str,
) -> Result<&'a Offer> {
    validate_name(name)?;
    let mut matches = offers.into_iter().filter(|o| o.file_name == name);
    let offer = matches
        .next()
        .context("Filename missing from the shared file list")?;
    ensure!(
        matches.all(|o| o == offer),
        "Ambiguous filename. The publisher shares different files with this name."
    );
    Ok(offer)
}

fn request(hash: Hash, start: u64, len: u64) -> Vec<u8> {
    let mut data = frame(GET, &[VERSION]);
    data.extend(hash);
    data.extend(start.to_le_bytes());
    data.extend(len.to_le_bytes());
    data
}
fn range(mut data: &[u8]) -> Result<(Hash, u64, u64)> {
    let hash = wire::take(&mut data)?;
    let start = u64::from_le_bytes(wire::take(&mut data)?);
    let len = u64::from_le_bytes(wire::take(&mut data)?);
    ensure!(data.is_empty(), "bad range");
    Ok((hash, start, len))
}

pub async fn serve(
    c: &mut Connection,
    first: Vec<u8>,
    library: Arc<Catalog>,
    key: Key,
    idle: Duration,
) -> Result<()> {
    let Ok(first) = Frame::parse(&first) else {
        return reject(c, wire::MALFORMED, idle).await;
    };
    first.check_error()?;
    serve_inner(c, first, library, key, idle, None).await
}

pub(crate) async fn serve_inner(
    c: &mut Connection,
    first: Frame<'_>,
    library: Arc<Catalog>,
    key: Key,
    idle: Duration,
    tracking: Option<(&crate::uploads::Uploads, u64)>,
) -> Result<()> {
    let error = |code| PeerError::from(code).encode();
    let params = match (first.kind, first.payload) {
        (BROWSE, [VERSION]) => {
            for group in library.files[..library.files.len().min(LIST_LIMIT)].chunks(MAX_HITS) {
                let offers: Vec<_> = group.iter().map(|s| &s.offer).collect();
                send(c, &frame(HIT, &wire::hits(key, &offers)), idle).await?;
            }
            return send(c, &frame(DATA, &[]), idle).await;
        }
        (GET, [VERSION, params @ ..]) => params,
        (BROWSE | GET, [version, ..]) if *version != VERSION => {
            return send(c, &error(wire::UNSUPPORTED_VERSION), idle).await;
        }
        (BROWSE | GET, _) => return send(c, &error(wire::MALFORMED), idle).await,
        _ => return send(c, &error(wire::UNSUPPORTED), idle).await,
    };
    let Ok((hash, start, len)) = range(params) else {
        return send(c, &error(wire::MALFORMED), idle).await;
    };
    let Some(end) = start.checked_add(len) else {
        return send(c, &error(wire::RANGE), idle).await;
    };
    let Some(share) = library.lookup(&hash) else {
        return send(c, &error(wire::UNAVAILABLE), idle).await;
    };
    if end > share.offer.file_size {
        return send(c, &error(wire::RANGE), idle).await;
    }
    let Some((file, offer)) = library.copies(&hash).find_map(|copy| {
        copy.open(&library.root)
            .ok()
            .map(|file| (file, &copy.offer))
    }) else {
        return send(c, &error(wire::UNAVAILABLE), idle).await;
    };
    let upload =
        tracking.map(|(uploads, id)| uploads.start(id, c.remote_public_key, offer, start, len));
    drop(library);
    let mut file = tokio::fs::File::from_std(file);
    file.seek(SeekFrom::Start(start)).await?;
    send(c, &frame(DATA, first.payload), idle).await?;
    let mut left = len;
    let mut buf = frame(DATA, &[]);
    buf.resize(HEADER_LEN + CHUNK, 0);
    while left > 0 {
        let n = left.min(CHUNK as u64) as usize;
        file.read_exact(&mut buf[HEADER_LEN..HEADER_LEN + n])
            .await?;
        send(c, &buf[..HEADER_LEN + n], idle).await?;
        left -= n as u64;
        if let Some(upload) = &upload {
            upload.progress(len - left);
        }
    }
    if let Some(upload) = upload {
        upload.finish();
    }
    Ok(())
}

pub async fn browse(net: &Transport, cfg: &Config, key: Key) -> Result<Vec<Offer>> {
    let mut c = net
        .connect(key, cfg.wait())
        .await
        .context("Could not connect for browse")?;
    send(&mut c, &frame(BROWSE, &[VERSION]), cfg.idle())
        .await
        .context("Could not send browse request")?;
    let mut list = vec![];
    let mut bytes = Vec::new();
    loop {
        let reply = receive(&mut c, cfg.idle(), &mut bytes)
            .await
            .context("Could not read peer listing")?;
        let Some(offers) = checked(&mut c, cfg.idle(), listing(reply, key, list.len())).await?
        else {
            return Ok(list);
        };
        list.extend(offers);
    }
}

fn listing(reply: Frame<'_>, key: Key, received: usize) -> Result<Option<Vec<Offer>>> {
    match (reply.kind, reply.payload) {
        (DATA, []) => Ok(None),
        (HIT, data) => {
            let (source, offers) = wire::parse_hits(data)?;
            ensure!(
                key == source && received + offers.len() <= LIST_LIMIT,
                "bad listing"
            );
            Ok(Some(offers))
        }
        _ => bail!("unexpected browse reply"),
    }
}

fn chunk<'a>(frame: Frame<'a>, left: u64) -> Result<&'a [u8]> {
    ensure!(frame.kind == DATA, "unexpected frame");
    let data = frame.payload;
    ensure!(
        !data.is_empty() && data.len() <= CHUNK && data.len() as u64 <= left,
        "invalid data length"
    );
    Ok(data)
}

pub async fn download(
    net: &Transport,
    cfg: &Config,
    key: Key,
    offer: &Offer,
    file: std::fs::File,
) -> Result<()> {
    let start = file.metadata()?.len();
    let mut left = offer
        .file_size
        .checked_sub(start)
        .context("partial larger than expected")?;
    if left == 0 {
        return Ok(());
    }
    let mut c = net.connect(key, cfg.wait()).await?;
    let req = request(offer.sha256, start, left);
    send(&mut c, &req, cfg.idle()).await?;
    let mut bytes = Vec::new();
    let ack = receive(&mut c, cfg.idle(), &mut bytes).await?;
    if ack.kind != DATA || ack.payload != &req[HEADER_LEN..] {
        let _ = reject(&mut c, wire::MALFORMED, cfg.idle()).await;
        bail!("unexpected range or hash");
    }
    let mut file = tokio::fs::File::from_std(file);
    while left > 0 {
        let reply = receive(&mut c, cfg.idle(), &mut bytes).await?;
        let data = checked(&mut c, cfg.idle(), chunk(reply, left)).await?;
        file.write_all(data).await?;
        left -= data.len() as u64;
    }
    file.flush().await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn data_boundaries() -> Result<()> {
        for (n, left, valid) in [
            (0, 1, false),
            (1, 1, true),
            (2, 1, false),
            (CHUNK, 65536, true),
            (CHUNK + 1, 65537, false),
        ] {
            let bytes = frame(DATA, &vec![1; n]);
            assert_eq!(chunk(Frame::parse(&bytes)?, left).is_ok(), valid);
        }
        let end = frame(DATA, &[]);
        assert!(listing(Frame::parse(&end)?, [0; 32], 0)?.is_none());
        let data = frame(DATA, &[1]);
        assert!(listing(Frame::parse(&data)?, [0; 32], 0).is_err());
        Ok(())
    }

    #[test]
    fn checked_ranges() {
        let req = request([9; 32], 1 << 36, 1 << 42);
        assert_eq!(&req[..4], &[GET, 0, 0, 1]);
        assert_eq!(range(&req[4..]).unwrap(), ([9; 32], 1 << 36, 1 << 42));
        assert!(range(&req[5..]).is_err());
        assert!(range(&req[3..]).is_err());
    }
}
