//! Fixed-size, ephemeral routing summaries. No filenames or file-to-peer maps.
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

const LEN: usize = 8192;
// Keep content lookups in their own eighth. Large collections of unique
// hashes cannot saturate the substring filter.
const TEXT_BITS: u16 = 57344;
pub fn hash_slot(hash: [u8; 32]) -> u16 {
    TEXT_BITS + (u16::from_le_bytes([hash[0], hash[1]]) & 8191)
}

pub fn words(text: &str) -> Vec<String> {
    text.nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

// Every substring accepted by the local matcher has a subset of the
// containing word's byte trigrams. Short terms impose no restriction.
fn slots(word: &str) -> impl Iterator<Item = u16> + '_ {
    word.as_bytes().windows(3).map(|gram| {
        let hash = Sha256::digest(gram);
        u16::from_le_bytes([hash[0], hash[1]]) % TEXT_BITS
    })
}

pub fn filter(words: &[String]) -> Vec<u16> {
    let mut bits: Vec<_> = words.iter().flat_map(|w| slots(w)).collect();
    bits.sort_unstable();
    bits.dedup();
    bits
}

#[derive(Clone, PartialEq, Eq)]
pub struct Table(Vec<u8>);
impl Default for Table {
    fn default() -> Self {
        Self(vec![0; LEN])
    }
}
impl Table {
    pub fn decode(data: &[u8]) -> anyhow::Result<Self> {
        anyhow::ensure!(data.len() == LEN, "invalid route size");
        Ok(Self(data.to_vec()))
    }
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
    pub fn add(&mut self, word: &str) {
        for i in slots(word) {
            self.set(i)
        }
    }
    pub fn set(&mut self, i: u16) {
        self.0[usize::from(i) / 8] |= 1 << (i % 8)
    }
    pub fn union(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a |= *b
        }
    }
    pub fn matches(&self, bits: &[u16]) -> bool {
        bits.iter()
            .all(|&i| self.0[usize::from(i) / 8] & (1 << (i % 8)) != 0)
    }
    pub fn occupancy(&self) -> usize {
        self.0
            .iter()
            .map(|b| b.count_ones() as usize)
            .sum::<usize>()
            * 100
            / (8 * LEN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_preserve_substrings() {
        let mut t = Table::default();
        for w in words("Hypertella Café 東京") {
            t.add(&w)
        }
        for term in ["tella", "per", "cafe", "fé", "京", "x"] {
            assert!(t.matches(&filter(&words(term))))
        }
        assert!(!t.matches(&filter(&words("missing"))));
        assert!(Table::decode(&[0; 10]).is_err());
        assert_eq!(Table::decode(&[255; LEN]).unwrap().occupancy(), 100);
    }
}
