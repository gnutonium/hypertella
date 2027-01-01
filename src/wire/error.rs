use super::{ERROR, frame};
use anyhow::{Context, Result, ensure};
use std::fmt;

pub const UNSUPPORTED: u8 = 1;
pub const UNAVAILABLE: u8 = 2;
pub const RANGE: u8 = 3;
pub const BUSY: u8 = 4;
pub const UNSUPPORTED_VERSION: u8 = 5;
pub const DENIED: u8 = 6;
pub const MALFORMED: u8 = 7;

/// An ERROR reply. Match on the numeric code, including codes from newer peers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerError {
    pub code: u8,
    explanation: String,
}

impl PeerError {
    pub fn new(code: u8, explanation: &str) -> Result<Self> {
        ensure!(explanation.len() <= 255, "error explanation too long");
        Ok(Self {
            code,
            explanation: explanation.into(),
        })
    }

    pub fn explanation(&self) -> &str {
        &self.explanation
    }

    pub fn parse(payload: &[u8]) -> Result<Self> {
        let (&code, text) = payload.split_first().context("missing error code")?;
        ensure!(text.len() <= 255, "error explanation too long");
        Self::new(code, std::str::from_utf8(text)?)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut data = frame(ERROR, &[self.code]);
        data.extend_from_slice(self.explanation.as_bytes());
        data
    }
}

impl From<u8> for PeerError {
    fn from(code: u8) -> Self {
        Self {
            code,
            explanation: String::new(),
        }
    }
}

impl fmt::Display for PeerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "peer error {}", self.code)?;
        if !self.explanation.is_empty() {
            write!(f, " ({})", self.explanation.escape_debug())?;
        }
        Ok(())
    }
}
impl std::error::Error for PeerError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Frame;
    #[test]
    fn error_payloads() -> Result<()> {
        assert_eq!(PeerError::new(BUSY, "Busy")?.encode(), b"\x08\0\0\x04Busy");
        let text = "猫".repeat(85);
        let error = PeerError::new(219, &text)?;
        let bytes = error.encode();
        let err = Frame::parse(&bytes)?.check_error().unwrap_err();
        assert_eq!(err.downcast_ref::<PeerError>(), Some(&error));
        assert!(PeerError::new(1, &(text + "a")).is_err());
        assert!(PeerError::parse(&[1; 257]).is_err());
        assert!(PeerError::parse(&[1, 255]).is_err());
        assert!(PeerError::parse(&[]).is_err());
        Ok(())
    }
}
