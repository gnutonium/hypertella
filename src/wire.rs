//! One message per encrypted stream frame. All integers are little endian.
mod error;
mod frame;
use crate::{qrp, transport::Key};
use anyhow::{Context, Result, ensure};
pub use error::*;
pub use frame::*;
use peeroxide_dht::{
    crypto::{sign_detached, verify_detached},
    hyperdht::KeyPair,
};
use serde::{Deserialize, Serialize};
pub const HELLO: u8 = 1;
pub const ROUTE: u8 = 2;
pub const QUERY: u8 = 3;
pub const HIT: u8 = 4;
pub const BROWSE: u8 = 5;
pub const GET: u8 = 6;
pub const DATA: u8 = 7;
pub const ERROR: u8 = 8;
pub const PUSH: u8 = 9;
pub const DIRECT: u8 = 10;
pub const VERSION: u8 = 1;
pub const MAX_HOPS: u8 = 4;
pub const MAX_HITS: usize = 50;
pub const MAX_BUDGET: u16 = 256;
pub type Id = [u8; 16];
pub type Hash = [u8; 32];

pub(crate) fn domain(purpose: &str) -> String {
    format!("hypertella/{VERSION}/{purpose}")
}

pub fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (v, rest) = data.split_first_chunk::<N>().context("short frame")?;
    *data = rest;
    Ok(*v)
}

/// Software identity reported by a peer in HELLO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Software {
    pub vendor: [u8; 4],
    pub version: [u8; 3],
}

const fn version_byte(component: &str) -> u8 {
    match u8::from_str_radix(component, 10) {
        Ok(n) => n,
        Err(_) => panic!("client version component exceeds one byte"),
    }
}

pub const LOCAL_SOFTWARE: Software = Software {
    vendor: *b"HYPR",
    version: [
        version_byte(env!("CARGO_PKG_VERSION_MAJOR")),
        version_byte(env!("CARGO_PKG_VERSION_MINOR")),
        version_byte(env!("CARGO_PKG_VERSION_PATCH")),
    ],
};

pub struct Packet<'a> {
    pub id: Id,
    pub kind: u8,
    pub ttl: u8,
    pub hops: u8,
    pub budget: u16,
    pub data: &'a [u8],
    pub extensions: Extensions<'a>,
}
impl Packet<'_> {
    pub fn encode(&self) -> Vec<u8> {
        let budget = self.budget.to_le_bytes();
        let credits = if self.kind == QUERY { &budget[..] } else { &[] };
        self.extensions.encode_parts(
            self.kind,
            &[&[self.ttl, self.hops], &self.id, credits, self.data],
        )
    }
}
pub fn packet(bytes: &[u8]) -> Result<Packet<'_>> {
    routed(Frame::parse(bytes)?)
}

pub(crate) fn routed(frame: Frame<'_>) -> Result<Packet<'_>> {
    let Frame {
        kind,
        mut payload,
        extensions,
    } = frame;
    let [ttl, hops] = take(&mut payload)?;
    ensure!(
        ttl > 0 && ttl.saturating_add(hops) <= MAX_HOPS,
        "bad hop count"
    );
    let id = take(&mut payload)?;
    let budget = if kind == QUERY {
        let b = u16::from_le_bytes(take(&mut payload)?);
        ensure!(
            (1..=MAX_BUDGET).contains(&b) && payload.len() <= 2049,
            "bad query"
        );
        b
    } else if kind == PUSH {
        ensure!(payload.len() == Push::LEN, "bad push");
        0
    } else {
        ensure!(
            kind == HIT && payload.len() <= 33 + 1066 * MAX_HITS,
            "bad hit"
        );
        0
    };
    Ok(Packet {
        id,
        kind,
        ttl,
        hops,
        budget,
        data: payload,
        extensions,
    })
}

pub struct Push {
    pub source: Key,
    pub requester: Key,
    signature: [u8; 64],
}

impl Push {
    const LEN: usize = 32 + 32 + 64;

    fn message(id: Id, source: Key, requester: Key) -> Vec<u8> {
        [domain("push").as_bytes(), &id, &source, &requester].concat()
    }

    pub fn encode(id: Id, source: Key, requester: &KeyPair) -> Vec<u8> {
        let message = Self::message(id, source, requester.public_key);
        let signature = sign_detached(&message, &requester.secret_key);
        [&source[..], &requester.public_key, &signature].concat()
    }

    pub fn parse(mut data: &[u8]) -> Result<Self> {
        ensure!(data.len() == Self::LEN, "bad push");
        Ok(Self {
            source: take(&mut data)?,
            requester: take(&mut data)?,
            signature: take(&mut data)?,
        })
    }

    pub fn verify(&self, id: Id) -> bool {
        let message = Self::message(id, self.source, self.requester);
        verify_detached(&self.signature, &message, &self.requester)
    }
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
    fn node_ed25519_push_vector() {
        // Generated independently with Node's crypto.sign(null, message, privateKey).
        let id = hex::decode("00f15365000000000102030405060708").unwrap();
        let signature = hex::decode(concat!(
            "d2a8db4296135587f7643fa26656ea2752a249ef74bab0dd2489262180b0fd56",
            "561863759e45958e3ed7a562737e69e248027cfc3d255fe9a6bd7add1e4bf303",
        ))
        .unwrap();
        let requester =
            hex::decode("ef9534dba6d97eeeee71117866b19f48359d4cda779b88eb210b647460df0673")
                .unwrap();
        let mut frame = [
            &[PUSH, 0, 0, 4, 0][..],
            &id,
            &[0x42; 32],
            &requester,
            &signature,
        ]
        .concat();
        let p = packet(&frame).unwrap();
        let mut push = Push::parse(p.data).unwrap();
        assert!(push.verify(p.id));
        assert!(!push.verify([0; 16]));
        push.source[0] ^= 1;
        assert!(!push.verify(p.id));
        assert!(packet(&frame[..frame.len() - 1]).is_err());
        frame.push(0);
        assert!(packet(&frame).is_err());
    }

    #[test]
    fn query_vector() -> Result<()> {
        let bytes = hex::decode("0300000200000102030405060708090a0b0c0d0e0f4000006e6565646c65")?;
        let p = packet(&bytes)?;
        assert_eq!(p.id, std::array::from_fn(|i| i as u8));
        assert_eq!((p.ttl, p.hops, p.budget), (2, 0, 64));
        assert_eq!(Query::parse(p.data)?.text, "needle");
        assert_eq!(p.encode(), bytes);
        Ok(())
    }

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
            extensions: Extensions::default(),
        }
        .encode();
        assert_eq!(packet(&v).unwrap().budget, 256);
        v[4] = 2;
        assert!(packet(&v).is_err());
        v[4] = 1;
        v[21] = 1;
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
