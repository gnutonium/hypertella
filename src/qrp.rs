//! Mandatory Gnutella QRP1. No negotiation, compression or 4-bit patches.
use anyhow::{Result, ensure};
use std::collections::BTreeSet;
use unicode_normalization::UnicodeNormalization;

pub const RESET: &[u8] = &[0, 0, 0, 1, 0, 1];
const PATCH: &[u8] = &[1, 1, 1, 0, 1];
const LEN: usize = 65536 / 8;

pub fn words(text: &str) -> BTreeSet<String> {
    text.nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| s.len() > 1)
        .map(str::to_owned)
        .collect()
}
fn slot(term: &str) -> usize {
    let mut value = 0u32;
    for (i, c) in term.to_ascii_lowercase().encode_utf16().enumerate() {
        value ^= u32::from(c & 255) << ((i % 4) * 8);
    }
    (value.wrapping_mul(0x4f1bbcdc) >> 16) as usize
}
#[derive(Clone, PartialEq, Eq)]
pub struct Table(Vec<u8>);
impl Default for Table {
    fn default() -> Self {
        Self(vec![0; LEN])
    }
}
impl Table {
    pub fn add(&mut self, word: &str) {
        if word.len() < 3 {
            return;
        }
        for n in (0..=word.len()).rev().take(6) {
            if n <= 3 && n < word.len() {
                break;
            }
            if let Some(term) = word.get(..n) {
                let i = slot(term);
                self.0[i / 8] |= 0x80 >> (i % 8);
            }
        }
    }
    pub fn union(&mut self, other: &Self) {
        for (byte, x) in self.0.iter_mut().zip(&other.0) {
            *byte |= *x
        }
    }
    pub fn matches(&self, terms: &BTreeSet<String>) -> bool {
        let (mut n, mut hits) = (0, 0);
        for word in terms.iter().filter(|s| s.len() >= 3) {
            let i = slot(word);
            n += 1;
            if self.0[i / 8] & (0x80 >> (i % 8)) != 0 {
                hits += 1
            }
        }
        3 * hits >= 2 * n
    }
    pub fn patch(&self) -> Vec<u8> {
        [PATCH, &self.0].concat()
    }
    pub fn apply(&mut self, data: &[u8]) -> Result<()> {
        ensure!(
            data.len() == LEN + PATCH.len() && data.starts_with(PATCH),
            "expected uncompressed one-bit QRP1 patch"
        );
        for (byte, delta) in self.0.iter_mut().zip(&data[PATCH.len()..]) {
            *byte ^= *delta
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qrp1() {
        assert_eq!(slot("ndf"), 4953);
        assert_eq!(slot("ND"), 54193);
        let mut t = Table::default();
        t.add("ndf");
        t.add("cafeteria");
        assert_eq!(t.patch()[5 + 4953 / 8], 0x40);
        assert!(t.matches(&words("ndf Café unknown")));
        assert!(!t.matches(&words("ndf unknown")));
        let mut other = Table::default();
        other.apply(&t.patch()).unwrap();
        assert!(other == t);
        other.apply(&t.patch()).unwrap();
        assert!(other == Table::default());
        let mut bad = t.patch();
        bad[4] = 4;
        assert!(other.apply(&bad).is_err());
        bad[4] = 1;
        bad[3] = 1;
        assert!(other.apply(&bad).is_err());
    }
}
