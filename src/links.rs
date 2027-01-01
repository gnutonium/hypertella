//! Links are data, never terminal commands or destination paths.
use anyhow::{Context, Result, bail, ensure};
use hypertella::{
    Key,
    config::key,
    wire::{Hash, Query},
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use std::fmt;

pub const MAX_URI: usize = 8192;
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    File(Hash),
    Peer(Key),
    Latest(Key, String),
    Search(String),
}

impl fmt::Display for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(hash) => write!(f, "hypertella://file/sha256/{}", hex::encode(hash)),
            Self::Peer(peer) => write!(f, "hypertella://peer/{}", hex::encode(peer)),
            Self::Latest(peer, name) => write!(
                f,
                "hypertella://peer/{}/{}",
                hex::encode(peer),
                utf8_percent_encode(name, SEGMENT)
            ),
            Self::Search(text) => write!(
                f,
                "hypertella://search?q={}",
                utf8_percent_encode(text, NON_ALPHANUMERIC)
            ),
        }
    }
}

fn decode(value: &str) -> Result<String> {
    let bytes = value.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'%' {
            ensure!(
                bytes
                    .get(i + 1..i + 3)
                    .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit)),
                "Invalid URL escape"
            );
        }
    }
    let text = percent_decode_str(value).decode_utf8()?.into_owned();
    ensure!(
        !text.chars().any(char::is_control),
        "Invalid control character"
    );
    Ok(text)
}

impl Link {
    pub fn is_link(raw: &str) -> bool {
        raw.get(..11)
            .is_some_and(|s| s.eq_ignore_ascii_case("hypertella:"))
    }

    /// Only this scheme is registered with the operating system.
    pub fn parse(raw: &str) -> Result<Self> {
        ensure!(
            raw.len() <= MAX_URI && !raw.contains('#') && !raw.chars().any(char::is_control),
            "Invalid link"
        );
        let (scheme, rest) = raw.split_once("://").context("Expected hypertella://")?;
        ensure!(
            scheme.eq_ignore_ascii_case("hypertella"),
            "Expected hypertella://"
        );
        let split = rest.find(['/', '?']).context("Missing link target")?;
        let (host, path) = rest.split_at(split);
        match host.to_ascii_lowercase().as_str() {
            "file" => Ok(Self::File(key(path
                .strip_prefix("/sha256/")
                .context("Expected file/sha256/<hash>")?)?)),
            "peer" => {
                let path = path.strip_prefix('/').context("Expected peer/<key>")?;
                if let Some((peer, segment)) = path.split_once('/') {
                    ensure!(!segment.contains('?'), "Unexpected query in filename link");
                    let name = decode(segment)?;
                    hypertella::transfer::validate_name(&name)?;
                    Ok(Self::Latest(key(peer)?, name))
                } else {
                    Ok(Self::Peer(key(path)?))
                }
            }
            "search" => {
                let q = path
                    .strip_prefix('/')
                    .unwrap_or(path)
                    .strip_prefix("?q=")
                    .context("Expected search?q=<query>")?;
                ensure!(!q.contains('&'), "Expected a single search query");
                Self::query(&decode(&q.replace('+', " "))?)
            }
            _ => bail!("Unknown Hypertella link"),
        }
    }

    fn query(text: &str) -> Result<Self> {
        Ok(Self::Search(Query::new(text)?.text))
    }

    /// The Open dialog and prompt require a URI. Never turn an unrelated URL into a search.
    pub fn uri(text: &str) -> Result<Self> {
        let text = text.trim();
        ensure!(
            text.split_once(':')
                .is_some_and(|(scheme, _)| ["hypertella", "urn", "magnet"]
                    .iter()
                    .any(|s| scheme.eq_ignore_ascii_case(s))),
            "Expected a Hypertella link, SHA-256 URN or SHA-256 magnet"
        );
        Self::input(text)
    }

    /// Pasted URNs and magnets are exact searches. Only a file link requests a download.
    pub fn input(text: &str) -> Result<Self> {
        let text = text.trim();
        if let Some((scheme, value)) = text.split_once(':') {
            if scheme.eq_ignore_ascii_case("hypertella") {
                return Self::parse(text);
            }
            if scheme.eq_ignore_ascii_case("magnet") {
                ensure!(text.len() <= MAX_URI, "Magnet link too long");
                let mut targets = value
                    .strip_prefix('?')
                    .context("Invalid magnet link")?
                    .split('&')
                    .filter_map(|p| p.strip_prefix("xt="));
                let target = decode(targets.next().context("Missing magnet target")?)?;
                let q = Query::new(&target)?;
                ensure!(
                    targets.next().is_none() && q.hash.is_some(),
                    "Expected one SHA-256 magnet target"
                );
                return Ok(Self::Search(q.text));
            }
        }
        Self::query(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_and_paste() -> Result<()> {
        for link in [
            Link::File([10; 32]),
            Link::Peer([7; 32]),
            Link::Latest([8; 32], "latest_podcast.mp3".into()),
            Link::Latest([8; 32], "café + specials #1%.mp3".into()),
            Link::Search("Jazz & café + 100% #1".into()),
        ] {
            assert_eq!(Link::input(&link.to_string())?, link);
            assert_eq!(Link::uri(&format!("  {link}  "))?, link);
        }
        assert_eq!(
            Link::parse("HYPERTELLA://Search?q=linux+iso%20%2B")?,
            Link::Search("linux iso +".into())
        );
        let urn = hypertella::wire::urn([0xab; 32]);
        for s in [
            urn.clone(),
            format!("magnet:?xt={urn}"),
            format!("magnet:?xt={}&xl=2&dn=hi", urn.replace(':', "%3A")),
        ] {
            assert_eq!(Link::input(&s)?, Link::Search(urn.clone()));
            assert_eq!(Link::uri(&s)?, Link::Search(urn.clone()));
        }
        Ok(())
    }

    #[test]
    fn rejects_ambiguous_or_unsafe_targets() {
        let hash = "ab".repeat(32);
        for s in [
            "hypertella://search?q=",
            "hypertella://search?q=abc%0A",
            "hypertella://search?q=%FF",
            "hypertella://search?q=abc%",
            "hypertella://search?q=a&q=b",
            "hypertella://search?q=x#tag",
            "hypertella://peer/p1",
            "hypertella://file/sha256/0001",
            "hypertella://open/foo",
            &format!("hypertella://file/sha256/{hash}?dn=x"),
            &format!("hypertella://peer/{hash}/"),
            &format!("hypertella://peer/{hash}/extra/nested"),
            &format!("hypertella://peer/{hash}/a%2Fb"),
            &format!("hypertella://peer/{hash}/a%5Cb"),
            &format!("hypertella://peer/{hash}/%2E%2e"),
            &format!("hypertella://peer/{hash}/a?x=y"),
            &format!("hypertella://file/sha256/{hash} --exec quit"),
            &format!("magnet:?xt=urn:btih:{hash}"),
            &format!("magnet:?xt=urn:sha256:{hash}&xt=urn:sha256:{hash}"),
        ] {
            assert!(Link::input(s).is_err(), "{s}");
        }
        assert!(Link::parse("quit").is_err());
        for s in [
            "quit",
            "file:///tmp/example",
            "https://example.org",
            "urn:other",
            "",
        ] {
            assert!(Link::uri(s).is_err(), "{s}");
        }
    }

    #[test]
    fn latest_filename_is_one_literal_segment() -> Result<()> {
        let peer = [10; 32];
        let base = Link::Peer(peer).to_string();
        let link = Link::Latest(peer, "latest_podcast.mp3".into());
        assert_eq!(link.to_string(), format!("{base}/latest_podcast.mp3"));
        assert_eq!(
            Link::parse(&format!("{base}/a+b"))?,
            Link::Latest(peer, "a+b".into())
        );
        Ok(())
    }
}
