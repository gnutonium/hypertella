//! DIRECT negotiates one application protocol on a fresh authenticated stream.
use crate::{
    Key,
    transport::framing::{receive, reject, send},
    transport::{Connection, Transport},
    wire::{self, DIRECT, Extensions, Frame, PeerError},
};
use anyhow::{Context, Result, ensure};
use std::time::Duration;
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};

/// The two required entries and any application-specific initialization data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectRequest(Extensions<'static>);

impl DirectRequest {
    pub fn new(protocol: &str, version: u8) -> Result<Self> {
        ensure!(
            wire::valid_name(protocol.as_bytes()),
            "invalid protocol name"
        );
        let mut ext = Extensions::default();
        ext.insert("protocol", protocol.as_bytes())?;
        ext.insert("version", &[version])?;
        Ok(Self(ext))
    }

    pub fn parse(frame: Frame<'_>) -> Result<Self> {
        ensure!(
            frame.kind == DIRECT && frame.payload.is_empty(),
            "invalid DIRECT request"
        );
        let ext = frame.extensions;
        ensure!(
            ext.get("protocol").is_some_and(wire::valid_name),
            "invalid protocol name"
        );
        ensure!(
            matches!(ext.get("version"), Some([_])),
            "invalid protocol version"
        );
        Ok(Self(ext.into_owned()))
    }

    pub fn protocol(&self) -> &str {
        std::str::from_utf8(self.0.get("protocol").unwrap()).expect("validated protocol name")
    }

    pub fn version(&self) -> u8 {
        self.0.get("version").unwrap()[0]
    }

    pub fn insert(&mut self, key: &str, value: &[u8]) -> Result<()> {
        self.0.insert(key, value)
    }

    pub fn extensions(&self) -> &Extensions<'_> {
        &self.0
    }

    pub fn encode(&self) -> Vec<u8> {
        self.0.frame(DIRECT, &[])
    }
}

pub(crate) type Reply = oneshot::Sender<Result<Connection>>;
type Decision = std::result::Result<Reply, PeerError>;

/// A bounded queue for one exact protocol and version. Drop it to stop listening.
pub type DirectListener = mpsc::Receiver<IncomingDirect>;

/// A pending request. Dropping it without answering denies the request.
pub struct IncomingDirect {
    pub peer: Key,
    pub request: DirectRequest,
    decision: oneshot::Sender<Decision>,
}

impl IncomingDirect {
    /// Send acceptance and take ownership of the encrypted application stream.
    pub async fn accept(self) -> Result<Connection> {
        let (tx, rx) = oneshot::channel();
        self.decision
            .send(Ok(tx))
            .map_err(|_| anyhow::anyhow!("request expired"))?;
        rx.await.context("DIRECT session closed")?
    }

    /// Schedule an ERROR reply followed by stream closure.
    pub fn reject(self, error: impl Into<PeerError>) -> Result<()> {
        self.decision
            .send(Err(error.into()))
            .map_err(|_| anyhow::anyhow!("request expired"))
    }

    pub fn expired(&self) -> bool {
        self.decision.is_closed()
    }
}

#[derive(Default)]
pub(crate) struct Listeners {
    registrations: Vec<(String, u8, mpsc::Sender<IncomingDirect>)>,
}

impl Listeners {
    pub fn register(&mut self, protocol: String, version: u8) -> Result<DirectListener> {
        ensure!(
            protocol.len() <= wire::MAX_VALUE && wire::valid_name(protocol.as_bytes()),
            "invalid protocol name"
        );
        self.registrations.retain(|(_, _, tx)| !tx.is_closed());
        ensure!(
            !self
                .registrations
                .iter()
                .any(|(p, v, _)| *p == protocol && *v == version),
            "already listening"
        );
        let (tx, rx) = mpsc::channel(8);
        self.registrations.push((protocol, version, tx));
        Ok(rx)
    }

    pub fn dispatch(&self, incoming: IncomingDirect) {
        let mut reason = wire::UNSUPPORTED;
        for (name, version, tx) in &self.registrations {
            if name != incoming.request.protocol() || tx.is_closed() {
                continue;
            }
            if *version != incoming.request.version() {
                reason = wire::UNSUPPORTED_VERSION;
                continue;
            }
            if let Err(e) = tx.try_send(incoming) {
                let _ = e.into_inner().reject(wire::BUSY);
            }
            return;
        }
        let _ = incoming.reject(reason);
    }
}

/// Dial directly, with a single deadline for dial and negotiation.
pub async fn open(
    net: &Transport,
    peer: Key,
    request: &DirectRequest,
    wait: Duration,
) -> Result<Connection> {
    timeout(wait, async {
        let mut conn = net.dial_direct(peer, wait).await?;
        send(&mut conn, &request.encode(), wait).await?;
        let mut bytes = Vec::new();
        let ack = receive(&mut conn, wait, &mut bytes).await?;
        if ack.kind != DIRECT || !ack.payload.is_empty() || !ack.extensions.as_bytes().is_empty() {
            let _ = reject(&mut conn, wire::MALFORMED, wait).await;
            anyhow::bail!("invalid DIRECT acceptance");
        }
        Ok(conn)
    })
    .await
    .context("DIRECT negotiation timed out")?
}

pub(crate) async fn incoming(
    mut conn: Connection,
    first: Frame<'_>,
    wait: Duration,
    notify: impl AsyncFnOnce(IncomingDirect) -> Result<()>,
) -> Result<()> {
    let Ok(request) = DirectRequest::parse(first) else {
        return reject(&mut conn, wire::MALFORMED, wait).await;
    };
    let (decision, response) = oneshot::channel();
    let offer = IncomingDirect {
        peer: conn.remote_public_key,
        request,
        decision,
    };
    let decision = async {
        if notify(offer).await.is_err() {
            return Err(wire::BUSY.into());
        }
        response.await.unwrap_or_else(|_| Err(wire::DENIED.into()))
    };
    let reply = match timeout(wait, decision).await {
        Ok(Ok(reply)) if !reply.is_closed() => reply,
        Ok(Ok(_)) => return reject(&mut conn, wire::DENIED, wait).await,
        Ok(Err(error)) => return reject(&mut conn, error, wait).await,
        Err(_) => return reject(&mut conn, wire::BUSY, wait).await,
    };
    let result = send(&mut conn, &wire::frame(DIRECT, &[]), wait)
        .await
        .map(|_| conn);
    hand_off(reply, result).await;
    Ok(())
}

// The application owns all message I/O after acceptance. Keep only a weak
// transport handle so blocking a peer or stopping the node can end the stream.
pub(crate) async fn hand_off(reply: Reply, result: Result<Connection>) {
    struct Guard(libudx::UdxStreamHandle);
    impl Drop for Guard {
        fn drop(&mut self) {
            if !self.0.is_closed() {
                self.0.destroy();
            }
        }
    }
    let guard = result
        .as_ref()
        .ok()
        .map(|c| Guard(c.stream.get_ref().handle()));
    if reply.send(result).is_ok()
        && let Some(guard) = guard
    {
        guard.0.closed().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_vector_and_required_entries() -> Result<()> {
        let mut request = DirectRequest::new("echo", 1)?;
        assert_eq!(
            request.encode(),
            b"\x0a\x18\0\x48\0protocolecho\x17\0version\x01"
        );
        request.insert("init", &[0, 1, 255])?;
        assert_eq!(
            DirectRequest::parse(Frame::parse(&request.encode())?)?,
            request
        );
        assert!(request.insert("version", &[1]).is_err());
        assert!(DirectRequest::new("", 1).is_err());
        assert!(DirectRequest::new("bad name", 1).is_err());
        assert!(DirectRequest::new(&"a".repeat(1024), 1).is_err());
        let mut ext = Extensions::default();
        ext.insert("version", &[1])?;
        assert!(DirectRequest::parse(Frame::parse(&ext.frame(DIRECT, &[]))?).is_err());
        ext.insert("protocol", b"echo")?;
        assert_eq!(
            DirectRequest::parse(Frame::parse(&ext.frame(DIRECT, &[]))?)?.protocol(),
            "echo"
        );
        assert!(DirectRequest::parse(Frame::parse(&ext.frame(DIRECT, &[0]))?).is_err());
        for version in [&[][..], &[0, 1]] {
            let mut ext = Extensions::default();
            ext.insert("protocol", b"echo")?;
            ext.insert("version", version)?;
            assert!(DirectRequest::parse(Frame::parse(&ext.frame(DIRECT, &[]))?).is_err());
        }
        Ok(())
    }
}
