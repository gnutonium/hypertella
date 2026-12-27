use crate::{qrp::words, transport::Key};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
pub const QRP: u8 = 0x30;
pub const QUERY: u8 = 0x80;
pub const HIT: u8 = 0x81;
pub const HEADER: usize = 23;
pub const MAX_HOPS: u8 = 4;
pub const MAX_HITS: usize = 50;
pub type Id = [u8; 16];

pub struct Packet<'a> {
    pub id: Id,
    pub kind: u8,
    pub ttl: u8,
    pub hops: u8,
    pub data: &'a [u8],
}
pub fn encode(id: Id, kind: u8, ttl: u8, hops: u8, data: &[u8]) -> Vec<u8> {
    [
        &id[..],
        &[kind, ttl, hops],
        &(data.len() as u32).to_le_bytes(),
        data,
    ]
    .concat()
}
pub fn packet_size(buf: &[u8]) -> Result<usize> {
    let n = u32::from_le_bytes(buf.get(19..HEADER).context("short header")?.try_into()?) as usize;
    ensure!(n <= 128 * 1024, "oversized descriptor");
    Ok(HEADER + n)
}
pub fn packet(buf: &[u8]) -> Result<Packet<'_>> {
    ensure!(
        buf.len() == packet_size(buf)?,
        "incorrect descriptor length"
    );
    let (ttl, hops) = (buf[17], buf[18]);
    ensure!(ttl > 0 && ttl.saturating_add(hops) <= MAX_HOPS, "bad TTL");
    Ok(Packet {
        id: buf[..16].try_into()?,
        kind: buf[16],
        ttl,
        hops,
        data: &buf[HEADER..],
    })
}
pub struct Query {
    pub text: String,
    pub terms: BTreeSet<String>,
    pub urns: Vec<String>,
}
impl Query {
    pub fn new(raw: &str) -> Result<Self> {
        ensure!(raw.len() <= 2048 && !raw.contains('\0'), "invalid query");
        let (urns, text): (Vec<_>, Vec<_>) = raw
            .split_whitespace()
            .partition(|s| s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("urn:")));
        let text = text.join(" ");
        let terms = words(&text);
        let urns = urns
            .into_iter()
            .map(|s| sha1_urn(s).unwrap_or_else(|| s.to_owned()))
            .collect();
        Ok(Self { text, terms, urns })
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        let bytes = format!("\0\0{}\0{}", self.text, self.urns.join("\x1c")).into_bytes();
        ensure!(bytes.len() <= 2048, "oversized query");
        Ok(bytes)
    }
    pub fn parse(data: &[u8]) -> Result<Self> {
        ensure!(data.len() <= 2048, "oversized query");
        let (text, ext) = std::str::from_utf8(data.get(2..).context("short query")?)?
            .split_once('\0')
            .context("unterminated query")?;
        let mut q = Self::new(text)?;
        for s in ext.split('\x1c').filter(|s| !s.is_empty()) {
            q.urns.push(sha1_urn(s).unwrap_or_else(|| s.to_owned()));
        }
        Ok(q)
    }
}
pub fn sha1_urn(raw: &str) -> Option<String> {
    let s = raw.trim().to_ascii_uppercase();
    let hash = s.strip_prefix("URN:SHA1:").or_else(|| {
        s.strip_prefix("URN:BITPRINT:")?
            .split_once('.')
            .map(|x| x.0)
    })?;
    (hash.len() == 32
        && hash
            .bytes()
            .all(|c| c.is_ascii_uppercase() || (b'2'..=b'7').contains(&c)))
    .then(|| format!("urn:sha1:{hash}"))
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub file_index: u32,
    pub file_size: u32,
    pub file_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha1_urn: Option<String>,
}
pub fn hits(key: Key, files: &[&Offer]) -> Vec<u8> {
    let mut data = vec![files.len() as u8];
    data.extend(key);
    for f in files {
        data.extend(f.file_index.to_le_bytes());
        data.extend(f.file_size.to_le_bytes());
        data.extend(f.file_name.as_bytes());
        data.push(0);
        if let Some(urn) = &f.sha1_urn {
            data.extend(urn.as_bytes())
        }
        data.push(0);
    }
    data
}
fn string<'a>(data: &mut &'a [u8]) -> Result<&'a str> {
    let n = data
        .iter()
        .position(|b| *b == 0)
        .context("unterminated field")?;
    ensure!(n <= 1024, "oversized field");
    let s = std::str::from_utf8(&data[..n])?;
    ensure!(!s.chars().any(char::is_control), "control character in hit");
    *data = &data[n + 1..];
    Ok(s)
}
pub fn parse_hits(mut data: &[u8]) -> Result<(Key, Vec<Offer>)> {
    ensure!(
        data.len() >= 33 && data[0] as usize <= MAX_HITS,
        "invalid hit"
    );
    let count = data[0];
    let key = data[1..33].try_into()?;
    data = &data[33..];
    let mut out = Vec::new();
    for _ in 0..count {
        ensure!(data.len() >= 8, "truncated hit");
        let file_index = u32::from_le_bytes(data[..4].try_into()?);
        let file_size = u32::from_le_bytes(data[4..8].try_into()?);
        data = &data[8..];
        let name = string(&mut data)?;
        ensure!(!name.is_empty(), "empty name");
        let ext = string(&mut data)?;
        let sha1_urn = if ext.is_empty() {
            None
        } else {
            Some(sha1_urn(ext).context("bad SHA1 URN")?)
        };
        out.push(Offer {
            file_index,
            file_size,
            file_name: name.into(),
            sha1_urn,
        });
    }
    ensure!(data.is_empty(), "trailing data");
    Ok((key, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn descriptors() {
        let q = Query::new("abc urn:sha1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();
        let data = q.encode().unwrap();
        assert_eq!(&data[..6], b"\0\0abc\0");
        let buf = encode([9; 16], QUERY, 4, 0, &data);
        assert_eq!(packet(&buf).unwrap().id, [9; 16]);
        for n in 0..buf.len() {
            assert!(packet(&buf[..n]).is_err())
        }
        assert!(packet(&encode([0; 16], HIT, 1, 255, &[])).is_err());
        let f = Offer {
            file_index: 35,
            file_size: 234,
            file_name: "abc".into(),
            sha1_urn: Some(q.urns[0].clone()),
        };
        let hit = hits([3; 32], &[&f]);
        assert_eq!(parse_hits(&hit).unwrap(), ([3; 32], vec![f]));
        for n in 0..hit.len() {
            assert!(parse_hits(&hit[..n]).is_err())
        }
    }
}
