//! Timed Hypertella message I/O up to the application stream handoff.
use super::Connection;
use crate::wire::{self, Frame, PeerError};
use anyhow::{Context, Result};
use std::time::Duration;
use tokio::time::timeout;

/// Read one complete frame and surface remote ERRORs as PeerError.
pub async fn read(c: &mut Connection, idle: Duration) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    receive(c, idle, &mut bytes).await?;
    Ok(bytes)
}

pub(crate) async fn receive<'a>(
    c: &mut Connection,
    idle: Duration,
    bytes: &'a mut Vec<u8>,
) -> Result<Frame<'a>> {
    *bytes = timeout(idle, c.stream.read())
        .await??
        .context("unexpected end of stream")?;
    let result = Frame::parse(bytes).and_then(|frame| {
        frame.check_error()?;
        Ok(frame)
    });
    checked(c, idle, result).await
}

/// Report invalid replies when the transport is still writable. A received
/// ERROR already ends the exchange and must never elicit another ERROR.
pub(crate) async fn checked<T>(c: &mut Connection, wait: Duration, result: Result<T>) -> Result<T> {
    if let Err(e) = &result
        && !e.is::<PeerError>()
    {
        let _ = reject(c, wire::MALFORMED, wait).await;
    }
    result
}

pub async fn send(c: &mut Connection, data: &[u8], idle: Duration) -> Result<()> {
    timeout(idle, c.stream.write(data)).await??;
    Ok(())
}

pub(crate) async fn reject(
    c: &mut Connection,
    error: impl Into<PeerError>,
    wait: Duration,
) -> Result<()> {
    send(c, &error.into().encode(), wait).await?;
    timeout(wait, c.stream.shutdown()).await??;
    Ok(())
}
