//! Common frame envelope and the extension block shared by every message type.
use super::take;
use anyhow::{Context, Result, ensure};
use std::{borrow::Cow, collections::HashSet};

pub const HEADER_LEN: usize = 3;
pub const MAX_EXTENSIONS: usize = 4096;
pub const MAX_VALUE: usize = 1023;

pub(crate) fn valid_name(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(b))
}

/// Validated entries in transmission order. Decoding borrows the original bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extensions<'a>(Cow<'a, [u8]>);

fn entry<'a>(data: &mut &'a [u8]) -> Result<(&'a str, &'a [u8])> {
    let word = u16::from_le_bytes(take(data)?) as usize;
    ensure!(word & 0xc000 == 0, "reserved extension bits");
    let (key, rest) = data
        .split_at_checked(word & 15)
        .context("short extension key")?;
    ensure!(valid_name(key), "invalid extension key");
    let (value, rest) = rest
        .split_at_checked(word >> 4)
        .context("short extension value")?;
    *data = rest;
    Ok((std::str::from_utf8(key)?, value))
}

impl<'a> Extensions<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self> {
        if bytes.is_empty() {
            return Ok(Self::default());
        }
        ensure!(bytes.len() <= MAX_EXTENSIONS, "extension block too large");
        let mut rest = bytes;
        let mut keys = HashSet::new();
        while !rest.is_empty() {
            let (key, _) = entry(&mut rest)?;
            ensure!(keys.insert(key), "duplicate extension key");
        }
        Ok(Self(Cow::Borrowed(bytes)))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_owned(self) -> Extensions<'static> {
        Extensions(Cow::Owned(self.0.into_owned()))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let mut rest = self.as_bytes();
        std::iter::from_fn(move || {
            (!rest.is_empty()).then(|| entry(&mut rest).expect("validated extension block"))
        })
    }

    pub fn get(&self, key: &str) -> Option<&[u8]> {
        self.iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value)
    }

    pub fn insert(&mut self, key: &str, value: &[u8]) -> Result<()> {
        ensure!(
            key.len() <= 15 && valid_name(key.as_bytes()),
            "invalid extension key"
        );
        ensure!(value.len() <= MAX_VALUE, "extension value too large");
        ensure!(
            self.0.len() + 2 + key.len() + value.len() <= MAX_EXTENSIONS,
            "extension block too large"
        );
        ensure!(self.get(key).is_none(), "duplicate extension key");
        let word = (key.len() | (value.len() << 4)) as u16;
        let bytes = self.0.to_mut();
        bytes.extend(word.to_le_bytes());
        bytes.extend_from_slice(key.as_bytes());
        bytes.extend_from_slice(value);
        Ok(())
    }

    pub fn frame(&self, kind: u8, payload: &[u8]) -> Vec<u8> {
        self.encode_parts(kind, &[payload])
    }

    pub(super) fn encode_parts(&self, kind: u8, parts: &[&[u8]]) -> Vec<u8> {
        let n = parts.iter().map(|p| p.len()).sum::<usize>();
        let mut data = Vec::with_capacity(HEADER_LEN + n + self.0.len());
        data.push(kind);
        data.extend((self.0.len() as u16).to_le_bytes());
        for part in parts {
            data.extend_from_slice(part);
        }
        data.extend_from_slice(self.as_bytes());
        data
    }
}

/// Encode a frame with an empty extension block.
pub fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    Extensions::default().frame(kind, payload)
}

#[derive(Debug)]
pub struct Frame<'a> {
    pub kind: u8,
    pub payload: &'a [u8],
    pub extensions: Extensions<'a>,
}

impl<'a> Frame<'a> {
    /// Validate the common header and all entries before interpreting the payload.
    pub fn parse(mut bytes: &'a [u8]) -> Result<Self> {
        let [kind, lo, hi] = take(&mut bytes)?;
        let len = u16::from_le_bytes([lo, hi]) as usize;
        let split = bytes
            .len()
            .checked_sub(len)
            .context("short extension block")?;
        let (payload, block) = bytes.split_at(split);
        Ok(Self {
            kind,
            payload,
            extensions: Extensions::parse(block)?,
        })
    }

    pub fn check_error(&self) -> Result<()> {
        if self.kind == super::ERROR {
            return Err(super::PeerError::parse(self.payload)?.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_example_and_case_sensitive_entries() -> Result<()> {
        let bytes = b"\x07\x05\0abc\x03\0tag";
        let f = Frame::parse(bytes)?;
        assert_eq!(f.payload, b"abc");
        assert_eq!(f.extensions.get("tag"), Some(&[][..]));
        assert_eq!(f.extensions.frame(f.kind, f.payload), bytes);
        let mut ext = f.extensions;
        ext.insert("TAG", &[0, 255])?;
        ext.insert("a_b.3-4", b"v")?;
        assert!(ext.insert("tag", b"other").is_err());
        let encoded = ext.frame(255, b"");
        assert_eq!(Frame::parse(&encoded)?.extensions, ext);
        Ok(())
    }

    #[test]
    fn exact_bounds() -> Result<()> {
        let mut ext = Extensions::default();
        ext.insert("ABCDEFGHIJKLMNO", &[0; 1023])?;
        assert_eq!(&ext.as_bytes()[..2], &[255, 63]);
        for key in ["a", "b", "c"] {
            ext.insert(key, &[1; 1012])?;
        }
        ext.insert("d", &[0; 8])?;
        assert_eq!(ext.as_bytes().len(), 4096);
        assert_eq!(Extensions::parse(ext.as_bytes())?, ext);
        assert!(ext.insert("e", &[]).is_err());
        let mut bytes = ext.frame(1, &[]);
        bytes.extend([1, 0, b'e']);
        bytes[1] = 3;
        assert!(Frame::parse(&bytes).is_err());
        let mut ext = Extensions::default();
        for key in ["", "0123456789abcdef", "a b", "é"] {
            assert!(ext.insert(key, &[]).is_err());
        }
        assert!(ext.insert("x", &[0; 1024]).is_err());
        Ok(())
    }

    #[test]
    fn malformed_blocks() {
        for raw in [&[][..], &[1], &[1, 0], &[1, 1, 0], &[1, 255, 255, 0]] {
            assert!(Frame::parse(raw).is_err());
        }
        for block in [
            &b"\x01"[..],
            b"\0\0",
            b"\x01\0",
            b"\x11\0a",
            b"\x01\0!",
            b"\x01\x40a",
            b"\x01\x80a",
            b"\x01\0a\x01\0a",
            b"\x01\0a\0",
        ] {
            assert!(Extensions::parse(block).is_err(), "{block:?}");
        }
    }
}
