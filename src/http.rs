//! One HTTP/1.1 request per encrypted stream. HTTP boundaries need not
//! coincide with SecretStream message boundaries.
use crate::{
    catalog::Catalog,
    config::Config,
    transport::{Connection, Key, Transport},
    wire::{self, HIT, MAX_HITS, Offer},
};
use anyhow::{Context, Result, bail, ensure};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use std::{io::SeekFrom, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    time::timeout,
};
const MIME: &str = "application/x-gnutella-packets";
const MAX_HEAD: usize = 16384;
const CHUNK: usize = 65536;

pub async fn read(c: &mut Connection, idle: Duration) -> Result<Vec<u8>> {
    timeout(idle, c.stream.read())
        .await
        .context("read timeout")??
        .context("unexpected end of stream")
}
async fn head(c: &mut Connection, mut buf: Vec<u8>, idle: Duration) -> Result<(Vec<u8>, Vec<u8>)> {
    loop {
        if let Some(i) = buf.windows(4).position(|s| s == b"\r\n\r\n") {
            ensure!(i + 4 <= MAX_HEAD, "HTTP header too large");
            let body = buf.split_off(i + 4);
            return Ok((buf, body));
        }
        ensure!(buf.len() < MAX_HEAD, "HTTP header too large");
        buf.extend(read(c, idle).await?);
    }
}
fn field<'a>(headers: &[httparse::Header<'a>], name: &str) -> Result<Option<&'a str>> {
    let mut values = headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
    let Some(v) = values.next() else {
        return Ok(None);
    };
    ensure!(values.next().is_none(), "duplicate HTTP header");
    Ok(Some(std::str::from_utf8(v.value)?.trim()))
}
// Half-open bounds avoid underflow on an empty file.
fn range(s: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = s.strip_prefix("bytes=")?.split_once('-')?;
    let a = if start.is_empty() {
        size.saturating_sub(end.parse().ok()?)
    } else {
        start.parse().ok()?
    };
    let b = if start.is_empty() || end.is_empty() {
        size
    } else {
        end.parse::<u64>().ok()?.saturating_add(1).min(size)
    };
    (a < b).then_some((a, b))
}
async fn send(c: &mut Connection, bytes: &[u8], idle: Duration) -> Result<()> {
    timeout(idle, c.stream.write(bytes)).await??;
    Ok(())
}
async fn error(c: &mut Connection, status: &str, extra: &str, idle: Duration) -> Result<()> {
    send(
        c,
        format!("HTTP/1.1 {status}\r\nConnection: close\r\n{extra}Content-Length: 0\r\n\r\n")
            .as_bytes(),
        idle,
    )
    .await
}
pub async fn serve(
    c: &mut Connection,
    first: Vec<u8>,
    library: Arc<Catalog>,
    key: Key,
    idle: Duration,
) -> Result<()> {
    let (buf, _) = timeout(idle, head(c, first, idle)).await??;
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut req = httparse::Request::new(&mut headers);
    ensure!(req.parse(&buf)?.is_complete(), "incomplete request");
    let only_head = req.method == Some("HEAD");
    if !only_head && req.method != Some("GET") {
        return error(c, "405 Method Not Allowed", "", idle).await;
    }
    let path = req.path.context("missing path")?;
    if path == "/" {
        let id = rand::random();
        let mut data = Vec::new();
        let list: Vec<_> = library.files.iter().take(1000).map(|s| &s.offer).collect();
        for chunk in list.chunks(MAX_HITS) {
            data.extend(wire::encode(id, HIT, 1, 0, &wire::hits(key, chunk)));
        }
        let h = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {MIME}\r\nContent-Length: {}\r\n\r\n",
            data.len()
        );
        send(c, h.as_bytes(), idle).await?;
        if !only_head {
            for chunk in data.chunks(CHUNK) {
                send(c, chunk, idle).await?
            }
        }
        return Ok(());
    }
    let share = if let Some(urn) = path.strip_prefix("/uri-res/N2R?") {
        let urn = percent_decode_str(urn).decode_utf8()?;
        library
            .files
            .iter()
            .find(|s| s.offer.sha1_urn.as_deref() == Some(&urn))
    } else if let Some((index, name)) = path.strip_prefix("/get/").and_then(|s| s.split_once('/')) {
        let name = percent_decode_str(name).decode_utf8()?;
        library
            .files
            .iter()
            .find(|s| Some(s.offer.file_index) == index.parse().ok() && s.offer.file_name == name)
    } else {
        None
    };
    let Some(share) = share else {
        return error(c, "404 Not Found", "", idle).await;
    };
    let Ok(f) = share.open(&library.root) else {
        return error(c, "409 Conflict", "", idle).await;
    };
    let size = u64::from(share.offer.file_size);
    let mut extra = String::new();
    let (start, end, status) = if let Some(s) = field(req.headers, "range")? {
        let Some((a, b)) = range(s, size) else {
            return error(
                c,
                "416 Range Not Satisfiable",
                &format!("Content-Range: bytes */{size}\r\n"),
                idle,
            )
            .await;
        };
        extra = format!("Content-Range: bytes {a}-{}/{size}\r\n", b - 1);
        (a, b, "206 Partial Content")
    } else {
        (0, size, "200 OK")
    };
    if let Some(urn) = &share.offer.sha1_urn {
        extra.push_str(&format!("X-Gnutella-Content-URN: {urn}\r\n"))
    }
    let mut left = end - start;
    let h = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {left}\r\nAccept-Ranges: bytes\r\n{extra}\r\n"
    );
    send(c, h.as_bytes(), idle).await?;
    if !only_head {
        let mut file = tokio::fs::File::from_std(f);
        file.seek(SeekFrom::Start(start)).await?;
        let mut data = vec![0; CHUNK];
        while left > 0 {
            let chunk = &mut data[..left.min(CHUNK as u64) as usize];
            file.read_exact(chunk).await?;
            send(c, chunk, idle).await?;
            left -= chunk.len() as u64;
        }
    }
    Ok(())
}
struct Response {
    conn: Connection,
    body: Vec<u8>,
    len: u64,
    range: Option<String>,
    urn: Option<String>,
    mime: Option<String>,
}
async fn get(net: &Transport, cfg: &Config, key: Key, path: &str, start: u64) -> Result<Response> {
    let mut c = net.connect(key, cfg.wait()).await?;
    let mut extra = String::new();
    if path == "/" {
        extra = format!("Accept: {MIME}\r\n")
    }
    if start > 0 {
        extra = format!("Range: bytes={start}-\r\n")
    }
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n{extra}\r\n",
        hex::encode(key)
    );
    send(&mut c, req.as_bytes(), cfg.idle()).await?;
    let (buf, body) = timeout(cfg.idle(), head(&mut c, vec![], cfg.idle())).await??;
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut res = httparse::Response::new(&mut headers);
    ensure!(res.parse(&buf)?.is_complete(), "partial response");
    let code = res.code.context("missing status")?;
    ensure!(code == if start > 0 { 206 } else { 200 }, "HTTP {code}");
    ensure!(
        field(res.headers, "transfer-encoding")?.is_none(),
        "unsupported transfer encoding"
    );
    let len = field(res.headers, "content-length")?
        .context("missing content length")?
        .parse()?;
    Ok(Response {
        conn: c,
        body,
        len,
        range: field(res.headers, "content-range")?.map(str::to_owned),
        urn: field(res.headers, "x-gnutella-content-urn")?.map(str::to_owned),
        mime: field(res.headers, "content-type")?.map(str::to_owned),
    })
}
pub async fn browse(net: &Transport, cfg: &Config, key: Key) -> Result<Vec<Offer>> {
    let mut r = get(net, cfg, key, "/", 0).await?;
    ensure!(
        r.mime.as_deref() == Some(MIME) && r.len <= 2 * 1024 * 1024,
        "bad browse response"
    );
    while r.body.len() < r.len as usize {
        r.body.extend(read(&mut r.conn, cfg.idle()).await?)
    }
    ensure!(r.body.len() == r.len as usize, "bad browse length");
    let mut bytes = r.body.as_slice();
    let mut offers = vec![];
    while !bytes.is_empty() {
        let n = wire::packet_size(bytes)?;
        let packet = wire::packet(bytes.get(..n).context("truncated listing")?)?;
        ensure!(packet.kind == HIT && packet.hops == 0, "bad browse packet");
        let (source, hits) = wire::parse_hits(packet.data)?;
        ensure!(
            source == key && offers.len() + hits.len() <= 1000,
            "invalid browse results"
        );
        offers.extend(hits);
        bytes = &bytes[n..];
    }
    Ok(offers)
}
pub async fn download(
    net: &Transport,
    cfg: &Config,
    key: Key,
    offer: &Offer,
    file: std::fs::File,
) -> Result<()> {
    let mut pos = file.metadata()?.len();
    let size = u64::from(offer.file_size);
    ensure!(pos <= size, "partial larger than expected");
    if pos == size && pos > 0 {
        return Ok(());
    }
    let path = if let Some(u) = &offer.sha1_urn {
        ensure!(wire::sha1_urn(u).as_ref() == Some(u), "invalid URN");
        format!("/uri-res/N2R?{u}")
    } else {
        format!(
            "/get/{}/{}",
            offer.file_index,
            utf8_percent_encode(&offer.file_name, NON_ALPHANUMERIC)
        )
    };
    let mut r = get(net, cfg, key, &path, pos).await?;
    ensure!(r.len == size - pos, "incorrect length");
    if pos > 0 {
        ensure!(
            r.range == Some(format!("bytes {pos}-{}/{size}", size - 1)),
            "invalid resume range"
        )
    }
    if offer.sha1_urn.is_some() {
        ensure!(r.urn == offer.sha1_urn, "wrong URN")
    }
    let mut file = tokio::fs::File::from_std(file);
    loop {
        pos += r.body.len() as u64;
        if pos > size {
            bail!("oversized response")
        }
        file.write_all(&r.body).await?;
        if pos == size {
            break;
        }
        r.body = read(&mut r.conn, cfg.idle()).await?;
    }
    file.flush().await?;
    ensure!(file.metadata().await?.len() == size, "file length changed");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges() {
        assert_eq!(range("bytes=-10", 100), Some((90, 100)));
        assert_eq!(range("bytes=1-7", 6), Some((1, 6)));
        assert_eq!(range("bytes=1-", 6), Some((1, 6)));
        for bad in [
            "bytes=-",
            "bytes=-0",
            "bytes=6-",
            "bytes=4-2",
            "bytes=1-2,4-5",
        ] {
            assert!(range(bad, 6).is_none())
        }
    }
}
