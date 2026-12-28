//! One direct request per encrypted stream. Browse reuses the hit codec.
use crate::{
    catalog::Catalog,
    config::Config,
    transport::{Connection, Key, Transport},
    wire::{self, BROWSE, DATA, ERROR, GET, HIT, Hash, MAX_HITS, Offer, VERSION},
};
use anyhow::{Context, Result, bail, ensure};
use std::{io::SeekFrom, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    time::timeout,
};

const CHUNK: usize = 65536;
const LIST_LIMIT: usize = 1000;
pub async fn read(c: &mut Connection, idle: Duration) -> Result<Vec<u8>> {
    let frame = timeout(idle, c.stream.read())
        .await??
        .context("unexpected end of stream")?;
    if let [ERROR, code] = &frame[..] {
        bail!("peer error {code}")
    }
    Ok(frame)
}
pub async fn send(c: &mut Connection, data: &[u8], idle: Duration) -> Result<()> {
    timeout(idle, c.stream.write(data)).await??;
    Ok(())
}
fn request(hash: Hash, start: u64, len: u64) -> Vec<u8> {
    let mut frame = vec![GET, VERSION];
    frame.extend(hash);
    frame.extend(start.to_le_bytes());
    frame.extend(len.to_le_bytes());
    frame
}
fn range(mut data: &[u8]) -> Result<(Hash, u64, u64)> {
    let hash = wire::take(&mut data)?;
    let start = u64::from_le_bytes(wire::take(&mut data)?);
    let len = u64::from_le_bytes(wire::take(&mut data)?);
    ensure!(
        data.is_empty() && start.checked_add(len).is_some(),
        "bad range"
    );
    Ok((hash, start, len))
}

pub async fn serve(
    c: &mut Connection,
    first: Vec<u8>,
    library: Arc<Catalog>,
    key: Key,
    idle: Duration,
) -> Result<()> {
    serve_inner(c, first, library, key, idle, None).await
}

pub(crate) async fn serve_inner(
    c: &mut Connection,
    first: Vec<u8>,
    library: Arc<Catalog>,
    key: Key,
    idle: Duration,
    tracking: Option<(&crate::uploads::Uploads, u64)>,
) -> Result<()> {
    if first == [BROWSE, VERSION] {
        for group in library.files[..library.files.len().min(LIST_LIMIT)].chunks(MAX_HITS) {
            let offers: Vec<_> = group.iter().map(|s| &s.offer).collect();
            let mut frame = vec![HIT];
            frame.extend(wire::hits(key, &offers));
            send(c, &frame, idle).await?;
        }
        return send(c, &[DATA], idle).await;
    }
    let [GET, VERSION, params @ ..] = &first[..] else {
        return send(c, &[ERROR, 1], idle).await;
    };
    let (hash, start, len) = range(params)?;
    let Some(share) = library.lookup(&hash) else {
        return send(c, &[ERROR, 2], idle).await;
    };
    if start + len > share.offer.file_size {
        return send(c, &[ERROR, 3], idle).await;
    }
    let Some((file, offer)) = library.copies(&hash).find_map(|copy| {
        copy.open(&library.root)
            .ok()
            .map(|file| (file, &copy.offer))
    }) else {
        return send(c, &[ERROR, 2], idle).await;
    };
    let upload =
        tracking.map(|(uploads, id)| uploads.start(id, c.remote_public_key, offer, start, len));
    drop(library);
    let mut file = tokio::fs::File::from_std(file);
    file.seek(SeekFrom::Start(start)).await?;
    let mut response = first;
    response[0] = DATA;
    send(c, &response, idle).await?;
    let mut left = len;
    let mut buf = vec![DATA; CHUNK + 1];
    while left > 0 {
        let n = left.min(CHUNK as u64) as usize;
        file.read_exact(&mut buf[1..=n]).await?;
        send(c, &buf[..=n], idle).await?;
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
    send(&mut c, &[BROWSE, VERSION], cfg.idle())
        .await
        .context("Could not send browse request")?;
    let mut list = vec![];
    loop {
        let frame = read(&mut c, cfg.idle())
            .await
            .context("Could not read peer listing")?;
        match &frame[..] {
            [DATA] => return Ok(list),
            [HIT, data @ ..] => {
                let (source, offers) = wire::parse_hits(data)?;
                ensure!(
                    key == source && list.len() + offers.len() <= LIST_LIMIT,
                    "bad listing"
                );
                list.extend(offers)
            }
            _ => bail!("unexpected browse reply"),
        }
    }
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
    let mut req = request(offer.sha256, start, left);
    send(&mut c, &req, cfg.idle()).await?;
    req[0] = DATA;
    ensure!(
        read(&mut c, cfg.idle()).await? == req,
        "unexpected range or hash"
    );
    let mut file = tokio::fs::File::from_std(file);
    while left > 0 {
        let frame = read(&mut c, cfg.idle()).await?;
        let [DATA, bytes @ ..] = &frame[..] else {
            bail!("unexpected frame")
        };
        ensure!(
            !bytes.is_empty() && bytes.len() <= CHUNK && bytes.len() as u64 <= left,
            "invalid data length"
        );
        file.write_all(bytes).await?;
        left -= bytes.len() as u64;
    }
    file.flush().await?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checked_ranges() {
        let req = request([9; 32], 1 << 36, 1 << 42);
        assert_eq!(&req[..2], &[GET, 1]);
        assert_eq!(range(&req[2..]).unwrap(), ([9; 32], 1 << 36, 1 << 42));
        assert!(range(&request([9; 32], u64::MAX, 1)[2..]).is_err());
        assert!(range(&req[3..]).is_err());
    }
}
