//! Fixed-size, ephemeral routing summaries. No filenames or file-to-peer maps.
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

const LEN: usize = 32 * 1024;
const WINDOW: usize = 5;
// Keep content lookups in their own eighth. Large collections of unique
// hashes cannot saturate the substring filter.
const TOTAL_BITS: u32 = (LEN * 8) as u32;
const HASH_BITS: u32 = TOTAL_BITS / 8;
const TEXT_BITS: u32 = TOTAL_BITS - HASH_BITS;

fn slot(hash: &[u8], count: u32) -> u32 {
    u32::from_le_bytes([hash[0], hash[1], hash[2], hash[3]]) % count
}

pub fn hash_slot(hash: [u8; 32]) -> u32 {
    TEXT_BITS + slot(&hash, HASH_BITS)
}

pub(crate) fn normalize(text: &str) -> String {
    text.nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) fn tokens(normalized: &str) -> impl Iterator<Item = &str> {
    normalized
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
}

pub fn words(text: &str) -> Vec<String> {
    tokens(&normalize(text)).map(str::to_owned).collect()
}

fn slots(word: &str) -> impl Iterator<Item = u32> + '_ {
    word.as_bytes()
        .windows(WINDOW)
        .map(|gram| slot(&Sha256::digest(gram), TEXT_BITS))
}

pub fn filter(words: &[String]) -> Vec<u32> {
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
    pub fn set(&mut self, i: u32) {
        self.0[i as usize / 8] |= 1 << (i % 8)
    }
    pub fn union(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a |= *b
        }
    }
    pub fn matches(&self, bits: &[u32]) -> bool {
        bits.iter()
            .all(|&i| self.0[i as usize / 8] & (1 << (i % 8)) != 0)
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
    fn five_byte_windows_are_per_token_and_overlap() {
        assert!(filter(&words("a mp3 flac")).is_empty());
        assert_eq!(filter(&words("abcde")), [146_230]);
        assert_eq!(filter(&words("abCDef mp3")), [146_230, 198_306]);
        assert_eq!(filter(&words("東京")), [40594, 89575]);
        let mut t = Table::default();
        t.add("abc");
        t.add("bcd");
        t.add("cde");
        assert!(!t.matches(&filter(&words("abcde"))));
        t.add("abcdef");
        assert!(t.matches(&filter(&words("bcdef"))));
        assert_eq!(t.bytes().len(), 32_768);
        assert!(Table::decode(&[0; 16_384]).is_err());
        assert!(Table::decode(&[0; 8192]).is_err());
    }

    #[test]
    fn exact_hashes_use_the_final_eighth() {
        assert_eq!(hash_slot([0; 32]), 229_376);
        assert_eq!(hash_slot([255; 32]), 262_143);
        let mut t = Table::default();
        for i in TEXT_BITS..(LEN * 8) as u32 {
            t.set(i);
        }
        assert_eq!(t.occupancy(), 12);
        assert!(!t.matches(&[TEXT_BITS - 1]));
        let copy = Table::decode(t.bytes()).unwrap();
        assert!(copy.matches(&[229_376, 262_143]));
    }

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
