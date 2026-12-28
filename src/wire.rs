//! One message per encrypted stream frame. All integers are little endian.
use crate::{qrp, transport::Key};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
pub const HELLO: u8 = 1;
pub const ROUTE: u8 = 2;
pub const QUERY: u8 = 3;
pub const HIT: u8 = 4;
pub const BROWSE: u8 = 5;
pub const GET: u8 = 6;
pub const DATA: u8 = 7;
pub const ERROR: u8 = 8;
pub const VERSION: u8 = 1;
pub const MAX_HOPS: u8 = 4;
pub const MAX_HITS: usize = 50;
pub const MAX_BUDGET: u16 = 256;
pub type Id = [u8; 16];
pub type Hash = [u8; 32];

pub fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (v, rest) = data.split_first_chunk::<N>().context("short frame")?;
    *data = rest;
    Ok(*v)
}

pub struct Packet<'a> {
    pub id: Id,
    pub kind: u8,
    pub ttl: u8,
    pub hops: u8,
    pub budget: u16,
    pub data: &'a [u8],
}
impl Packet<'_> {
    pub fn encode(&self) -> Vec<u8> {
        let mut frame = vec![self.kind, self.ttl, self.hops];
        frame.extend(self.id);
        if self.kind == QUERY {
            frame.extend(self.budget.to_le_bytes())
        }
        frame.extend(self.data);
        frame
    }
}
pub fn packet(mut buf: &[u8]) -> Result<Packet<'_>> {
    let [kind, ttl, hops] = take(&mut buf)?;
    ensure!(
        ttl > 0 && ttl.saturating_add(hops) <= MAX_HOPS,
        "bad hop count"
    );
    let id = take(&mut buf)?;
    let budget = if kind == QUERY {
        let b = u16::from_le_bytes(take(&mut buf)?);
        ensure!(
            (1..=MAX_BUDGET).contains(&b) && buf.len() <= 2049,
            "bad query"
        );
        b
    } else {
        ensure!(kind == HIT && buf.len() <= 33 + 1066 * MAX_HITS, "bad hit");
        0
    };
    Ok(Packet {
        id,
        kind,
        ttl,
        hops,
        budget,
        data: buf,
    })
}

pub struct Query {
    pub text: String,
    pub terms: Vec<String>,
    pub bits: Vec<u32>,
    pub hash: Option<Hash>,
}
impl Query {
    pub fn new(raw: &str) -> Result<Self> {
        let raw = raw.trim();
        if raw.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("urn:")) {
            ensure!(
                raw.get(..11)
                    .is_some_and(|s| s.eq_ignore_ascii_case("urn:sha256:")),
                "expected urn:sha256:<64 hex digits>"
            );
            return Ok(Self::by_hash(crate::config::key(&raw[11..])?));
        }
        Self::by_name(raw)
    }
    fn by_name(text: &str) -> Result<Self> {
        ensure!(
            text.len() <= 2048 && !text.chars().any(char::is_control),
            "invalid query"
        );
        let terms = qrp::words(text);
        ensure!(!terms.is_empty(), "empty query");
        let bits = qrp::filter(&terms);
        Ok(Self {
            text: text.into(),
            terms,
            bits,
            hash: None,
        })
    }
    fn by_hash(hash: Hash) -> Self {
        Self {
            text: urn(hash),
            terms: vec![],
            bits: vec![qrp::hash_slot(hash)],
            hash: Some(hash),
        }
    }
    pub fn encode(&self) -> Vec<u8> {
        match &self.hash {
            Some(hash) => [&[1u8][..], hash].concat(),
            None => [&[0u8][..], self.text.as_bytes()].concat(),
        }
    }
    pub fn parse(data: &[u8]) -> Result<Self> {
        match data {
            [0, text @ ..] => Self::by_name(std::str::from_utf8(text)?),
            [1, hash @ ..] => Ok(Self::by_hash(hash.try_into()?)),
            _ => anyhow::bail!("unknown query type"),
        }
    }
}
pub fn urn(hash: Hash) -> String {
    format!("urn:sha256:{}", hex::encode(hash))
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub file_size: u64,
    pub file_name: String,
    #[serde(with = "crate::config::hash_hex")]
    pub sha256: Hash,
}
pub fn hits(key: Key, files: &[&Offer]) -> Vec<u8> {
    let mut data = vec![files.len() as u8];
    data.extend(key);
    for f in files {
        data.extend(f.sha256);
        data.extend(f.file_size.to_le_bytes());
        data.extend((f.file_name.len() as u16).to_le_bytes());
        data.extend(f.file_name.as_bytes())
    }
    data
}
pub fn parse_hits(mut data: &[u8]) -> Result<(Key, Vec<Offer>)> {
    let [count] = take(&mut data)?;
    ensure!(
        (1..=MAX_HITS).contains(&(count as usize)),
        "invalid hit count"
    );
    let key = take(&mut data)?;
    let mut out = Vec::new();
    for _ in 0..count {
        let sha256 = take(&mut data)?;
        let file_size = u64::from_le_bytes(take(&mut data)?);
        let n = u16::from_le_bytes(take(&mut data)?) as usize;
        ensure!((1..=1024).contains(&n), "invalid filename length");
        let (name, rest) = data.split_at_checked(n).context("truncated filename")?;
        let name = std::str::from_utf8(name)?;
        ensure!(!name.chars().any(char::is_control), "control character");
        data = rest;
        out.push(Offer {
            file_size,
            file_name: name.into(),
            sha256,
        })
    }
    ensure!(data.is_empty(), "trailing data");
    Ok((key, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames() {
        let q = Query::new(&urn([34; 32])).unwrap();
        assert_eq!(Query::parse(&q.encode()).unwrap().hash, q.hash);
        assert!(Query::new("urn:unknown:test").is_err());
        let mut v = Packet {
            id: [1; 16],
            kind: QUERY,
            ttl: 3,
            hops: 1,
            budget: 256,
            data: &q.encode(),
        }
        .encode();
        assert_eq!(packet(&v).unwrap().budget, 256);
        v[2] = 2;
        assert!(packet(&v).is_err());
        v[2] = 1;
        v[19] = 1;
        assert!(packet(&v).is_err());
        let f = Offer {
            file_name: "猫.iso".into(),
            file_size: 1 << 40,
            sha256: [5; 32],
        };
        let data = hits([7; 32], &[&f]);
        assert_eq!(parse_hits(&data).unwrap(), ([7; 32], vec![f]));
        for n in 0..data.len() {
            assert!(parse_hits(&data[..n]).is_err())
        }
    }
}
